import { v4 as uuidv4 } from 'uuid';
import { Mask, SubMask, SubMaskMode } from '../types/masks';
import { ImageDimensions } from '../hooks/useImageRenderSize';
import { AiPatch, Coord, MaskContainer } from './adjustments';
import { formatMaskTypeName } from './maskNames';

const AI_MASK_TYPES = new Set<string>([
  Mask.AiDepth,
  Mask.AiForeground,
  Mask.AiSky,
  Mask.AiSubject,
  Mask.AiText,
  Mask.AiFace,
  Mask.AiSkin,
]);

const isAiSubMask = (subMask: SubMask) => AI_MASK_TYPES.has(subMask.type);

const hasAiResult = (subMask: SubMask) => !!subMask.parameters?.maskDataBase64;

export const hasAiSubMasks = (masks: Array<MaskContainer> | undefined, missingResultOnly: boolean = false) =>
  !!masks?.some((container) =>
    container.subMasks.some((subMask) => isAiSubMask(subMask) && (!missingResultOnly || !hasAiResult(subMask))),
  );

export const stripAiMaskResults = (masks: Array<MaskContainer>): Array<MaskContainer> =>
  masks.map((container) => ({
    ...container,
    subMasks: container.subMasks.map((subMask) => {
      if (!isAiSubMask(subMask)) return subMask;
      const parameters = { ...subMask.parameters, maskDataBase64: null };
      delete parameters.aiSource;
      return { ...subMask, parameters };
    }),
  }));

export const mergeAiMaskResults = (masks: Array<MaskContainer>, source: Array<MaskContainer>): Array<MaskContainer> => {
  const results = new Map(
    source
      .flatMap((container) => container.subMasks)
      .filter((subMask) => isAiSubMask(subMask) && hasAiResult(subMask))
      .map((subMask) => [subMask.id, subMask.parameters]),
  );
  if (results.size === 0) return masks;
  return masks.map((container) => ({
    ...container,
    subMasks: container.subMasks.map((subMask) =>
      results.has(subMask.id) && !hasAiResult(subMask)
        ? { ...subMask, parameters: { ...subMask.parameters, ...results.get(subMask.id) } }
        : subMask,
    ),
  }));
};

export const createSubMask = (
  type: Mask,
  imageDimensions: ImageDimensions,
  mode: SubMaskMode = SubMaskMode.Additive,
): SubMask => {
  const { width, height } = imageDimensions || { width: 1000, height: 1000 };
  const common = {
    id: uuidv4(),
    visible: true,
    invert: false,
    opacity: 100,
    mode,
    name: formatMaskTypeName(type),
    type,
  };

  switch (type) {
    case Mask.Radial:
      return {
        ...common,
        parameters: {
          centerX: width / 2,
          centerY: height / 2,
          radiusX: width / 4,
          radiusY: width / 4,
          rotation: 0,
          feather: 0.5,
        },
      };
    case Mask.Linear:
      return {
        ...common,
        parameters: { startX: width * 0.25, startY: height / 2, endX: width * 0.75, endY: height / 2, range: 50 },
      };
    case Mask.Rectangle:
      return {
        ...common,
        parameters: {
          centerX: width / 2,
          centerY: height / 2,
          width: width / 2,
          height: height / 2,
          rotation: 0,
          roundness: 0,
          feather: 0.1,
        },
      };
    case Mask.Pen:
      return { ...common, parameters: { points: [], closed: false, feather: 0.02 } };
    case Mask.Brush:
      return { ...common, parameters: { lines: [] } };
    case Mask.Flow:
      return { ...common, parameters: { lines: [], flow: 10 } };
    case Mask.MatchBrush:
      return {
        ...common,
        parameters: {
          lines: [],
          tolerance: 30,
          rotation: 0,
          flipHorizontal: false,
          flipVertical: false,
          orientationSteps: 0,
        },
      };
    case Mask.AiSubject:
      return { ...common, parameters: { maskDataBase64: null, grow: 0, feather: 0 } };
    case Mask.AiForeground:
    case Mask.AiSkin:
      return { ...common, parameters: { maskDataBase64: null, grow: 0, feather: 0 } };
    case Mask.AiText:
      return { ...common, name: '', parameters: { maskDataBase64: null, prompt: '', grow: 0, feather: 0 } };
    case Mask.AiFace:
      return { ...common, parameters: { maskDataBase64: null, parts: ['faceSkin'], grow: 0, feather: 0 } };
    case Mask.QuickEraser:
      return { ...common, parameters: { maskDataBase64: null, grow: 150, feather: 75 } };
    default:
      return { ...common, parameters: {} };
  }
};

const OFF_CANVAS = -10000;

export const initialDrawParameters = (type: Mask): Record<string, unknown> | null => {
  switch (type) {
    case Mask.Rectangle:
      return { isInitialDraw: true, width: 0, height: 0 };
    case Mask.Pen:
      return { isInitialDraw: true };
    case Mask.Linear:
    case Mask.Radial:
      return {
        isInitialDraw: true,
        startX: OFF_CANVAS,
        startY: OFF_CANVAS,
        endX: OFF_CANVAS,
        endY: OFF_CANVAS,
        centerX: OFF_CANVAS,
        centerY: OFF_CANVAS,
        radiusX: 0,
        radiusY: 0,
      };
    default:
      return null;
  }
};

export const getStrokeCenter = (lines: Array<{ points: Array<Coord> }> | undefined): Coord | null => {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const line of lines || []) {
    for (const pt of line.points) {
      if (pt.x < minX) minX = pt.x;
      if (pt.x > maxX) maxX = pt.x;
      if (pt.y < minY) minY = pt.y;
      if (pt.y > maxY) maxY = pt.y;
    }
  }
  return minX === Infinity ? null : { x: (minX + maxX) / 2, y: (minY + maxY) / 2 };
};

export const countPatchesOfType = (patches: Array<AiPatch> | undefined, type: Mask) =>
  (patches || []).filter((p) => p.subMasks.some((sm: SubMask) => sm.type === type)).length;
