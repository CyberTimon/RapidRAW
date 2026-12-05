import { useState, useEffect, useLayoutEffect, useRef, useCallback, memo, useMemo, type CSSProperties } from 'react';
import { createPortal } from 'react-dom';
import ReactCrop from 'react-image-crop';
import 'react-image-crop/dist/ReactCrop.css';
import { Stage, Layer, Ellipse, Line, Transformer, Group, Circle, Rect, Arrow } from 'react-konva';
import type Konva from 'konva';
import { PercentCrop, Crop } from 'react-image-crop';
import { Stamp, Bandage, Spline, BrushCleaning, Loader2 } from 'lucide-react';
import { v4 as uuidv4 } from 'uuid';
import { AnimatePresence, motion } from 'framer-motion';
import { invoke } from '@tauri-apps/api/core';
import {
  Adjustments,
  AiPatch,
  Coord,
  MaskContainer,
  GuideLine,
  GuideOrientation,
  RelightLight,
  createRelightLight,
} from '../../../utils/adjustments';
import { Mask, SubMask, SubMaskMode, ToolType } from '../../../types/masks';
import { AppSettings } from '../../../types/settings';
import { BrushSettings, SelectedImage, TransformState, type OverlayMode } from '../../../types/editor';
import { Invokes } from '../../../types/invokes';
import { Panel } from '../../../types/ui';
import { RenderSize } from '../../../hooks/useImageRenderSize';
import { useDelayedLoading } from '../../../hooks/useDelayedLoading';
import { useTranslation } from 'react-i18next';
import {
  isVideoPlaying as isPlaybackRunning,
  isVideoRetouch,
  pausePlayback,
  sampleKeyColor,
  sampleMaskReference,
  shownStampContainer,
  stampWarpsNow,
  useFollowEpoch,
  useMaskFrameTime,
  useVideoPlaying,
  useVideoRetouch,
} from '../../../store/videoIntegration';
import {
  StampContainer,
  TrackedContainer,
  mapParameters,
  maskWarp,
  shownStamp,
  stampWarps,
  storedStamp,
  unmapUpdate,
  withKeyColor,
} from '../../../utils/video/maskTracking';
import { useEditorStore, WgpuPhase } from '../../../store/useEditorStore';
import { SAMPLE_SCREEN_SIZE, sampleRadius, useHslMixerPicker } from '../../../hooks/useHslMixerPicker';
import { isPanelVisible, usableActivePanel, useUIStore } from '../../../store/useUIStore';
import CompositionOverlays from './overlays/CompositionOverlays';
import VideoCanvasOverlay from '../../video/VideoCanvasOverlay';
import MaskTrackArea from '../../video/MaskTrackArea';
import CropRotateArea from './overlays/CropRotateArea';
import { RelightBasis } from './overlays/RelightLightShape';
import RelightLights from './overlays/RelightLights';
import CenterMarkerShape, { CENTER_MARKERS } from './overlays/CenterMarkerShape';
import CloneSourceOverlay from './overlays/CloneSourceOverlay';
import { ROTATE_RING_PX, rotateCursor } from '../../../utils/rotateCursor';
import {
  PenMaskShape,
  PlaneEllipseShape,
  PlaneRectangleShape,
  RectangleMaskShape,
  ShapeEvent,
  ShapeParameters,
} from './overlays/ShapeMaskOverlay';
import { PenPoint, newPenPoint } from '../../../utils/maskShapes';
import { countPatchesOfType, createSubMask, getStrokeCenter } from '../../../utils/maskUtils';
import {
  calculateStraightenAngle,
  getCropViewLayout,
  getOrientedDimensions,
  resolveAspectRatio,
} from '../../../utils/cropUtils';
import { toast } from 'react-toastify';
import {
  getWhiteBalanceMode,
  toRelativeWhiteBalance,
  WhiteBalanceMode,
  withKelvinWhiteBalance,
  withRelativeWhiteBalance,
} from '../../../utils/whiteBalance';

const WGPU_HANDOFF_FADE_MS = 180;

interface CursorPreview {
  visible: boolean;
  x: number;
  y: number;
}

interface DrawnLine {
  brushSize: number;
  feather?: number;
  flow?: number;
  points: Array<Coord>;
  tool: ToolType;
}

interface ImageCanvasProps {
  appSettings: AppSettings | null;
  activeAiPatchContainerId: string | null;
  activeAiSubMaskId: string | null;
  activeMaskContainerId: string | null;
  activeMaskId: string | null;
  adjustments: Adjustments;
  brushSettings: BrushSettings | null;
  crop: Crop | null;
  finalPreviewUrl: string | null;
  handleCropComplete(c: Crop, cp: PercentCrop): void;
  imageRenderSize: RenderSize;
  isAiEditing: boolean;
  isCropping: boolean;
  isMaskControlHovered: boolean;
  isMasking: boolean;
  isSliderDragging: boolean;
  isStraightenActive: boolean;
  isRotationActive?: boolean;
  maskOverlay: MaskOverlayImage | null;
  onGenerateAiMask(id: string | null, start: Coord, end: Coord): void;
  onLiveMaskPreview?: (previewMaskDef: any) => void;
  onDirectPatch?(subMaskId: string, source?: Coord | null): Promise<void> | void;
  onQuickErase(subMaskId: string | null, startPoint: Coord, endpoint: Coord): void;
  onSelectAiSubMask(id: string | null): void;
  onSelectMask(id: string | null): void;
  onSelectAiPatchContainer?: (id: string | null) => void;
  onSelectMaskContainer?: (id: string | null) => void;
  onStraighten(val: number): void;
  selectedImage: SelectedImage;
  setCrop(crop: Crop, perfentCrop: PercentCrop): void;
  setIsMaskHovered(isHovered: boolean): void;
  setIsMaskTouchInteracting(isInteracting: boolean): void;
  showOriginal: boolean;
  uncroppedAdjustedPreviewUrl: string | null;
  updateSubMask(id: string | null, subMask: Partial<SubMask>): void;
  isWbPickerActive?: boolean;
  onWbPicked?: () => void;
  setAdjustments(fn: (prev: Adjustments) => Adjustments): void;
  overlayMode?: OverlayMode;
  overlayRotation?: number;
  cursorStyle: string;
  isMaxZoom?: boolean;
  liveRotation?: number | null;
  transformScale: number;
  wgpuPhase: WgpuPhase;
  overlayRoot: HTMLElement | null;
  subscribeViewTransform(listener: (state: TransformState) => void): () => void;
}

interface MaskOverlayProps {
  adjustments: Adjustments;
  imageHeight: number;
  imageWidth: number;
  onMaskInteractionEnd(): void;
  onMaskInteractionStart(event?: any): void;
  isToolActive: boolean;
  isSelected: boolean;
  showBrushStrokes?: boolean;
  onMaskMouseEnter(): void;
  onMaskMouseLeave(): void;
  onPreviewUpdate?(id: string, subMask: Partial<SubMask>): void;
  onSelect(): void;
  onUpdate(id: string, subMask: Partial<SubMask>): void;
  scale: number;
  subMask: SubMask;
  getPointer(stage: Konva.Stage): Coord | null;
  zoomScale: number;
}

const IDENTITY_3X3 = [1, 0, 0, 0, 1, 0, 0, 0, 1];

const WB_DRAG_THRESHOLD = 4;
// Fraction of the image a relight light may be dragged past its edges.
const RELIGHT_OFF_IMAGE_MARGIN = 0.5;
const WB_SWATCH_OFFSET = 18;

interface WbSample {
  r: number;
  g: number;
  b: number;
  temperature: number;
  tint: number;
  count: number;
}

interface WbDrag {
  start: Coord;
  end: Coord;
  isBox: boolean;
}

const linearToSrgb8 = (value: number) => {
  const c = Math.max(0, Math.min(1, value));
  const encoded = c <= 0.0031308 ? c * 12.92 : 1.055 * Math.pow(c, 1 / 2.4) - 0.055;
  return Math.round(encoded * 255);
};

interface SampleOutlineProps {
  x: number;
  y: number;
  width: number;
  height: number;
  zoomScale: number;
  dashed?: boolean;
}

const SampleOutline = ({ x, y, width, height, zoomScale, dashed = false }: SampleOutlineProps) => (
  <>
    <Rect
      x={x}
      y={y}
      width={width}
      height={height}
      stroke="rgba(0, 0, 0, 0.6)"
      strokeWidth={3 / zoomScale}
      listening={false}
    />
    <Rect
      x={x}
      y={y}
      width={width}
      height={height}
      stroke="#ffffff"
      strokeWidth={1.5 / zoomScale}
      dash={dashed ? [4 / zoomScale, 4 / zoomScale] : undefined}
      listening={false}
    />
  </>
);

function multiply3x3(a: number[], b: number[]): number[] {
  if (!a || !b) return IDENTITY_3X3;
  const out = [0, 0, 0, 0, 0, 0, 0, 0, 0];
  for (let i = 0; i < 3; i++) {
    for (let j = 0; j < 3; j++) {
      out[i * 3 + j] = a[i * 3 + 0] * b[0 * 3 + j] + a[i * 3 + 1] * b[1 * 3 + j] + a[i * 3 + 2] * b[2 * 3 + j];
    }
  }
  return out;
}

function invert3x3(h: number[]): number[] {
  if (!h) return IDENTITY_3X3;
  const a = h[0],
    b = h[1],
    c = h[2],
    d = h[3],
    e = h[4],
    f = h[5],
    g = h[6],
    hh = h[7],
    i = h[8];
  const A = e * i - f * hh,
    B = f * g - d * i,
    C = d * hh - e * g;
  const D = c * hh - b * i,
    E = a * i - c * g,
    F = b * g - a * hh;
  const G = b * f - c * e,
    H = c * d - a * f,
    I = a * e - b * d;
  const det = a * A + b * B + c * C;
  if (Math.abs(det) < 1e-15) return IDENTITY_3X3;
  const inv = 1.0 / det;
  return [A * inv, D * inv, G * inv, B * inv, E * inv, H * inv, C * inv, F * inv, I * inv];
}

function project3x3(h: number[], x: number, y: number): { x: number; y: number } {
  if (!h) return { x, y };
  const W = h[6] * x + h[7] * y + h[8];
  if (Math.abs(W) < 1e-12) return { x, y };
  return {
    x: (h[0] * x + h[1] * y + h[2]) / W,
    y: (h[3] * x + h[4] * y + h[5]) / W,
  };
}

function orientPoint(x: number, y: number, w: number, h: number, steps: number) {
  const s = ((steps % 4) + 4) % 4;
  if (s === 0) return { x, y };
  if (s === 1) return { x: h - y, y: x };
  if (s === 2) return { x: w - x, y: h - y };
  return { x: y, y: w - x };
}

function unorientPoint(x: number, y: number, w: number, h: number, steps: number) {
  const s = ((steps % 4) + 4) % 4;
  const inv = (4 - s) % 4;
  return orientPoint(x, y, w, h, inv);
}

const getStoredAiSubMask = (id: string): SubMask | undefined =>
  useEditorStore
    .getState()
    .adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks)
    .find((sm: SubMask) => sm.id === id);

const stampOwner = (id: string | null) =>
  id && isVideoRetouch()
    ? (useEditorStore.getState().adjustments.aiPatches as Array<StampContainer> | undefined)?.find((patch) =>
        patch.subMasks.some((subMask) => subMask.id === id),
      )
    : undefined;

const getShownAiSubMask = (id: string): SubMask | undefined => {
  const subMask = getStoredAiSubMask(id);
  const owner = stampOwner(id);
  return subMask && owner
    ? { ...subMask, parameters: shownStamp(subMask.type, subMask.parameters ?? {}, stampWarpsNow(owner)) }
    : subMask;
};

const storedAiParameters = (id: string | null, parameters: SubMask['parameters']) => {
  const owner = stampOwner(id);
  const subMask = owner?.subMasks.find((candidate) => candidate.id === id);
  return owner && subMask && parameters
    ? storedStamp(subMask.type, parameters, stampWarpsNow(owner), subMask.parameters)
    : parameters;
};

const interpolateLine = (start: Coord, end: Coord): Array<Coord> => {
  const dx = end.x - start.x;
  const dy = end.y - start.y;
  const steps = Math.max(Math.ceil(Math.sqrt(dx * dx + dy * dy)), 2);
  return Array.from({ length: steps + 1 }, (_, i) => ({
    x: start.x + (dx * i) / steps,
    y: start.y + (dy * i) / steps,
  }));
};

const PatchMarkerIcon = ({ type, isLoading }: { type: Mask; isLoading: boolean }) => {
  if (useDelayedLoading(isLoading)) return <Loader2 size={16} className="animate-spin" />;
  if (type === Mask.Clone) return <Stamp size={16} />;
  if (type === Mask.Heal) return <Bandage size={16} />;
  if (type === Mask.Liquify) return <Spline size={16} />;
  return <BrushCleaning size={16} />;
};

export type ImageRegion = [number, number, number, number];

interface RectBounds {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface MaskOverlayImage {
  url: string;
  region: ImageRegion;
}

const EDGE_FADE_PX = 128;

const appliedStyles = new WeakMap<HTMLElement, Record<string, string>>();

const setStyles = (element: HTMLElement | null, styles: Record<string, string>) => {
  if (!element) return;
  const previous = appliedStyles.get(element);
  for (const key in styles) {
    if (previous?.[key] !== styles[key]) element.style.setProperty(key, styles[key]);
  }
  appliedStyles.set(element, styles);
};

const placeGroup = (group: Konva.Group | null, x: number, y: number, scale: number) => {
  if (!group || (group.x() === x && group.y() === y && group.scaleX() === scale && group.scaleY() === scale)) return;
  group.setAttrs({ x, y, scaleX: scale, scaleY: scale });
  group.getLayer()?.batchDraw();
};

const toScreenRect = (rect: RectBounds, { positionX, positionY, scale }: TransformState): RectBounds => ({
  left: positionX + rect.left * scale,
  top: positionY + rect.top * scale,
  width: rect.width * scale,
  height: rect.height * scale,
});

const getClipPath = (rect: RectBounds, viewportWidth: number, viewportHeight: number) => {
  const top = Math.max(0, rect.top);
  const left = Math.max(0, rect.left);
  const right = Math.max(0, viewportWidth - rect.left - rect.width);
  const bottom = Math.max(0, viewportHeight - rect.top - rect.height);
  return `inset(${top}px ${right}px ${bottom}px ${left}px)`;
};

const getEdgeFadeStyles = (rect: RectBounds, viewportWidth: number, viewportHeight: number) => {
  const fade = (start: number, end: number, size: number, direction: string) => {
    const from = Math.max(start, -EDGE_FADE_PX);
    const to = Math.min(end, size + EDGE_FADE_PX);
    return `linear-gradient(to ${direction}, transparent ${from}px, black ${from + EDGE_FADE_PX}px, black ${to - EDGE_FADE_PX}px, transparent ${to}px)`;
  };
  const mask = `${fade(rect.left, rect.left + rect.width, viewportWidth, 'right')}, ${fade(rect.top, rect.top + rect.height, viewportHeight, 'bottom')}`;
  return {
    'clip-path': getClipPath(rect, viewportWidth, viewportHeight),
    '-webkit-mask-image': mask,
    'mask-image': mask,
  };
};

const OptimizedBrushLine = memo(
  ({ line, scale, cropX, cropY }: { line: DrawnLine; scale: number; cropX: number; cropY: number }) => {
    const flattenedPoints = useMemo(() => {
      const pts = new Float32Array(line.points.length * 2);
      for (let i = 0; i < line.points.length; i++) {
        pts[i * 2] = (line.points[i].x - cropX) * scale;
        pts[i * 2 + 1] = (line.points[i].y - cropY) * scale;
      }
      return Array.from(pts);
    }, [line.points, scale, cropX, cropY]);

    return (
      <Line
        hitStrokeWidth={line.brushSize * scale}
        lineCap="round"
        lineJoin="round"
        points={flattenedPoints}
        stroke="transparent"
        perfectDrawEnabled={false}
        shadowForStrokeEnabled={false}
      />
    );
  },
);

const LiquifyPreviewLine = memo(
  ({
    line,
    scale,
    cropX,
    cropY,
    zoomScale,
  }: {
    line: DrawnLine;
    scale: number;
    cropX: number;
    cropY: number;
    zoomScale: number;
  }) => {
    const { flattenedPoints, flowArrows } = useMemo(() => {
      const rawPts: Array<{ x: number; y: number }> = [];
      const ptsArray = new Float32Array(line.points.length * 2);

      for (let i = 0; i < line.points.length; i++) {
        const sx = (line.points[i].x - cropX) * scale;
        const sy = (line.points[i].y - cropY) * scale;
        ptsArray[i * 2] = sx;
        ptsArray[i * 2 + 1] = sy;
        rawPts.push({ x: sx, y: sy });
      }

      const arrows: Array<{ startX: number; startY: number; endX: number; endY: number; key: number }> = [];
      const ARROW_SPACING = 48 / zoomScale;
      const ARROW_HALF_LEN = 4 / zoomScale;

      let accumulatedDist = ARROW_SPACING / 2;

      for (let i = 0; i < rawPts.length - 1; i++) {
        const p1 = rawPts[i];
        const p2 = rawPts[i + 1];
        const dx = p2.x - p1.x;
        const dy = p2.y - p1.y;
        const segLen = Math.hypot(dx, dy);

        if (segLen < 0.001) continue;

        const dirX = dx / segLen;
        const dirY = dy / segLen;

        let distOnSeg = ARROW_SPACING - accumulatedDist;

        while (distOnSeg <= segLen) {
          const cx = p1.x + dirX * distOnSeg;
          const cy = p1.y + dirY * distOnSeg;

          arrows.push({
            startX: cx - dirX * ARROW_HALF_LEN,
            startY: cy - dirY * ARROW_HALF_LEN,
            endX: cx + dirX * ARROW_HALF_LEN,
            endY: cy + dirY * ARROW_HALF_LEN,
            key: arrows.length,
          });

          distOnSeg += ARROW_SPACING;
        }

        accumulatedDist = (accumulatedDist + segLen) % ARROW_SPACING;
      }

      if (arrows.length === 0 && rawPts.length >= 2) {
        const p1 = rawPts[0];
        const p2 = rawPts[rawPts.length - 1];
        const dx = p2.x - p1.x;
        const dy = p2.y - p1.y;
        const len = Math.hypot(dx, dy);
        if (len > 2 / zoomScale) {
          arrows.push({
            startX: p1.x,
            startY: p1.y,
            endX: p2.x,
            endY: p2.y,
            key: 0,
          });
        }
      }

      return {
        flattenedPoints: Array.from(ptsArray),
        flowArrows: arrows,
      };
    }, [line.points, scale, cropX, cropY, zoomScale]);

    if (flattenedPoints.length < 4) return null;

    return (
      <Group>
        <Line
          lineCap="round"
          lineJoin="round"
          points={flattenedPoints}
          stroke="rgba(255, 255, 255, 0.3)"
          strokeWidth={1}
          dash={[3, 3]}
          strokeScaleEnabled={false}
          perfectDrawEnabled={false}
        />

        {flowArrows.map((arr) => (
          <Arrow
            key={arr.key}
            points={[arr.startX, arr.startY, arr.endX, arr.endY]}
            pointerLength={6 / zoomScale}
            pointerWidth={6 / zoomScale}
            fill="#0ea5e9"
            stroke="#0ea5e9"
            strokeWidth={1.5}
            pointerAtEnding={true}
            opacity={0.6}
            strokeScaleEnabled={false}
            perfectDrawEnabled={false}
            shadowColor="rgba(0, 0, 0, 0.4)"
            shadowBlur={2 / zoomScale}
          />
        ))}
      </Group>
    );
  },
);

const LiquifyEraserPreviewLine = memo(
  ({ line, scale, cropX, cropY }: { line: DrawnLine; scale: number; cropX: number; cropY: number }) => {
    const flattenedPoints = useMemo(() => {
      const pts = new Float32Array(line.points.length * 2);
      for (let i = 0; i < line.points.length; i++) {
        pts[i * 2] = (line.points[i].x - cropX) * scale;
        pts[i * 2 + 1] = (line.points[i].y - cropY) * scale;
      }
      return Array.from(pts);
    }, [line.points, scale, cropX, cropY]);

    return (
      <Line
        lineCap="round"
        lineJoin="round"
        points={flattenedPoints}
        stroke="rgba(244, 63, 94, 0.4)"
        strokeWidth={line.brushSize * scale}
        perfectDrawEnabled={false}
      />
    );
  },
);

const MaskOverlay = memo(
  ({
    adjustments,
    imageHeight,
    imageWidth,
    onMaskInteractionEnd,
    onMaskInteractionStart,
    isToolActive,
    isSelected,
    showBrushStrokes = true,
    onMaskMouseEnter,
    onMaskMouseLeave,
    onPreviewUpdate,
    onSelect,
    onUpdate,
    scale,
    subMask,
    getPointer,
    zoomScale,
  }: MaskOverlayProps) => {
    const shapeRef = useRef<any>(null);
    const trRef = useRef<any>(null);
    const rotateStartRef = useRef<any>(null);

    const crop = adjustments.crop;
    const isPercent = crop?.unit === '%';
    const cropX = crop ? (isPercent ? (crop.x / 100) * imageWidth : crop.x) : 0;
    const cropY = crop ? (isPercent ? (crop.y / 100) * imageHeight : crop.y) : 0;
    const cropW = crop ? (isPercent ? (crop.width / 100) * imageWidth : crop.width) : imageWidth;
    const cropH = crop ? (isPercent ? (crop.height / 100) * imageHeight : crop.height) : imageHeight;

    const [p, setP] = useState(subMask.parameters);
    const pRef = useRef(p);
    const isDragging = useRef(false);

    const dragStartPointer = useRef<Coord | null>(null);
    const dragStartParams = useRef<any>(null);

    useEffect(() => {
      if (!isDragging.current) {
        setP(subMask.parameters);
        pRef.current = subMask.parameters;
      }
    }, [subMask.parameters]);

    const updateP = useCallback((newP: any) => {
      setP(newP);
      pRef.current = newP;
    }, []);

    const handleMaskTouchStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;

        onMaskInteractionStart(e);
        if (e.evt.cancelable) e.evt.preventDefault();
        e.evt.stopPropagation?.();
      },
      [onMaskInteractionStart],
    );

