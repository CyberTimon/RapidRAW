import { describe, expect, it } from 'vitest';
import { Mask, SubMaskMode } from '../types/masks';
import {
  ADJUSTMENT_GROUPS,
  Adjustments,
  COPYABLE_ADJUSTMENT_KEYS,
  createRelightLight,
  DenoiseMethod,
  getAiDenoiseEnablePatch,
  getRelightLightColor,
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_ADJUSTMENTS,
  isLensCorrectionActive,
  isSameCropGeometry,
  isStampPatch,
  pickCropGeometry,
  normalizeLoadedAdjustments,
  withNewGroupKeys,
} from './adjustments';

const withAdjustments = (overrides: Partial<Adjustments>): Adjustments => ({ ...INITIAL_ADJUSTMENTS, ...overrides });

describe('normalizeLoadedAdjustments', () => {
  it('returns the initial adjustments when nothing was loaded', () => {
    expect(normalizeLoadedAdjustments(undefined as unknown as Adjustments)).toBe(INITIAL_ADJUSTMENTS);
  });

  it('fills in fields missing from an older sidecar file', () => {
    const legacy = { exposure: 1.5 } as unknown as Adjustments;
    const result = normalizeLoadedAdjustments(legacy);

    expect(result.exposure).toBe(1.5);
    expect(result.sharpnessThreshold).toBe(INITIAL_ADJUSTMENTS.sharpnessThreshold);
    expect(result.lensCorrectionMode).toBe('manual');
    expect(result.masks).toEqual([]);
    expect(result.aiPatches).toEqual([]);
    expect(result.hsl).toEqual(INITIAL_ADJUSTMENTS.hsl);
  });

  it('keeps saved values that are falsy but valid', () => {
    const result = normalizeLoadedAdjustments(withAdjustments({ sharpnessThreshold: 0, glowAmount: 0 }));

    expect(result.sharpnessThreshold).toBe(0);
    expect(result.glowAmount).toBe(0);
  });

  it('merges partial nested objects with their defaults', () => {
    const partialGrading = { shadows: { hue: 200, saturation: 30, luminance: 0 } };
    const result = normalizeLoadedAdjustments(
      withAdjustments({ colorGrading: partialGrading as unknown as Adjustments['colorGrading'] }),
    );

    expect(result.colorGrading.shadows).toEqual(partialGrading.shadows);
    expect(result.colorGrading.highlights).toEqual(INITIAL_ADJUSTMENTS.colorGrading.highlights);
  });

  it('does not share curve objects with the loaded data', () => {
    const loaded = withAdjustments({});
    const result = normalizeLoadedAdjustments(loaded);

    result.curves.luma.push({ x: 128, y: 200 });
    expect(loaded.curves.luma).not.toContainEqual({ x: 128, y: 200 });
  });

  it('gives masks an id and default sub-mask settings', () => {
    const loaded = withAdjustments({
      masks: [
        {
          name: 'Sky',
          subMasks: [{ type: Mask.Brush, parameters: {} }],
        },
      ] as unknown as Adjustments['masks'],
    });
    const [mask] = normalizeLoadedAdjustments(loaded).masks;

    expect(mask.id).toEqual(expect.any(String));
    expect(mask.adjustments.sharpnessThreshold).toBe(INITIAL_MASK_ADJUSTMENTS.sharpnessThreshold);
    expect(mask.subMasks[0]).toMatchObject({
      type: Mask.Brush,
      visible: true,
      mode: SubMaskMode.Additive,
      invert: false,
      opacity: 100,
    });
  });

  it('drops cached patch data for live retouch patches only', () => {
    const loaded = withAdjustments({
      aiPatches: [
        { id: 'heal', patchData: 'cached', subMasks: [{ type: Mask.Heal }] },
        { id: 'inpaint', patchData: 'cached', subMasks: [{ type: Mask.Brush }] },
      ] as unknown as Adjustments['aiPatches'],
    });
    const [heal, inpaint] = normalizeLoadedAdjustments(loaded).aiPatches;

    expect(heal.patchData).toBeNull();
    expect(inpaint.patchData).toBe('cached');
  });

  it('clamps guide lines to the image and keeps at most two per direction', () => {
    const line = (type: string, x: number) => ({ type, p1: { x, y: -1 }, p2: { x: 2, y: 0.5 } });
    const loaded = withAdjustments({
      guidedPerspective: {
        enabled: true,
        autoCrop: false,
        lines: [line('vertical', 0.1), line('vertical', 0.2), line('vertical', 0.3), line('horizontal', 0.4)],
      } as unknown as Adjustments['guidedPerspective'],
    });
    const { lines } = normalizeLoadedAdjustments(loaded).guidedPerspective;

    expect(lines.map((l: { type: string }) => l.type)).toEqual(['vertical', 'vertical', 'horizontal']);
    expect(lines[0].p1).toEqual({ x: 0.1, y: 0 });
    expect(lines[0].p2).toEqual({ x: 1, y: 0.5 });
    expect(lines[0].id).toEqual(expect.any(String));
  });
});

