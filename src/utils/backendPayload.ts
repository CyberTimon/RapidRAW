import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../store/useEditorStore';
import { Invokes } from '../types/invokes';
import { Adjustments } from './adjustments';

const CACHED_PREFIX = '__cached__:';
const EFFECT_MAP_KEYS = ['lensBlurDepthMap', 'fogDepthMap', 'motionBlurDepthMap', 'relightNormalMap'] as const;
const MAX_TRACKED_EFFECT_MAPS = 16;

const effectMapIds = new Map<string, number>();
let nextEffectMapId = 1;

const getEffectMapId = (value: string): number => {
  let id = effectMapIds.get(value);
  if (id === undefined) {
    id = nextEffectMapId++;
    effectMapIds.set(value, id);
    if (effectMapIds.size > MAX_TRACKED_EFFECT_MAPS) {
      const oldest = effectMapIds.keys().next().value;
      if (oldest !== undefined) effectMapIds.delete(oldest);
    }
  }
  return id;
};

let sentEpoch = 0;
let cacheResets = 0;

export const forgetSentPatches = () => {
  sentEpoch += 1;
  useEditorStore.getState().patchesSentToBackend.clear();
};

const resettingPatchCache = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
  forgetSentPatches();
  cacheResets += 1;
  try {
    return await invoke<T>(command, args);
  } finally {
    cacheResets -= 1;
    forgetSentPatches();
  }
};

export const loadImage = <T>(path: string) => resettingPatchCache<T>(Invokes.LoadImage, { path });

export const clearSessionCaches = () => resettingPatchCache<void>('clear_session_caches');

export interface AdjustmentsPayload {
  payload: any;
  markSent(): void;
}

const copySubMasks = (subMasks: unknown) => {
  if (!Array.isArray(subMasks)) return subMasks;
  return subMasks.map(({ parameters, ...subMask }) => ({
    ...structuredClone(subMask),
    parameters: parameters && typeof parameters === 'object' ? { ...parameters } : parameters,
  }));
};

export const prepareAdjustmentsPayload = (adjustments: Adjustments): AdjustmentsPayload => {
  const epoch = sentEpoch;
  const { lensBlurDepthMap, fogDepthMap, motionBlurDepthMap, relightNormalMap, aiPatches, masks, ...rest } =
    adjustments;
  const payload: any = structuredClone(rest);
  payload.aiPatches = Array.isArray(aiPatches)
    ? aiPatches.map(({ patchData, subMasks, ...patch }: any) => ({
        ...structuredClone(patch),
        patchData,
        subMasks: copySubMasks(subMasks),
      }))
    : aiPatches;
  payload.masks = Array.isArray(masks)
    ? masks.map(({ subMasks, ...container }) => ({
        ...structuredClone(container),
        subMasks: copySubMasks(subMasks),
      }))
    : masks;

  const { patchesSentToBackend } = useEditorStore.getState();
  const newlySent = new Map<string, unknown>();

  const effectMaps: Record<string, unknown> = { lensBlurDepthMap, fogDepthMap, motionBlurDepthMap, relightNormalMap };
  const sentEffectMapIds: Record<string, number> = {};
  for (const key of EFFECT_MAP_KEYS) {
    const value = effectMaps[key];
    if (typeof value === 'string' && value.length > 0) {
      const id = getEffectMapId(value);
      const marker = `effectMap:${id}`;
      if (patchesSentToBackend.has(marker)) {
        payload[key] = `${CACHED_PREFIX}${id}`;
      } else {
        payload[key] = value;
        sentEffectMapIds[key] = id;
        newlySent.set(marker, value);
      }
    } else if (value !== undefined) {
      payload[key] = value;
    }
  }
  if (Object.keys(sentEffectMapIds).length > 0) {
    payload.effectMapIds = sentEffectMapIds;
  }

  const processSubMasks = (subMasks: any[]) => {
    if (!Array.isArray(subMasks)) return;
    subMasks.forEach((sm: any) => {
      if (sm.id && sm.parameters) {
        const keys = ['mask_data_base64', 'maskDataBase64'];
        let maskData = null;

        for (const key of keys) {
          if (sm.parameters[key] !== undefined && sm.parameters[key] !== null) {
            maskData = sm.parameters[key];
            if (patchesSentToBackend.has(sm.id)) {
              sm.parameters[key] = null;
            }
          }
        }
        if (maskData && !patchesSentToBackend.has(sm.id)) {
          newlySent.set(sm.id, maskData);
        }
      }
    });
  };

  if (payload.aiPatches && Array.isArray(payload.aiPatches)) {
    payload.aiPatches.forEach((p: any) => {
      if (p.id && p.patchData) {
        if (patchesSentToBackend.get(p.id) === p.patchData) {
          p.patchData = `${CACHED_PREFIX}${p.id}`;
        } else {
          patchesSentToBackend.delete(p.id);
          newlySent.set(p.id, p.patchData);
        }
      }
      if (p.subMasks) processSubMasks(p.subMasks);
    });
  }

  if (payload.masks && Array.isArray(payload.masks)) {
    payload.masks.forEach((container: any) => {
      if (container.subMasks) processSubMasks(container.subMasks);
    });
  }

  return {
    payload,
    markSent: () => {
      if (epoch !== sentEpoch || cacheResets > 0) return;
      const sent = useEditorStore.getState().patchesSentToBackend;
      newlySent.forEach((data, id) => sent.set(id, data));
    },
  };
};

export const samplePreviewArea = async (
  adjustments: Adjustments,
  x: number,
  y: number,
  radius: number,
  hsl: boolean,
) => {
  const { payload, markSent } = prepareAdjustmentsPayload(adjustments);
  const probe = await invoke<ArrayBuffer>(Invokes.SamplePreviewArea, { jsAdjustments: payload, x, y, radius, hsl });
  markSent();
  return new Uint8Array(probe);
};

export const sampleMaskReference = (adjustments: Adjustments, x: number, y: number) =>
  invoke<[number, number, number] | null>(Invokes.SampleMaskReference, {
    jsAdjustments: { ...adjustments, masks: [] },
    x,
    y,
  }).catch(() => null);