    const handleMaskTouchEnd = useCallback(() => {
      onMaskInteractionEnd();
    }, [onMaskInteractionEnd]);

    const handleSelect = isToolActive ? undefined : onSelect;

    useEffect(() => {
      if (isSelected && trRef.current && shapeRef.current) {
        trRef.current?.nodes([shapeRef.current]);
        trRef.current?.getLayer().batchDraw();
      }
    }, [isSelected, isToolActive]);

    const lockDragBoundFunc = useCallback(function (this: any) {
      return this.getAbsolutePosition();
    }, []);

    const handleRadialDragStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;
        isDragging.current = true;
        onMaskInteractionStart(e);
        dragStartPointer.current = getPointer(e.target.getStage());
        dragStartParams.current = { ...pRef.current };
      },
      [onMaskInteractionStart, getPointer],
    );

    const handleRadialDragMove = useCallback(
      (e: any) => {
        const pointerPos = getPointer(e.target.getStage());
        if (!pointerPos || !dragStartPointer.current || !dragStartParams.current) return;

        const dx = (pointerPos.x - dragStartPointer.current.x) / scale;
        const dy = (pointerPos.y - dragStartPointer.current.y) / scale;

        const newP = {
          ...dragStartParams.current,
          centerX: dragStartParams.current.centerX + dx,
          centerY: dragStartParams.current.centerY + dy,
        };

        updateP(newP);
        if (onPreviewUpdate) onPreviewUpdate(subMask.id, { parameters: newP });

        onUpdate(subMask.id, { parameters: newP });
      },
      [scale, updateP, onPreviewUpdate, subMask.id, getPointer, onUpdate],
    );

    const handleRadialDragEnd = useCallback(() => {
      isDragging.current = false;
      onMaskInteractionEnd();
      onUpdate(subMask.id, { parameters: pRef.current });
    }, [subMask.id, onMaskInteractionEnd, onUpdate]);

    const handleRadialTransformStart = useCallback(
      (e: any) => {
        isDragging.current = true;
        onMaskInteractionStart(e);
      },
      [onMaskInteractionStart],
    );

    const handleRadialTransform = useCallback(() => {
      const node = shapeRef.current;
      if (!node) return;

      const scaleX = Math.abs(node.scaleX());
      const scaleY = Math.abs(node.scaleY());

      if (pRef.current.radiusX * scaleX < 5 || pRef.current.radiusY * scaleY < 5) {
        node.scaleX(node.lastValidScaleX || 1);
        node.scaleY(node.lastValidScaleY || 1);
      } else {
        node.lastValidScaleX = scaleX;
        node.lastValidScaleY = scaleY;
      }

      const newRadiusX = pRef.current.radiusX * node.scaleX();
      const newRadiusY = pRef.current.radiusY * node.scaleY();

      const newP = {
        ...pRef.current,
        centerX: node.x() / scale + cropX,
        centerY: node.y() / scale + cropY,
        radiusX: newRadiusX,
        radiusY: newRadiusY,
        rotation: node.rotation(),
      };

      if (onPreviewUpdate) {
        onPreviewUpdate(subMask.id, { parameters: newP });
      }

      onUpdate(subMask.id, { parameters: newP });
    }, [onPreviewUpdate, scale, cropX, cropY, subMask.id, onUpdate]);

    const handleRadialTransformEnd = useCallback(() => {
      const node = shapeRef.current;
      if (!node) return;

      const scaleX = node.scaleX();
      const scaleY = node.scaleY();

      const newRadiusX = pRef.current.radiusX * scaleX;
      const newRadiusY = pRef.current.radiusY * scaleY;

      node.scaleX(1);
      node.scaleY(1);

      const newP = {
        ...pRef.current,
        centerX: node.x() / scale + cropX,
        centerY: node.y() / scale + cropY,
        radiusX: newRadiusX,
        radiusY: newRadiusY,
        rotation: node.rotation(),
      };

      updateP(newP);
      isDragging.current = false;
      onMaskInteractionEnd();
      onUpdate(subMask.id, { parameters: newP });
    }, [scale, cropX, cropY, updateP, onMaskInteractionEnd, onUpdate, subMask.id]);

    const setRotateCursor = useCallback(
      (stage: any, pointerPos: any) => {
        const cx = (pRef.current.centerX - cropX) * scale;
        const cy = (pRef.current.centerY - cropY) * scale;
        const angle = Math.atan2(pointerPos.y - cy, pointerPos.x - cx) * (180 / Math.PI);
        stage.container().style.cursor = rotateCursor(angle);
      },
      [cropX, cropY, scale],
    );

    const handleRotateStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;

        isDragging.current = true;
        onMaskInteractionStart(e);
        e.cancelBubble = true;
        if (e.evt && e.evt.cancelable) e.evt.preventDefault();

        const stage = e.target.getStage();
        const pointer = getPointer(stage);
        if (!pointer) return;

        const cx = (pRef.current.centerX - cropX) * scale;
        const cy = (pRef.current.centerY - cropY) * scale;

        const startAngle = Math.atan2(pointer.y - cy, pointer.x - cx);
        rotateStartRef.current = {
          angle: startAngle,
          rotation: pRef.current.rotation || 0,
        };
      },
      [onMaskInteractionStart, cropX, cropY, scale, getPointer],
    );

    const handleRotateMove = useCallback(
      (e: any) => {
        if (!rotateStartRef.current) return;
        const stage = e.target.getStage();
        const pointer = getPointer(stage);
        if (!pointer) return;

        setRotateCursor(stage, pointer);

        const cx = (pRef.current.centerX - cropX) * scale;
        const cy = (pRef.current.centerY - cropY) * scale;

        const currentAngle = Math.atan2(pointer.y - cy, pointer.x - cx);
        const angleDiff = currentAngle - rotateStartRef.current.angle;
        const angleDiffDeg = (angleDiff * 180) / Math.PI;

        const newRotation = rotateStartRef.current.rotation + angleDiffDeg;

        const newP = {
          ...pRef.current,
          rotation: newRotation,
        };

        updateP(newP);
        if (onPreviewUpdate) onPreviewUpdate(subMask.id, { parameters: newP });
        onUpdate(subMask.id, { parameters: newP });
      },
      [cropX, cropY, scale, updateP, onPreviewUpdate, subMask.id, setRotateCursor, getPointer, onUpdate],
    );

    const handleRotateEnd = useCallback(
      (e: any) => {
        isDragging.current = false;
        rotateStartRef.current = null;
        onMaskInteractionEnd();
        onUpdate(subMask.id, { parameters: pRef.current });

        if (e?.target?.getStage) {
          e.target.getStage().container().style.cursor = '';
        }
      },
      [subMask.id, onMaskInteractionEnd, onUpdate],
    );

    const handleRotateHoverMove = useCallback(
      (e: any) => {
        if (isToolActive || isDragging.current) return;
        const stage = e.target.getStage();
        const pointer = getPointer(stage);
        if (pointer) setRotateCursor(stage, pointer);
      },
      [isToolActive, setRotateCursor, getPointer],
    );

    const handleRotateMouseEnter = useCallback(
      (e: any) => {
        onMaskMouseEnter();
        if (!isToolActive && !isDragging.current) {
          const stage = e.target.getStage();
          const pointer = getPointer(stage);
          if (pointer) setRotateCursor(stage, pointer);
        }
      },
      [onMaskMouseEnter, isToolActive, setRotateCursor, getPointer],
    );

    const handleRotateMouseLeave = useCallback(
      (e: any) => {
        onMaskMouseLeave();
        if (!isDragging.current) {
          const stage = e.target.getStage();
          stage.container().style.cursor = '';
        }
      },
      [onMaskMouseLeave],
    );

    const handleLinearGroupDragStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;
        isDragging.current = true;
        onMaskInteractionStart(e);
        dragStartPointer.current = getPointer(e.target.getStage());
        dragStartParams.current = { ...pRef.current };
        e.cancelBubble = true;
      },
      [onMaskInteractionStart, getPointer],
    );

    const handleLinearGroupDragMove = useCallback(
      (e: any) => {
        const pointerPos = getPointer(e.target.getStage());
        if (!pointerPos || !dragStartPointer.current || !dragStartParams.current) return;

        const dx = (pointerPos.x - dragStartPointer.current.x) / scale;
        const dy = (pointerPos.y - dragStartPointer.current.y) / scale;

        const newP = {
          ...dragStartParams.current,
          startX: dragStartParams.current.startX + dx,
          startY: dragStartParams.current.startY + dy,
          endX: dragStartParams.current.endX + dx,
          endY: dragStartParams.current.endY + dy,
        };

        updateP(newP);
        if (onPreviewUpdate) onPreviewUpdate(subMask.id, { parameters: newP });
        onUpdate(subMask.id, { parameters: newP });
      },
      [scale, updateP, onPreviewUpdate, subMask.id, getPointer, onUpdate],
    );

    const handleLinearGroupDragEnd = useCallback(
      (e: any) => {
        isDragging.current = false;
        e.cancelBubble = true;
        onMaskInteractionEnd();
        onUpdate(subMask.id, { parameters: pRef.current });
      },
      [subMask.id, onMaskInteractionEnd, onUpdate],
    );

    const handleLinearPointDragStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;
        isDragging.current = true;
        onMaskInteractionStart(e);
        e.cancelBubble = true;
      },
      [onMaskInteractionStart],
    );

    const handleLinearPointDragMove = useCallback(
      (e: any, pointType: string) => {
        const stage = e.target.getStage();
        const pointerPos = getPointer(stage);
        if (!pointerPos) return;

        const newX = pointerPos.x / scale + cropX;
        const newY = pointerPos.y / scale + cropY;

        const newP = { ...pRef.current };
        if (pointType === 'start') {
          newP.startX = newX;
          newP.startY = newY;
        } else {
          newP.endX = newX;
          newP.endY = newY;
        }
        updateP(newP);
        if (onPreviewUpdate) onPreviewUpdate(subMask.id, { parameters: newP });
        onUpdate(subMask.id, { parameters: newP });
      },
      [scale, cropX, cropY, updateP, onPreviewUpdate, subMask.id, getPointer, onUpdate],
    );

    const handleLinearRangeDragMove = useCallback(
      (e: any) => {
        const stage = e.target.getStage();
        const pointerPos = getPointer(stage);
        if (!pointerPos) return;

        const { startX, startY, endX, endY } = pRef.current;
        const sX = (startX - cropX) * scale;
        const sY = (startY - cropY) * scale;
        const eX = (endX - cropX) * scale;
        const eY = (endY - cropY) * scale;

        const dx = eX - sX;
        const dy = eY - sY;
        const len = Math.sqrt(dx * dx + dy * dy);

        let newRange = pRef.current.range;
        if (len > 0) {
          const dist = Math.abs(dx * (sY - pointerPos.y) - (sX - pointerPos.x) * dy) / len;
          newRange = Math.max(0.1, dist / scale);
        }

        const newP = { ...pRef.current, range: newRange };
        updateP(newP);
        if (onPreviewUpdate) onPreviewUpdate(subMask.id, { parameters: newP });

        onUpdate(subMask.id, { parameters: newP });
      },
      [scale, cropX, cropY, updateP, onPreviewUpdate, subMask.id, getPointer, onUpdate],
    );

    const handleLinearPointDragEnd = useCallback(
      (e: any) => {
        isDragging.current = false;
        e.cancelBubble = true;
        onMaskInteractionEnd();
        onUpdate(subMask.id, { parameters: pRef.current });
      },
      [subMask.id, onMaskInteractionEnd, onUpdate],
    );

    const handleShapeInteractionStart = useCallback(
      (e: ShapeEvent) => {
        isDragging.current = true;
        onMaskInteractionStart(e);
      },
      [onMaskInteractionStart],
    );

    const handleShapeLiveChange = useCallback(
      (parameters: ShapeParameters) => {
        onPreviewUpdate?.(subMask.id, { parameters });
        onUpdate(subMask.id, { parameters });
      },
      [onPreviewUpdate, onUpdate, subMask.id],
    );

    const handleShapeChange = useCallback(
      (parameters: ShapeParameters) => {
        updateP(parameters);
        handleShapeLiveChange(parameters);
      },
      [updateP, handleShapeLiveChange],
    );

    const handleShapeInteractionEnd = useCallback(() => {
      isDragging.current = false;
      onMaskInteractionEnd();
      onUpdate(subMask.id, { parameters: pRef.current });
    }, [subMask.id, onMaskInteractionEnd, onUpdate]);

    const handleShapeHover = useCallback(
      (hovered: boolean) => (hovered ? onMaskMouseEnter() : onMaskMouseLeave()),
      [onMaskMouseEnter, onMaskMouseLeave],
    );

    if (!subMask.visible) {
      return null;
    }

    const commonProps = {
      dash: [4, 4],
      onClick: handleSelect,
      onTap: handleSelect,
      opacity: isSelected ? 1 : 0.7,
      stroke: isSelected
        ? '#0ea5e9'
        : subMask.mode === SubMaskMode.Subtractive
          ? '#f43f5e'
          : subMask.mode === SubMaskMode.Intersect
            ? '#a855f7'
            : 'white',
      strokeScaleEnabled: false,
      strokeWidth: isSelected ? 3 : 2,
    };

    if (subMask.type === Mask.Rectangle || subMask.type === Mask.Pen || (subMask.type === Mask.Radial && p.plane)) {
      const ShapeMask =
        subMask.type === Mask.Pen
          ? PenMaskShape
          : subMask.type === Mask.Radial
            ? PlaneEllipseShape
            : p.plane
              ? PlaneRectangleShape
              : RectangleMaskShape;
      return (
        <ShapeMask
          parameters={p}
          cropX={cropX}
          cropY={cropY}
          scale={scale}
          zoomScale={zoomScale}
          isSelected={isSelected}
          isToolActive={isToolActive}
          outline={commonProps}
          onSelect={handleSelect}
          onInteractionStart={handleShapeInteractionStart}
          onLiveChange={handleShapeLiveChange}
          onChange={handleShapeChange}
          onInteractionEnd={handleShapeInteractionEnd}
          onHover={handleShapeHover}
          getPointer={getPointer}
        />
      );
    }

    if (subMask.type === Mask.AiSubject || subMask.type === Mask.QuickEraser) {
      const { startX, startY, endX, endY } = p;
      if (startX !== undefined && startY !== undefined && endX !== undefined && endY !== undefined) {
        const isPoint = Math.abs(startX - endX) < 1e-6 && Math.abs(startY - endY) < 1e-6;
        if (isPoint) {
          return (
            <Circle
              x={(startX - cropX) * scale}
              y={(startY - cropY) * scale}
              radius={5 / zoomScale}
              stroke={isSelected ? '#0ea5e9' : 'white'}
              strokeWidth={2}
              strokeScaleEnabled={false}
              listening={!isToolActive}
              onClick={handleSelect}
              onTap={handleSelect}
              onTouchEnd={handleMaskTouchEnd}
              onTouchStart={handleMaskTouchStart}
              onMouseEnter={onMaskMouseEnter}
              onMouseLeave={onMaskMouseLeave}
              shadowColor="black"
              shadowBlur={2 / zoomScale}
              shadowOpacity={0.8}
            />
          );
        } else {
          return (
            <Rect
              height={Math.max(0.1, Math.abs(endY - startY) * scale)}
              onMouseEnter={onMaskMouseEnter}
              onMouseLeave={onMaskMouseLeave}
              onTouchEnd={handleMaskTouchEnd}
              onTouchStart={handleMaskTouchStart}
              width={Math.max(0.1, Math.abs(endX - startX) * scale)}
              x={(Math.min(startX, endX) - cropX) * scale}
              y={(Math.min(startY, endY) - cropY) * scale}
              {...commonProps}
            />
          );
        }
      }
      return null;
    }

    if (
      subMask.type === Mask.Brush ||
      subMask.type === Mask.Flow ||
      subMask.type === Mask.MatchBrush ||
      subMask.type === Mask.Clone ||
      subMask.type === Mask.Heal ||
      subMask.type === Mask.Liquify ||
      subMask.type === Mask.Retouch
    ) {
      const { lines = [] } = p;

      return (
        <Group
          onClick={handleSelect}
          onTap={handleSelect}
          onTouchEnd={handleMaskTouchEnd}
          onTouchStart={handleMaskTouchStart}
        >
          <Group visible={showBrushStrokes !== false}>
            {subMask.type === Mask.Liquify && isSelected
              ? lines.map((line: DrawnLine, i: number) =>
                  line.tool === ToolType.Eraser ? (
                    <LiquifyEraserPreviewLine key={i} line={line} scale={scale} cropX={cropX} cropY={cropY} />
                  ) : (
                    <LiquifyPreviewLine
                      key={i}
                      line={line}
                      scale={scale}
                      cropX={cropX}
                      cropY={cropY}
                      zoomScale={zoomScale}
                    />
                  ),
                )
              : lines.map((line: DrawnLine, i: number) => (
                  <OptimizedBrushLine key={i} line={line} scale={scale} cropX={cropX} cropY={cropY} />
                ))}
          </Group>
        </Group>
      );
    }

    if (subMask.type === Mask.Radial) {
      const { centerX, centerY, radiusX, radiusY, rotation } = p;
      if (p.isInitialDraw && (radiusX < 1 || radiusY < 2)) return null;

      return (
        <Group>
          {isSelected && !isToolActive && (
            <Ellipse
              x={(centerX - cropX) * scale}
              y={(centerY - cropY) * scale}
              radiusX={Math.max(0.1, radiusX * scale) + ROTATE_RING_PX / zoomScale}
              radiusY={Math.max(0.1, radiusY * scale) + ROTATE_RING_PX / zoomScale}
              rotation={rotation}
              fill="transparent"
              draggable
              dragBoundFunc={lockDragBoundFunc}
              onDragStart={handleRotateStart}
              onDragMove={handleRotateMove}
              onDragEnd={handleRotateEnd}
              onMouseEnter={handleRotateMouseEnter}
              onMouseMove={handleRotateHoverMove}
              onMouseLeave={handleRotateMouseLeave}
              onTouchStart={handleRotateStart}
              onTouchMove={handleRotateMove}
              onTouchEnd={handleRotateEnd}
            />
          )}

          <Ellipse
            {...commonProps}
            ref={shapeRef}
            fill="transparent"
            draggable={!isToolActive}
            dragBoundFunc={lockDragBoundFunc}
            onDragStart={handleRadialDragStart}
            onDragMove={handleRadialDragMove}
            onDragEnd={handleRadialDragEnd}
            onMouseEnter={(e: any) => {
              onMaskMouseEnter();
              if (!isToolActive && !isDragging.current) {
                e.target.getStage().container().style.cursor = 'move';
              }
            }}
            onMouseLeave={(e: any) => {
              onMaskMouseLeave();
              if (!isDragging.current && e?.target?.getStage) {
                e.target.getStage().container().style.cursor = '';
              }
            }}
            onTouchEnd={handleMaskTouchEnd}
            onTouchStart={handleMaskTouchStart}
            radiusX={Math.max(0.1, radiusX * scale)}
            radiusY={Math.max(0.1, radiusY * scale)}
            rotation={rotation}
            x={(centerX - cropX) * scale}
            y={(centerY - cropY) * scale}
          />
          {isSelected && !isToolActive && (
            <Transformer
              ref={trRef}
              centeredScaling={true}
              rotateEnabled={false}
              enabledAnchors={[
                'top-left',
                'top-right',
                'bottom-left',
                'bottom-right',
                'top-center',
                'bottom-center',
                'middle-left',
                'middle-right',
              ]}
              onMouseDown={(e) => {
                if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) return;
                e.cancelBubble = true;
                e.evt.preventDefault();
              }}
              onTouchStart={(e) => {
                handleMaskTouchStart(e);
                e.cancelBubble = true;
                e.evt.preventDefault();
              }}
              onTouchEnd={handleMaskTouchEnd}
              boundBoxFunc={(oldBox, newBox) => {
                if (Math.abs(newBox.width) < 5 || Math.abs(newBox.height) < 5) {
                  return oldBox;
                }
                return newBox;
              }}
              onTransformStart={handleRadialTransformStart}
              onTransform={handleRadialTransform}
              onTransformEnd={handleRadialTransformEnd}
              onMouseEnter={onMaskMouseEnter}
              onMouseLeave={onMaskMouseLeave}
            />
          )}
        </Group>
      );
    }

    if (subMask.type === Mask.Linear) {
      const defaultRange = Math.min(cropW, cropH) * 0.1;
      const { startX, startY, endX, endY, range = defaultRange } = p;

      const flickDistX = startX - endX;
      const flickDistY = startY - endY;
      if (p.isInitialDraw && Math.sqrt(flickDistX * flickDistX + flickDistY * flickDistY) < 1) return null;

      const sX = (startX - cropX) * scale;
      const sY = (startY - cropY) * scale;
      const eX = (endX - cropX) * scale;
      const eY = (endY - cropY) * scale;
      const r = range * scale;

      const idx = endX - startX;
      const idy = endY - startY;
      const angle = Math.atan2(idy, idx);
      const angleDeg = (angle * 180) / Math.PI;

      const centerX = sX + (eX - sX) / 2;
      const centerY = sY + (eY - sY) / 2;

      const nx = -Math.sin(angle);
      const ny = Math.cos(angle);
      const dx_norm = Math.cos(angle);
      const dy_norm = Math.sin(angle);

      const EXT = 5000;
      const topRangePts = [
        sX + nx * r - dx_norm * EXT,
        sY + ny * r - dy_norm * EXT,
        eX + nx * r + dx_norm * EXT,
        eY + ny * r + dy_norm * EXT,
      ];
      const botRangePts = [
        sX - nx * r - dx_norm * EXT,
        sY - ny * r - dy_norm * EXT,
        eX - nx * r + dx_norm * EXT,
        eY - ny * r + dy_norm * EXT,
      ];

      const lineProps = {
        ...commonProps,
        strokeWidth: isSelected ? 2.5 : 2,
        dash: [6, 6],
        hitStrokeWidth: 40,
      };

      const showFeatherLines = isSelected && (!isToolActive || p.isInitialDraw);

      return (
        <Group>
          <Group
            x={centerX}
            y={centerY}
            rotation={angleDeg}
            draggable={isSelected && !isToolActive}
            dragBoundFunc={lockDragBoundFunc}
            onDragStart={handleLinearGroupDragStart}
            onDragMove={handleLinearGroupDragMove}
            onDragEnd={handleLinearGroupDragEnd}
            onClick={handleSelect}
            onTap={handleSelect}
            onTouchEnd={handleMaskTouchEnd}
            onTouchStart={handleMaskTouchStart}
            onMouseEnter={(e: any) => {
              onMaskMouseEnter();
              if (!isToolActive) e.target.getStage().container().style.cursor = 'move';
            }}
            onMouseLeave={(e: any) => {
              onMaskMouseLeave();
              e.target.getStage().container().style.cursor = '';
            }}
          >
            <Line points={[-5000, 0, 5000, 0]} {...lineProps} dash={[2, 3]} />
          </Group>

          {showFeatherLines && (
            <>
              <Line
                points={topRangePts}
                {...lineProps}
                draggable={!isToolActive}
                dragBoundFunc={lockDragBoundFunc}
                onDragStart={handleLinearPointDragStart}
                onDragMove={handleLinearRangeDragMove}
                onDragEnd={handleLinearPointDragEnd}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  if (!isToolActive) e.target.getStage().container().style.cursor = 'row-resize';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
              <Line
                points={botRangePts}
                {...lineProps}
                draggable={!isToolActive}
                dragBoundFunc={lockDragBoundFunc}
                onDragStart={handleLinearPointDragStart}
                onDragMove={handleLinearRangeDragMove}
                onDragEnd={handleLinearPointDragEnd}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  if (!isToolActive) e.target.getStage().container().style.cursor = 'row-resize';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
            </>
          )}

          {isSelected && !isToolActive && (
            <>
              <Circle
                x={sX}
                y={sY}
                radius={8 / zoomScale}
                fill="#0ea5e9"
                stroke="white"
                strokeWidth={2}
                strokeScaleEnabled={false}
                draggable
                dragBoundFunc={lockDragBoundFunc}
                onDragStart={handleLinearPointDragStart}
                onDragMove={(e) => handleLinearPointDragMove(e, 'start')}
                onDragEnd={handleLinearPointDragEnd}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  e.target.getStage().container().style.cursor = 'grab';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
              <Circle
                x={eX}
                y={eY}
                radius={8 / zoomScale}
                fill="#0ea5e9"
                stroke="white"
                strokeWidth={2}
                strokeScaleEnabled={false}
                draggable
                dragBoundFunc={lockDragBoundFunc}
                onDragStart={handleLinearPointDragStart}
                onDragMove={(e) => handleLinearPointDragMove(e, 'end')}
                onDragEnd={handleLinearPointDragEnd}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  e.target.getStage().container().style.cursor = 'grab';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
            </>
          )}

          {!isSelected && (
            <>
              <Line
                points={topRangePts}
                {...lineProps}
                opacity={0.7}
                stroke="white"
                listening={true}
                onClick={handleSelect}
                onTap={handleSelect}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  if (!isToolActive) e.target.getStage().container().style.cursor = 'row-resize';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
              <Line
                points={botRangePts}
                {...lineProps}
                opacity={0.7}
                stroke="white"
                listening={true}
                onClick={handleSelect}
                onTap={handleSelect}
                onTouchEnd={handleMaskTouchEnd}
                onTouchStart={handleMaskTouchStart}
                onMouseEnter={(e: any) => {
                  onMaskMouseEnter();
                  if (!isToolActive) e.target.getStage().container().style.cursor = 'row-resize';
                }}
                onMouseLeave={(e: any) => {
                  onMaskMouseLeave();
                  e.target.getStage().container().style.cursor = '';
                }}
              />
            </>
          )}
        </Group>
      );
    }

    if (subMask.type === Mask.Color || subMask.type === Mask.Luminance) {
      const { targetX, targetY } = p;
      if (targetX !== undefined && targetX >= 0 && targetY !== undefined && targetY >= 0) {
        return (
          <Circle
            x={(targetX - cropX) * scale}
            y={(targetY - cropY) * scale}
            radius={5 / zoomScale}
            stroke={isSelected ? '#0ea5e9' : 'white'}
            strokeWidth={2}
            strokeScaleEnabled={false}
            listening={false}
            onTouchEnd={handleMaskTouchEnd}
            onTouchStart={handleMaskTouchStart}
            shadowColor="black"
            shadowBlur={2 / zoomScale}
            shadowOpacity={0.8}
          />
        );
      }
      return null;
    }
    return null;
  },
);