describe('crop geometry', () => {
  it('detects identical geometry', () => {
    const a = pickCropGeometry(withAdjustments({ rotation: 5 }));
    const b = pickCropGeometry(withAdjustments({ rotation: 5 }));

    expect(isSameCropGeometry(a, b)).toBe(true);
  });

  it('detects a change in any geometry field', () => {
    const base = pickCropGeometry(withAdjustments({}));

    expect(isSameCropGeometry(base, pickCropGeometry(withAdjustments({ flipHorizontal: true })))).toBe(false);
    expect(isSameCropGeometry(base, pickCropGeometry(withAdjustments({ orientationSteps: 1 })))).toBe(false);
  });

  it('copies the crop instead of sharing it', () => {
    const adjustments = withAdjustments({ crop: { unit: '%', x: 0, y: 0, width: 50, height: 50 } });
    const geometry = pickCropGeometry(adjustments);

    adjustments.crop!.width = 10;
    expect(geometry.crop!.width).toBe(50);
  });
});

describe('getRelightLightColor', () => {
  it('returns white for a neutral light', () => {
    expect(getRelightLightColor(createRelightLight(0.5, 0.5))).toBe('rgb(255, 255, 255)');
  });

  it('warms the light for positive temperature', () => {
    const light = { ...createRelightLight(0.5, 0.5), temperature: 100 };
    const [r, , b] = getRelightLightColor(light).match(/-?\d+/g)!.map(Number);

    expect(r).toBe(255);
    expect(b).toBeLessThan(r);
  });

  it('keeps channels in range even for out-of-range light settings', () => {
    const light = { ...createRelightLight(0, 0), temperature: 300, tint: 0 };

    for (const channel of getRelightLightColor(light).match(/-?\d+/g)!.map(Number)) {
      expect(channel).toBeGreaterThanOrEqual(0);
      expect(channel).toBeLessThanOrEqual(255);
    }
  });

  it('falls back to white when the light has no color', () => {
    const light = { ...createRelightLight(0, 0), color: '' };

    expect(getRelightLightColor(light)).toBe('rgb(255, 255, 255)');
  });
});

describe('isLensCorrectionActive', () => {
  it('is active in auto mode with a correction enabled', () => {
    expect(isLensCorrectionActive(withAdjustments({ lensCorrectionMode: 'auto', lensDistortionEnabled: true }))).toBe(
      true,
    );
  });

  it('needs a lens in manual mode', () => {
    const manual = { lensCorrectionMode: 'manual', lensVignetteEnabled: true } as Partial<Adjustments>;

    expect(isLensCorrectionActive(withAdjustments({ ...manual, lensMaker: null, lensModel: null }))).toBe(false);
    expect(isLensCorrectionActive(withAdjustments({ ...manual, lensMaker: 'Sony', lensModel: 'FE 50mm' }))).toBe(true);
  });

  it('is inactive when every correction is off', () => {
    const adjustments = withAdjustments({
      lensCorrectionMode: 'auto',
      lensDistortionEnabled: false,
      lensTcaEnabled: false,
      lensVignetteEnabled: false,
    });

    expect(isLensCorrectionActive(adjustments)).toBe(false);
  });
});

describe('getAiDenoiseEnablePatch', () => {
  it('uses BM3D for the free provider and AI otherwise', () => {
    expect(getAiDenoiseEnablePatch('ai-free').aiDenoiseMethod).toBe(DenoiseMethod.Bm3d);
    expect(getAiDenoiseEnablePatch('cloud').aiDenoiseMethod).toBe(DenoiseMethod.Ai);
    expect(getAiDenoiseEnablePatch().aiDenoiseEnabled).toBe(true);
  });
});

describe('isStampPatch', () => {
  it('is true only for clone and heal patches', () => {
    expect(isStampPatch({ subMasks: [{ type: Mask.Clone }] })).toBe(true);
    expect(isStampPatch({ subMasks: [{ type: Mask.Heal }] })).toBe(true);
    expect(isStampPatch({ subMasks: [{ type: Mask.Liquify }] })).toBe(false);
    expect(isStampPatch({ subMasks: [] })).toBe(false);
  });
});

describe('copy and paste groups', () => {
  it('lists every copyable key only once', () => {
    expect(new Set(COPYABLE_ADJUSTMENT_KEYS).size).toBe(COPYABLE_ADJUSTMENT_KEYS.length);
  });

  it('only lists keys that exist in the adjustments', () => {
    for (const key of COPYABLE_ADJUSTMENT_KEYS) {
      expect(INITIAL_ADJUSTMENTS, key).toHaveProperty(key);
    }
  });

  it('adds the rest of a group when one of its keys is chosen', () => {
    const group = Object.values(ADJUSTMENT_GROUPS)
      .flat()
      .find((g) => g.keys.length > 1)!;
    const result = withNewGroupKeys([group.keys[0]]);

    expect(result[0]).toBe(group.keys[0]);
    expect(result).toEqual(expect.arrayContaining(group.keys));
    expect(new Set(result).size).toBe(result.length);
  });

  it('leaves the selection alone when nothing is chosen', () => {
    expect(withNewGroupKeys([])).toEqual([]);
  });
});
