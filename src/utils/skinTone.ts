import type { TFunction } from 'i18next';
import { SubMask } from '../types/masks';

/** The skin's average colour where the Skin Tone tool works, as HSV (degrees, 0..1, 0..1). */
export interface SkinToneReference {
  hue: number;
  saturation: number;
  value: number;
}

/**
 * The Skin Tone tool of the Color panel. It works through its own skin mask (`subMasks`, one
 * `ai-skin` sub-mask) and is applied after white balance and calibration, before the colour
 * mixer and the look, like a skin secondary in a grading node tree.
 */
export interface SkinTone {
  subMasks: Array<SubMask>;
  reference: SkinToneReference | null;
  hue: number;
  saturation: number;
  luminance: number;
  hueUniformity: number;
  saturationUniformity: number;
  luminanceUniformity: number;
  redness: number;
}

export const SKIN_TONE_SLIDER_KEYS = [
  'hue',
  'saturation',
  'luminance',
  'hueUniformity',
  'saturationUniformity',
  'luminanceUniformity',
  'redness',
] as const;

export type SkinToneSliderKey = (typeof SKIN_TONE_SLIDER_KEYS)[number];

export const INITIAL_SKIN_TONE: SkinTone = {
  subMasks: [],
  reference: null,
  hue: 0,
  saturation: 0,
  luminance: 0,
  hueUniformity: 0,
  saturationUniformity: 0,
  luminanceUniformity: 0,
  redness: 0,
};

/** The vectorscope's skin tone line, in degrees from the Cb axis. */
export const SKIN_LINE_DEGREES = 123;

/** Degrees of hue the hue slider reaches at either end (the shader's range). */
const HUE_SLIDER_DEGREES = 30;

/**
 * Degrees of HSV hue per degree on the vectorscope around skin: red to yellow is 60° of hue
 * and about 72° of the scope.
 */
const HUE_PER_SCOPE_DEGREE = 60 / 72;

/** Within this many degrees the skin counts as on the line. */
const ON_LINE_DEGREES = 1;

export const normalizeSkinTone = (skinTone: Partial<SkinTone> | null | undefined): SkinTone => ({
  ...INITIAL_SKIN_TONE,
  ...(skinTone || {}),
  subMasks: Array.isArray(skinTone?.subMasks) ? skinTone.subMasks : [],
  reference: skinTone?.reference ?? null,
});

export const skinToneMask = (skinTone: SkinTone | null | undefined): SubMask | null => skinTone?.subMasks?.[0] ?? null;

export const hasSkinToneMask = (skinTone: SkinTone | null | undefined) =>
  !!skinToneMask(skinTone)?.parameters?.maskDataBase64;

export const hasSkinToneChanges = (skinTone: SkinTone | null | undefined) =>
  !!skinTone && SKIN_TONE_SLIDER_KEYS.some((key) => (skinTone[key] || 0) !== 0);

/**
 * The skin mask and the reference belong to the photo they were made on: another photo keeps
 * the sliders and finds its own skin again.
 */
export const withoutSkinToneMask = (skinTone: SkinTone): SkinTone => ({
  ...skinTone,
  reference: null,
  subMasks: skinTone.subMasks.map((subMask) => {
    const parameters = { ...subMask.parameters, maskDataBase64: null };
    delete parameters.aiSource;
    return { ...subMask, parameters };
  }),
});

/** The hue slider value that moves the measured skin onto the skin tone line. */
export const hueSliderOnSkinLine = (currentHue: number, deviation: number) => {
  const next = currentHue - (deviation * HUE_PER_SCOPE_DEGREE * 100) / HUE_SLIDER_DEGREES;
  return Math.round(Math.max(-100, Math.min(100, next)));
};

export const formatSkinDeviation = (deviation: number, t: TFunction): string => {
  if (Math.abs(deviation) < ON_LINE_DEGREES) return t('ui.waveform.skin.onLine');
  const degrees = `${deviation > 0 ? '+' : '−'}${Math.abs(deviation).toFixed(1)}°`;
  return deviation > 0 ? t('ui.waveform.skin.towardYellow', { degrees }) : t('ui.waveform.skin.towardRed', { degrees });
};