const getWbSampleAdjustments = () => {
  const { adjustments } = useEditorStore.getState();
  return adjustments.negativeConversionEnabled ? adjustments : null;
};

const ImageCanvas = memo(
  ({
    appSettings,
    activeAiPatchContainerId,
    activeAiSubMaskId,
    activeMaskContainerId,
    activeMaskId,
    adjustments,
    brushSettings,
    crop,
    finalPreviewUrl,
    handleCropComplete,
    imageRenderSize,
    isAiEditing,
    isCropping,
    isMaskControlHovered,
    isMasking,
    isSliderDragging,
    isStraightenActive,
    isRotationActive,
    maskOverlay,
    onGenerateAiMask,
    onLiveMaskPreview,
    onDirectPatch,
    onQuickErase,
    onSelectAiSubMask,
    onSelectMask,
    onSelectAiPatchContainer,
    onSelectMaskContainer,
    onStraighten,
    selectedImage,
    setCrop,
    setIsMaskHovered,
    setIsMaskTouchInteracting,
    showOriginal,
    uncroppedAdjustedPreviewUrl,
    updateSubMask: updateStoredSubMask,
    isWbPickerActive = false,
    onWbPicked,
    setAdjustments,
    overlayRotation,
    overlayMode,
    cursorStyle,
    isMaxZoom,
    liveRotation,
    transformScale,
    wgpuPhase,
    overlayRoot,
    subscribeViewTransform,
  }: ImageCanvasProps) => {
    const interactivePatch = useEditorStore((state) => state.interactivePatch);
    const isVideoPlaying = useVideoPlaying();
    const liveStamps = useVideoRetouch() && isAiEditing;
    const maskContainer = isMasking
      ? (adjustments.masks.find((c: MaskContainer) => c.id === activeMaskContainerId) as TrackedContainer | undefined)
      : liveStamps
        ? (adjustments.aiPatches.find((p: AiPatch) => p.id === activeAiPatchContainerId) as StampContainer | undefined)
        : undefined;
    const maskTrack = maskContainer?.track;
    const maskTime = useMaskFrameTime(maskContainer, true);
    const followEpoch = useFollowEpoch();
    const orientedFrame = useMemo(
      () =>
        getOrientedDimensions(selectedImage.width || 0, selectedImage.height || 0, adjustments.orientationSteps ?? 0),
      [selectedImage.width, selectedImage.height, adjustments.orientationSteps],
    );
    const maskTrackWarp = useMemo(
      () => maskWarp(maskTrack, maskTime, orientedFrame.width, orientedFrame.height),
      [maskTrack, orientedFrame, maskTime, followEpoch],
    );
    const trackedStamp = liveStamps
      ? (adjustments.aiPatches as Array<StampContainer>).find(
          (patch) => !!patch.track?.keys.length || !!patch.sourceTrack?.keys.length,
        )
      : undefined;
    const stampTime = useMaskFrameTime(trackedStamp, true);
    const shownPatches = useMemo(
      () =>
        trackedStamp
          ? (adjustments.aiPatches as Array<StampContainer>).map((patch) =>
              shownStampContainer(patch, stampWarps(patch, stampTime, orientedFrame.width, orientedFrame.height)),
            )
          : adjustments.aiPatches,
      [adjustments.aiPatches, trackedStamp, stampTime, orientedFrame, followEpoch],
    );
    const storedParameters = useCallback(
      (id: string | null, parameters: SubMask['parameters']) => {
        if (isAiEditing) return storedAiParameters(id, parameters);
        const stored =
          maskTrackWarp && parameters
            ? adjustments.masks.flatMap((c: MaskContainer) => c.subMasks).find((sm: SubMask) => sm.id === id)
            : null;
        return stored && maskTrackWarp && parameters
          ? unmapUpdate(stored.type, stored.parameters, parameters, maskTrackWarp)
          : parameters;
      },
      [maskTrackWarp, adjustments.masks, isAiEditing],
    );
    const updateSubMask = useCallback(
      (id: string | null, data: Partial<SubMask>) =>
        updateStoredSubMask(
          id,
          data.parameters ? { ...data, parameters: storedParameters(id, data.parameters) } : data,
        ),
      [storedParameters, updateStoredSubMask],
    );
    const isGuidedPerspectiveActive = useEditorStore((state) => state.isGuidedPerspectiveActive);
    const isRelightPickerActive = useEditorStore((state) => state.isRelightPickerActive);
    const keyPickerMaskId = useEditorStore((state) => state.keyPickerMaskId);
    const activeRelightLightId = useEditorStore((state) => state.activeRelightLightId);
    const activeCenterMarker = useEditorStore((state) => state.activeCenterMarker);
    const isCenterMarkerSectionOpen = useUIStore(
      (state) =>
        !!activeCenterMarker &&
        isPanelVisible(state, Panel.Adjustments) &&
        state.collapsibleSectionsState[CENTER_MARKERS[activeCenterMarker].section],
    );
    const isRelightToolOpen = useUIStore(
      (state) => isPanelVisible(state, Panel.Adjustments) && state.collapsibleSectionsState.effects,
    );
    const setEditor = useEditorStore((state) => state.setEditor);
    const [draftGuideLine, setDraftGuideLine] = useState<{ p1: Coord; p2: Coord } | null>(null);
    const [localDragLines, setLocalDragLines] = useState<any[] | null>(null);

    const [forwardH, setForwardH] = useState<number[]>(IDENTITY_3X3);
    const [invH, setInvH] = useState<number[]>(IDENTITY_3X3);

    const [isCropViewVisible, setIsCropViewVisible] = useState(false);
    const cropImageRef = useRef<HTMLImageElement>(null);
    const [displayedMaskOverlay, setDisplayedMaskOverlay] = useState<MaskOverlayImage | null>(null);
    const [localInitialDrawParams, setLocalInitialDrawParams] = useState<any>(null);
    const [isMaskInteractionActive, setIsMaskInteractionActive] = useState(false);
    const [hoveredMarkerId, setHoveredMarkerId] = useState<string | null>(null);
    const isDrawing = useRef(false);
    const drawingStageRef = useRef<any>(null);
    const dragStartPointer = useRef<Coord | null>(null);
    const lastBrushPoint = useRef<Coord | null>(null);
    const currentLine = useRef<DrawnLine | null>(null);
    const previewBoxRef = useRef<{ start: Coord; end: Coord } | null>(null);
    const [previewBox, setPreviewBox] = useState<{ start: Coord; end: Coord } | null>(null);
    const activeStrokeIndex = useRef<number | null>(null);

    const [isCursorPreviewVisible, setIsCursorPreviewVisible] = useState(false);
    const cursorPreviewPosRef = useRef({ x: 0, y: 0 });
    const cursorPreviewRef = useRef<Konva.Circle>(null);
    const [pickerHover, setPickerHover] = useState<CursorPreview>({ x: 0, y: 0, visible: false });
    const wbDragRef = useRef<WbDrag | null>(null);
    const [wbBox, setWbBox] = useState<WbDrag | null>(null);
    const [wbSample, setWbSample] = useState<WbSample | null>(null);
    const wbSampleStateRef = useRef({
      inFlight: false,
      pending: null as Coord[] | null,
      generation: 0,
      session: 0,
    });
    const [straightenLine, setStraightenLine] = useState<any>(null);
    const isStraightening = useRef(false);

    const [displayState, setDisplayState] = useState({
      base: finalPreviewUrl || selectedImage.thumbnailUrl,
      fade: null as string | null,
    });
    const [isFadingIn, setIsFadingIn] = useState(false);
    const prevImageIdentityRef = useRef(selectedImage.thumbnailUrl);

    const [baseTool, setBaseTool] = useState<ToolType>(brushSettings?.tool ?? ToolType.Brush);
    const [isAltPressed, setIsAltPressed] = useState(false);
    const retainedPatchRef = useRef<typeof interactivePatch>(null);

    const isWgpuActive = appSettings?.useWgpuRenderer !== false && wgpuPhase === 'live';

    const [prevIsWgpuActive, setPrevIsWgpuActive] = useState(isWgpuActive);
    const [isWgpuHandoffFading, setIsWgpuHandoffFading] = useState(false);
    if (prevIsWgpuActive !== isWgpuActive) {
      setPrevIsWgpuActive(isWgpuActive);
      setIsWgpuHandoffFading(isWgpuActive && !!displayState.base);
    }
    useEffect(() => {
      if (!isWgpuHandoffFading) return;
      const timer = setTimeout(() => setIsWgpuHandoffFading(false), WGPU_HANDOFF_FADE_MS + 50);
      return () => clearTimeout(timer);
    }, [isWgpuHandoffFading]);
    const { t } = useTranslation();

    const directPatchStateRef = useRef({
      inFlight: false,
      pending: false,
      activeId: null as string | null,
      source: null as Coord | null,
    });

    const triggerDirectPatch = useCallback(
      async (activeId: string, source: Coord | null = null) => {
        if (!onDirectPatch) return;

        if (directPatchStateRef.current.inFlight) {
          directPatchStateRef.current.pending = true;
          directPatchStateRef.current.activeId = activeId;
          directPatchStateRef.current.source = source;
          return;
        }

        directPatchStateRef.current.inFlight = true;
        directPatchStateRef.current.pending = false;

        const storedParameters = getShownAiSubMask(activeId)?.parameters;
        const storedSource =
          storedParameters?.sourceX !== undefined && storedParameters?.sourceY !== undefined
            ? { x: storedParameters.sourceX, y: storedParameters.sourceY }
            : null;

        try {
          await onDirectPatch(activeId, source ?? storedSource);
        } finally {
          directPatchStateRef.current.inFlight = false;
          if (directPatchStateRef.current.pending && directPatchStateRef.current.activeId) {
            triggerDirectPatch(directPatchStateRef.current.activeId, directPatchStateRef.current.source);
          }
        }
      },
      [onDirectPatch],
    );

    const cloneStrokeRef = useRef<{
      id: string;
      lines: Array<DrawnLine>;
      offset: Coord | null;
      straightFrom: Coord | null;
    } | null>(null);
    const [liveCloneLines, setLiveCloneLines] = useState<Array<DrawnLine> | null>(null);

    const getCloneOffset = useCallback((parameters: any, lines: Array<DrawnLine>, firstPoint: Coord) => {
      if (parameters?.sourceX === undefined || parameters?.sourceY === undefined) return null;
      const anchor = getStrokeCenter(lines) ?? firstPoint;
      return { x: parameters.sourceX - anchor.x, y: parameters.sourceY - anchor.y };
    }, []);

    const commitCloneLines = useCallback(
      (id: string, lines: Array<DrawnLine>, offset: Coord | null) => {
        const parameters = getShownAiSubMask(id)?.parameters;
        const center = getStrokeCenter(lines);
        const source = offset && center ? { x: center.x + offset.x, y: center.y + offset.y } : null;
        updateSubMask(id, {
          parameters: { ...parameters, lines, ...(source && { sourceX: source.x, sourceY: source.y }) },
        });
        triggerDirectPatch(id, source);
      },
      [updateSubMask, triggerDirectPatch],
    );

    const createCloneSpot = useCallback(
      (template: SubMask) => {
        const { adjustments: current } = useEditorStore.getState();
        const subMask: SubMask = {
          ...createSubMask(template.type, selectedImage),
          opacity: template.opacity,
          parameters: { lines: [] },
        };
        const count = countPatchesOfType(current.aiPatches, template.type) + 1;
        const container: AiPatch = {
          id: uuidv4(),
          invert: false,
          isLoading: false,
          name: t(template.type === Mask.Heal ? 'editor.ai.patches.heal' : 'editor.ai.patches.clone', { count }),
          patchData: null,
          prompt: '',
          subMasks: [subMask],
          visible: true,
        };
        setAdjustments((prev: Adjustments) => ({ ...prev, aiPatches: [...(prev.aiPatches || []), container] }));
        onSelectAiPatchContainer?.(container.id);
        onSelectAiSubMask(subMask.id);
        return subMask;
      },
      [selectedImage, setAdjustments, onSelectAiPatchContainer, onSelectAiSubMask, t],
    );

    const handleCloneSourceDragEnd = useCallback(
      (source: Coord) => {
        const id = useEditorStore.getState().activeAiSubMaskId;
        const subMask = id ? getStoredAiSubMask(id) : undefined;
        if (!subMask || !id) return;
        const moved = storedAiParameters(id, { sourceX: source.x, sourceY: source.y });
        updateStoredSubMask(id, { parameters: { ...subMask.parameters, ...moved } });
        triggerDirectPatch(id, source);
      },
      [updateStoredSubMask, triggerDirectPatch],
    );

    const handleCloneSourceDrag = useCallback(
      (source: Coord) => {
        if (isVideoRetouch()) handleCloneSourceDragEnd(source);
        else if (activeAiSubMaskId) triggerDirectPatch(activeAiSubMaskId, source);
      },
      [activeAiSubMaskId, triggerDirectPatch, handleCloneSourceDragEnd],
    );

    const viewportWidth = imageRenderSize.containerWidth;
    const viewportHeight = imageRenderSize.containerHeight;

    const viewTransformRef = useRef<TransformState>({ scale: 1, positionX: 0, positionY: 0 });
    const maskViewGroupRef = useRef<Konva.Group | null>(null);
    const cropViewGroupRef = useRef<Konva.Group | null>(null);
    const maskStageWrapperRef = useRef<HTMLDivElement | null>(null);
    const contentLayerRef = useRef<HTMLDivElement | null>(null);
    const cropWrapperRef = useRef<HTMLDivElement | null>(null);
    const cropSizerRef = useRef<HTMLDivElement | null>(null);
    const cropStageWrapperRef = useRef<HTMLDivElement | null>(null);
    const applyViewTransformRef = useRef<() => void>(() => {});

    const toLocalPoint = useCallback((stage: Konva.Stage, originX: number, originY: number): Coord | null => {
      const pos = stage.getPointerPosition();
      if (!pos) return null;
      const { positionX, positionY, scale } = viewTransformRef.current;
      return {
        x: (pos.x - positionX) / scale - originX,
        y: (pos.y - positionY) / scale - originY,
      };
    }, []);

    const getCanvasPointer = useCallback(
      (stage: Konva.Stage) => toLocalPoint(stage, imageRenderSize.offsetX, imageRenderSize.offsetY),
      [toLocalPoint, imageRenderSize.offsetX, imageRenderSize.offsetY],
    );

    const setMaskViewGroup = useCallback((node: Konva.Group | null) => {
      maskViewGroupRef.current = node;
      applyViewTransformRef.current();
    }, []);

    const setCropViewGroup = useCallback((node: Konva.Group | null) => {
      cropViewGroupRef.current = node;
      applyViewTransformRef.current();
    }, []);

    useEffect(() => {
      if (interactivePatch) {
        retainedPatchRef.current = interactivePatch;
      }
    }, [interactivePatch]);

    useEffect(() => {
      const newSrc = finalPreviewUrl || selectedImage.thumbnailUrl;
      const isNewImage = prevImageIdentityRef.current !== selectedImage.thumbnailUrl;

      if (isNewImage) {
        prevImageIdentityRef.current = selectedImage.thumbnailUrl;
        setDisplayState({ base: newSrc, fade: null });
        setIsFadingIn(false);
        setIsWgpuHandoffFading(false);
        return;
      }

      if (isSliderDragging) {
        setDisplayState({ base: newSrc, fade: null });
        setIsFadingIn(false);
      } else {
        if (displayState.base !== newSrc && displayState.base) {
          setDisplayState((prev) => ({ base: prev.base, fade: newSrc }));
          setIsFadingIn(false);

          let frame2: number;

          const frame1 = requestAnimationFrame(() => {
            frame2 = requestAnimationFrame(() => {
              setIsFadingIn(true);
            });
          });

          const timer = setTimeout(() => {
            setDisplayState({ base: newSrc, fade: null });
            setIsFadingIn(false);
          }, 150);

          return () => {
            cancelAnimationFrame(frame1);
            cancelAnimationFrame(frame2);
            clearTimeout(timer);
          };
        } else {
          setDisplayState({ base: newSrc, fade: null });
          setIsFadingIn(false);
        }
      }
    }, [finalPreviewUrl, selectedImage.thumbnailUrl, isSliderDragging]);

    useEffect(() => {
      setBaseTool(brushSettings?.tool ?? ToolType.Brush);
    }, [brushSettings?.tool]);

    useEffect(() => {
      const handleKeyDown = (e: KeyboardEvent) => {
        if (e.key === 'Alt') {
          e.preventDefault();
          (window as any).altKeyDown = true;
          setIsAltPressed(true);
        }
      };
      const handleKeyUp = (e: KeyboardEvent) => {
        if (e.key === 'Alt') {
          e.preventDefault();
          (window as any).altKeyDown = false;
          setIsAltPressed(false);
        }
      };
      const handleBlur = () => {
        (window as any).altKeyDown = false;
        setIsAltPressed(false);
      };

      window.addEventListener('keydown', handleKeyDown);
      window.addEventListener('keyup', handleKeyUp);
      window.addEventListener('blur', handleBlur);

      return () => {
        window.removeEventListener('keydown', handleKeyDown);
        window.removeEventListener('keyup', handleKeyUp);
        window.removeEventListener('blur', handleBlur);
        (window as any).altKeyDown = false;
      };
    }, []);

    const activeContainer = useMemo(() => {
      if (isMasking) {
        return adjustments.masks.find((c: MaskContainer) => c.id === activeMaskContainerId);
      }
      if (isAiEditing) {
        return shownPatches.find((p: AiPatch) => p.id === activeAiPatchContainerId);
      }
      return null;
    }, [adjustments.masks, shownPatches, activeMaskContainerId, activeAiPatchContainerId, isMasking, isAiEditing]);

    const isActivePatchLoading = useDelayedLoading(!!(activeContainer as AiPatch | undefined)?.isLoading);

    const activeSubMask = useMemo(() => {
      if (!activeContainer) {
        return null;
      }
      if (isMasking) {
        return activeContainer.subMasks.find((m: SubMask) => m.id === activeMaskId);
      }
      if (isAiEditing) {
        return activeContainer.subMasks.find((m: SubMask) => m.id === activeAiSubMaskId);
      }
      return null;
    }, [activeContainer, activeMaskId, activeAiSubMaskId, isMasking, isAiEditing]);

    const handlePreviewUpdate = useCallback(
      (id: string, preview: Partial<SubMask>) => {
        const stored = isAiEditing
          ? adjustments.aiPatches.find((patch: AiPatch) => patch.id === activeContainer?.id)
          : activeContainer;
        if (!stored || !onLiveMaskPreview) return;
        onLiveMaskPreview({
          ...stored,
          subMasks: stored.subMasks.map((sm: SubMask) =>
            sm.id === id
              ? {
                  ...sm,
                  ...preview,
                  parameters: preview.parameters ? storedParameters(id, preview.parameters) : sm.parameters,
                }
              : sm,
          ),
        });
      },
      [activeContainer, adjustments.aiPatches, isAiEditing, onLiveMaskPreview, storedParameters],
    );

    const effectiveImageDimensions = useMemo(() => {
      const steps = adjustments.orientationSteps || 0;
      const w = selectedImage.width || 0;
      const h = selectedImage.height || 0;
      if (steps === 1 || steps === 3) {
        return { width: h, height: w };
      }
      return { width: w, height: h };
    }, [selectedImage.width, selectedImage.height, adjustments.orientationSteps]);

    const activeCrop = adjustments.crop;
    const isPercentCrop = activeCrop?.unit === '%';
    const cropX = activeCrop
      ? isPercentCrop
        ? (activeCrop.x / 100) * effectiveImageDimensions.width
        : activeCrop.x
      : 0;
    const cropY = activeCrop
      ? isPercentCrop
        ? (activeCrop.y / 100) * effectiveImageDimensions.height
        : activeCrop.y
      : 0;

    const effectiveZoomScale = transformScale > 0 ? transformScale : 1;

    const {
      isActive: isMixerPickerActive,
      isDragging: isMixerPickerDragging,
      start: startMixerPick,
      reset: resetMixerPick,
    } = useHslMixerPicker({
      activeMaskContainerId,
      getCanvasPointer,
      imageRenderSize,
      isMasking,
      zoomScale: effectiveZoomScale,
      setAdjustments,
    });
    const brushStageSize = (brushSettings?.size ?? 0) / effectiveZoomScale;
    const brushImageSpaceSize = brushStageSize / (imageRenderSize.scale || 1);

    const isCloneOrHealActive =
      isAiEditing && (activeSubMask?.type === Mask.Clone || activeSubMask?.type === Mask.Heal);

    const isLiquifyActive = isAiEditing && activeSubMask?.type === Mask.Liquify;
    const isRetouchActive = isAiEditing && activeSubMask?.type === Mask.Retouch;

    const isDirectPatchActive =
      (isMasking || isAiEditing) &&
      (activeSubMask?.type === Mask.Clone ||
        activeSubMask?.type === Mask.Heal ||
        activeSubMask?.type === Mask.Liquify ||
        activeSubMask?.type === Mask.Retouch);

    const isBrushActive =
      (isMasking || isAiEditing) &&
      (activeSubMask?.type === Mask.Brush ||
        activeSubMask?.type === Mask.Flow ||
        activeSubMask?.type === Mask.MatchBrush ||
        isDirectPatchActive);

    const activeLineFlow = activeSubMask?.type === Mask.Flow ? (activeSubMask?.parameters?.flow ?? 10) : undefined;

    const strokeTransformParams = useMemo(
      () =>
        activeSubMask?.type === Mask.MatchBrush
          ? {
              rotation: adjustments.rotation || 0,
              flipHorizontal: adjustments.flipHorizontal || false,
              flipVertical: adjustments.flipVertical || false,
              orientationSteps: adjustments.orientationSteps || 0,
            }
          : null,
      [
        activeSubMask?.type,
        adjustments.rotation,
        adjustments.flipHorizontal,
        adjustments.flipVertical,
        adjustments.orientationSteps,
      ],
    );

    const strokeFeather = !isMasking && activeSubMask?.type === Mask.Brush ? 0 : (brushSettings?.feather ?? 0) / 100;

    const brushCursorPreview = useMemo(() => {
      const radius = Math.max(0.1, brushStageSize / 2);
      const feather = Math.max(0, Math.min(1, strokeFeather));
      const subMaskOpacity = Math.max(0, Math.min(1, (activeSubMask?.opacity ?? 100) / 100));
      const containerOpacity =
        activeContainer && 'opacity' in activeContainer && typeof activeContainer.opacity === 'number'
          ? Math.max(0, Math.min(1, activeContainer.opacity / 100))
          : 1;
      const flowOpacity =
        activeSubMask?.type === Mask.Flow ? Math.max(0, Math.min(1, (activeSubMask.parameters?.flow ?? 10) / 100)) : 1;
      const alpha = Math.max(0, Math.min(0.5, 0.5 * subMaskOpacity * containerOpacity * flowOpacity));

      const isEraser =
        !isCloneOrHealActive && (isAltPressed ? baseTool !== ToolType.Eraser : baseTool === ToolType.Eraser);

      const strokeColor = isEraser
        ? (a: number) => `rgba(244, 63, 94, ${a.toFixed(3)})`
        : (a: number) => `rgba(14, 165, 233, ${a.toFixed(3)})`;

      if (feather <= 0.001) {
        return {
          fill: strokeColor(alpha),
          radius,
        };
      }

      const innerStop = 1 - feather;
      const colorStops: Array<number | string> = [0, strokeColor(alpha)];

      if (innerStop > 0.001) {
        colorStops.push(innerStop, strokeColor(alpha));
      }

      for (const t of [0.25, 0.5, 0.75, 1]) {
        const smoothstep = t * t * (3 - 2 * t);
        const intensity = 1 - smoothstep;
        colorStops.push(Math.min(1, innerStop + feather * t), strokeColor(alpha * intensity));
      }

      return {
        colorStops,
        radius,
      };
    }, [
      activeContainer,
      activeSubMask?.opacity,
      activeSubMask?.parameters?.flow,
      activeSubMask?.type,
      strokeFeather,
      brushStageSize,
      baseTool,
      isAltPressed,
      isCloneOrHealActive,
    ]);

    const isAiSubjectActive =
      (isMasking || isAiEditing) &&
      (activeSubMask?.type === Mask.AiSubject || activeSubMask?.type === Mask.QuickEraser);
    const isParametricActive =
      (isMasking || isAiEditing) && (activeSubMask?.type === Mask.Color || activeSubMask?.type === Mask.Luminance);
    const isInitialDrawing = (isMasking || isAiEditing) && activeSubMask?.parameters?.isInitialDraw === true;

    const isToolActive =
      isBrushActive || isAiSubjectActive || isInitialDrawing || isParametricActive || !!keyPickerMaskId;

    useEffect(() => {
      if (maskOverlay && (isMasking || isAiEditing) && !isVideoPlaying) {
        setDisplayedMaskOverlay(maskOverlay);
      } else {
        setDisplayedMaskOverlay(null);
      }
    }, [maskOverlay, isMasking, isAiEditing, isVideoPlaying]);

    useEffect(() => {
      if (isToolActive) {
        return;
      }
      isDrawing.current = false;
      drawingStageRef.current = null;
      dragStartPointer.current = null;
      currentLine.current = null;
      lastBrushPoint.current = null;
      cloneStrokeRef.current = null;
      setLiveCloneLines(null);
      setPreviewBox(null);
      previewBoxRef.current = null;
      setLocalInitialDrawParams(null);
    }, [isToolActive]);

    useEffect(() => {
      if (!isMasking && !isAiEditing) {
        setIsMaskInteractionActive(false);
      }
    }, [isMasking, isAiEditing]);

    useEffect(() => {
      const clearTouchInteraction = () => {
        setIsMaskTouchInteracting(false);
      };

      window.addEventListener('touchend', clearTouchInteraction);
      window.addEventListener('touchcancel', clearTouchInteraction);

      return () => {
        window.removeEventListener('touchend', clearTouchInteraction);
        window.removeEventListener('touchcancel', clearTouchInteraction);
      };
    }, [setIsMaskTouchInteracting]);

    const sortedSubMasks = useMemo(() => {
      if (!activeContainer) {
        return [];
      }
      const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
      const selectedMask = activeContainer.subMasks.find((m: SubMask) => m.id === activeId);
      const otherMasks = activeContainer.subMasks.filter((m: SubMask) => m.id !== activeId);
      return selectedMask ? [...otherMasks, selectedMask] : activeContainer.subMasks;
    }, [activeContainer, activeMaskId, activeAiSubMaskId, isMasking, isAiEditing]);

    const warpedSubMasks = useMemo(
      () =>
        maskTrackWarp && isMasking
          ? new Map<string, SubMask>(
              sortedSubMasks.map((subMask: SubMask) => [
                subMask.id,
                { ...subMask, parameters: mapParameters(subMask.type, subMask.parameters, maskTrackWarp) },
              ]),
            )
          : null,
      [sortedSubMasks, maskTrackWarp, isMasking],
    );

    const directPatchMarkers = useMemo(() => {
      const markers: any[] = [];
      if (!adjustments.aiPatches && !adjustments.masks) return markers;

      const processContainers = (containers: any[], isAi: boolean) => {
        containers.forEach((container) => {
          container.subMasks.forEach((sm: SubMask) => {
            if (sm.type !== Mask.Clone && sm.type !== Mask.Heal && sm.type !== Mask.Liquify && sm.type !== Mask.Retouch)
              return;
            const lines: Array<DrawnLine> = sm.parameters?.lines || [];
            const center = getStrokeCenter(lines);
            if (!center) return;

            const sourceX = sm.parameters?.sourceX;
            const sourceY = sm.parameters?.sourceY;

            let cx = center.x;
            let cy = center.y;

            if (sm.type === Mask.Liquify || sm.type === Mask.Retouch) {
              cx = center.x + 16;
              cy = center.y - 16;
            } else if (sourceX !== undefined && sourceY !== undefined) {
              const dx = center.x - sourceX;
              const dy = center.y - sourceY;
              const distance = Math.hypot(dx, dy) || 1;
              const radius = Math.max(...lines.map((line) => line.brushSize)) / 2;
              cx = center.x + (dx / distance) * radius;
              cy = center.y + (dy / distance) * radius;
            }

            markers.push({
              id: sm.id,
              containerId: container.id,
              type: sm.type,
              cx,
              cy,
              isAi,
              isLoading: !!container.isLoading,
            });
          });
        });
      };

      if (isAiEditing && shownPatches) processContainers(shownPatches, true);
      if (isMasking && adjustments.masks) processContainers(adjustments.masks, false);

      return markers;
    }, [adjustments, shownPatches, isAiEditing, isMasking]);

    useEffect(() => {
      if (isCropping && uncroppedAdjustedPreviewUrl) {
        const timer = setTimeout(() => setIsCropViewVisible(true), 10);
        return () => clearTimeout(timer);
      } else {
        setIsCropViewVisible(false);
      }
    }, [isCropping, uncroppedAdjustedPreviewUrl]);

    const uncroppedImageRenderSize = useMemo<Partial<RenderSize> | null>(() => {
      if (!selectedImage?.width || !selectedImage?.height || !imageRenderSize?.width || !imageRenderSize?.height) {
        return null;
      }

      const viewportWidth = imageRenderSize.width + 2 * imageRenderSize.offsetX;
      const viewportHeight = imageRenderSize.height + 2 * imageRenderSize.offsetY;

      let uncroppedEffectiveWidth = selectedImage.width;
      let uncroppedEffectiveHeight = selectedImage.height;
      const orientationSteps = adjustments.orientationSteps || 0;
      if (orientationSteps === 1 || orientationSteps === 3) {
        [uncroppedEffectiveWidth, uncroppedEffectiveHeight] = [uncroppedEffectiveHeight, uncroppedEffectiveWidth];
      }

      if (uncroppedEffectiveWidth <= 0 || uncroppedEffectiveHeight <= 0 || viewportWidth <= 0 || viewportHeight <= 0) {
        return null;
      }

      const { width, height } = getCropViewLayout(
        viewportWidth,
        viewportHeight,
        uncroppedEffectiveWidth,
        uncroppedEffectiveHeight,
      );
      return { width, height };
    }, [selectedImage?.width, selectedImage?.height, imageRenderSize, adjustments.orientationSteps]);

    const cropRect = useMemo<RectBounds | null>(() => {
      if (!uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) return null;
      return {
        left: (viewportWidth - uncroppedImageRenderSize.width) / 2,
        top: (viewportHeight - uncroppedImageRenderSize.height) / 2,
        width: uncroppedImageRenderSize.width,
        height: uncroppedImageRenderSize.height,
      };
    }, [uncroppedImageRenderSize, viewportWidth, viewportHeight]);

    const getCropPointer = useCallback(
      (stage: Konva.Stage) => (cropRect ? toLocalPoint(stage, cropRect.left, cropRect.top) : null),
      [toLocalPoint, cropRect],
    );

    const applyViewTransform = useCallback(() => {
      const view = viewTransformRef.current;
      const { positionX, positionY, scale } = view;

      placeGroup(
        maskViewGroupRef.current,
        positionX + imageRenderSize.offsetX * scale,
        positionY + imageRenderSize.offsetY * scale,
        scale,
      );
      setStyles(contentLayerRef.current, { transform: `translate(${positionX}px, ${positionY}px) scale(${scale})` });

      if (imageRenderSize.width > 0 && imageRenderSize.height > 0) {
        const pad = isRelightPickerActive && isRelightToolOpen ? RELIGHT_OFF_IMAGE_MARGIN + 0.5 : 0.5;
        const maskStageRect = toScreenRect(
          {
            left: imageRenderSize.offsetX - imageRenderSize.width * pad,
            top: imageRenderSize.offsetY - imageRenderSize.height * pad,
            width: imageRenderSize.width * (1 + 2 * pad),
            height: imageRenderSize.height * (1 + 2 * pad),
          },
          view,
        );
        setStyles(maskStageWrapperRef.current, getEdgeFadeStyles(maskStageRect, viewportWidth, viewportHeight));
      }

      if (cropRect) {
        const screenCropRect = toScreenRect(cropRect, view);
        placeGroup(cropViewGroupRef.current, screenCropRect.left, screenCropRect.top, scale);
        setStyles(cropWrapperRef.current, { left: `${screenCropRect.left}px`, top: `${screenCropRect.top}px` });
        setStyles(cropSizerRef.current, { width: `${screenCropRect.width}px`, height: `${screenCropRect.height}px` });
        setStyles(cropStageWrapperRef.current, {
          'clip-path': getClipPath(screenCropRect, viewportWidth, viewportHeight),
        });
      }
    }, [imageRenderSize, cropRect, viewportWidth, viewportHeight, isRelightPickerActive, isRelightToolOpen]);

    applyViewTransformRef.current = applyViewTransform;

    useLayoutEffect(() => {
      applyViewTransform();
    });

    useLayoutEffect(
      () =>
        subscribeViewTransform((state) => {
          viewTransformRef.current = state;
          applyViewTransformRef.current();
        }),
      [subscribeViewTransform],
    );

    useEffect(() => {
      const calcMatrix = async () => {
        if (!selectedImage?.width || !selectedImage?.height) return;
        const Ow = selectedImage.width;
        const Oh = selectedImage.height;
        let guidedH = IDENTITY_3X3;
        const lines = adjustments.guidedPerspective?.lines || [];
        if (lines.length >= 2) {
          try {
            const res: any = await invoke('calculate_guided_perspective', { lines, width: Ow, height: Oh });
            if (res?.valid && (res?.forwardH || res?.forward_h)) {
              guidedH = res.forwardH || res.forward_h;
            }
          } catch (e) {
            console.error('Matrix calculation failed', e);
          }
        }
        const ref_dim = 2000.0;
        const p_vert = ((adjustments.transformVertical ?? 0) / 100000.0) * (ref_dim / Oh);
        const p_horiz = (-(adjustments.transformHorizontal ?? 0) / 100000.0) * (ref_dim / Ow);
        const theta = ((adjustments.transformRotate ?? 0) * Math.PI) / 180.0;
        const aspect = adjustments.transformAspect ?? 0;
        const aspect_factor = aspect >= 0.0 ? 1.0 + aspect / 100.0 : 1.0 / (1.0 + Math.abs(aspect) / 100.0);
        const scale_factor = (adjustments.transformScale ?? 100) / 100.0;
        const off_x = ((adjustments.transformXOffset ?? 0) / 100.0) * Ow;
        const off_y = ((adjustments.transformYOffset ?? 0) / 100.0) * Oh;

        const cx = Ow / 2.0;
        const cy = Oh / 2.0;
        const t_center = [1, 0, cx, 0, 1, cy, 0, 0, 1];
        const t_uncenter = [1, 0, -cx, 0, 1, -cy, 0, 0, 1];
        const m_perspective = [1, 0, 0, 0, 1, 0, p_horiz, p_vert, 1];
        const m_rotate = [Math.cos(theta), -Math.sin(theta), 0, Math.sin(theta), Math.cos(theta), 0, 0, 0, 1];
        const m_scale = [scale_factor * aspect_factor, 0, 0, 0, scale_factor, 0, 0, 0, 1];
        const m_offset = [1, 0, off_x, 0, 1, off_y, 0, 0, 1];

        let f = multiply3x3(t_center, m_offset);
        f = multiply3x3(f, m_perspective);
        f = multiply3x3(f, m_rotate);
        f = multiply3x3(f, m_scale);
        f = multiply3x3(f, guidedH);
        f = multiply3x3(f, t_uncenter);

        setForwardH(f);
        setInvH(invert3x3(f));
      };
      calcMatrix();
    }, [
      selectedImage?.width,
      selectedImage?.height,
      adjustments.guidedPerspective?.lines,
      adjustments.transformVertical,
      adjustments.transformHorizontal,
      adjustments.transformRotate,
      adjustments.transformAspect,
      adjustments.transformScale,
      adjustments.transformXOffset,
      adjustments.transformYOffset,
    ]);

    const mapUvToScreen = useCallback(
      (uv: Coord, isWarped = false) => {
        if (!uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) return { x: 0, y: 0 };
        const Ow = selectedImage?.width || 1920;
        const Oh = selectedImage?.height || 1080;
        const orientationSteps = adjustments.orientationSteps || 0;
        const Dw = orientationSteps % 2 !== 0 ? Oh : Ow;
        const Dh = orientationSteps % 2 !== 0 ? Ow : Oh;

        const ox = uv.x * Ow;
        const oy = uv.y * Oh;
        const warped = isWarped ? { x: ox, y: oy } : project3x3(forwardH, ox, oy);

        let { x: px, y: py } = orientPoint(warped.x, warped.y, Ow, Oh, orientationSteps);
        if (adjustments.flipHorizontal) px = Dw - px;
        if (adjustments.flipVertical) py = Dh - py;

        const sx = (px / Dw) * uncroppedImageRenderSize.width;
        const sy = (py / Dh) * uncroppedImageRenderSize.height;

        const activeRotation =
          liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;
        if (Math.abs(activeRotation) > 1e-4) {
          const rad = (activeRotation * Math.PI) / 180;
          const cos = Math.cos(rad);
          const sin = Math.sin(rad);
          const cx = uncroppedImageRenderSize.width / 2;
          const cy = uncroppedImageRenderSize.height / 2;
          const dx = sx - cx;
          const dy = sy - cy;
          return {
            x: cx + dx * cos - dy * sin,
            y: cy + dx * sin + dy * cos,
          };
        }

        return { x: sx, y: sy };
      },
      [forwardH, uncroppedImageRenderSize, selectedImage, adjustments, liveRotation],
    );

    const mapScreenToUv = useCallback(
      (stageX: number, stageY: number, isWarped = false, margin = 0): Coord => {
        if (!uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) return { x: 0, y: 0 };
        const Ow = selectedImage?.width || 1920;
        const Oh = selectedImage?.height || 1080;
        const orientationSteps = adjustments.orientationSteps || 0;
        const Dw = orientationSteps % 2 !== 0 ? Oh : Ow;
        const Dh = orientationSteps % 2 !== 0 ? Ow : Oh;

        const activeRotation =
          liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;
        let sx = stageX;
        let sy = stageY;

        if (Math.abs(activeRotation) > 1e-4) {
          const rad = (activeRotation * Math.PI) / 180;
          const cos = Math.cos(rad);
          const sin = Math.sin(rad);
          const cx = uncroppedImageRenderSize.width / 2;
          const cy = uncroppedImageRenderSize.height / 2;
          const dx = stageX - cx;
          const dy = stageY - cy;
          sx = cx + dx * cos + dy * sin;
          sy = cy - dx * sin + dy * cos;
        }

        let px = (sx / uncroppedImageRenderSize.width) * Dw;
        let py = (sy / uncroppedImageRenderSize.height) * Dh;

        if (adjustments.flipHorizontal) px = Dw - px;
        if (adjustments.flipVertical) py = Dh - py;

        const unoriented = unorientPoint(px, py, Dw, Dh, orientationSteps);
        const orig = isWarped ? unoriented : project3x3(invH, unoriented.x, unoriented.y);

        return {
          x: Math.max(-margin, Math.min(1 + margin, orig.x / Ow)),
          y: Math.max(-margin, Math.min(1 + margin, orig.y / Oh)),
        };
      },
      [invH, uncroppedImageRenderSize, selectedImage, adjustments, liveRotation],
    );

    const sampleSquareStage = SAMPLE_SCREEN_SIZE / effectiveZoomScale;

    const isInsideImage = useCallback(
      (pos: Coord | null | undefined): pos is Coord =>
        !!pos && pos.x >= 0 && pos.y >= 0 && pos.x <= imageRenderSize.width && pos.y <= imageRenderSize.height,
      [imageRenderSize.width, imageRenderSize.height],
    );

    const isInsideRelightArea = useCallback(
      (pos: Coord | null | undefined): pos is Coord => {
        if (!pos) return false;
        const mx = imageRenderSize.width * RELIGHT_OFF_IMAGE_MARGIN;
        const my = imageRenderSize.height * RELIGHT_OFF_IMAGE_MARGIN;
        return (
          pos.x >= -mx && pos.y >= -my && pos.x <= imageRenderSize.width + mx && pos.y <= imageRenderSize.height + my
        );
      },
      [imageRenderSize.width, imageRenderSize.height],
    );

    const mapCanvasPointToUv = useCallback(
      (p: Coord, isWarped = false, margin = 0): Coord => {
        if (
          !uncroppedImageRenderSize?.width ||
          !uncroppedImageRenderSize?.height ||
          !effectiveImageDimensions.width ||
          !effectiveImageDimensions.height
        ) {
          return { x: 0, y: 0 };
        }
        const scale = imageRenderSize.scale || 1;
        const stageX = ((p.x / scale + cropX) / effectiveImageDimensions.width) * uncroppedImageRenderSize.width;
        const stageY = ((p.y / scale + cropY) / effectiveImageDimensions.height) * uncroppedImageRenderSize.height;
        return mapScreenToUv(stageX, stageY, isWarped, margin);
      },
      [uncroppedImageRenderSize, effectiveImageDimensions, imageRenderSize.scale, cropX, cropY, mapScreenToUv],
    );

    const mapRelightUvToCanvas = useCallback(
      (uv: Coord): Coord => {
        if (
          !uncroppedImageRenderSize?.width ||
          !uncroppedImageRenderSize?.height ||
          !effectiveImageDimensions.width ||
          !effectiveImageDimensions.height
        ) {
          return { x: 0, y: 0 };
        }
        const scale = imageRenderSize.scale || 1;
        const stage = mapUvToScreen(uv, true);
        return {
          x: ((stage.x / uncroppedImageRenderSize.width) * effectiveImageDimensions.width - cropX) * scale,
          y: ((stage.y / uncroppedImageRenderSize.height) * effectiveImageDimensions.height - cropY) * scale,
        };
      },
      [uncroppedImageRenderSize, effectiveImageDimensions, imageRenderSize.scale, cropX, cropY, mapUvToScreen],
    );

    const addRelightLight = useCallback(
      (pos: Coord) => {
        const uv = mapCanvasPointToUv(pos, true, RELIGHT_OFF_IMAGE_MARGIN);
        const light = createRelightLight(uv.x, uv.y);
        setAdjustments((prev: Adjustments) => ({ ...prev, relightLights: [...(prev.relightLights || []), light] }));
        setEditor({ activeRelightLightId: light.id });
      },
      [mapCanvasPointToUv, setAdjustments, setEditor],
    );

    const moveRelightLight = useCallback(
      (id: string, pos: Coord) => {
        const uv = mapCanvasPointToUv(pos, true, RELIGHT_OFF_IMAGE_MARGIN);
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          relightLights: (prev.relightLights || []).map((l: RelightLight) =>
            l.id === id ? { ...l, x: uv.x, y: uv.y } : l,
          ),
        }));
      },
      [mapCanvasPointToUv, setAdjustments],
    );

    const aimRelightLight = useCallback(
      (id: string, angle: number, elevation: number) => {
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          relightLights: (prev.relightLights || []).map((l: RelightLight) =>
            l.id === id ? { ...l, angle, elevation } : l,
          ),
        }));
      },
      [setAdjustments],
    );

    const relightBasis = useMemo((): RelightBasis => {
      const width = selectedImage?.width || 1920;
      const height = selectedImage?.height || 1080;
      const longSide = Math.max(width, height);
      const step = 0.01;
      const origin = mapRelightUvToCanvas({ x: 0.5, y: 0.5 });
      const px = mapRelightUvToCanvas({ x: 0.5 + (step * longSide) / width, y: 0.5 });
      const py = mapRelightUvToCanvas({ x: 0.5, y: 0.5 + (step * longSide) / height });
      return {
        ex: { x: (px.x - origin.x) / step, y: (px.y - origin.y) / step },
        ey: { x: (py.x - origin.x) / step, y: (py.y - origin.y) / step },
      };
    }, [mapRelightUvToCanvas, selectedImage?.width, selectedImage?.height]);

    const showRelightLights = isRelightPickerActive && isRelightToolOpen;

    useEffect(() => {
      if (isRelightPickerActive && !isRelightToolOpen) {
        setEditor({ isRelightPickerActive: false });
      }
    }, [isRelightPickerActive, isRelightToolOpen, setEditor]);

    useEffect(() => {
      if (!isRelightPickerActive) return;

      const handlePointerDown = (e: PointerEvent) => {
        const target = e.target as HTMLElement;
        if (target.closest('.konvajs-content, [data-relight-lights], [data-dropdown-menu]')) return;
        setEditor({ isRelightPickerActive: false });
      };

      window.addEventListener('pointerdown', handlePointerDown, true);
      return () => window.removeEventListener('pointerdown', handlePointerDown, true);
    }, [isRelightPickerActive, setEditor]);

    const centerMarkerConfig = activeCenterMarker ? CENTER_MARKERS[activeCenterMarker] : null;

    const showCenterMarker =
      !!centerMarkerConfig && isCenterMarkerSectionOpen && !isMasking && !isAiEditing && !isCropping && !showOriginal;

    const centerMarkerPos = useMemo((): Coord => {
      if (!centerMarkerConfig) return { x: 0, y: 0 };
      const [keyX, keyY] = centerMarkerConfig.keys;
      return {
        x: ((adjustments[keyX] as number | undefined) ?? 0.5) * imageRenderSize.width,
        y: ((adjustments[keyY] as number | undefined) ?? 0.5) * imageRenderSize.height,
      };
    }, [centerMarkerConfig, adjustments, imageRenderSize.width, imageRenderSize.height]);

    const setCenterMarker = useCallback(
      (pos: Coord | null) => {
        if (!centerMarkerConfig || !imageRenderSize.width || !imageRenderSize.height) return;
        const [keyX, keyY] = centerMarkerConfig.keys;
        const clamp01 = (v: number) => Math.min(1, Math.max(0, v));
        setAdjustments((prev: Adjustments) => ({
          ...prev,
          [keyX]: pos ? clamp01(pos.x / imageRenderSize.width) : 0.5,
          [keyY]: pos ? clamp01(pos.y / imageRenderSize.height) : 0.5,
        }));
      },
      [centerMarkerConfig, imageRenderSize.width, imageRenderSize.height, setAdjustments],
    );

    useEffect(() => {
      if (activeCenterMarker && !isCenterMarkerSectionOpen) {
        setEditor({ activeCenterMarker: null });
      }
    }, [activeCenterMarker, isCenterMarkerSectionOpen, setEditor]);

    useEffect(() => {
      if (!activeCenterMarker) return;

      const handlePointerDown = (e: PointerEvent) => {
        const target = e.target as HTMLElement;
        if (
          target.closest('.konvajs-content') ||
          target.closest(`[data-center-marker-controls="${activeCenterMarker}"]`)
        )
          return;
        setEditor({ activeCenterMarker: null });
      };

      window.addEventListener('pointerdown', handlePointerDown, true);
      return () => window.removeEventListener('pointerdown', handlePointerDown, true);
    }, [activeCenterMarker, setEditor]);

    const getWbCorners = useCallback(
      (x0: number, y0: number, x1: number, y1: number): Coord[] => {
        const minX = Math.max(0, Math.min(x0, x1));
        const maxX = Math.min(imageRenderSize.width, Math.max(x0, x1));
        const minY = Math.max(0, Math.min(y0, y1));
        const maxY = Math.min(imageRenderSize.height, Math.max(y0, y1));
        return [
          { x: minX, y: minY },
          { x: maxX, y: minY },
          { x: maxX, y: maxY },
          { x: minX, y: maxY },
        ].map((p) => mapCanvasPointToUv(p));
      },
      [imageRenderSize.width, imageRenderSize.height, mapCanvasPointToUv],
    );

    const getWbSquareCorners = useCallback(
      (center: Coord) => {
        const half = sampleSquareStage / 2;
        return getWbCorners(center.x - half, center.y - half, center.x + half, center.y + half);
      },
      [sampleSquareStage, getWbCorners],
    );

    const requestWbSample = useCallback(async (corners: Coord[]) => {
      const state = wbSampleStateRef.current;
      if (state.inFlight) {
        state.pending = corners;
        return;
      }

      state.inFlight = true;
      state.pending = null;
      const generation = state.generation;

      try {
        const sample = await invoke<WbSample>(Invokes.SampleWhiteBalance, {
          corners,
          jsAdjustments: getWbSampleAdjustments(),
        });
        if (state.generation === generation) {
          setWbSample(sample);
        }
      } catch (err) {
        console.error('Failed to sample white balance:', err);
      } finally {
        state.inFlight = false;
        if (state.pending) {
          const next = state.pending;
          state.pending = null;
          requestWbSample(next);
        }
      }
    }, []);

    const resetWbSample = useCallback(() => {
      const state = wbSampleStateRef.current;
      state.generation += 1;
      state.pending = null;
      setWbSample(null);
      setPickerHover((p: CursorPreview) => (p.visible ? { ...p, visible: false } : p));
    }, []);

    const isKelvinWhiteBalance = getWhiteBalanceMode(appSettings) === WhiteBalanceMode.Kelvin;
    const asShotWhiteBalance = selectedImage?.asShotWhiteBalance;

    const applyWbPick = useCallback(
      async (corners: Coord[]) => {
        const state = wbSampleStateRef.current;
        state.generation += 1;
        state.pending = null;
        const { generation, session } = state;

        try {
          const sample = await invoke<WbSample>(Invokes.SampleWhiteBalance, {
            corners,
            jsAdjustments: getWbSampleAdjustments(),
          });
          if (state.session !== session) return;
          if (state.generation === generation) {
            setWbSample(sample);
          }
          if (asShotWhiteBalance) {
            const picked = { temperature: sample.temperature, tint: sample.tint };
            setAdjustments((prev: Adjustments) =>
              isKelvinWhiteBalance
                ? withKelvinWhiteBalance(prev, picked)
                : withRelativeWhiteBalance(prev, toRelativeWhiteBalance(asShotWhiteBalance, picked)),
            );
          }
          onWbPicked?.();
        } catch (err) {
          console.error('Failed to pick white balance:', err);
        }
      },
      [setAdjustments, onWbPicked, asShotWhiteBalance, isKelvinWhiteBalance],
    );

    useEffect(() => {
      wbSampleStateRef.current.session += 1;
      if (wbDragRef.current) {
        wbDragRef.current = null;
        isDrawing.current = false;
      }
      setWbBox(null);
      resetWbSample();
    }, [isWbPickerActive, isMixerPickerActive, keyPickerMaskId, selectedImage.path, resetWbSample]);

    const pickKeyColor = useCallback(
      (id: string, pos: Coord) => {
        const { width, height } = imageRenderSize;
        const { adjustments } = useEditorStore.getState();
        void sampleKeyColor(adjustments, pos.x / width, pos.y / height, sampleRadius(effectiveZoomScale, width)).then(
          (color) => {
            if (!color || useEditorStore.getState().keyPickerMaskId !== id) return;
            setEditor({ keyPickerMaskId: null });
            setAdjustments((prev: Adjustments) => withKeyColor(prev, id, color));
          },
        );
      },
      [imageRenderSize, effectiveZoomScale, setAdjustments, setEditor],
    );

    const handleStart = useCallback(
      (e: any) => {
        if (e.evt && typeof e.evt.button === 'number' && e.evt.button !== 0) {
          return;
        }

        const toolPanel = usableActivePanel(useUIStore.getState());
        const playing = isPlaybackRunning();
        if ((toolPanel === Panel.Masks || toolPanel === Panel.Ai) && playing) pausePlayback();

        if (e.evt && e.evt.cancelable) e.evt.preventDefault();

        if (keyPickerMaskId) {
          const pos = getCanvasPointer(e.target.getStage());
          if (!playing && isInsideImage(pos)) pickKeyColor(keyPickerMaskId, pos);
          return;
        }

        if (isGuidedPerspectiveActive && isCropping) {
          if (e.target === e.target.getStage()) {
            const pos = getCropPointer(e.target.getStage());
            if (!pos || !uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) return;
            const uv = mapScreenToUv(pos.x, pos.y);
            setDraftGuideLine({ p1: uv, p2: uv });
            isDrawing.current = true;
          }
          return;
        }

        if (isRelightPickerActive) {
          if (e.target !== e.target.getStage()) return;
          const pos = getCanvasPointer(e.target.getStage());
          if (!isInsideRelightArea(pos)) return;
          const activeLight = adjustments.relightLights?.find((l) => l.id === activeRelightLightId);
          if (activeLight) {
            if (activeLight.type !== 'directional') {
              moveRelightLight(activeLight.id, pos);
            }
          } else {
            addRelightLight(pos);
          }
          return;
        }

        if (isWbPickerActive) {
          const stage = e.target.getStage();
          const pos = getCanvasPointer(stage);
          if (!isInsideImage(pos)) return;
          wbDragRef.current = { start: pos, end: pos, isBox: false };
          drawingStageRef.current = stage;
          isDrawing.current = true;
          return;
        }

        if (isMixerPickerActive) {
          startMixerPick(e);
          return;
        }

        if (isParametricActive && activeSubMask) {
          const pos = getCanvasPointer(e.target.getStage());
          if (!pos) return;

          const { scale } = imageRenderSize;
          const x = pos.x / scale + cropX;
          const y = pos.y / scale + cropY;

          const newParams = { ...activeSubMask.parameters };
          newParams.targetX = x;
          newParams.targetY = y;
          newParams.rotation = adjustments.rotation || 0;
          newParams.flipHorizontal = adjustments.flipHorizontal || false;
          newParams.flipVertical = adjustments.flipVertical || false;
          newParams.orientationSteps = adjustments.orientationSteps || 0;
          delete newParams.isInitialDraw;

          const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
          const sampling = sampleMaskReference(adjustments, x, y);
          if (sampling) {
            void sampling.then((reference) =>
              updateSubMask(activeId, { parameters: { ...newParams, reference: reference ?? undefined } }),
            );
          } else {
            updateSubMask(activeId, { parameters: newParams });
          }
          return;
        }

        if (isInitialDrawing && activeSubMask) {
          isDrawing.current = true;
          drawingStageRef.current = e.target.getStage();
          const pos = getCanvasPointer(e.target.getStage());
          if (!pos) return;

          const { scale } = imageRenderSize;
          const x = pos.x / scale + cropX;
          const y = pos.y / scale + cropY;

          dragStartPointer.current = { x, y };

          let initialParams = { ...activeSubMask.parameters };

          if (activeSubMask.type === Mask.Radial) {
            initialParams = {
              ...initialParams,
              centerX: x,
              centerY: y,
              radiusX: 0,
              radiusY: 0,
              rotation: 0,
            };
          } else if (activeSubMask.type === Mask.Linear) {
            initialParams = {
              ...initialParams,
              startX: x,
              startY: y,
              endX: x,
              endY: y,
              range: 0,
            };
          } else if (activeSubMask.type === Mask.Rectangle) {
            initialParams = { ...initialParams, centerX: x, centerY: y, width: 0, height: 0, rotation: 0 };
          } else if (activeSubMask.type === Mask.Pen) {
            const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
            const shown =
              maskTrackWarp && isMasking
                ? mapParameters(activeSubMask.type, activeSubMask.parameters, maskTrackWarp)
                : activeSubMask.parameters;
            initialParams = { ...shown, points: [...(shown.points ?? []), newPenPoint({ x, y })] };
            updateSubMask(activeId, { parameters: initialParams });
          }

          setLocalInitialDrawParams(initialParams);
          return;
        }

        if (isToolActive) {
          const stage = e.target.getStage();
          const pos = getCanvasPointer(stage);
          if (!pos) {
            isDrawing.current = false;
            currentLine.current = null;
            setPreviewBox(null);
            previewBoxRef.current = null;
            setIsMaskInteractionActive(false);
            return;
          }

          if (isAiSubjectActive) {
            isDrawing.current = true;
            drawingStageRef.current = stage;
            const newBox = { start: pos, end: pos };
            previewBoxRef.current = newBox;
            setPreviewBox(newBox);
            setIsMaskInteractionActive(true);
            return;
          }

          const isAltPressedLocal = e.evt.altKey || (window as any).altKeyDown;
          let effectiveTool;

          if (isAiSubjectActive) {
            effectiveTool = ToolType.AiSeletor;
          } else if (isCloneOrHealActive) {
            effectiveTool = ToolType.Brush;
          } else if (isAltPressedLocal) {
            effectiveTool = baseTool === ToolType.Brush ? ToolType.Eraser : ToolType.Brush;
          } else {
            effectiveTool = baseTool;
          }
          const isShiftClick = isBrushActive && !isCloneOrHealActive && e.evt.shiftKey && lastBrushPoint.current;

          if (isShiftClick) {
            const { scale } = imageRenderSize;
            const startImageSpace = lastBrushPoint.current!;
            const endImageSpace = {
              x: pos.x / scale + cropX,
              y: pos.y / scale + cropY,
            };

            const imageSpaceLine: DrawnLine = {
              brushSize: brushImageSpaceSize,
              feather: strokeFeather,
              flow: activeLineFlow,
              points: interpolateLine(startImageSpace, endImageSpace),
              tool: effectiveTool,
            };

            const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
            const existingLines = activeSubMask?.parameters?.lines || [];

            updateSubMask(activeId, {
              parameters: {
                ...activeSubMask?.parameters,
                ...strokeTransformParams,
                lines: [...existingLines, imageSpaceLine],
              },
            });

            if (isDirectPatchActive && activeId) {
              triggerDirectPatch(activeId);
            }

            lastBrushPoint.current = endImageSpace;
            isDrawing.current = false;
            currentLine.current = null;
            return;
          }

          isDrawing.current = true;
          activeStrokeIndex.current = null;
          drawingStageRef.current = stage;

          if (isDirectPatchActive) {
            setIsMaskInteractionActive(true);
          }

          if (isCloneOrHealActive && activeSubMask) {
            const { scale } = imageRenderSize;
            const firstPoint = { x: pos.x / scale + cropX, y: pos.y / scale + cropY };
            const existingLines = activeSubMask.parameters?.lines || [];
            const startsNewSpot = existingLines.length > 0 && !e.evt.shiftKey;
            const target = startsNewSpot ? createCloneSpot(activeSubMask) : activeSubMask;
            const targetLines = startsNewSpot ? [] : existingLines;
            cloneStrokeRef.current = {
              id: target.id,
              lines: targetLines,
              offset: getCloneOffset(target.parameters, targetLines, firstPoint),
              straightFrom: e.evt.shiftKey ? lastBrushPoint.current : null,
            };
            setLiveCloneLines(targetLines);
          }

          const newLine: DrawnLine = {
            brushSize: isBrushActive && brushSettings?.size ? brushStageSize : 2,
            points: [pos],
            tool: effectiveTool,
          };
          currentLine.current = newLine;
        } else {
          if (e.target === e.target.getStage()) {
            if (isMasking) {
              onSelectMask(null);
            }
            if (isAiEditing) {
              onSelectAiSubMask(null);
            }
          }
        }
      },
      [
        isGuidedPerspectiveActive,
        isCropping,
        getCropPointer,
        uncroppedImageRenderSize,
        mapScreenToUv,
        isRelightPickerActive,
        activeRelightLightId,
        addRelightLight,
        moveRelightLight,
        keyPickerMaskId,
        pickKeyColor,
        isWbPickerActive,
        isInsideImage,
        isMixerPickerActive,
        startMixerPick,
        isInitialDrawing,
        maskTrackWarp,
        effectiveZoomScale,
        isBrushActive,
        isCloneOrHealActive,
        isDirectPatchActive,
        commitCloneLines,
        getCloneOffset,
        createCloneSpot,
        activeLineFlow,
        strokeTransformParams,
        triggerDirectPatch,
        isAiSubjectActive,
        isParametricActive,
        brushSettings,
        strokeFeather,
        onSelectMask,
        onSelectAiSubMask,
        isMasking,
        isAiEditing,
        imageRenderSize,
        adjustments,
        activeMaskId,
        activeAiSubMaskId,
        activeSubMask,
        updateSubMask,
        cropX,
        cropY,
        isToolActive,
        brushImageSpaceSize,
        brushStageSize,
        baseTool,
        getCanvasPointer,
      ],
    );

    const handleMove = useCallback(
      (e: any) => {
        if (isGuidedPerspectiveActive && isCropping && draftGuideLine && isDrawing.current) {
          const pos = getCropPointer(e.target.getStage());
          if (!pos || !uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) return;
          const uv = mapScreenToUv(pos.x, pos.y);
          setDraftGuideLine((prev) => (prev ? { p1: prev.p1, p2: uv } : null));
          if (e.evt && e.evt.cancelable) e.evt.preventDefault();
          return;
        }

        let pos;
        if (e && typeof e.target?.getStage === 'function') {
          const stage = e.target.getStage();
          pos = getCanvasPointer(stage);
        } else if (e && (e.clientX != null || (e.touches && e.touches[0]))) {
          const stage = drawingStageRef.current;
          if (stage) {
            stage.setPointersPositions(e);
            pos = getCanvasPointer(stage);
          }
        }

        if (isMixerPickerActive || keyPickerMaskId) {
          if (pos && isInsideImage(pos)) {
            setPickerHover({ x: pos.x, y: pos.y, visible: true });
          } else {
            setPickerHover((p: CursorPreview) => (p.visible ? { ...p, visible: false } : p));
          }
          return;
        }

        if (isWbPickerActive) {
          const drag = wbDragRef.current;
          if (drag && isDrawing.current) {
            if (!pos) return;
            const distance = Math.hypot(pos.x - drag.start.x, pos.y - drag.start.y);
            const updated = {
              start: drag.start,
              end: pos,
              isBox: drag.isBox || distance >= WB_DRAG_THRESHOLD / effectiveZoomScale,
            };
            wbDragRef.current = updated;
            if (updated.isBox) {
              setWbBox(updated);
              requestWbSample(getWbCorners(updated.start.x, updated.start.y, pos.x, pos.y));
            }
            if (e.evt && e.evt.cancelable) e.evt.preventDefault();
            return;
          }

          if (isInsideImage(pos)) {
            setPickerHover({ x: pos.x, y: pos.y, visible: true });
            requestWbSample(getWbSquareCorners(pos));
          } else {
            resetWbSample();
          }
          return;
        }

        if (isToolActive) {
          if (pos) {
            cursorPreviewPosRef.current = pos;
            setIsCursorPreviewVisible(true);
            const cursorNode = cursorPreviewRef.current;
            if (cursorNode) {
              cursorNode.position(pos);
              cursorNode.getLayer()?.batchDraw();
            }
          } else {
            setIsCursorPreviewVisible(false);
          }
        }

        if (!isDrawing.current || !isToolActive) {
          return;
        }

        if (isAiSubjectActive && previewBoxRef.current && pos) {
          const updatedBox = { ...previewBoxRef.current, end: pos };
          previewBoxRef.current = updatedBox;
          setPreviewBox(updatedBox);
          if (e.evt && e.evt.cancelable) e.evt.preventDefault();
          return;
        }

        if (isInitialDrawing && dragStartPointer.current && activeSubMask && localInitialDrawParams) {
          const stage =
            drawingStageRef.current || (e && typeof e.target?.getStage === 'function' ? e.target.getStage() : null);
          if (!stage) return;
          const pointerPos = getCanvasPointer(stage);
          if (!pointerPos) return;

          const { scale } = imageRenderSize;
          const x = pointerPos.x / scale + cropX;
          const y = pointerPos.y / scale + cropY;

          const distX = x - dragStartPointer.current.x;
          const distY = y - dragStartPointer.current.y;
          const screenThreshold = 15;
          if (Math.sqrt(distX * distX + distY * distY) < screenThreshold / (scale * effectiveZoomScale)) {
            return;
          }

          const updatedParams = { ...localInitialDrawParams };

          if (activeSubMask.type === Mask.Radial) {
            updatedParams.radiusX = Math.max(1, Math.abs(x - dragStartPointer.current.x));
            updatedParams.radiusY = Math.max(1, Math.abs(y - dragStartPointer.current.y));
          } else if (activeSubMask.type === Mask.Linear) {
            const dx = x - dragStartPointer.current.x;
            const dy = y - dragStartPointer.current.y;
            const R = Math.max(1, Math.sqrt(dx * dx + dy * dy));

            const px = -dy / R;
            const py = dx / R;
            const handleDist = Math.min(effectiveImageDimensions.width, effectiveImageDimensions.height) * 0.2;

            updatedParams.startX = dragStartPointer.current.x + px * handleDist;
            updatedParams.startY = dragStartPointer.current.y + py * handleDist;
            updatedParams.endX = dragStartPointer.current.x - px * handleDist;
            updatedParams.endY = dragStartPointer.current.y - py * handleDist;
            updatedParams.range = R;
          } else if (activeSubMask.type === Mask.Rectangle) {
            const square = !!(e.evt ?? e).shiftKey;
            const side = Math.max(Math.abs(distX), Math.abs(distY));
            const dx = square ? Math.sign(distX) * side : distX;
            const dy = square ? Math.sign(distY) * side : distY;
            updatedParams.centerX = dragStartPointer.current.x + dx / 2;
            updatedParams.centerY = dragStartPointer.current.y + dy / 2;
            updatedParams.width = Math.abs(dx);
            updatedParams.height = Math.abs(dy);
          } else if (activeSubMask.type === Mask.Pen) {
            const points: Array<PenPoint> = [...updatedParams.points];
            const last = points[points.length - 1];
            points[points.length - 1] = {
              ...last,
              outX: x - last.x,
              outY: y - last.y,
              inX: last.x - x,
              inY: last.y - y,
            };
            updatedParams.points = points;
          }

          setLocalInitialDrawParams(updatedParams);

          handlePreviewUpdate(activeSubMask.id, { parameters: updatedParams });

          const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
          if (activeId) {
            updateSubMask(activeId, { parameters: updatedParams });
          }

          if (e.evt && e.evt.cancelable) e.evt.preventDefault();
          return;
        }

        if (!pos) {
          return;
        }

        if (currentLine.current) {
          const lastPoint = currentLine.current.points[currentLine.current.points.length - 1];
          if (lastPoint) {
            const dx = pos.x - lastPoint.x;
            const dy = pos.y - lastPoint.y;
            const minDistance = Math.max(2 / effectiveZoomScale, imageRenderSize.scale);
            if (dx * dx + dy * dy < minDistance * minDistance) {
              if (e.evt && e.evt.cancelable) e.evt.preventDefault();
              return;
            }
          }

          const updatedLine = {
            ...currentLine.current,
            points: [...currentLine.current.points, pos],
          };
          currentLine.current = updatedLine;

          const activeId = isMasking ? activeMaskId : activeAiSubMaskId;

          if (isCloneOrHealActive && cloneStrokeRef.current) {
            const { scale } = imageRenderSize;
            const stroke = cloneStrokeRef.current;
            const lines = [
              ...stroke.lines,
              {
                brushSize: brushImageSpaceSize,
                feather: strokeFeather,
                points: updatedLine.points.map((p: Coord) => ({ x: p.x / scale + cropX, y: p.y / scale + cropY })),
                tool: updatedLine.tool,
              },
            ];
            setLiveCloneLines(lines);
            if (stroke.offset) {
              commitCloneLines(stroke.id, lines, stroke.offset);
            }
          } else if ((isLiquifyActive || isRetouchActive) && activeId) {
            const { scale } = imageRenderSize;

            const imageSpaceLine: DrawnLine = {
              brushSize: brushImageSpaceSize,
              feather: strokeFeather,
              flow: activeLineFlow,
              points: updatedLine.points.map((p: Coord) => ({
                x: p.x / scale + cropX,
                y: p.y / scale + cropY,
              })),
              tool: updatedLine.tool,
            };

            const existingLines = activeSubMask?.parameters?.lines ? [...activeSubMask.parameters.lines] : [];

            if (activeStrokeIndex.current !== null) {
              existingLines[activeStrokeIndex.current] = imageSpaceLine;
            } else {
              activeStrokeIndex.current = existingLines.length;
              existingLines.push(imageSpaceLine);
            }

            updateSubMask(activeId, {
              parameters: {
                ...activeSubMask?.parameters,
                lines: existingLines,
              },
            });

            triggerDirectPatch(activeId);
          } else if (activeSubMask && isBrushActive) {
            const { scale } = imageRenderSize;

            const imageSpaceLine: DrawnLine = {
              brushSize: brushImageSpaceSize,
              feather: strokeFeather,
              flow: activeLineFlow,
              points: updatedLine.points.map((p: Coord) => ({
                x: p.x / scale + cropX,
                y: p.y / scale + cropY,
              })),
              tool: updatedLine.tool,
            };

            const existingLines = activeSubMask.parameters?.lines || [];
            handlePreviewUpdate(activeSubMask.id, {
              parameters: { ...activeSubMask.parameters, lines: [...existingLines, imageSpaceLine] },
            });
          }
          if (e.evt && e.evt.cancelable) e.evt.preventDefault();
        }
      },
      [
        isGuidedPerspectiveActive,
        isCropping,
        draftGuideLine,
        getCropPointer,
        uncroppedImageRenderSize,
        mapScreenToUv,
        isToolActive,
        isWbPickerActive,
        isMixerPickerActive,
        keyPickerMaskId,
        isInitialDrawing,
        activeMaskId,
        activeAiSubMaskId,
        updateSubMask,
        onLiveMaskPreview,
        activeContainer,
        activeSubMask,
        isBrushActive,
        isCloneOrHealActive,
        isLiquifyActive,
        isRetouchActive,
        triggerDirectPatch,
        commitCloneLines,
        activeLineFlow,
        isAiSubjectActive,
        imageRenderSize,
        cropX,
        cropY,
        effectiveImageDimensions,
        brushSettings,
        strokeFeather,
        isMasking,
        localInitialDrawParams,
        brushImageSpaceSize,
        baseTool,
        getCanvasPointer,
        effectiveZoomScale,
        isInsideImage,
        requestWbSample,
        resetWbSample,
        getWbCorners,
        getWbSquareCorners,
      ],
    );

    const handleUp = useCallback(() => {
      if (!isDrawing.current) {
        return;
      }

      if (isWbPickerActive && wbDragRef.current) {
        isDrawing.current = false;
        const { start, end, isBox } = wbDragRef.current;
        wbDragRef.current = null;
        setWbBox(null);
        if (isInsideImage(end)) {
          setPickerHover({ x: end.x, y: end.y, visible: true });
        }
        applyWbPick(isBox ? getWbCorners(start.x, start.y, end.x, end.y) : getWbSquareCorners(start));
        return;
      }

      setIsMaskInteractionActive(false);

      if (isGuidedPerspectiveActive && isCropping && draftGuideLine) {
        isDrawing.current = false;
        const { p1, p2 } = draftGuideLine;
        setDraftGuideLine(null);

        const sc1 = mapUvToScreen(p1);
        const sc2 = mapUvToScreen(p2);
        const dx = sc2.x - sc1.x;
        const dy = sc2.y - sc1.y;

        if (Math.hypot(dx, dy) >= 15 / effectiveZoomScale) {
          const tan35 = Math.tan((35 * Math.PI) / 180);
          const isVert = Math.abs(dx) <= Math.abs(dy) * tan35;
          const isHoriz = Math.abs(dy) <= Math.abs(dx) * tan35;

          if (!isVert && !isHoriz) {
            toast.error(t('editor.guided.toast.angleRejected'));
            return;
          }

          const type: GuideOrientation = isVert ? 'vertical' : 'horizontal';

          setAdjustments((prev) => {
            const existingLines = prev.guidedPerspective?.lines || [];

            const existingOfSameType = existingLines.filter((l: GuideLine) => l.type === type);
            if (existingOfSameType.length >= 2) {
              toast.error(t('editor.guided.toast.maxLines'));
              return prev;
            }

            const newGuide: GuideLine = {
              id: crypto.randomUUID(),
              type,
              p1,
              p2,
            };

            const newLines = [...existingLines, newGuide];

            return {
              ...prev,
              guidedPerspective: {
                ...prev.guidedPerspective,
                enabled: newLines.length >= 2,
                lines: newLines,
                autoCrop: true,
              },
            };
          });
        }
        return;
      }

      if (isInitialDrawing && activeSubMask) {
        isDrawing.current = false;
        const activeId = isMasking ? activeMaskId : activeAiSubMaskId;

        if (activeSubMask.type === Mask.Pen) {
          if (localInitialDrawParams) updateSubMask(activeId, { parameters: localInitialDrawParams });
          setLocalInitialDrawParams(null);
          dragStartPointer.current = null;
          return;
        }

        const newParams = { ...localInitialDrawParams };
        delete newParams.isInitialDraw;
        const minDrawnSize = 10 / (imageRenderSize.scale * effectiveZoomScale);

        if (
          activeSubMask.type === Mask.Radial &&
          newParams.radiusX < minDrawnSize &&
          newParams.radiusY < minDrawnSize
        ) {
          newParams.radiusX = 100;
          newParams.radiusY = 100;
        } else if (activeSubMask.type === Mask.Linear) {
          if (!newParams.range || newParams.range < minDrawnSize) {
            const handleDist = Math.min(effectiveImageDimensions.width, effectiveImageDimensions.height) * 0.2;
            newParams.startX = dragStartPointer.current!.x + handleDist;
            newParams.startY = dragStartPointer.current!.y;
            newParams.endX = dragStartPointer.current!.x - handleDist;
            newParams.endY = dragStartPointer.current!.y;
            newParams.range = 100;
          }
        } else if (
          activeSubMask.type === Mask.Rectangle &&
          (newParams.width < minDrawnSize || newParams.height < minDrawnSize)
        ) {
          const size = Math.min(effectiveImageDimensions.width, effectiveImageDimensions.height) * 0.25;
          newParams.centerX = dragStartPointer.current!.x;
          newParams.centerY = dragStartPointer.current!.y;
          newParams.width = size;
          newParams.height = size;
        }

        updateSubMask(activeId, { parameters: newParams });
        setLocalInitialDrawParams(null);
        dragStartPointer.current = null;
        return;
      }

      if (!currentLine.current && !(isAiSubjectActive && previewBoxRef.current)) {
        return;
      }

      if (isAiSubjectActive && previewBoxRef.current) {
        const wasDrawing = isDrawing.current;
        isDrawing.current = false;
        const box = previewBoxRef.current;
        previewBoxRef.current = null;
        setPreviewBox(null);
        drawingStageRef.current = null;

        if (!wasDrawing || !box) {
          return;
        }

        const { scale } = imageRenderSize;
        const activeId = isMasking ? activeMaskId : activeAiSubMaskId;

        const startPoint = { x: box.start.x / scale + cropX, y: box.start.y / scale + cropY };
        let endPoint = { x: box.end.x / scale + cropX, y: box.end.y / scale + cropY };

        const dx = box.end.x - box.start.x;
        const dy = box.end.y - box.start.y;
        if (Math.sqrt(dx * dx + dy * dy) < 5 / effectiveZoomScale) {
          endPoint = { x: startPoint.x, y: startPoint.y };
        }

        if (activeId) {
          updateSubMask(activeId, {
            parameters: {
              ...activeSubMask?.parameters,
              startX: startPoint.x,
              startY: startPoint.y,
              endX: endPoint.x,
              endY: endPoint.y,
            },
          });
        }

        if (activeSubMask?.type === Mask.QuickEraser && onQuickErase) {
          onQuickErase(activeId, startPoint, endPoint);
        } else if (activeSubMask?.type === Mask.AiSubject && onGenerateAiMask) {
          onGenerateAiMask(activeId, startPoint, endPoint);
        }
        return;
      }

      const wasDrawing = isDrawing.current;
      isDrawing.current = false;
      const line = currentLine.current;
      currentLine.current = null;
      drawingStageRef.current = null;

      if (!wasDrawing || !line) {
        return;
      }

      const { scale } = imageRenderSize;
      const activeId = isMasking ? activeMaskId : activeAiSubMaskId;

      if (isBrushActive) {
        const imageSpaceLine: DrawnLine = {
          brushSize: brushImageSpaceSize,
          feather: strokeFeather,
          flow: activeLineFlow,
          points: line.points.map((p: Coord) => ({
            x: p.x / scale + cropX,
            y: p.y / scale + cropY,
          })),
          tool: line.tool,
        };

        const lastPoint = imageSpaceLine.points[imageSpaceLine.points.length - 1];

        if (isCloneOrHealActive && cloneStrokeRef.current) {
          const stroke = cloneStrokeRef.current;
          cloneStrokeRef.current = null;
          setLiveCloneLines(null);
          activeStrokeIndex.current = null;
          lastBrushPoint.current = lastPoint ?? null;
          if (stroke.straightFrom && lastPoint && imageSpaceLine.points.length === 1) {
            imageSpaceLine.points = interpolateLine(stroke.straightFrom, lastPoint);
          }
          const offset =
            stroke.offset ??
            getCloneOffset(getShownAiSubMask(stroke.id)?.parameters, stroke.lines, imageSpaceLine.points[0]);
          commitCloneLines(stroke.id, [...stroke.lines, imageSpaceLine], offset);
          return;
        }

        const existingLines = activeSubMask?.parameters?.lines ? [...activeSubMask.parameters.lines] : [];

        if (activeStrokeIndex.current !== null) {
          existingLines[activeStrokeIndex.current] = imageSpaceLine;
        } else {
          existingLines.push(imageSpaceLine);
        }

        updateSubMask(activeId, {
          parameters: {
            ...activeSubMask?.parameters,
            ...strokeTransformParams,
            lines: existingLines,
          },
        });

        activeStrokeIndex.current = null;

        if (lastPoint) {
          lastBrushPoint.current = lastPoint;
        }

        if (isDirectPatchActive && activeId) {
          triggerDirectPatch(activeId);
        }
      }
    }, [
      isGuidedPerspectiveActive,
      isCropping,
      draftGuideLine,
      selectedImage,
      setAdjustments,
      isInitialDrawing,
      activeAiSubMaskId,
      activeMaskId,
      activeSubMask,
      cropX,
      cropY,
      brushSettings,
      strokeFeather,
      imageRenderSize.scale,
      isAiEditing,
      isBrushActive,
      isCloneOrHealActive,
      isLiquifyActive,
      isRetouchActive,
      isDirectPatchActive,
      triggerDirectPatch,
      commitCloneLines,
      getCloneOffset,
      activeLineFlow,
      strokeTransformParams,
      isMasking,
      onGenerateAiMask,
      onQuickErase,
      updateSubMask,
      effectiveImageDimensions,
      localInitialDrawParams,
      brushImageSpaceSize,
      brushStageSize,
      baseTool,
      isWbPickerActive,
      isInsideImage,
      applyWbPick,
      getWbCorners,
      getWbSquareCorners,
      effectiveZoomScale,
    ]);

    const handleMouseEnter = useCallback(() => {
      if (isToolActive) {
        setIsCursorPreviewVisible(true);
      }
    }, [isToolActive]);

    const handleMouseLeave = useCallback(() => {
      setIsCursorPreviewVisible(false);
      if (!wbDragRef.current) {
        resetWbSample();
      }
    }, [resetWbSample]);

    useEffect(() => {
      if (!isToolActive && !isWbPickerActive) return;

      function onGlobalMove(e: MouseEvent | TouchEvent) {
        if (!isDrawing.current) return;
        handleMove(e);
      }

      function onGlobalUp() {
        if (!isDrawing.current) return;
        handleUp();
      }

      window.addEventListener('mousemove', onGlobalMove, { passive: false });
      window.addEventListener('mouseup', onGlobalUp);
      window.addEventListener('touchmove', onGlobalMove, { passive: false });
      window.addEventListener('touchcancel', onGlobalUp);
      return () => {
        window.removeEventListener('mousemove', onGlobalMove);
        window.removeEventListener('mouseup', onGlobalUp);
        window.removeEventListener('touchmove', onGlobalMove);
        window.removeEventListener('touchcancel', onGlobalUp);
      };
    }, [isToolActive, isWbPickerActive, handleMove, handleUp]);

    const handleStraightenMouseDown = (e: any) => {
      if (e.evt.button !== 0 && !e.evt.touches) {
        return;
      }

      const pos = getCropPointer(e.target.getStage());
      if (!pos) return;
      isStraightening.current = true;
      setStraightenLine({ start: pos, end: pos });
    };

    const handleStraightenMouseMove = (e: any) => {
      if (!isStraightening.current) {
        return;
      }

      const pos = getCropPointer(e.target.getStage());
      if (!pos) return;
      setStraightenLine((prev: any) => ({ ...prev, end: pos }));
      if (e.evt && e.evt.cancelable) e.evt.preventDefault();
    };

    const handleStraightenMouseUp = () => {
      if (!isStraightening.current) {
        return;
      }
      isStraightening.current = false;
      if (
        !straightenLine ||
        (straightenLine.start.x === straightenLine.end.x && straightenLine.start.y === straightenLine.end.y)
      ) {
        setStraightenLine(null);
        return;
      }

      const { start, end } = straightenLine;
      const correction = calculateStraightenAngle(end.x - start.x, end.y - start.y);

      onStraighten(correction);
      setStraightenLine(null);
    };

    const handleStraightenMouseLeave = () => {
      if (isStraightening.current) {
        isStraightening.current = false;
        setStraightenLine(null);
      }
    };

    const cropPreviewUrl = uncroppedAdjustedPreviewUrl || selectedImage.thumbnailUrl;
    const isShowingOriginal = showOriginal;

    const wbSwatchAnchor =
      isWbPickerActive && wbSample && !isShowingOriginal
        ? wbBox
          ? wbBox.end
          : pickerHover.visible
            ? pickerHover
            : null
        : null;
    const wbSwatchNorm = wbSample ? Math.max(1, wbSample.r, wbSample.g, wbSample.b) : 1;
    const wbSwatchRgb = wbSample
      ? [wbSample.r, wbSample.g, wbSample.b].map((v) => linearToSrgb8(v / wbSwatchNorm))
      : [0, 0, 0];
    const getWbSwatchShift = (isFlipped: boolean) =>
      isFlipped ? `calc(-100% - ${WB_SWATCH_OFFSET}px)` : `${WB_SWATCH_OFFSET}px`;
    const wbSwatchWhiteBalance =
      wbSample && asShotWhiteBalance
        ? isKelvinWhiteBalance
          ? wbSample
          : toRelativeWhiteBalance(asShotWhiteBalance, wbSample)
        : null;

    const currentTarget = finalPreviewUrl || selectedImage.thumbnailUrl;
    const baseIsReady = displayState.base === currentTarget && !displayState.fade;

    const visiblePatch = interactivePatch ?? (baseIsReady ? null : retainedPatchRef.current);

    useEffect(() => {
      if (baseIsReady && !interactivePatch) {
        retainedPatchRef.current = null;
      }
    }, [baseIsReady, interactivePatch]);

    const effectiveRotation = liveRotation ?? adjustments.rotation ?? 0;

    const cropImageTransforms = useMemo(() => `rotate(${effectiveRotation}deg)`, [effectiveRotation]);

    const handleRotateHandleChange = useCallback(
      (rotation: number) => setEditor({ isRotationActive: true, liveRotation: rotation }),
      [setEditor],
    );

    const handleRotateHandleEnd = useCallback(
      (rotation: number | null) => {
        setEditor({ isRotationActive: false, liveRotation: null });
        if (rotation !== null) {
          setAdjustments((prev: Adjustments) => ({ ...prev, rotation }));
        }
      },
      [setAdjustments, setEditor],
    );

    const getCropDimensions = () => {
      if (!crop || !uncroppedImageRenderSize?.width || !uncroppedImageRenderSize?.height) {
        return { width: 0, height: 0 };
      }

      const width = crop.unit === '%' ? uncroppedImageRenderSize.width * (crop.width / 100) : crop.width;
      const height = crop.unit === '%' ? uncroppedImageRenderSize.height * (crop.height / 100) : crop.height;

      return { width, height };
    };

    const effectiveCursor = useMemo(() => {
      if (isGuidedPerspectiveActive && isCropping) return 'crosshair';
      if (isRelightPickerActive) return 'crosshair';
      if (isWbPickerActive) {
        if (wbBox || pickerHover.visible) return 'none';
        return 'crosshair';
      }
      if (isMixerPickerDragging) return 'move';
      if (isMixerPickerActive || keyPickerMaskId) return pickerHover.visible ? 'none' : 'crosshair';
      if (isParametricActive) return 'crosshair';
      if (isInitialDrawing) return 'crosshair';

      if (isBrushActive) return 'none';

      if (isAiSubjectActive) return 'crosshair';

      return cursorStyle;
    }, [
      isGuidedPerspectiveActive,
      isCropping,
      isRelightPickerActive,
      keyPickerMaskId,
      isWbPickerActive,
      wbBox,
      pickerHover.visible,
      isMixerPickerDragging,
      isMixerPickerActive,
      isInitialDrawing,
      isBrushActive,
      isAiSubjectActive,
      isParametricActive,
      cursorStyle,
    ]);

    const handleMaskInteractionStart = useCallback(
      (e?: any) => {
        if (isPlaybackRunning()) pausePlayback();
        setIsMaskInteractionActive(true);
        setEditor({ isSliderDragging: true });
        const eventType = e?.evt?.type;
        if (eventType === 'touchstart') {
          setIsMaskTouchInteracting(true);
        }
      },
      [setIsMaskTouchInteracting, setEditor],
    );

    const handleMaskInteractionEnd = useCallback(() => {
      setIsMaskInteractionActive(false);
      setIsMaskTouchInteracting(false);
      setEditor({ isSliderDragging: false });
    }, [setIsMaskTouchInteracting, setEditor]);

    const toOverlayPoint = useCallback(
      (point: Coord) => ({
        x: (point.x - cropX) * imageRenderSize.scale + imageRenderSize.offsetX,
        y: (point.y - cropY) * imageRenderSize.scale + imageRenderSize.offsetY,
      }),
      [cropX, cropY, imageRenderSize.scale, imageRenderSize.offsetX, imageRenderSize.offsetY],
    );

    const currentActiveSubMaskId = activeAiSubMaskId || activeMaskId;
    const maskOpacity =
      isShowingOriginal || isSliderDragging || isMaskInteractionActive
        ? 0
        : isDirectPatchActive
          ? (hoveredMarkerId === currentActiveSubMaskId && !isCloneOrHealActive) || isMaskControlHovered
            ? 1
            : 0
          : isMaskControlHovered
            ? 0
            : 1;

    const imageBoxStyle: CSSProperties =
      imageRenderSize.width > 0 && imageRenderSize.height > 0
        ? {
            position: 'absolute',
            left: `${imageRenderSize.offsetX}px`,
            top: `${imageRenderSize.offsetY}px`,
            width: `${imageRenderSize.width}px`,
            height: `${imageRenderSize.height}px`,
            overflow: 'visible',
          }
        : {
            position: 'absolute',
            inset: '0px',
            width: '100%',
            height: '100%',
            overflow: 'visible',
          };

    return (
      <div className="relative" style={{ width: '100%', height: '100%', cursor: effectiveCursor }}>
        <div
          className="absolute inset-0 w-full h-full transition-opacity duration-200 flex items-center justify-center"
          style={{
            opacity: isCropViewVisible ? 0 : 1,
            pointerEvents: isCropViewVisible ? 'none' : 'auto',
          }}
        >
          <div
            className="opacity-100"
            style={{
              height: '100%',
              position: 'relative',
              width: '100%',
            }}
          >
            <div className="absolute inset-0 w-full h-full">
              <svg className="pointer-events-none" style={imageBoxStyle}>
                {displayState.base && (!isWgpuActive || isWgpuHandoffFading) && (
                  <image
                    href={displayState.base}
                    x="0"
                    y="0"
                    width="100%"
                    height="100%"
                    style={{
                      imageRendering: isMaxZoom ? 'pixelated' : 'auto',
                      opacity: isWgpuActive ? 0 : 1,
                      transition: isWgpuActive ? `opacity ${WGPU_HANDOFF_FADE_MS}ms ease-out` : 'none',
                    }}
                  />
                )}

                {displayState.fade && !isWgpuActive && (
                  <image
                    href={displayState.fade}
                    x="0"
                    y="0"
                    width="100%"
                    height="100%"
                    style={{
                      imageRendering: isMaxZoom ? 'pixelated' : 'auto',
                      opacity: isFadingIn ? 1 : 0,
                      transition: 'opacity 150ms ease-in-out',
                    }}
                  />
                )}

                {visiblePatch && !isWgpuActive && (
                  <image
                    href={visiblePatch.url}
                    x={`${visiblePatch.normX * 100}%`}
                    y={`${visiblePatch.normY * 100}%`}
                    width={`${visiblePatch.normW * 100}%`}
                    height={`${visiblePatch.normH * 100}%`}
                    preserveAspectRatio="none"
                    style={{ imageRendering: isMaxZoom ? 'pixelated' : 'auto' }}
                  />
                )}
              </svg>

              {displayedMaskOverlay && (
                <svg
                  className="pointer-events-none"
                  style={{ ...imageBoxStyle, opacity: maskOpacity, transition: 'opacity 300ms ease-in-out', zIndex: 3 }}
                >
                  <image
                    href={displayedMaskOverlay.url}
                    x={`${displayedMaskOverlay.region[0] * 100}%`}
                    y={`${displayedMaskOverlay.region[1] * 100}%`}
                    width={`${displayedMaskOverlay.region[2] * 100}%`}
                    height={`${displayedMaskOverlay.region[3] * 100}%`}
                    preserveAspectRatio="none"
                    style={{ imageRendering: isMaxZoom ? 'pixelated' : 'auto' }}
                  />
                </svg>
              )}

              <VideoCanvasOverlay
                style={imageBoxStyle}
                imageWidth={imageRenderSize.width}
                imageHeight={imageRenderSize.height}
                transformScale={transformScale}
                setIsMaskHovered={setIsMaskHovered}
              />
            </div>
          </div>
        </div>

        <div
          className="absolute inset-0 w-full h-full flex items-center justify-center transition-opacity duration-200"
          style={{
            opacity: isCropViewVisible ? 1 : 0,
            pointerEvents: isCropViewVisible ? 'auto' : 'none',
          }}
        >
          {cropPreviewUrl && uncroppedImageRenderSize && (
            <div
              style={{
                height: uncroppedImageRenderSize.height,
                overflow: 'hidden',
                position: 'relative',
                width: uncroppedImageRenderSize.width,
              }}
            >
              <img
                alt="Crop preview"
                ref={cropImageRef}
                src={cropPreviewUrl}
                style={{
                  display: 'block',
                  width: `${uncroppedImageRenderSize.width}px`,
                  height: `${uncroppedImageRenderSize.height}px`,
                  objectFit: 'contain',
                  transform: cropImageTransforms,
                  imageRendering: isMaxZoom ? 'pixelated' : 'auto',
                }}
              />
            </div>
          )}
        </div>

        {overlayRoot &&
          createPortal(
            <>
              <div
                className="absolute inset-0 transition-opacity duration-200"
                style={{ opacity: isCropViewVisible ? 0 : 1, pointerEvents: 'none' }}
              >
                {(isMasking ||
                  isAiEditing ||
                  isWbPickerActive ||
                  isMixerPickerActive ||
                  showRelightLights ||
                  showCenterMarker) &&
                  viewportWidth > 0 &&
                  viewportHeight > 0 &&
                  imageRenderSize.width > 0 &&
                  imageRenderSize.height > 0 && (
                    <div
                      ref={maskStageWrapperRef}
                      style={{
                        position: 'absolute',
                        inset: 0,
                        cursor: effectiveCursor,
                        touchAction: 'none',
                        userSelect: 'none',
                        pointerEvents: isCropViewVisible ? 'none' : 'auto',
                        opacity: isShowingOriginal ? 0 : 1,
                        transition: 'opacity 150ms ease-in-out',
                        WebkitMaskComposite: 'source-in',
                        maskComposite: 'intersect',
                      }}
                    >
                      <Stage
                        width={viewportWidth}
                        height={viewportHeight}
                        onMouseDown={handleStart}
                        onDblClick={isMixerPickerActive ? resetMixerPick : undefined}
                        onTouchStart={handleStart}
                        onMouseEnter={handleMouseEnter}
                        onMouseLeave={handleMouseLeave}
                        onMouseMove={handleMove}
                        onTouchMove={handleMove}
                        onMouseUp={handleUp}
                        onTouchEnd={handleUp}
                      >
                        <Layer listening={!showOriginal}>
                          <Group ref={setMaskViewGroup}>
                            <MaskTrackArea
                              container={maskContainer}
                              list={isMasking ? 'masks' : 'aiPatches'}
                              warp={maskTrackWarp}
                              frame={effectiveImageDimensions}
                              cropX={cropX}
                              cropY={cropY}
                              scale={imageRenderSize.scale}
                              zoomScale={effectiveZoomScale}
                              hidden={isShowingOriginal}
                              disabled={isToolActive}
                              getPointer={getCanvasPointer}
                              setIsMaskHovered={setIsMaskHovered}
                            />
                            {(isMasking || isAiEditing) &&
                              activeContainer &&
                              sortedSubMasks.map((subMask: SubMask) => {
                                const activeId = isMasking ? activeMaskId : activeAiSubMaskId;
                                const renderSubMask =
                                  subMask.id === activeId && localInitialDrawParams
                                    ? { ...subMask, parameters: localInitialDrawParams }
                                    : (warpedSubMasks?.get(subMask.id) ?? subMask);

                                const isDirectPatch =
                                  renderSubMask.type === Mask.Clone ||
                                  renderSubMask.type === Mask.Heal ||
                                  renderSubMask.type === Mask.Liquify ||
                                  renderSubMask.type === Mask.Retouch;

                                const isThisSubMaskActive = renderSubMask.id === activeId;
                                const isActivelyDrawingThis = isThisSubMaskActive && isDrawing.current;
                                const isHoveringThisMarker = hoveredMarkerId === renderSubMask.id;

                                let showBrushStrokes = true;
                                if (isDirectPatch) {
                                  showBrushStrokes =
                                    isActivelyDrawingThis ||
                                    isHoveringThisMarker ||
                                    (isThisSubMaskActive && isMaskControlHovered) ||
                                    (isThisSubMaskActive &&
                                      (renderSubMask.type === Mask.Liquify || renderSubMask.type === Mask.Retouch));
                                }

                                return (
                                  <MaskOverlay
                                    adjustments={adjustments}
                                    imageHeight={effectiveImageDimensions.height}
                                    imageWidth={effectiveImageDimensions.width}
                                    isSelected={renderSubMask.id === activeId}
                                    isToolActive={isToolActive}
                                    showBrushStrokes={showBrushStrokes}
                                    key={renderSubMask.id}
                                    onMaskInteractionEnd={handleMaskInteractionEnd}
                                    onMaskInteractionStart={handleMaskInteractionStart}
                                    onMaskMouseEnter={() => !isToolActive && setIsMaskHovered(true)}
                                    onMaskMouseLeave={() => !isToolActive && setIsMaskHovered(false)}
                                    onPreviewUpdate={handlePreviewUpdate}
                                    onSelect={() =>
                                      isMasking ? onSelectMask(renderSubMask.id) : onSelectAiSubMask(renderSubMask.id)
                                    }
                                    onUpdate={updateSubMask}
                                    scale={imageRenderSize.scale}
                                    subMask={renderSubMask}
                                    getPointer={getCanvasPointer}
                                    zoomScale={effectiveZoomScale}
                                  />
                                );
                              })}

                            {previewBox && (
                              <Rect
                                x={Math.min(previewBox.start.x, previewBox.end.x)}
                                y={Math.min(previewBox.start.y, previewBox.end.y)}
                                width={Math.max(0.1, Math.abs(previewBox.end.x - previewBox.start.x))}
                                height={Math.max(0.1, Math.abs(previewBox.end.y - previewBox.start.y))}
                                stroke="#0ea5e9"
                                strokeWidth={2}
                                dash={[4, 4]}
                                listening={false}
                              />
                            )}
                            {isWbPickerActive && wbBox && (
                              <SampleOutline
                                x={Math.min(wbBox.start.x, wbBox.end.x)}
                                y={Math.min(wbBox.start.y, wbBox.end.y)}
                                width={Math.max(0.1, Math.abs(wbBox.end.x - wbBox.start.x))}
                                height={Math.max(0.1, Math.abs(wbBox.end.y - wbBox.start.y))}
                                zoomScale={effectiveZoomScale}
                                dashed
                              />
                            )}
                            {pickerHover.visible &&
                              ((isWbPickerActive && !wbBox) ||
                                (isMixerPickerActive && !isMixerPickerDragging) ||
                                keyPickerMaskId) && (
                                <SampleOutline
                                  x={pickerHover.x - sampleSquareStage / 2}
                                  y={pickerHover.y - sampleSquareStage / 2}
                                  width={sampleSquareStage}
                                  height={sampleSquareStage}
                                  zoomScale={effectiveZoomScale}
                                />
                              )}
                            {showRelightLights && (
                              <RelightLights
                                lights={adjustments.relightLights || []}
                                activeId={activeRelightLightId}
                                basis={relightBasis}
                                zoomScale={effectiveZoomScale}
                                toCanvas={mapRelightUvToCanvas}
                                onSelect={(id) => setEditor({ activeRelightLightId: id })}
                                onMove={moveRelightLight}
                                onAim={aimRelightLight}
                                onDragStateChange={(isDragging) => setEditor({ isSliderDragging: isDragging })}
                                onHoverChange={setIsMaskHovered}
                                onTouchInteraction={() => setIsMaskTouchInteracting(true)}
                              />
                            )}
                            {showCenterMarker && centerMarkerConfig && (
                              <CenterMarkerShape
                                pos={centerMarkerPos}
                                imageWidth={imageRenderSize.width}
                                imageHeight={imageRenderSize.height}
                                {...centerMarkerConfig.getContour(adjustments)}
                                zoomScale={effectiveZoomScale}
                                onMove={setCenterMarker}
                                onReset={() => setCenterMarker(null)}
                                onDragStateChange={(isDragging) => setEditor({ isSliderDragging: isDragging })}
                                onHoverChange={setIsMaskHovered}
                                onTouchInteraction={() => setIsMaskTouchInteracting(true)}
                              />
                            )}
                            {isBrushActive && isCursorPreviewVisible && (
                              <Circle
                                {...(brushCursorPreview.colorStops
                                  ? {
                                      fillRadialGradientColorStops: brushCursorPreview.colorStops,
                                      fillRadialGradientEndPoint: { x: 0, y: 0 },
                                      fillRadialGradientEndRadius: brushCursorPreview.radius,
                                      fillRadialGradientStartPoint: { x: 0, y: 0 },
                                      fillRadialGradientStartRadius: 0,
                                    }
                                  : { fill: brushCursorPreview.fill })}
                                {...(isCloneOrHealActive && {
                                  stroke: 'white',
                                  strokeWidth: 1.5 / effectiveZoomScale,
                                })}
                                listening={false}
                                perfectDrawEnabled={false}
                                radius={brushCursorPreview.radius}
                                ref={cursorPreviewRef}
                                x={cursorPreviewPosRef.current.x}
                                y={cursorPreviewPosRef.current.y}
                              />
                            )}
                          </Group>
                        </Layer>
                      </Stage>
                    </div>
                  )}

                <div
                  ref={contentLayerRef}
                  className="absolute left-0 top-0 w-full h-full origin-top-left pointer-events-none"
                >
                  {!isDrawing.current &&
                    directPatchMarkers.map((m) => {
                      const left = (m.cx - cropX) * imageRenderSize.scale + imageRenderSize.offsetX;
                      const top = (m.cy - cropY) * imageRenderSize.scale + imageRenderSize.offsetY;

                      return (
                        <div
                          key={`html-marker-${m.id}`}
                          className="absolute pointer-events-auto flex items-center justify-center cursor-pointer"
                          style={{
                            left,
                            top,
                            transform: `translate(-50%, -50%) scale(${1 / effectiveZoomScale})`,
                            transformOrigin: 'center',
                          }}
                          onMouseEnter={() => {
                            setHoveredMarkerId(m.id);
                            setIsMaskHovered(true);
                          }}
                          onMouseLeave={() => {
                            setHoveredMarkerId(null);
                            setIsMaskHovered(false);
                          }}
                          onPointerDown={(e) => {
                            e.stopPropagation();
                          }}
                          onClick={(e) => {
                            e.stopPropagation();
                            if (m.isAi) {
                              if (onSelectAiPatchContainer) onSelectAiPatchContainer(m.containerId);
                              onSelectAiSubMask(m.id);
                            } else {
                              if (onSelectMaskContainer) onSelectMaskContainer(m.containerId);
                              onSelectMask(m.id);
                            }
                          }}
                        >
                          <div className="p-1.5 rounded-full shadow-md transition-transform hover:scale-110 bg-surface/70 text-text-primary shadow-black/20">
                            <PatchMarkerIcon type={m.type} isLoading={m.isLoading} />
                          </div>
                        </div>
                      );
                    })}

                  {isCloneOrHealActive && activeSubMask && !isShowingOriginal && (
                    <CloneSourceOverlay
                      lines={liveCloneLines ?? activeSubMask.parameters?.lines ?? []}
                      source={
                        activeSubMask.parameters?.sourceX !== undefined &&
                        activeSubMask.parameters?.sourceY !== undefined
                          ? { x: activeSubMask.parameters.sourceX, y: activeSubMask.parameters.sourceY }
                          : null
                      }
                      isDrawing={liveCloneLines !== null}
                      isLoading={isActivePatchLoading}
                      imageScale={imageRenderSize.scale}
                      zoom={effectiveZoomScale}
                      toScreen={toOverlayPoint}
                      onSourceDrag={handleCloneSourceDrag}
                      onDragStateChange={(isDragging) => setEditor({ isSliderDragging: isDragging })}
                      onSourceDragEnd={handleCloneSourceDragEnd}
                      tooltip={t('editor.ai.cloneHeal.dragSource')}
                    />
                  )}
                  <AnimatePresence>
                    {wbSwatchAnchor && wbSample && (
                      <div
                        key="wbSwatch"
                        style={{
                          position: 'absolute',
                          left: imageRenderSize.offsetX + wbSwatchAnchor.x,
                          top: imageRenderSize.offsetY + wbSwatchAnchor.y,
                          transformOrigin: '0 0',
                          transform: `scale(${1 / effectiveZoomScale})`,
                          pointerEvents: 'none',
                          zIndex: 5,
                        }}
                      >
                        <div
                          className="transition-transform duration-150 ease-out"
                          style={{
                            transform: `translate(${getWbSwatchShift(wbSwatchAnchor.x > imageRenderSize.width * 0.75)}, ${getWbSwatchShift(
                              wbSwatchAnchor.y > imageRenderSize.height * 0.75,
                            )})`,
                          }}
                        >
                          <motion.div
                            animate={{ opacity: 1, scale: 1 }}
                            className="flex items-center gap-2 p-2 rounded-lg bg-surface/95 backdrop-blur-md shadow-xl text-xs text-text-primary whitespace-nowrap"
                            exit={{ opacity: 0, scale: 0.95 }}
                            initial={{ opacity: 0, scale: 0.95 }}
                            transition={{ duration: 0.1, ease: 'easeOut' }}
                          >
                            <div
                              className="w-6 h-6 rounded-sm ring-1 ring-black/20"
                              style={{ backgroundColor: `rgb(${wbSwatchRgb.join(', ')})` }}
                            />
                            <div className="flex flex-col gap-0.5 font-mono tabular-nums">
                              <span className="text-text-secondary">
                                R {wbSwatchRgb[0]} G {wbSwatchRgb[1]} B {wbSwatchRgb[2]}
                              </span>
                              {wbSwatchWhiteBalance && (
                                <span className="flex gap-1">
                                  <span>{t('adjustments.color.temperature')}</span>
                                  <span>{`${Math.round(wbSwatchWhiteBalance.temperature)}${isKelvinWhiteBalance ? 'K' : ''}`}</span>
                                  <span className="ml-1">{t('adjustments.color.tint')}</span>
                                  <span>{Math.round(wbSwatchWhiteBalance.tint)}</span>
                                </span>
                              )}
                            </div>
                          </motion.div>
                        </div>
                      </div>
                    )}
                  </AnimatePresence>
                </div>
              </div>

              {cropPreviewUrl && cropRect && (
                <div
                  className="absolute inset-0 transition-opacity duration-200"
                  style={{ opacity: isCropViewVisible ? 1 : 0, pointerEvents: 'none' }}
                >
                  <CropRotateArea
                    enabled={isCropViewVisible && !isStraightenActive && !isGuidedPerspectiveActive}
                    rotation={effectiveRotation}
                    onRotate={handleRotateHandleChange}
                    onRotateEnd={handleRotateHandleEnd}
                  >
                    <div
                      ref={cropWrapperRef}
                      className="absolute"
                      style={{ pointerEvents: isCropViewVisible ? 'auto' : 'none' }}
                      onPointerDownCapture={(e) => {
                        if (e.button !== 0) {
                          e.stopPropagation();
                        }
                      }}
                      onMouseDownCapture={(e) => {
                        if (e.button !== 0) {
                          e.stopPropagation();
                        }
                      }}
                      onFocus={(e) => (e.target as HTMLElement).blur()}
                    >
                      <ReactCrop
                        aspect={
                          resolveAspectRatio(
                            adjustments.aspectRatio,
                            selectedImage,
                            adjustments.orientationSteps || 0,
                          ) ?? undefined
                        }
                        crop={crop ?? undefined}
                        onChange={setCrop}
                        onComplete={handleCropComplete}
                        ruleOfThirds={false}
                        style={{ display: 'block' }}
                        renderSelectionAddon={() => {
                          const { width, height } = getCropDimensions();
                          if (width <= 0 || height <= 0) {
                            return null;
                          }
                          const showDenseGrid = isRotationActive && !isStraightenActive && !isGuidedPerspectiveActive;
                          const currentOverlayMode =
                            isRotationActive || isStraightenActive || isGuidedPerspectiveActive
                              ? 'none'
                              : overlayMode || 'none';
                          return (
                            <CompositionOverlays
                              width={width}
                              height={height}
                              mode={currentOverlayMode}
                              rotation={overlayRotation || 0}
                              denseVisible={showDenseGrid}
                            />
                          );
                        }}
                      >
                        <div ref={cropSizerRef} />
                      </ReactCrop>
                    </div>
                  </CropRotateArea>

                  {(isStraightenActive ||
                    isGuidedPerspectiveActive ||
                    (adjustments.guidedPerspective?.lines && adjustments.guidedPerspective.lines.length > 0)) &&
                    viewportWidth > 0 &&
                    viewportHeight > 0 && (
                      <div
                        ref={cropStageWrapperRef}
                        className="absolute inset-0"
                        style={{
                          pointerEvents:
                            isCropViewVisible && (isStraightenActive || isGuidedPerspectiveActive) ? 'auto' : 'none',
                          touchAction: 'none',
                        }}
                      >
                        <Stage
                          width={viewportWidth}
                          height={viewportHeight}
                          onMouseDown={isStraightenActive ? handleStraightenMouseDown : handleStart}
                          onTouchStart={isStraightenActive ? handleStraightenMouseDown : handleStart}
                          onMouseLeave={isStraightenActive ? handleStraightenMouseLeave : handleMouseLeave}
                          onMouseMove={isStraightenActive ? handleStraightenMouseMove : handleMove}
                          onTouchMove={isStraightenActive ? handleStraightenMouseMove : handleMove}
                          onMouseUp={isStraightenActive ? handleStraightenMouseUp : handleUp}
                          onTouchEnd={isStraightenActive ? handleStraightenMouseUp : handleUp}
                          style={{
                            cursor: isGuidedPerspectiveActive || isStraightenActive ? 'crosshair' : 'default',
                          }}
                        >
                          <Layer>
                            <Group ref={setCropViewGroup}>
                              {straightenLine && (
                                <Line
                                  dash={[4, 4]}
                                  listening={false}
                                  points={[
                                    straightenLine.start.x,
                                    straightenLine.start.y,
                                    straightenLine.end.x,
                                    straightenLine.end.y,
                                  ]}
                                  stroke="#0ea5e9"
                                  strokeWidth={2}
                                  strokeScaleEnabled={false}
                                />
                              )}

                              {(localDragLines || adjustments.guidedPerspective?.lines || []).map((line: any) => {
                                const sc1 = mapUvToScreen(line.p1);
                                const sc2 = mapUvToScreen(line.p2);
                                return (
                                  <Group key={line.id}>
                                    <Line
                                      points={[sc1.x, sc1.y, sc2.x, sc2.y]}
                                      stroke="#3b82f6"
                                      strokeWidth={2}
                                      strokeScaleEnabled={false}
                                      hitStrokeWidth={12}
                                      dash={[6, 4]}
                                      opacity={isGuidedPerspectiveActive ? 1 : 0.75}
                                    />
                                    {isGuidedPerspectiveActive && (
                                      <>
                                        <Circle
                                          x={sc1.x}
                                          y={sc1.y}
                                          radius={6 / effectiveZoomScale}
                                          fill="#ffffff"
                                          stroke="#3b82f6"
                                          strokeWidth={2}
                                          strokeScaleEnabled={false}
                                          draggable
                                          onMouseDown={(e) => {
                                            e.cancelBubble = true;
                                          }}
                                          onTouchStart={(e) => {
                                            e.cancelBubble = true;
                                          }}
                                          onDragMove={(e) => {
                                            const newUv = mapScreenToUv(e.target.x(), e.target.y());
                                            const baseLines = localDragLines || adjustments.guidedPerspective!.lines;
                                            setLocalDragLines(
                                              baseLines.map((l: any) => (l.id === line.id ? { ...l, p1: newUv } : l)),
                                            );
                                          }}
                                          onDragEnd={() => {
                                            if (localDragLines) {
                                              setAdjustments((prev) => ({
                                                ...prev,
                                                guidedPerspective: {
                                                  ...prev.guidedPerspective,
                                                  lines: localDragLines,
                                                  enabled: localDragLines.length >= 2,
                                                  autoCrop: true,
                                                },
                                              }));
                                              setLocalDragLines(null);
                                            }
                                          }}
                                        />
                                        <Circle
                                          x={sc2.x}
                                          y={sc2.y}
                                          radius={6 / effectiveZoomScale}
                                          fill="#ffffff"
                                          stroke="#3b82f6"
                                          strokeWidth={2}
                                          strokeScaleEnabled={false}
                                          draggable
                                          onMouseDown={(e) => {
                                            e.cancelBubble = true;
                                          }}
                                          onTouchStart={(e) => {
                                            e.cancelBubble = true;
                                          }}
                                          onDragMove={(e) => {
                                            const newUv = mapScreenToUv(e.target.x(), e.target.y());
                                            const baseLines = localDragLines || adjustments.guidedPerspective!.lines;
                                            setLocalDragLines(
                                              baseLines.map((l: any) => (l.id === line.id ? { ...l, p2: newUv } : l)),
                                            );
                                          }}
                                          onDragEnd={() => {
                                            if (localDragLines) {
                                              setAdjustments((prev) => ({
                                                ...prev,
                                                guidedPerspective: {
                                                  ...prev.guidedPerspective,
                                                  lines: localDragLines,
                                                  enabled: localDragLines.length >= 2,
                                                  autoCrop: true,
                                                },
                                              }));
                                              setLocalDragLines(null);
                                            }
                                          }}
                                        />
                                      </>
                                    )}
                                  </Group>
                                );
                              })}

                              {draftGuideLine && (
                                <Line
                                  points={[
                                    mapUvToScreen(draftGuideLine.p1).x,
                                    mapUvToScreen(draftGuideLine.p1).y,
                                    mapUvToScreen(draftGuideLine.p2).x,
                                    mapUvToScreen(draftGuideLine.p2).y,
                                  ]}
                                  stroke="#3b82f6"
                                  strokeWidth={2}
                                  strokeScaleEnabled={false}
                                  dash={[4, 4]}
                                />
                              )}
                            </Group>
                          </Layer>
                        </Stage>
                      </div>
                    )}
                </div>
              )}
            </>,
            overlayRoot,
          )}
      </div>
    );
  },
);

export default ImageCanvas;
