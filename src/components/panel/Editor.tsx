import {
  type RefObject,
  useState,
  useEffect,
  useRef,
  useCallback,
  useMemo,
  useLayoutEffect,
  useImperativeHandle,
} from 'react';
import { Crop, PercentCrop } from 'react-image-crop';
import { Loader2 } from 'lucide-react';
import clsx from 'clsx';
import { invoke } from '@tauri-apps/api/core';

import { getFitRenderSize, ImageDimensions, RenderSize, useImageRenderSize } from '../../hooks/useImageRenderSize';
import {
  Adjustments,
  AiPatch,
  CropGeometry,
  MaskContainer,
  INITIAL_ADJUSTMENTS,
  isSameCropGeometry,
  omitTonalAdjustments,
  pickCropGeometry,
} from '../../utils/adjustments';
import { useShallow } from 'zustand/react/shallow';
import { prepareAdjustmentsPayload } from '../../utils/backendPayload';
import {
  calculateCenteredCrop,
  getOrientedDimensions,
  isCropWithinBounds,
  calculateStraightenAngle,
  calculateAutoCropForRotation,
  fitCropTowards,
  moveCropInsideBounds,
  zoomCrop,
  normalizeCropChange,
} from '../../utils/cropUtils';
import EditorToolbar from './editor/EditorToolbar';
import CompareExitButton from './editor/CompareExitButton';
import ImageCanvas, { ImageRegion, MaskOverlayImage } from './editor/ImageCanvas';
import SpeedEditOverlay from './editor/overlays/SpeedEditOverlay';
import WatermarkCanvasOverlay, { useWatermarkFitFrame } from './editor/overlays/WatermarkPlacer';
import { Mask, SubMask } from '../../types/masks';
import { CompareView } from '../../types/settings';
import { Panel } from '../../types/ui';
import { TransformState } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { cancelCanvasTool, croppedImageSize, useEditorStore, WgpuPhase } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { usableActivePanel, useUIStore } from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import {
  displayContent,
  shownContent,
  useCutoutView,
  useEditHistory,
  useMaskFrameRevision,
  useMaskFrameTime,
  useProgramCanvas,
  useVideoPlaying,
} from '../../store/videoIntegration';
import ViewerModePill from '../video/ViewerModePill';
import { useAiMasking } from '../../hooks/useAiMasking';
import { useMaskAnchoring } from '../../hooks/useMaskAnchoring';
import { useEditorActions, withRotation } from '../../hooks/useEditorActions';
import { clickZoomTarget, interpretWheel, movedBeyondClick } from '../../utils/canvasControls';
import { getVisibleImageRegion } from '../../utils/previewResolution';
import { getDevicePixelRatio } from '../../utils/displayScale';

const parseRgb = (rgbStr: string): [number, number, number, number] => {
  const match = rgbStr.match(/[\d.]+/g);
  if (match && match.length >= 3) {
    return [parseFloat(match[0]) / 255, parseFloat(match[1]) / 255, parseFloat(match[2]) / 255, 1.0];
  }
  return [0, 0, 0, 1.0];
};

const NEUTRAL_GREY_RGB: [number, number, number, number] = [128 / 255, 128 / 255, 128 / 255, 1.0];

const NO_DIVIDER = { splitLine: 0, splitHandle: 0, splitColor: [0, 0, 0, 0] };
const NO_SPLIT = { splitOrigin: [0, 0], splitNormal: [0, 0], splitOffset: [0, 0], ...NO_DIVIDER };

const CHECKER_CELL = 8;

const MASK_OVERLAY_MARGIN = 0.1;

interface MaskOverlayView {
  width: number;
  height: number;
  scale: number;
  origin: [number, number];
  region: ImageRegion;
}

const containsRegion = ([x, y, w, h]: ImageRegion, [ix, iy, iw, ih]: ImageRegion, tolerance = 1e-3) =>
  ix >= x - tolerance && iy >= y - tolerance && ix + iw <= x + w + tolerance && iy + ih <= y + h + tolerance;

const withClientXShift = <T extends object>(event: T, shift: number): T =>
  new Proxy(event, {
    get: (target, key) => {
      if (key === 'clientX') return (target as { clientX: number }).clientX + shift;
      const value = Reflect.get(target, key);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });

const checkCropValid = (pixelCrop: Partial<Crop>, imageW: number, imageH: number, rotation: number) => {
  if (pixelCrop.x === undefined || pixelCrop.y === undefined || !pixelCrop.width || !pixelCrop.height) {
    return false;
  }

  const cx = imageW / 2;
  const cy = imageH / 2;
  const rad = (-rotation * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);

  const pts = [
    { x: pixelCrop.x, y: pixelCrop.y },
    { x: pixelCrop.x + pixelCrop.width, y: pixelCrop.y },
    { x: pixelCrop.x, y: pixelCrop.y + pixelCrop.height },
    { x: pixelCrop.x + pixelCrop.width, y: pixelCrop.y + pixelCrop.height },
  ];

  for (let i = 0; i < 4; i++) {
    const p = pts[i];
    const nx = cos * (p.x - cx) - sin * (p.y - cy) + cx;
    const ny = sin * (p.x - cx) + cos * (p.y - cy) + cy;
    if (nx < -1 || nx > imageW + 1 || ny < -1 || ny > imageH + 1) {
      return false;
    }
  }
  return true;
};

interface SplitDividerProps {
  boundsRef: React.Ref<HTMLDivElement>;
  /** The GPU draws the line in the same frame as the split; this one then only takes the drag. */
  isDrawnNatively: boolean;
  isVertical: boolean;
  position: number;
  onPositionChange(position: number): void;
}

function SplitDivider({ boundsRef, isDrawnNatively, isVertical, position, onPositionChange }: SplitDividerProps) {
  const updatePosition = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const rect = e.currentTarget.parentElement!.getBoundingClientRect();
      const fraction = isVertical ? (e.clientX - rect.left) / rect.width : (e.clientY - rect.top) / rect.height;
      onPositionChange(Math.min(1, Math.max(0, fraction)));
    },
    [isVertical, onPositionChange],
  );

  return (
    <div ref={boundsRef} className="absolute pointer-events-none z-20">
      <div
        data-split-divider
        className={clsx(
          'absolute flex items-center justify-center pointer-events-auto touch-none group',
          isVertical
            ? 'inset-y-0 w-8 -translate-x-1/2 cursor-col-resize'
            : 'inset-x-0 h-8 -translate-y-1/2 cursor-row-resize',
        )}
        style={isVertical ? { left: `${position * 100}%` } : { top: `${position * 100}%` }}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          updatePosition(e);
        }}
        onPointerMove={(e) => {
          if (e.currentTarget.hasPointerCapture(e.pointerId)) updatePosition(e);
        }}
      >
        <div
          className={clsx(
            'absolute bg-accent/80 shadow-[0_0_3px_rgba(0,0,0,0.5)]',
            isVertical ? 'inset-y-0 w-0.5' : 'inset-x-0 h-0.5',
            isDrawnNatively && 'opacity-0',
          )}
        />
        <div
          className={clsx(
            'relative shrink-0 w-4 h-4 rounded-full bg-accent shadow-md transition-transform group-hover:scale-110 group-active:scale-125',
            isDrawnNatively && 'opacity-0',
          )}
        />
      </div>
    </div>
  );
}

interface WgpuRenderState {
  useWgpuRenderer: boolean | undefined;
  path: string | null;
  isReady: boolean;
  wgpuPhase: WgpuPhase;
  isCropping: boolean;
  uncroppedAdjustedPreviewUrl: string | null;
  showOriginal: boolean;
  compareView: CompareView;
  splitPosition: number;
  isReferenceCompare: boolean;
  accent: [number, number, number, number];
  bgPrimary: [number, number, number, number];
  bgSecondary: [number, number, number, number];
  checker: boolean;
}

interface EditorProps {
  onBackToLibrary(): void;
  onContextMenu(event: any): void;
  onImageSelect?(path: string, event?: any): void;
  transformWrapperRef: any;
  wgpuBackgroundRef: RefObject<HTMLDivElement | null>;
}

export default function Editor({
  onBackToLibrary,
  onContextMenu,
  onImageSelect,
  transformWrapperRef,
  wgpuBackgroundRef,
}: EditorProps) {
  const appSettings = useSettingsStore((s) => s.appSettings);
  const osPlatform = useSettingsStore((s) => s.osPlatform);
  const isFullScreen = useUIStore((s) => s.isFullScreen);
  const activePanel = useUIStore(usableActivePanel);
  const isInstantTransition = useUIStore((s) => s.isInstantTransition);
  const isLoading = useLibraryStore((s) => s.isViewLoading);
  const selectedImage = useEditorStore((s) => s.selectedImage);
  const adjustments = useEditorStore(useShallow((s) => omitTonalAdjustments(s.adjustments)));
  const finalPreviewUrl = useEditorStore((s) => s.finalPreviewUrl);
  const uncroppedAdjustedPreviewUrl = useEditorStore((s) => s.uncroppedAdjustedPreviewUrl);
  const showOriginal = useEditorStore((s) => s.showOriginal);
  const compareView = useEditorStore((s) => s.compareView);
  const splitPosition = useEditorStore((s) => s.splitPosition);
  const originalPreview = useEditorStore((s) => s.originalPreview);
  const isSliderDragging = useEditorStore((s) => s.isSliderDragging);
  const targetZoom = useEditorStore((s) => s.zoom);
  const originalSize = useEditorStore((s) => s.originalSize);
  const isRotationActive = useEditorStore((s) => s.isRotationActive);
  const overlayMode = useEditorStore((s) => s.overlayMode);
  const overlayRotation = useEditorStore((s) => s.overlayRotation);
  const isStraightenActive = useEditorStore((s) => s.isStraightenActive);
  const isWbPickerActive = useEditorStore((s) => s.isWbPickerActive);
  const isRelightPickerActive = useEditorStore((s) => s.isRelightPickerActive);
  const isMixerPickerActive = useEditorStore((s) => s.mixerPickerProperty !== null);
  const isKeyPickerActive = useEditorStore((s) => s.keyPickerMaskId !== null);
  const liveRotation = useEditorStore((s) => s.liveRotation);
  const brushSettings = useEditorStore((s) => s.brushSettings);
  const activeMaskContainerId = useEditorStore((s) => s.activeMaskContainerId);
  const activeMaskId = useEditorStore((s) => s.activeMaskId);
  const activeAiPatchContainerId = useEditorStore((s) => s.activeAiPatchContainerId);
  const activeAiSubMaskId = useEditorStore((s) => s.activeAiSubMaskId);
  const isMaskControlHovered = useEditorStore((s) => s.isMaskControlHovered);
  const wgpuPhase = useEditorStore((s) => s.wgpuPhase);

  const setEditor = useEditorStore((s) => s.setEditor);
  const toggleFullScreen = useUIStore((s) => s.toggleFullScreen);
  const editHistory = useEditHistory();

  const isAndroid = osPlatform === 'android';

  const { handleGenerateAiMask, handleQuickErase, handleStampSource } = useAiMasking();
  const { setAdjustments, toggleCompare, selectCompareMode, handleZoomChange } = useEditorActions();

  const [crop, setCrop] = useState<Crop | null>(null);
  const prevCropParams = useRef<any>(null);
  const lastValidCropRef = useRef<PercentCrop | null>(null);
  const cropResizeStartRef = useRef<PercentCrop | null>(null);

  const [isMaskHovered, setIsMaskHovered] = useState(false);
  const [isMaskTouchInteracting, setIsMaskTouchInteracting] = useState(false);
  const [isLoaderVisible, setIsLoaderVisible] = useState(false);
  const [showExifDateView, setShowExifDateView] = useState(false);
  const [maskOverlay, setMaskOverlay] = useState<MaskOverlayImage | null>(null);
  const [transformScale, setTransformScale] = useState(1);

  const [isShiftPressed, setIsShiftPressed] = useState(false);
  const [straightenDragLine, setStraightenDragLine] = useState<{
    start: { x: number; y: number };
    end: { x: number; y: number };
  } | null>(null);
  const straightenDragStartRef = useRef<{ x: number; y: number } | null>(null);
  const straightenDragCurrentRef = useRef<{ x: number; y: number } | null>(null);
  const isStraightenDraggingRef = useRef(false);

  const imageContainerRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const originalPaneRef = useRef<HTMLDivElement>(null);
  const originalContentRef = useRef<HTMLDivElement>(null);
  const originalClipRef = useRef<HTMLDivElement>(null);
  const splitBoundsRef = useRef<HTMLDivElement>(null);
  const splitLayoutRef = useRef<{ view: CompareView; position: number }>({ view: 'off', position: 0.5 });
  const transformStateRef = useRef<TransformState>({ scale: 1, positionX: 0, positionY: 0 });
  const viewTransformListenersRef = useRef(new Set<(state: TransformState) => void>());
  const [overlayRoot, setOverlayRoot] = useState<HTMLDivElement | null>(null);
  const [isPanningState, setIsPanningState] = useState(false);
  const isClickAnimating = useRef(false);
  const clickAnimationTime = 250;
  const zoomDebounceTimeoutRef = useRef<number | null>(null);
  const mouseDownPos = useRef<{ x: number; y: number } | null>(null);
  const savedZoomState = useRef<{ scale: number; positionX: number; positionY: number } | null>(null);
  const focalPointRef = useRef({ x: 0.5, y: 0.5 });
  const isTransitioningRef = useRef(false);
  const [toolbarOverflowVisible, setToolbarOverflowVisible] = useState(!isFullScreen);
  const isGeneratingOverlayRef = useRef(false);
  const pendingOverlayRequestRef = useRef<any>(null);
  const lastOverlayRequestRef = useRef<any>(null);
  const maskOverlayViewRef = useRef<MaskOverlayView | null>(null);
  const refreshMaskOverlayRef = useRef<() => void>(() => {});
  const animationFrameId = useRef<number | null>(null);
  const physicsFrameId = useRef<number | null>(null);
  const activePointers = useRef<Map<number, { x: number; y: number }>>(new Map());
  const lastPanPos = useRef<{ x: number; y: number } | null>(null);
  const lastPinch = useRef<{ dist: number; midX: number; midY: number } | null>(null);
  const panVelocityHistory = useRef<{ x: number; y: number; t: number }[]>([]);
  const wheelSnapTimeout = useRef<number | null>(null);
  const isMiddleMousePanning = useRef(false);
  const wasPanningDisabledOnDown = useRef(false);

  const prevRenderState = useRef({
    containerLeft: 0,
    containerTop: 0,
    offsetX: 0,
    offsetY: 0,
    width: 0,
    height: 0,
    containerWidth: 0,
    containerHeight: 0,
  });
  const transitionAnchorRef = useRef<{
    active: boolean;
    screenImageLeft: number;
    screenImageTop: number;
    physicalImageWidth: number;
  } | null>(null);
  const wgpuSyncRef = useRef<number | null>(null);
  const lastWgpuTransformRef = useRef<string | null>(null);

  const [isCtrlPressed, setIsCtrlPressed] = useState(false);
  const isCtrlPressedRef = useRef(false);

  const isCropPanningRef = useRef(false);
  const cropPanStartRef = useRef<{ x: number; y: number } | null>(null);
  const cropPanStartCropRef = useRef<Crop | null>(null);
  const cropWheelTimeoutRef = useRef<number | null>(null);
  const lastCtrlClickTimeRef = useRef<number>(0);
  const suppressContextMenuRef = useRef(false);

  const getEffectiveCrop = useCallback(() => {
    if (!selectedImage) return null;
    const orientationSteps = adjustments.orientationSteps || 0;
    const { width: W, height: H } = getOrientedDimensions(selectedImage.width, selectedImage.height, orientationSteps);
    const rotation = liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;
    return (
      adjustments.crop ??
      calculateCenteredCrop(
        selectedImage.width,
        selectedImage.height,
        orientationSteps,
        adjustments.aspectRatio || W / H,
        rotation,
      ) ?? { unit: 'px', x: 0, y: 0, width: W, height: H }
    );
  }, [
    selectedImage,
    adjustments.crop,
    adjustments.orientationSteps,
    adjustments.aspectRatio,
    adjustments.rotation,
    liveRotation,
  ]);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Shift') {
        setIsShiftPressed(true);
      }
      if (e.key === 'Control' || e.key === 'Meta') {
        setIsCtrlPressed(true);
        isCtrlPressedRef.current = true;
      }
    };
    const handleKeyUp = (e: KeyboardEvent) => {
      if (e.key === 'Shift') {
        setIsShiftPressed(false);
      }
      if (e.key === 'Control' || e.key === 'Meta') {
        setIsCtrlPressed(false);
        isCtrlPressedRef.current = false;
      }
    };
    const handleBlur = () => {
      setIsShiftPressed(false);
      setIsCtrlPressed(false);
      isCtrlPressedRef.current = false;

      if (isCropPanningRef.current) {
        isCropPanningRef.current = false;
        setEditor({ isSliderDragging: false });
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('keyup', handleKeyUp);
    window.addEventListener('blur', handleBlur);
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('keyup', handleKeyUp);
      window.removeEventListener('blur', handleBlur);
    };
  }, []);

  useEffect(() => {
    const clearCropResizeStart = () => {
      cropResizeStartRef.current = null;
    };

    window.addEventListener('pointerup', clearCropResizeStart);
    window.addEventListener('pointercancel', clearCropResizeStart);
    return () => {
      window.removeEventListener('pointerup', clearCropResizeStart);
      window.removeEventListener('pointercancel', clearCropResizeStart);
    };
  }, []);

  const handleDisplaySizeChange = useCallback(
    (size: RenderSize) => {
      setEditor({ displaySize: { width: size.width, height: size.height } });
      if (size.scale) {
        const baseWidth = size.width / size.scale;
        const baseHeight = size.height / size.scale;
        const newSize = {
          width: baseWidth,
          height: baseHeight,
          offsetX: size.offsetX || 0,
          offsetY: size.offsetY || 0,
          containerWidth: size.containerWidth || 0,
          containerHeight: size.containerHeight || 0,
        };
        setEditor({ baseRenderSize: newSize });
      }
    },
    [setEditor],
  );

  const handleZoomed = useCallback(
    (state: TransformState) => {
      setEditor({ zoom: state.scale });
    },
    [setEditor],
  );

  const handleStraighten = useCallback(
    (angleCorrection: number) => {
      setAdjustments((prev: Adjustments) => withRotation(prev, selectedImage, (prev.rotation || 0) + angleCorrection));
      setEditor({ isStraightenActive: false });
    },
    [selectedImage, setAdjustments, setEditor],
  );

  const updateSubMaskLocal = useCallback(
    (subMaskId: string, updatedData: any) => {
      const updateContainers = <T extends MaskContainer | AiPatch>(containers: T[]): T[] =>
        containers.map((c) =>
          c.subMasks.some((sm: SubMask) => sm.id === subMaskId)
            ? {
                ...c,
                subMasks: c.subMasks.map((sm: SubMask) => (sm.id === subMaskId ? { ...sm, ...updatedData } : sm)),
              }
            : c,
        );
      setAdjustments((prev: Adjustments) => ({
        ...prev,
        masks: updateContainers(prev.masks),
        aiPatches: updateContainers(prev.aiPatches || []),
      }));
    },
    [setAdjustments],
  );

  const handleWbPicked = useCallback(() => {}, []);

  useEffect(() => {
    if (isFullScreen) {
      setToolbarOverflowVisible(false);
    } else {
      const timer = setTimeout(() => {
        setToolbarOverflowVisible(true);
      }, 300);
      return () => clearTimeout(timer);
    }
  }, [isFullScreen]);

  const isCropping = activePanel === Panel.Crop;
  const isMasking = activePanel === Panel.Masks;
  const isAiEditing = activePanel === Panel.Ai;
  useMaskAnchoring(isMasking, isAiEditing);
  const isVideoPlaying = useVideoPlaying();
  const activeMaskContainer = isMasking
    ? adjustments.masks?.find((c: MaskContainer) => c.id === activeMaskContainerId)
    : isAiEditing
      ? adjustments.aiPatches?.find((p: AiPatch) => p.id === activeAiPatchContainerId)
      : null;
  const maskFrameTime = useMaskFrameTime(activeMaskContainer);
  const maskFrameRevision = useMaskFrameRevision(activeMaskContainer);
  const maskFrameRef = useRef<{ time: number; width: number; height: number } | null>(null);
  maskFrameRef.current =
    maskFrameTime === null || !selectedImage
      ? null
      : { time: maskFrameTime, width: selectedImage.width, height: selectedImage.height };
  const isSideBySide = compareView === 'sideBySide' && !isCropping;

  const getOriginalPaneShift = useCallback(
    () =>
      (imageContainerRef.current?.getBoundingClientRect().left ?? 0) -
      (originalPaneRef.current?.getBoundingClientRect().left ?? 0),
    [],
  );

  const forwardFromOriginalPane = useCallback(
    <E extends React.MouseEvent<HTMLDivElement>>(handler: (e: E) => void) =>
      (e: E) =>
        handler(withClientXShift(e, getOriginalPaneShift())),
    [getOriginalPaneShift],
  );

  const programCanvas = useProgramCanvas();
  const cutoutView = useCutoutView();
  const croppedDimensions = useMemo<ImageDimensions | null>(
    () => croppedImageSize(selectedImage, adjustments.orientationSteps, adjustments.crop),
    [selectedImage, adjustments.crop, adjustments.orientationSteps],
  );

  const watermarkFitFrame = useWatermarkFitFrame(
    programCanvas ? null : croppedDimensions,
    isCropping || isMasking || isAiEditing,
  );
  const imageRenderSize = useImageRenderSize(imageContainerRef, programCanvas ?? croppedDimensions, watermarkFitFrame);
  const imageRenderSizeRef = useRef(imageRenderSize);
  imageRenderSizeRef.current = imageRenderSize;

  const transformConfig = useMemo(() => {
    if (!selectedImage || !imageRenderSize.scale || !originalSize) {
      return { minScale: 0.1, maxScale: 20 };
    }

    const dpr = getDevicePixelRatio();
    const scaleFor100Percent = 1 / imageRenderSize.scale;

    const minScale = (0.1 / dpr) * scaleFor100Percent;
    const maxScale = (2.0 / dpr) * scaleFor100Percent;

    return {
      minScale: Math.max(0.1, minScale),
      maxScale: Math.max(20, maxScale),
    };
  }, [selectedImage, imageRenderSize.scale, originalSize]);

  const minScaleRef = useRef(transformConfig.minScale);
  const maxScaleRef = useRef(transformConfig.maxScale);

  useEffect(() => {
    minScaleRef.current = transformConfig.minScale;
    maxScaleRef.current = transformConfig.maxScale;
  }, [transformConfig.minScale, transformConfig.maxScale]);

  const getTransformBounds = useCallback((scale: number) => {
    const container = imageContainerRef.current;
    if (!container) return { minX: 0, maxX: 0, minY: 0, maxY: 0 };

    const cw = container.clientWidth;
    const ch = container.clientHeight;
    const scaledW = cw * scale;
    const scaledH = ch * scale;

    let minX, maxX, minY, maxY;

    if (scaledW <= cw) {
      minX = maxX = (cw - scaledW) / 2;
    } else {
      minX = cw - scaledW;
      maxX = 0;
    }

    if (scaledH <= ch) {
      minY = maxY = (ch - scaledH) / 2;
    } else {
      minY = ch - scaledH;
      maxY = 0;
    }

    return { minX, maxX, minY, maxY };
  }, []);

  const clampToBounds = useCallback(
    (x: number, y: number, scale: number) => {
      const safeScale = Math.min(
        Math.max(Number.isFinite(scale) ? scale : 1, minScaleRef.current),
        maxScaleRef.current,
      );

      const bounds = getTransformBounds(safeScale);

      const safeX = Number.isFinite(x) ? x : 0;
      const safeY = Number.isFinite(y) ? y : 0;

      const newX = Math.min(Math.max(safeX, bounds.minX), bounds.maxX);
      const newY = Math.min(Math.max(safeY, bounds.minY), bounds.maxY);

      return { x: newX, y: newY, scale: safeScale };
    },
    [getTransformBounds],
  );

  const getVisibleImageRect = useCallback(() => {
    const container = imageContainerRef.current;
    if (!container) return null;
    const { positionX, positionY, scale } = transformStateRef.current;
    const { offsetX, offsetY, width, height } = imageRenderSizeRef.current;
    const left = Math.max(0, positionX + offsetX * scale);
    const top = Math.max(0, positionY + offsetY * scale);
    const right = Math.min(container.clientWidth, positionX + (offsetX + width) * scale);
    const bottom = Math.min(container.clientHeight, positionY + (offsetY + height) * scale);
    return { left, top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) };
  }, []);

  const syncSplitOverlay = useCallback(() => {
    const { view, position } = splitLayoutRef.current;
    if (view !== 'vertical' && view !== 'horizontal') return;
    const rect = getVisibleImageRect();
    const container = imageContainerRef.current;
    if (!rect || !container) return;

    if (splitBoundsRef.current) {
      Object.assign(splitBoundsRef.current.style, {
        left: `${rect.left}px`,
        top: `${rect.top}px`,
        width: `${rect.width}px`,
        height: `${rect.height}px`,
      });
    }
    if (originalClipRef.current) {
      originalClipRef.current.style.clipPath =
        view === 'vertical'
          ? `inset(0 ${container.clientWidth - rect.left - rect.width * position}px 0 0)`
          : `inset(0 0 ${container.clientHeight - rect.top - rect.height * position}px 0)`;
    }
  }, [getVisibleImageRect]);

  const applyTransform = useCallback(
    (x: number, y: number, scale: number) => {
      transformStateRef.current = { positionX: x, positionY: y, scale };
      setTransformScale(scale);

      const transform = `translate(${x}px, ${y}px) scale(${scale})`;
      if (contentRef.current) {
        contentRef.current.style.transform = transform;
      }
      if (originalContentRef.current) {
        originalContentRef.current.style.transform = transform;
      }
      viewTransformListenersRef.current.forEach((listener) => listener(transformStateRef.current));
      syncSplitOverlay();
      syncWgpuRef.current();

      if (!isTransitioningRef.current) {
        if (scale > 1.01) {
          const container = imageContainerRef.current;
          if (container) {
            const cw = container.offsetWidth;
            const ch = container.offsetHeight;
            focalPointRef.current = {
              x: (cw / 2 - x) / (cw * scale),
              y: (ch / 2 - y) / (ch * scale),
            };
          }
        } else {
          focalPointRef.current = { x: 0.5, y: 0.5 };
        }
      }

      if (zoomDebounceTimeoutRef.current) clearTimeout(zoomDebounceTimeoutRef.current);
      zoomDebounceTimeoutRef.current = window.setTimeout(() => {
        handleZoomed({ scale, positionX: x, positionY: y });
        refreshMaskOverlayRef.current();
      }, 100);
    },
    [handleZoomed, syncSplitOverlay],
  );

  const subscribeViewTransform = useCallback((listener: (state: TransformState) => void) => {
    const listeners = viewTransformListenersRef.current;
    listeners.add(listener);
    listener(transformStateRef.current);
    return () => {
      listeners.delete(listener);
    };
  }, []);

  const animateTransform = useCallback(
    (targetX: number, targetY: number, targetScale: number, duration: number) => {
      if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

      const startX = transformStateRef.current.positionX;
      const startY = transformStateRef.current.positionY;
      const startScale = transformStateRef.current.scale;
      const boundedTarget = clampToBounds(targetX, targetY, targetScale);

      const startTime = performance.now();

      const step = (currentTime: number) => {
        const elapsed = currentTime - startTime;
        const progress = Math.min(elapsed / duration, 1);
        const easeProgress = 1 - Math.pow(1 - progress, 3);

        const currX = startX + (boundedTarget.x - startX) * easeProgress;
        const currY = startY + (boundedTarget.y - startY) * easeProgress;
        const currScale = startScale + (boundedTarget.scale - startScale) * easeProgress;

        applyTransform(currX, currY, currScale);

        if (progress < 1) {
          animationFrameId.current = requestAnimationFrame(step);
        }
      };

      if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
      animationFrameId.current = requestAnimationFrame(step);
    },
    [applyTransform, clampToBounds],
  );

  const startPhysicsLoop = useCallback(
    (initialVx: number, initialVy: number) => {
      if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);
      if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);

      let vx = initialVx;
      let vy = initialVy;
      let lastTime = performance.now();

      const step = (time: number) => {
        const dt = Math.min(time - lastTime, 32);
        lastTime = time;

        const { scale } = transformStateRef.current;
        let { positionX: x, positionY: y } = transformStateRef.current;
        const bounds = getTransformBounds(scale);

        x += vx * dt;
        y += vy * dt;

        const decay = Math.pow(0.994, dt);
        vx *= decay;
        vy *= decay;

        let outOfBounds = false;
        if (x > bounds.maxX || x < bounds.minX || y > bounds.maxY || y < bounds.minY) {
          outOfBounds = true;
        }

        if (outOfBounds) {
          vx *= 0.5;
          vy *= 0.5;

          const correction = 0.15;
          if (x > bounds.maxX) x += (bounds.maxX - x) * correction;
          else if (x < bounds.minX) x += (bounds.minX - x) * correction;

          if (y > bounds.maxY) y += (bounds.maxY - y) * correction;
          else if (y < bounds.minY) y += (bounds.minY - y) * correction;
        }

        applyTransform(x, y, scale);

        const speed = Math.hypot(vx, vy);

        if (speed < 0.02 && !outOfBounds) {
          const finalPos = clampToBounds(x, y, scale);
          if (Math.abs(x - finalPos.x) > 0.05 || Math.abs(y - finalPos.y) > 0.05) {
            applyTransform(finalPos.x, finalPos.y, scale);
          }
          return;
        }

        if (outOfBounds && speed < 0.05 && Math.abs(vx) < 0.05 && Math.abs(vy) < 0.05) {
          const dist = Math.max(
            x > bounds.maxX ? x - bounds.maxX : x < bounds.minX ? bounds.minX - x : 0,
            y > bounds.maxY ? y - bounds.maxY : y < bounds.minY ? bounds.minY - y : 0,
          );
          if (dist < 0.5) {
            const finalPos = clampToBounds(x, y, scale);
            applyTransform(finalPos.x, finalPos.y, scale);
            return;
          }
        }

        physicsFrameId.current = requestAnimationFrame(step);
      };
      physicsFrameId.current = requestAnimationFrame(step);
    },
    [applyTransform, getTransformBounds, clampToBounds],
  );

  const zoomToCenter = useCallback(
    (newScale: number, duration: number) => {
      const container = imageContainerRef.current;
      if (!container) return;
      const cw = container.clientWidth;
      const ch = container.clientHeight;
      const centerX = cw / 2;
      const centerY = ch / 2;

      const ratio = newScale / transformStateRef.current.scale;
      const newX = centerX - (centerX - transformStateRef.current.positionX) * ratio;
      const newY = centerY - (centerY - transformStateRef.current.positionY) * ratio;

      if (duration > 0) {
        animateTransform(newX, newY, newScale, duration);
      } else {
        const bounded = clampToBounds(newX, newY, newScale);
        applyTransform(bounded.x, bounded.y, bounded.scale);
      }
    },
    [animateTransform, applyTransform, clampToBounds],
  );

  const wasCroppingRef = useRef(isCropping);
  const preCropViewRef = useRef<{
    path: string;
    geometry: CropGeometry;
    x: number;
    y: number;
    zoom: number;
  } | null>(null);

  useLayoutEffect(() => {
    if (wasCroppingRef.current === isCropping) return;
    wasCroppingRef.current = isCropping;

    if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
    if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

    const container = imageContainerRef.current;
    if (!container || !selectedImage?.width || !selectedImage.height) {
      preCropViewRef.current = null;
      applyTransform(0, 0, 1);
      return;
    }

    const orientationSteps = adjustments.orientationSteps || 0;
    const { width: W, height: H } = getOrientedDimensions(selectedImage.width, selectedImage.height, orientationSteps);
    const crop =
      adjustments.crop?.width && adjustments.crop.height ? adjustments.crop : { x: 0, y: 0, width: W, height: H };
    const layout = getFitRenderSize(container.clientWidth, container.clientHeight, crop.width, crop.height);
    const centerX = container.clientWidth / 2;
    const centerY = container.clientHeight / 2;

    if (isCropping) {
      const { positionX, positionY, scale } = transformStateRef.current;
      preCropViewRef.current =
        scale > 1.01
          ? {
              path: selectedImage.path,
              geometry: pickCropGeometry(adjustments),
              x: crop.x + ((centerX - positionX) / scale - layout.offsetX) / layout.scale,
              y: crop.y + ((centerY - positionY) / scale - layout.offsetY) / layout.scale,
              zoom: scale * layout.scale,
            }
          : null;
      applyTransform(0, 0, 1);
      return;
    }

    const saved = preCropViewRef.current;
    preCropViewRef.current = null;
    if (!saved || saved.path !== selectedImage.path || !isSameCropGeometry(adjustments, saved.geometry)) {
      applyTransform(0, 0, 1);
      return;
    }

    const scale = Math.max(1, saved.zoom / layout.scale);
    const bounded = clampToBounds(
      centerX - (layout.offsetX + (saved.x - crop.x) * layout.scale) * scale,
      centerY - (layout.offsetY + (saved.y - crop.y) * layout.scale) * scale,
      scale,
    );
    applyTransform(bounded.x, bounded.y, bounded.scale);
  }, [isCropping, selectedImage, adjustments, applyTransform, clampToBounds]);

  useImperativeHandle(
    transformWrapperRef,
    () => ({
      zoomIn: (factor: number, time?: number) => {
        zoomToCenter(transformStateRef.current.scale * Math.exp(factor), time || 0);
      },
      zoomOut: (factor: number, time?: number) => {
        zoomToCenter(transformStateRef.current.scale * Math.exp(-factor), time || 0);
      },
      resetTransform: (time?: number) => {
        if (time) animateTransform(0, 0, 1, time);
        else applyTransform(0, 0, 1);
      },
      setTransform: (x: number, y: number, scale: number, time?: number) => {
        if (time && time > 0) animateTransform(x, y, scale, time);
        else {
          const bounded = clampToBounds(x, y, scale);
          applyTransform(bounded.x, bounded.y, bounded.scale);
        }
      },
      instance: {
        wrapperComponent: imageContainerRef.current,
        contentComponent: contentRef.current,
        get transformState() {
          return transformStateRef.current;
        },
      },
    }),
    [animateTransform, applyTransform, clampToBounds, zoomToCenter],
  );

  useEffect(() => {
    if (!transformWrapperRef.current || !targetZoom || targetZoom <= 0) return;

    const currentScale = transformStateRef.current.scale || 1;
    if (Math.abs(currentScale - targetZoom) < 0.001) return;

    const animationTime = 200;
    if (targetZoom > currentScale) {
      transformWrapperRef.current.zoomIn(Math.log(targetZoom / currentScale), animationTime);
    } else {
      transformWrapperRef.current.zoomOut(Math.log(currentScale / targetZoom), animationTime);
    }
  }, [targetZoom, transformWrapperRef]);

  const activeSubMask = useMemo(() => {
    if (isMasking && activeMaskId) {
      const container = adjustments.masks.find((c: MaskContainer) =>
        c.subMasks.some((sm: SubMask) => sm.id === activeMaskId),
      );
      return container?.subMasks.find((sm) => sm.id === activeMaskId);
    }
    if (isAiEditing && activeAiSubMaskId) {
      const container = adjustments.aiPatches.find((c: AiPatch) =>
        c.subMasks.some((sm: SubMask) => sm.id === activeAiSubMaskId),
      );
      return container?.subMasks?.find((sm: SubMask) => sm.id === activeAiSubMaskId);
    }
    return null;
  }, [adjustments.masks, adjustments.aiPatches, activeMaskId, activeAiSubMaskId, isMasking, isAiEditing]);

  const isBrushActive = useMemo(() => {
    return (
      (isMasking || isAiEditing) &&
      (activeSubMask?.type === Mask.Brush ||
        activeSubMask?.type === Mask.Flow ||
        activeSubMask?.type === Mask.MatchBrush ||
        activeSubMask?.type === Mask.Clone ||
        activeSubMask?.type === Mask.Heal ||
        activeSubMask?.type === Mask.Liquify ||
        activeSubMask?.type === Mask.Retouch)
    );
  }, [isMasking, isAiEditing, activeSubMask?.type]);

  const isPanningDisabled =
    isMaskHovered ||
    isMaskTouchInteracting ||
    isCropping ||
    (isMasking &&
      (activeSubMask?.type === Mask.Brush ||
        activeSubMask?.type === Mask.Flow ||
        activeSubMask?.type === Mask.MatchBrush ||
        activeSubMask?.type === Mask.AiSubject ||
        activeSubMask?.type === Mask.Color ||
        activeSubMask?.type === Mask.Luminance ||
        activeSubMask?.parameters?.isInitialDraw)) ||
    (isAiEditing &&
      (activeSubMask?.type === Mask.Brush ||
        activeSubMask?.type === Mask.Flow ||
        activeSubMask?.type === Mask.Clone ||
        activeSubMask?.type === Mask.Liquify ||
        activeSubMask?.type === Mask.Retouch ||
        activeSubMask?.type === Mask.Heal ||
        activeSubMask?.type === Mask.AiSubject ||
        activeSubMask?.type === Mask.QuickEraser ||
        activeSubMask?.type === Mask.Color ||
        activeSubMask?.type === Mask.Luminance ||
        activeSubMask?.parameters?.isInitialDraw)) ||
    isWbPickerActive ||
    isRelightPickerActive ||
    isMixerPickerActive ||
    isKeyPickerActive;

  useEffect(() => {
    const container = imageContainerRef.current;
    if (!container) return;

    const handleNativeWheel = (e: WheelEvent) => {
      e.preventDefault();
      if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
      if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

      if (isCtrlPressedRef.current && selectedImage) {
        const delta = e.deltaY !== 0 ? e.deltaY : e.deltaX;
        const scaleFactor = delta > 0 ? 1.05 : 0.95;
        const orientationSteps = adjustments.orientationSteps || 0;
        const { width: W, height: H } = getOrientedDimensions(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
        );
        const rotation = liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;
        const baseCrop = getEffectiveCrop();

        if (baseCrop) {
          setEditor({ isSliderDragging: true });

          const rect = container.getBoundingClientRect();
          const clientX = e.clientX - rect.left;
          const clientY = e.clientY - rect.top;

          const canvasScale = transformStateRef.current.scale || 1;
          const xUnscaled = (clientX - transformStateRef.current.positionX) / canvasScale;
          const yUnscaled = (clientY - transformStateRef.current.positionY) / canvasScale;

          const imgScale = imageRenderSizeRef.current.scale || 1;
          const mouseX_cropped = (xUnscaled - imageRenderSizeRef.current.offsetX) / imgScale;
          const mouseY_cropped = (yUnscaled - imageRenderSizeRef.current.offsetY) / imgScale;

          const mouseX = baseCrop.x + mouseX_cropped;
          const mouseY = baseCrop.y + mouseY_cropped;

          const nextCrop = zoomCrop(baseCrop, scaleFactor, W, H, rotation, adjustments.aspectRatio, mouseX, mouseY);

          setAdjustments((prev) => ({ ...prev, crop: nextCrop }));

          if (cropWheelTimeoutRef.current) clearTimeout(cropWheelTimeoutRef.current);
          cropWheelTimeoutRef.current = window.setTimeout(() => {
            setEditor({ isSliderDragging: false });
          }, 150);
        }
        return;
      }

      const gesture = interpretWheel(e, appSettings?.zoomSpeedMultiplier, appSettings?.canvasInputMode);

      if (gesture.kind === 'zoom') {
        const rect = container.getBoundingClientRect();
        const mouseX = e.clientX - rect.left;
        const mouseY = e.clientY - rect.top;

        let newScale = transformStateRef.current.scale * gesture.factor;
        newScale = Math.max(minScaleRef.current, Math.min(maxScaleRef.current, newScale));

        const ratio = newScale / transformStateRef.current.scale;
        const newX = mouseX - (mouseX - transformStateRef.current.positionX) * ratio;
        const newY = mouseY - (mouseY - transformStateRef.current.positionY) * ratio;

        const bounded = clampToBounds(newX, newY, newScale);
        applyTransform(bounded.x, bounded.y, bounded.scale);
      } else {
        if (transformStateRef.current.scale <= 1.01) return;

        const { positionX: curX, positionY: curY, scale } = transformStateRef.current;
        const bounds = getTransformBounds(scale);

        let newX = curX - gesture.dx;
        let newY = curY - gesture.dy;

        const resistance = 0.5;

        if (newX > bounds.maxX) newX = bounds.maxX + (newX - bounds.maxX) * resistance;
        else if (newX < bounds.minX) newX = bounds.minX + (newX - bounds.minX) * resistance;

        if (newY > bounds.maxY) newY = bounds.maxY + (newY - bounds.maxY) * resistance;
        else if (newY < bounds.minY) newY = bounds.minY + (newY - bounds.minY) * resistance;

        applyTransform(newX, newY, scale);

        if (wheelSnapTimeout.current) clearTimeout(wheelSnapTimeout.current);
        wheelSnapTimeout.current = window.setTimeout(() => {
          startPhysicsLoop(0, 0);
        }, 150);
      }
    };

    const originalPane = originalPaneRef.current;
    const handleOriginalPaneWheel = (e: WheelEvent) => handleNativeWheel(withClientXShift(e, getOriginalPaneShift()));

    container.addEventListener('wheel', handleNativeWheel, { passive: false });
    originalPane?.addEventListener('wheel', handleOriginalPaneWheel, { passive: false });
    return () => {
      container.removeEventListener('wheel', handleNativeWheel);
      originalPane?.removeEventListener('wheel', handleOriginalPaneWheel);
    };
  }, [
    isSideBySide,
    getOriginalPaneShift,
    applyTransform,
    clampToBounds,
    getTransformBounds,
    startPhysicsLoop,
    appSettings?.canvasInputMode,
    appSettings?.zoomSpeedMultiplier,
    selectedImage,
    adjustments.orientationSteps,
    adjustments.rotation,
    adjustments.aspectRatio,
    liveRotation,
    getEffectiveCrop,
    setAdjustments,
  ]);

  const handlePointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if ((e.target as HTMLElement).closest('[data-split-divider]')) return;
      wasPanningDisabledOnDown.current = isPanningDisabled;
      suppressContextMenuRef.current = false;

      const isCropHandle = isCropping && e.button === 0 && !!(e.target as HTMLElement).closest('[data-ord]');
      cropResizeStartRef.current = isCropHandle ? lastValidCropRef.current : null;

      if (e.pointerType === 'mouse' && e.button === 0 && e.shiftKey && !isBrushActive && !isCropping) {
        if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
        if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

        const rect = imageContainerRef.current!.getBoundingClientRect();
        const x = e.clientX - rect.left;
        const y = e.clientY - rect.top;
        straightenDragStartRef.current = { x, y };
        straightenDragCurrentRef.current = { x, y };
        isStraightenDraggingRef.current = false;
        e.currentTarget.setPointerCapture(e.pointerId);
        return;
      }

      if (e.pointerType === 'mouse' && e.button === 0 && (e.ctrlKey || e.metaKey) && !isBrushActive) {
        suppressContextMenuRef.current = e.ctrlKey;
        if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
        if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

        const now = Date.now();
        if (now - lastCtrlClickTimeRef.current < 300) {
          lastCtrlClickTimeRef.current = 0;

          setAdjustments((prev) => ({
            ...prev,
            crop: INITIAL_ADJUSTMENTS.crop,
            rotation: INITIAL_ADJUSTMENTS.rotation ?? 0,
            aspectRatio: INITIAL_ADJUSTMENTS.aspectRatio,
          }));

          setEditor({ liveRotation: null, isSliderDragging: false });
          cropResizeStartRef.current = null;
          return;
        }

        lastCtrlClickTimeRef.current = now;

        if (isCropping) return;

        isCropPanningRef.current = true;
        cropPanStartRef.current = { x: e.clientX, y: e.clientY };
        cropPanStartCropRef.current = getEffectiveCrop();
        e.currentTarget.setPointerCapture(e.pointerId);

        setEditor({ isSliderDragging: true });
        return;
      }

      if (e.pointerType === 'mouse' && e.button !== 0 && e.button !== 1) return;

      const isMiddleClick = e.pointerType === 'mouse' && e.button === 1;

      if (isPanningDisabled && !isMiddleClick) return;

      if (isMiddleClick) {
        isMiddleMousePanning.current = true;
      }

      if (animationFrameId.current) cancelAnimationFrame(animationFrameId.current);
      if (physicsFrameId.current) cancelAnimationFrame(physicsFrameId.current);

      panVelocityHistory.current = [];
      mouseDownPos.current = { x: e.clientX, y: e.clientY };
      activePointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });

      if (activePointers.current.size === 1) {
        lastPanPos.current = { x: e.clientX, y: e.clientY };
        setIsPanningState(true);
      } else if (activePointers.current.size === 2) {
        const pts = Array.from(activePointers.current.values());
        lastPinch.current = {
          dist: Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y),
          midX: (pts[0].x + pts[1].x) / 2,
          midY: (pts[0].y + pts[1].y) / 2,
        };
      }

      if (e.pointerType === 'mouse') e.currentTarget.setPointerCapture(e.pointerId);
    },
    [isPanningDisabled, isBrushActive, isCropping, getEffectiveCrop],
  );

  useEffect(() => {
    if (!isPanningDisabled) return;
    if (isMiddleMousePanning.current) return;

    activePointers.current.clear();
    lastPanPos.current = null;
    lastPinch.current = null;
    panVelocityHistory.current = [];
    mouseDownPos.current = null;
    setIsPanningState(false);
  }, [isPanningDisabled]);

  const handlePointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (useEditorStore.getState().isMaskControlHovered) {
        setEditor({ isMaskControlHovered: false });
      }

      if (straightenDragStartRef.current && e.pointerType === 'mouse') {
        const rect = imageContainerRef.current!.getBoundingClientRect();
        const x = e.clientX - rect.left;
        const y = e.clientY - rect.top;
        const dx = x - straightenDragStartRef.current.x;
        const dy = y - straightenDragStartRef.current.y;

        if (!isStraightenDraggingRef.current && Math.hypot(dx, dy) > 5) {
          isStraightenDraggingRef.current = true;
        }
        if (isStraightenDraggingRef.current) {
          straightenDragCurrentRef.current = { x, y };
          setStraightenDragLine({ start: straightenDragStartRef.current, end: straightenDragCurrentRef.current });
        }
        return;
      }

      if (isCropPanningRef.current && cropPanStartRef.current && cropPanStartCropRef.current && selectedImage) {
        const dx = e.clientX - cropPanStartRef.current.x;
        const dy = e.clientY - cropPanStartRef.current.y;

        const effectiveScale = (imageRenderSize.scale || 1) * (transformStateRef.current.scale || 1);
        const imgDx = dx / effectiveScale;
        const imgDy = dy / effectiveScale;

        const orientationSteps = adjustments.orientationSteps || 0;
        const { width: W, height: H } = getOrientedDimensions(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
        );
        const rotation = liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;

        const newCrop = moveCropInsideBounds(cropPanStartCropRef.current, -imgDx, -imgDy, W, H, rotation);

        setAdjustments((prev) => ({ ...prev, crop: newCrop }));
        return;
      }

      if (!activePointers.current.has(e.pointerId)) return;
      activePointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });

      const canPan = !isPanningDisabled || isMiddleMousePanning.current;

      if (activePointers.current.size === 1 && lastPanPos.current && isPanningState && canPan) {
        panVelocityHistory.current.push({ x: e.clientX, y: e.clientY, t: performance.now() });
        if (panVelocityHistory.current.length > 6) panVelocityHistory.current.shift();

        let dx = e.clientX - lastPanPos.current.x;
        let dy = e.clientY - lastPanPos.current.y;
        lastPanPos.current = { x: e.clientX, y: e.clientY };

        const bounds = getTransformBounds(transformStateRef.current.scale);
        const curX = transformStateRef.current.positionX;
        const curY = transformStateRef.current.positionY;

        if (curX < bounds.minX && dx < 0) dx *= 0.35;
        if (curX > bounds.maxX && dx > 0) dx *= 0.35;
        if (curY < bounds.minY && dy < 0) dy *= 0.35;
        if (curY > bounds.maxY && dy > 0) dy *= 0.35;

        applyTransform(curX + dx, curY + dy, transformStateRef.current.scale);
      } else if (activePointers.current.size === 2 && lastPinch.current) {
        const pts = Array.from(activePointers.current.values());
        const dist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
        const midX = (pts[0].x + pts[1].x) / 2;
        const midY = (pts[0].y + pts[1].y) / 2;

        const distDelta = dist / lastPinch.current.dist;
        let newScale = transformStateRef.current.scale * distDelta;
        newScale = Math.max(minScaleRef.current, Math.min(maxScaleRef.current, newScale));

        const rect = imageContainerRef.current?.getBoundingClientRect();
        if (rect) {
          const mouseX = midX - rect.left;
          const mouseY = midY - rect.top;
          const ratio = newScale / transformStateRef.current.scale;

          const panX = midX - lastPinch.current.midX;
          const panY = midY - lastPinch.current.midY;

          const newX = mouseX - (mouseX - transformStateRef.current.positionX) * ratio + panX;
          const newY = mouseY - (mouseY - transformStateRef.current.positionY) * ratio + panY;

          const bounded = clampToBounds(newX, newY, newScale);
          applyTransform(bounded.x, bounded.y, bounded.scale);
        }

        lastPinch.current = { dist, midX, midY };
      }
    },
    [
      applyTransform,
      clampToBounds,
      getTransformBounds,
      isPanningDisabled,
      isPanningState,
      selectedImage,
      adjustments.orientationSteps,
      adjustments.rotation,
      liveRotation,
      imageRenderSize.scale,
      setAdjustments,
      setEditor,
    ],
  );

  const handlePointerUp = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (straightenDragStartRef.current) {
        if (isStraightenDraggingRef.current && straightenDragCurrentRef.current) {
          const correction = calculateStraightenAngle(
            straightenDragCurrentRef.current.x - straightenDragStartRef.current.x,
            straightenDragCurrentRef.current.y - straightenDragStartRef.current.y,
          );

          handleStraighten(correction);
        }

        straightenDragStartRef.current = null;
        straightenDragCurrentRef.current = null;
        isStraightenDraggingRef.current = false;
        setStraightenDragLine(null);

        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
        return;
      }

      if (isCropPanningRef.current) {
        isCropPanningRef.current = false;
        cropPanStartRef.current = null;
        cropPanStartCropRef.current = null;
        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
        setEditor({ isSliderDragging: false });
        return;
      }

      activePointers.current.delete(e.pointerId);

      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }

      if (activePointers.current.size === 1) {
        const pts = Array.from(activePointers.current.values());
        lastPanPos.current = { x: pts[0].x, y: pts[0].y };
        lastPinch.current = null;
      } else if (activePointers.current.size === 0) {
        lastPanPos.current = null;
        lastPinch.current = null;
        setIsPanningState(false);
        isMiddleMousePanning.current = false;

        let vx = 0,
          vy = 0;
        const history = panVelocityHistory.current;
        if (history.length > 1) {
          const first = history[0];
          const last = history[history.length - 1];
          const dt = last.t - first.t;
          if (dt > 0 && performance.now() - last.t < 50) {
            vx = (last.x - first.x) / dt;
            vy = (last.y - first.y) / dt;
          }
        }

        const { positionX, positionY, scale } = transformStateRef.current;
        const bounds = getTransformBounds(scale);
        const outOfBounds =
          positionX > bounds.maxX || positionX < bounds.minX || positionY > bounds.maxY || positionY < bounds.minY;

        if (Math.abs(vx) > 0.05 || Math.abs(vy) > 0.05 || outOfBounds) {
          startPhysicsLoop(vx, vy);
        }
      }
    },
    [getTransformBounds, startPhysicsLoop, handleStraighten],
  );

  const handleContextMenu = useCallback(
    (e: React.MouseEvent) => {
      if (suppressContextMenuRef.current && e.ctrlKey) {
        suppressContextMenuRef.current = false;
        e.preventDefault();
        return;
      }
      if (cancelCanvasTool()) {
        e.preventDefault();
        return;
      }
      onContextMenu(e);
    },
    [onContextMenu],
  );

  const handleClick = useCallback(
    (e: React.MouseEvent) => {
      if (
        e.button !== 0 ||
        e.shiftKey ||
        e.ctrlKey ||
        e.metaKey ||
        straightenDragLine ||
        isStraightenDraggingRef.current ||
        (e.target as HTMLElement).closest('[data-split-divider]')
      )
        return;
      if (isPanningDisabled || wasPanningDisabledOnDown.current) return;

      if (mouseDownPos.current && movedBeyondClick(mouseDownPos.current, e.clientX, e.clientY)) return;

      const currentScale = transformStateRef.current.scale;

      if (isClickAnimating.current || currentScale > 1.01) {
        if (!isClickAnimating.current && currentScale > 1.01) {
          savedZoomState.current = {
            scale: currentScale,
            positionX: transformStateRef.current.positionX,
            positionY: transformStateRef.current.positionY,
          };
        }
        animateTransform(0, 0, 1, clickAnimationTime);
        isClickAnimating.current = false;
      } else {
        isClickAnimating.current = true;
        setTimeout(() => {
          isClickAnimating.current = false;
        }, clickAnimationTime + 50);

        const container = imageContainerRef.current;
        if (!container) return;

        const currentPositionX = transformStateRef.current.positionX;
        const currentPositionY = transformStateRef.current.positionY;

        const rect = container.getBoundingClientRect();
        const mouseX = e.clientX - rect.left;
        const mouseY = e.clientY - rect.top;

        const dpr = getDevicePixelRatio();
        const scaleForCss100 = imageRenderSizeRef.current.scale ? 1 / imageRenderSizeRef.current.scale : 1;
        const zoomTarget = clickZoomTarget(
          currentScale,
          maxScaleRef.current,
          scaleForCss100 / dpr,
          savedZoomState.current?.scale ?? null,
          appSettings?.zoomPhotoToPixelClick,
        );
        const ratio = zoomTarget / currentScale;

        const newPositionX = mouseX - (mouseX - currentPositionX) * ratio;
        const newPositionY = mouseY - (mouseY - currentPositionY) * ratio;

        animateTransform(newPositionX, newPositionY, zoomTarget, clickAnimationTime);
      }
    },
    [isPanningDisabled, animateTransform, straightenDragLine, appSettings?.zoomPhotoToPixelClick],
  );

  useEffect(() => {
    if (!isMasking && !isAiEditing) {
      setIsMaskTouchInteracting(false);
    }
  }, [isMasking, isAiEditing]);

  const hasDisplayableImage = finalPreviewUrl || selectedImage?.thumbnailUrl;
  const showSpinner = isLoading && !hasDisplayableImage;

  useLayoutEffect(() => {
    const container = imageContainerRef.current;
    if (!container || imageRenderSize.width === 0) return;

    const currentRect = container.getBoundingClientRect();
    const scaleOld = transformStateRef.current.scale;
    const posOldX = transformStateRef.current.positionX;
    const posOldY = transformStateRef.current.positionY;

    if (isInstantTransition && !transitionAnchorRef.current && Math.abs(scaleOld - 1) > 0.01) {
      transitionAnchorRef.current = {
        active: true,
        screenImageLeft: prevRenderState.current.containerLeft + posOldX + prevRenderState.current.offsetX * scaleOld,
        screenImageTop: prevRenderState.current.containerTop + posOldY + prevRenderState.current.offsetY * scaleOld,
        physicalImageWidth: prevRenderState.current.width * scaleOld,
      };
    }

    if (!isInstantTransition && transitionAnchorRef.current) {
      transitionAnchorRef.current = null;
    }

    if (transitionAnchorRef.current && transitionAnchorRef.current.active) {
      const anchor = transitionAnchorRef.current;

      const scaleNew = anchor.physicalImageWidth / imageRenderSize.width;

      const posNewX = anchor.screenImageLeft - currentRect.left - imageRenderSize.offsetX * scaleNew;
      const posNewY = anchor.screenImageTop - currentRect.top - imageRenderSize.offsetY * scaleNew;

      if (
        Math.abs(scaleNew - scaleOld) > 0.001 ||
        Math.abs(posNewX - posOldX) > 0.5 ||
        Math.abs(posNewY - posOldY) > 0.5
      ) {
        applyTransform(posNewX, posNewY, scaleNew);
      }
    } else {
      const prev = prevRenderState.current;
      const containerResized =
        Math.abs(prev.containerWidth - imageRenderSize.containerWidth) > 0.5 ||
        Math.abs(prev.containerHeight - imageRenderSize.containerHeight) > 0.5;

      if (containerResized && prev.width > 0 && prev.height > 0 && scaleOld > 1.01) {
        const imgX = ((prev.containerWidth / 2 - posOldX) / scaleOld - prev.offsetX) / prev.width;
        const imgY = ((prev.containerHeight / 2 - posOldY) / scaleOld - prev.offsetY) / prev.height;
        const scaleNew = Math.max(1, (scaleOld * prev.width) / imageRenderSize.width);
        const posNewX =
          imageRenderSize.containerWidth / 2 - (imageRenderSize.offsetX + imgX * imageRenderSize.width) * scaleNew;
        const posNewY =
          imageRenderSize.containerHeight / 2 - (imageRenderSize.offsetY + imgY * imageRenderSize.height) * scaleNew;
        const bounded = clampToBounds(posNewX, posNewY, scaleNew);
        applyTransform(bounded.x, bounded.y, bounded.scale);
      }
    }

    prevRenderState.current = {
      containerLeft: currentRect.left,
      containerTop: currentRect.top,
      offsetX: imageRenderSize.offsetX,
      offsetY: imageRenderSize.offsetY,
      width: imageRenderSize.width,
      height: imageRenderSize.height,
      containerWidth: imageRenderSize.containerWidth,
      containerHeight: imageRenderSize.containerHeight,
    };
  }, [isFullScreen, imageRenderSize, isInstantTransition, applyTransform, clampToBounds]);

  useEffect(() => {
    const timer = setTimeout(() => {
      if (handleDisplaySizeChange && imageRenderSize.width > 0) {
        const currentDisplaySize = {
          width: imageRenderSize.width * transformScale,
          height: imageRenderSize.height * transformScale,
          scale: transformScale,
          offsetX: imageRenderSize.offsetX,
          offsetY: imageRenderSize.offsetY,
          containerWidth: imageContainerRef.current?.clientWidth || 0,
          containerHeight: imageContainerRef.current?.clientHeight || 0,
        };
        handleDisplaySizeChange(currentDisplaySize);
      }
    }, 100);
    return () => clearTimeout(timer);
  }, [imageRenderSize, transformScale, handleDisplaySizeChange]);

  const getMaskOverlayView = useCallback((margin: number): MaskOverlayView | null => {
    const renderSize = imageRenderSizeRef.current;
    const view = transformStateRef.current;
    if (!renderSize.scale) return null;

    const padding = (Math.max(renderSize.containerWidth, renderSize.containerHeight) / view.scale) * margin;
    const region = getVisibleImageRegion(view, renderSize, padding);
    if (!region) return null;

    const pixelRatio = useSettingsStore.getState().appSettings?.useFullDpiRendering ? getDevicePixelRatio() : 1;
    const density = Math.max(1, view.scale) * pixelRatio;
    const [x, y, w, h] = region;
    const width = Math.max(1, Math.ceil(w * renderSize.width * density));
    const height = Math.max(1, Math.ceil(h * renderSize.height * density));

    return {
      width,
      height,
      scale: renderSize.scale * density,
      origin: [(x * renderSize.width) / renderSize.scale, (y * renderSize.height) / renderSize.scale],
      region: [x, y, width / density / renderSize.width, height / density / renderSize.height],
    };
  }, []);

  const processOverlayQueue = useCallback(async () => {
    if (isGeneratingOverlayRef.current || !pendingOverlayRequestRef.current) return;

    const { maskDef, jsAdjustments, isLive, sourceFrame } = pendingOverlayRequestRef.current;
    pendingOverlayRequestRef.current = null;

    const overlayView = getMaskOverlayView(isLive ? 0 : MASK_OVERLAY_MARGIN);
    if (!maskDef || !maskDef.visible || !overlayView) {
      maskOverlayViewRef.current = null;
      setMaskOverlay(null);
      return;
    }

    isGeneratingOverlayRef.current = true;
    try {
      const cropOffset = [
        (jsAdjustments.crop?.x || 0) + overlayView.origin[0],
        (jsAdjustments.crop?.y || 0) + overlayView.origin[1],
      ];

      const { patchesSentToBackend } = useEditorStore.getState();

      const stripSubMasks = (subMasks: any[]) => {
        if (!Array.isArray(subMasks)) return;
        subMasks.forEach((sm) => {
          if (sm.id && sm.parameters && patchesSentToBackend.has(sm.id)) {
            if (sm.parameters.mask_data_base64 !== undefined) sm.parameters.mask_data_base64 = null;
            if (sm.parameters.maskDataBase64 !== undefined) sm.parameters.maskDataBase64 = null;
          }
        });
      };

      const { payload: strippedAdjustments, markSent } = prepareAdjustmentsPayload(jsAdjustments);

      const strippedMaskDef = structuredClone(maskDef);
      stripSubMasks(strippedMaskDef.subMasks);

      const buffer: ArrayBuffer = await invoke(Invokes.GenerateMaskOverlay, {
        cropOffset,
        height: overlayView.height,
        maskDef: strippedMaskDef,
        scale: overlayView.scale,
        width: overlayView.width,
        jsAdjustments: strippedAdjustments,
        sourceFrame,
      });
      markSent();

      if (buffer && buffer.byteLength > 0) {
        const url = URL.createObjectURL(new Blob([buffer], { type: 'image/png' }));
        const image = new Image();
        image.src = url;
        await image.decode().catch(() => {});
        maskOverlayViewRef.current = overlayView;
        setMaskOverlay({ url, region: overlayView.region });
      } else {
        maskOverlayViewRef.current = null;
        setMaskOverlay(null);
      }
    } catch (e) {
      console.error('Failed to generate live mask overlay:', e);
      maskOverlayViewRef.current = null;
      setMaskOverlay(null);
    } finally {
      isGeneratingOverlayRef.current = false;
      if (pendingOverlayRequestRef.current) {
        requestAnimationFrame(processOverlayQueue);
      }
    }
  }, [getMaskOverlayView]);

  useEffect(() => {
    const url = maskOverlay?.url;
    if (!url) return;
    return () => {
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    };
  }, [maskOverlay?.url]);

  const requestMaskOverlay = useCallback(
    (maskDef: any, currentAdjustments: any, isLive = false) => {
      lastOverlayRequestRef.current = maskDef;
      pendingOverlayRequestRef.current = {
        maskDef,
        jsAdjustments: currentAdjustments,
        isLive,
        sourceFrame: maskFrameRef.current,
      };
      processOverlayQueue();
    },
    [processOverlayQueue],
  );

  refreshMaskOverlayRef.current = () => {
    const shown = maskOverlayViewRef.current;
    const maskDef = lastOverlayRequestRef.current;
    const needed = getMaskOverlayView(0);
    if (!shown || !maskDef || !needed) return;
    if (containsRegion(shown.region, needed.region) && shown.scale >= needed.scale * 0.95) return;
    requestMaskOverlay(maskDef, useEditorStore.getState().adjustments);
  };

  const handleLiveMaskPreview = useCallback(
    (maskDef: any) => {
      let normalizedDef = maskDef;
      if (maskDef && !maskDef.adjustments) {
        normalizedDef = {
          ...maskDef,
          adjustments: {},
          opacity: 100,
        };
      }
      requestMaskOverlay(normalizedDef, useEditorStore.getState().adjustments, true);
    },
    [requestMaskOverlay],
  );

  const handleSelectAiPatchContainer = useCallback(
    (id: string | null) => setEditor({ activeAiPatchContainerId: id }),
    [setEditor],
  );
  const handleSelectMaskContainer = useCallback(
    (id: string | null) => setEditor({ activeMaskContainerId: id }),
    [setEditor],
  );
  const handleSelectAiSubMask = useCallback((id: string | null) => setEditor({ activeAiSubMaskId: id }), [setEditor]);
  const handleSelectMask = useCallback((id: string | null) => setEditor({ activeMaskId: id }), [setEditor]);
  const handleSplitPositionChange = useCallback(
    (position: number) => setEditor({ splitPosition: position }),
    [setEditor],
  );

  const croppedDimensionsRef = useRef(croppedDimensions);
  useEffect(() => {
    croppedDimensionsRef.current = croppedDimensions;
  }, [croppedDimensions]);

  const activeCompareView: CompareView =
    originalPreview?.path === selectedImage?.path && !isCropping ? compareView : 'off';
  splitLayoutRef.current = { view: activeCompareView, position: splitPosition };

  useLayoutEffect(syncSplitOverlay, [syncSplitOverlay, activeCompareView, splitPosition, imageRenderSize]);

  const contentPath = selectedImage?.path ? displayContent(selectedImage.path, programCanvas !== null) : null;
  const wgpuStateRef = useRef<WgpuRenderState>({
    useWgpuRenderer: appSettings?.useWgpuRenderer,
    path: contentPath,
    isReady: selectedImage?.isReady ?? false,
    wgpuPhase,
    isCropping,
    uncroppedAdjustedPreviewUrl,
    showOriginal,
    compareView: activeCompareView,
    splitPosition,
    isReferenceCompare: !!originalPreview?.isReference,
    accent: [1, 1, 1, 1],
    bgPrimary: [24 / 255, 24 / 255, 24 / 255, 1.0],
    bgSecondary: [35 / 255, 35 / 255, 35 / 255, 1.0],
    checker: cutoutView,
  });
  const syncWgpuRef = useRef<() => void>(() => {});

  useEffect(() => {
    const rootStyle = getComputedStyle(document.documentElement);
    const bgPrimaryStr = rootStyle.getPropertyValue('--app-bg-primary') || 'rgb(24, 24, 24)';
    const bgSecondaryStr = rootStyle.getPropertyValue('--app-bg-secondary') || 'rgb(35, 35, 35)';
    const isNeutralGrey = appSettings?.editorNeutralGreyBg ?? false;

    wgpuStateRef.current = {
      useWgpuRenderer: appSettings?.useWgpuRenderer,
      path: contentPath,
      isReady: selectedImage?.isReady ?? false,
      wgpuPhase,
      isCropping,
      uncroppedAdjustedPreviewUrl,
      showOriginal,
      compareView: activeCompareView,
      splitPosition,
      isReferenceCompare: !!originalPreview?.isReference,
      accent: parseRgb(rootStyle.getPropertyValue('--app-accent') || 'rgb(255, 255, 255)'),
      bgPrimary: parseRgb(bgPrimaryStr),
      bgSecondary: isNeutralGrey ? NEUTRAL_GREY_RGB : parseRgb(bgSecondaryStr),
      checker: cutoutView,
    };
  }, [
    appSettings?.useWgpuRenderer,
    appSettings?.editorNeutralGreyBg,
    contentPath,
    selectedImage?.isReady,
    wgpuPhase,
    isCropping,
    uncroppedAdjustedPreviewUrl,
    showOriginal,
    activeCompareView,
    splitPosition,
    originalPreview?.isReference,
    appSettings?.theme,
    finalPreviewUrl,
    cutoutView,
  ]);

  useEffect(() => {
    syncWgpuRef.current();
  }, [
    appSettings?.useWgpuRenderer,
    appSettings?.editorNeutralGreyBg,
    contentPath,
    selectedImage?.isReady,
    wgpuPhase,
    isCropping,
    uncroppedAdjustedPreviewUrl,
    showOriginal,
    activeCompareView,
    splitPosition,
    originalPreview?.isReference,
    appSettings?.theme,
    finalPreviewUrl,
    imageRenderSize,
    cutoutView,
  ]);

  useEffect(() => {
    let isEffectActive = true;
    let isInvoking = false;

    const scheduleSync = () => {
      if (!isEffectActive || wgpuSyncRef.current !== null) return;
      wgpuSyncRef.current = requestAnimationFrame(() => {
        wgpuSyncRef.current = null;
        syncWgpu();
      });
    };

    const syncWgpu = () => {
      if (!isEffectActive) return;

      const state = wgpuStateRef.current;
      const container = imageContainerRef.current;

      if (!container) {
        scheduleSync();
        return;
      }

      const currentRect = container.getBoundingClientRect();
      const dpr = getDevicePixelRatio();
      const windowWidth = Math.max(window.innerWidth * dpr, 1);
      const windowHeight = Math.max(window.innerHeight * dpr, 1);

      const viewportRect = viewportRef.current?.getBoundingClientRect() ?? currentRect;
      const OVERLAP = 2;
      const clipX = (viewportRect.left - OVERLAP) * dpr;
      const clipY = (viewportRect.top - OVERLAP) * dpr;
      const clipW = Math.max((viewportRect.width + OVERLAP * 2) * dpr, 1);
      const clipH = Math.max((viewportRect.height + OVERLAP * 2) * dpr, 1);
      const irs = imageRenderSizeRef.current;

      const shouldHide =
        currentRect.width < 10 ||
        currentRect.height < 10 ||
        state.useWgpuRenderer === false ||
        state.wgpuPhase === 'hidden';
      const background = wgpuBackgroundRef.current;
      if (!shouldHide && background) {
        const { left, top, right, bottom } = viewportRect;
        const viewportClip = `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${left}px ${top}px, ${right}px ${top}px, ${right}px ${bottom}px, ${left}px ${bottom}px, ${left}px ${top}px)`;
        if (background.style.getPropertyValue('--editor-viewport-clip') !== viewportClip) {
          background.style.setProperty('--editor-viewport-clip', viewportClip);
        }
      }
      const isLayoutPending = !state.isReady || irs.width === 0 || irs.height === 0;

      if (shouldHide || isLayoutPending) {
        if (!shouldHide) return;

        const hiddenTransform = `${state.path},hidden,${windowWidth},${windowHeight},-999999,-999999,1,1,${clipX},${clipY},${clipW},${clipH},${state.bgPrimary?.join(',')},${state.bgSecondary?.join(',')}`;

        if (lastWgpuTransformRef.current !== hiddenTransform && !isInvoking) {
          lastWgpuTransformRef.current = hiddenTransform;
          isInvoking = true;
          invoke(Invokes.UpdateWgpuTransform, {
            payload: {
              windowWidth,
              windowHeight,
              x: -999999,
              y: -999999,
              width: 1,
              height: 1,
              clipX,
              clipY,
              clipWidth: clipW,
              clipHeight: clipH,
              bgPrimary: state.bgPrimary || [0, 0, 0, 1],
              bgSecondary: state.bgSecondary || [0, 0, 0, 1],
              pixelated: false,
              ...NO_SPLIT,
              path: state.path,
            },
          })
            .catch(() => {})
            .finally(() => {
              isInvoking = false;
              scheduleSync();
            });
        }
        return;
      }

      const scale = transformStateRef.current.scale;
      const posX = transformStateRef.current.positionX;
      const posY = transformStateRef.current.positionY;

      const cw = currentRect.width;
      const ch = currentRect.height;

      const offsetX = irs.width > 0 ? irs.offsetX : 0;
      const offsetY = irs.height > 0 ? irs.offsetY : 0;
      const baseW = irs.width > 0 ? irs.width : cw;
      const baseH = irs.height > 0 ? irs.height : ch;

      let screenX = (currentRect.left + posX + offsetX * scale) * dpr || 0;
      let screenY = (currentRect.top + posY + offsetY * scale) * dpr || 0;
      let screenW = baseW * scale * dpr || 1;
      let screenH = baseH * scale * dpr || 1;

      const isCropViewVisible = state.isCropping && state.uncroppedAdjustedPreviewUrl;

      if (isCropViewVisible) {
        screenX = -999999;
        screenY = -999999;
        screenW = 1;
        screenH = 1;
      } else {
        screenW = Math.max(screenW, 1);
        screenH = Math.max(screenH, 1);
      }

      const originalPaneLeft = originalPaneRef.current?.getBoundingClientRect().left;
      const visibleRect =
        state.compareView === 'vertical' || state.compareView === 'horizontal' ? getVisibleImageRect() : null;
      // Another picture is laid over the photo in the page, so the GPU only shows the edit.
      const divider = (handle: number) => ({ splitLine: 2 * dpr, splitHandle: handle * dpr, splitColor: state.accent });
      const split = state.isReferenceCompare
        ? NO_SPLIT
        : visibleRect && state.compareView === 'vertical'
          ? {
              ...NO_SPLIT,
              splitOrigin: [(currentRect.left + visibleRect.left + visibleRect.width * state.splitPosition) * dpr, 0],
              splitNormal: [1, 0],
              ...divider(currentRect.top + visibleRect.top + visibleRect.height / 2),
            }
          : visibleRect
            ? {
                ...NO_SPLIT,
                splitOrigin: [0, (currentRect.top + visibleRect.top + visibleRect.height * state.splitPosition) * dpr],
                splitNormal: [0, 1],
                ...divider(currentRect.left + visibleRect.left + visibleRect.width / 2),
              }
            : state.compareView === 'sideBySide' && originalPaneLeft !== undefined
              ? {
                  ...NO_SPLIT,
                  splitOrigin: [currentRect.left * dpr, 0],
                  splitNormal: [1, 0],
                  splitOffset: [(currentRect.left - originalPaneLeft) * dpr, 0],
                }
              : NO_SPLIT;

      const isArming = state.wgpuPhase === 'arming';
      const checker = state.checker ? CHECKER_CELL * dpr : 0;
      const currentTransform = `${state.path},${isArming},${windowWidth},${windowHeight},${screenX},${screenY},${screenW},${screenH},${clipX},${clipY},${clipW},${clipH},${state.bgPrimary?.join(',')},${state.bgSecondary?.join(',')},${split.splitOrigin},${split.splitNormal},${split.splitOffset},${split.splitLine},${split.splitHandle},${split.splitColor},${checker}`;

      if (lastWgpuTransformRef.current !== currentTransform && !isInvoking) {
        lastWgpuTransformRef.current = currentTransform;
        isInvoking = true;

        const isZoomedIn = scale >= maxScaleRef.current - 0.5;

        const sentPath = state.path;

        invoke<boolean>(Invokes.UpdateWgpuTransform, {
          payload: {
            windowWidth,
            windowHeight,
            x: screenX,
            y: screenY,
            width: screenW,
            height: screenH,
            clipX,
            clipY,
            clipWidth: clipW,
            clipHeight: clipH,
            bgPrimary: state.bgPrimary || [0, 0, 0, 1],
            bgSecondary: state.bgSecondary || [0, 0, 0, 1],
            pixelated: isZoomedIn,
            checker,
            ...split,
            path: sentPath,
            awaitPresent: isArming,
          },
        })
          .then((presented) => {
            if (!isArming) return;
            if (!presented) {
              lastWgpuTransformRef.current = null;
              return;
            }
            requestAnimationFrame(() => {
              useEditorStore
                .getState()
                .setEditor((s) =>
                  s.wgpuPhase === 'arming' && shownContent(s.selectedImage?.path) === sentPath
                    ? { wgpuPhase: 'live' }
                    : {},
                );
            });
          })
          .catch((err) => console.warn('WGPU Sync Error:', err))
          .finally(() => {
            isInvoking = false;
            scheduleSync();
          });
      }
    };

    syncWgpuRef.current = scheduleSync;
    syncWgpu();

    const container = imageContainerRef.current;
    const resizeObserver = new ResizeObserver(scheduleSync);
    if (container) {
      resizeObserver.observe(container);
    }
    window.addEventListener('resize', scheduleSync);

    return () => {
      isEffectActive = false;
      if (wgpuSyncRef.current !== null) {
        cancelAnimationFrame(wgpuSyncRef.current);
        wgpuSyncRef.current = null;
      }
      resizeObserver.disconnect();
      window.removeEventListener('resize', scheduleSync);
    };
  }, [getVisibleImageRect, wgpuBackgroundRef]);

  const overlayTriggerHash = useMemo(() => {
    let activeMaskDef = null;
    if (activePanel === Panel.Masks && activeMaskContainerId) {
      activeMaskDef = adjustments.masks?.find((c: MaskContainer) => c.id === activeMaskContainerId);
    } else if (activePanel === Panel.Ai && activeAiPatchContainerId) {
      activeMaskDef = adjustments.aiPatches?.find((p: AiPatch) => p.id === activeAiPatchContainerId);
    }

    if (!activeMaskDef) return null;

    const geometryKeys = [
      'crop',
      'rotation',
      'flipHorizontal',
      'flipVertical',
      'orientationSteps',
      'transformDistortion',
      'transformVertical',
      'transformHorizontal',
      'transformRotate',
      'transformAspect',
      'transformScale',
      'transformXOffset',
      'transformYOffset',
      'lensDistortionAmount',
      'lensVignetteAmount',
      'lensTcaAmount',
      'lensCorrectionMode',
      'lensMaker',
      'lensModel',
      'lensDistortionEnabled',
      'lensTcaEnabled',
      'lensVignetteEnabled',
    ];

    const geometry: any = {};
    geometryKeys.forEach((k) => {
      geometry[k] = (adjustments as any)[k];
    });

    const subMasks = activeMaskDef.subMasks?.map((sm: any) => {
      const { parameters, ...rest } = sm;
      const cleanParams = { ...parameters };
      const maskDataFingerprint = cleanParams.mask_data_base64
        ? `${cleanParams.mask_data_base64.length}-${cleanParams.mask_data_base64.slice(-20)}`
        : null;
      const maskDataCamelFingerprint = cleanParams.maskDataBase64
        ? `${cleanParams.maskDataBase64.length}-${cleanParams.maskDataBase64.slice(-20)}`
        : null;
      delete cleanParams.mask_data_base64;
      delete cleanParams.maskDataBase64;
      return {
        ...rest,
        parameters: cleanParams,
        _maskDataFingerprint: maskDataFingerprint,
        _maskDataCamelFingerprint: maskDataCamelFingerprint,
      };
    });

    return JSON.stringify({
      id: activeMaskDef.id,
      invert: activeMaskDef.invert,
      ...('opacity' in activeMaskDef ? { opacity: activeMaskDef.opacity } : {}),
      subMasks,
      geometry,
      renderSize: { w: imageRenderSize.width, h: imageRenderSize.height },
      track: 'track' in activeMaskDef ? activeMaskDef.track : null,
      frameTime: maskFrameTime,
      frameRevision: maskFrameRevision,
    });
  }, [
    activePanel,
    activeMaskContainerId,
    activeAiPatchContainerId,
    adjustments,
    imageRenderSize.width,
    imageRenderSize.height,
    maskFrameTime,
    maskFrameRevision,
  ]);

  useEffect(() => {
    let maskDefForOverlay = null;

    if (activePanel === Panel.Masks && activeMaskContainerId) {
      const activeMask = adjustments.masks?.find((c: MaskContainer) => c.id === activeMaskContainerId);
      if (activeMask) {
        maskDefForOverlay = {
          ...activeMask,
          adjustments: {},
        };
      }
    } else if (activePanel === Panel.Ai && activeAiPatchContainerId) {
      const activePatch = adjustments.aiPatches?.find((p: AiPatch) => p.id === activeAiPatchContainerId);
      if (activePatch) {
        maskDefForOverlay = {
          ...activePatch,
          adjustments: {},
          opacity: 100,
        };
      }
    }

    requestMaskOverlay(isVideoPlaying ? null : maskDefForOverlay, useEditorStore.getState().adjustments);
  }, [
    overlayTriggerHash,
    requestMaskOverlay,
    activePanel,
    activeMaskContainerId,
    activeAiPatchContainerId,
    imageRenderSize,
    isVideoPlaying,
  ]);

  useEffect(() => {
    let timer: number;
    if (showSpinner) {
      setIsLoaderVisible(true);
    } else {
      timer = setTimeout(() => setIsLoaderVisible(false), 300);
    }
    return () => clearTimeout(timer);
  }, [showSpinner]);

  useEffect(() => {
    const { aspectRatio, orientationSteps = 0, crop: currentAdjCrop, rotation = 0 } = adjustments;

    if (!isCropping) {
      prevCropParams.current = { rotation, aspectRatio, orientationSteps };
      return;
    }

    if (!selectedImage?.width || !selectedImage?.height) {
      return;
    }

    const effectiveRotation = liveRotation !== null && liveRotation !== undefined ? liveRotation : rotation;

    const geometryChanged =
      prevCropParams.current?.rotation !== rotation ||
      prevCropParams.current?.aspectRatio !== aspectRatio ||
      prevCropParams.current?.orientationSteps !== orientationSteps;

    const isDraggingRotation = liveRotation !== null && liveRotation !== undefined;
    const needsRecalc = currentAdjCrop === null || geometryChanged || isDraggingRotation;

    if (needsRecalc) {
      const { width: W, height: H } = getOrientedDimensions(
        selectedImage.width,
        selectedImage.height,
        orientationSteps,
      );
      const A = aspectRatio || (W > 0 && H > 0 ? W / H : 1);

      let nextPixelCrop: Crop | null;
      const aspectChanged = prevCropParams.current?.aspectRatio !== aspectRatio;
      const orientationChanged = prevCropParams.current?.orientationSteps !== orientationSteps;
      const rotationChanged = prevCropParams.current?.rotation !== rotation || isDraggingRotation;

      let isMaximized = false;
      if (currentAdjCrop) {
        const referenceRotation = prevCropParams.current?.rotation ?? rotation;
        const maxCropForReference = calculateCenteredCrop(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          A,
          referenceRotation,
        );

        if (
          maxCropForReference &&
          Math.abs(currentAdjCrop.x - maxCropForReference.x) <= 2 &&
          Math.abs(currentAdjCrop.y - maxCropForReference.y) <= 2 &&
          Math.abs(currentAdjCrop.width - maxCropForReference.width) <= 2 &&
          Math.abs(currentAdjCrop.height - maxCropForReference.height) <= 2
        ) {
          isMaximized = true;
        }
      }

      if (!currentAdjCrop || orientationChanged) {
        nextPixelCrop = calculateCenteredCrop(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          A,
          effectiveRotation,
        );
      } else if (aspectChanged) {
        if (aspectRatio === null) {
          nextPixelCrop = currentAdjCrop;
        } else {
          const curW = currentAdjCrop.width;
          const curH = currentAdjCrop.height;
          const curCx = currentAdjCrop.x + curW / 2;
          const curCy = currentAdjCrop.y + curH / 2;

          let newW = curW;
          let newH = curW / A;

          if (newH > curH) {
            newH = curH;
            newW = curH * A;
          }

          nextPixelCrop = {
            unit: 'px',
            x: Math.ceil(curCx - newW / 2),
            y: Math.ceil(curCy - newH / 2),
            width: Math.floor(newW),
            height: Math.floor(newH),
          };
        }

        if (!isCropWithinBounds(nextPixelCrop, W, H, effectiveRotation)) {
          nextPixelCrop = calculateCenteredCrop(
            selectedImage.width,
            selectedImage.height,
            orientationSteps,
            A,
            effectiveRotation,
          );
        }
      } else if (isMaximized && rotationChanged) {
        nextPixelCrop = calculateCenteredCrop(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          A,
          effectiveRotation,
        );
      } else {
        const referenceRotation = prevCropParams.current?.rotation ?? rotation;
        const rotationDelta = rotationChanged ? effectiveRotation - referenceRotation : 0;

        nextPixelCrop = calculateAutoCropForRotation(
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          A,
          effectiveRotation,
          currentAdjCrop,
          rotationDelta,
        );
      }

      if (nextPixelCrop) {
        const pc: PercentCrop = {
          unit: '%',
          x: (nextPixelCrop.x / W) * 100,
          y: (nextPixelCrop.y / H) * 100,
          width: (nextPixelCrop.width / W) * 100,
          height: (nextPixelCrop.height / H) * 100,
        };
        setCrop(pc);
        lastValidCropRef.current = pc;
      }
      if (!isDraggingRotation) {
        prevCropParams.current = { rotation, aspectRatio, orientationSteps };

        const normalizedCrop = normalizeCropChange(
          currentAdjCrop,
          nextPixelCrop,
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          rotation,
        );

        if (
          normalizedCrop !== currentAdjCrop &&
          (!normalizedCrop ||
            !currentAdjCrop ||
            Math.abs(currentAdjCrop.x - normalizedCrop.x) > 1 ||
            Math.abs(currentAdjCrop.y - normalizedCrop.y) > 1 ||
            Math.abs(currentAdjCrop.width - normalizedCrop.width) > 1 ||
            Math.abs(currentAdjCrop.height - normalizedCrop.height) > 1)
        ) {
          setAdjustments((prev: Adjustments) => ({ ...prev, crop: normalizedCrop }));
        }
      }
    }
  }, [
    adjustments.aspectRatio,
    adjustments.crop,
    adjustments.orientationSteps,
    adjustments.rotation,
    liveRotation,
    isCropping,
    selectedImage,
    setAdjustments,
  ]);

  useEffect(() => {
    if (!isCropping || !selectedImage?.width) {
      setCrop(null);
      lastValidCropRef.current = null;
      return;
    }

    if (liveRotation !== null && liveRotation !== undefined) {
      return;
    }

    const orientationSteps = adjustments.orientationSteps || 0;
    const isSwapped = orientationSteps === 1 || orientationSteps === 3;
    const cropBaseWidth = isSwapped ? selectedImage.height : selectedImage.width;
    const cropBaseHeight = isSwapped ? selectedImage.width : selectedImage.height;

    const { crop: pixelCrop } = adjustments;

    if (pixelCrop) {
      const pct: PercentCrop = {
        unit: '%',
        x: (pixelCrop.x / cropBaseWidth) * 100,
        y: (pixelCrop.y / cropBaseHeight) * 100,
        width: (pixelCrop.width / cropBaseWidth) * 100,
        height: (pixelCrop.height / cropBaseHeight) * 100,
      };
      setCrop(pct);
      lastValidCropRef.current = pct;
    }
  }, [isCropping, adjustments.crop, adjustments.orientationSteps, selectedImage, liveRotation]);

  const handleCropChange = useCallback(
    (_pixelCrop: Crop, percentCrop: PercentCrop) => {
      if (!selectedImage) return;

      const orientationSteps = adjustments.orientationSteps || 0;
      const isSwapped = orientationSteps === 1 || orientationSteps === 3;
      const W = isSwapped ? selectedImage.height : selectedImage.width;
      const H = isSwapped ? selectedImage.width : selectedImage.height;
      const rotation = liveRotation !== null && liveRotation !== undefined ? liveRotation : adjustments.rotation || 0;

      const MIN_CROP_PX = 64;
      const minPctW = (MIN_CROP_PX / W) * 100;
      const minPctH = (MIN_CROP_PX / H) * 100;

      if (percentCrop.width < minPctW || percentCrop.height < minPctH) {
        return;
      }

      const toPixel = (pc: PercentCrop): Crop => ({
        unit: 'px',
        x: (pc.x / 100) * W,
        y: (pc.y / 100) * H,
        width: (pc.width / 100) * W,
        height: (pc.height / 100) * H,
      });

      const resizeStart = cropResizeStartRef.current;
      if (resizeStart && isCtrlPressedRef.current) {
        const width = 2 * percentCrop.width - resizeStart.width;
        const height = 2 * percentCrop.height - resizeStart.height;
        if (width < minPctW || height < minPctH) {
          return;
        }

        const centered: PercentCrop = {
          unit: '%',
          x: resizeStart.x + resizeStart.width / 2 - width / 2,
          y: resizeStart.y + resizeStart.height / 2 - height / 2,
          width,
          height,
        };

        const nextCrop = fitCropTowards(resizeStart, centered, (candidate) =>
          checkCropValid(toPixel(candidate), W, H, rotation),
        );

        setCrop(nextCrop);
        lastValidCropRef.current = nextCrop;
        return;
      }

      if (checkCropValid(toPixel(percentCrop), W, H, rotation)) {
        setCrop(percentCrop);
        lastValidCropRef.current = percentCrop;
        return;
      }

      if (!lastValidCropRef.current) {
        setCrop(percentCrop);
        lastValidCropRef.current = percentCrop;
        return;
      }

      if (!checkCropValid(toPixel(lastValidCropRef.current), W, H, rotation)) {
        const lv = lastValidCropRef.current;
        const cx = lv.x + lv.width / 2;
        const cy = lv.y + lv.height / 2;
        let lo = 0;
        let hi = 1;
        let healed: PercentCrop = lv;
        for (let i = 0; i < 15; i++) {
          const mid = (lo + hi) / 2;
          const factor = 1 - mid;
          const test: PercentCrop = {
            unit: '%',
            x: cx - (lv.width / 2) * factor,
            y: cy - (lv.height / 2) * factor,
            width: lv.width * factor,
            height: lv.height * factor,
          };
          if (checkCropValid(toPixel(test), W, H, rotation)) {
            healed = test;
            hi = mid;
          } else {
            lo = mid;
          }
        }
        lastValidCropRef.current = healed;
      }

      const lastValid = lastValidCropRef.current;
      const oldL = lastValid.x;
      const oldT = lastValid.y;
      const oldR = lastValid.x + lastValid.width;
      const oldB = lastValid.y + lastValid.height;
      const oldW = lastValid.width;
      const oldH = lastValid.height;

      const newL = percentCrop.x;
      const newT = percentCrop.y;
      const newR = percentCrop.x + percentCrop.width;
      const newB = percentCrop.y + percentCrop.height;
      const newW = percentCrop.width;
      const newH = percentCrop.height;

      if (Math.abs(newW - oldW) < 1e-3 && Math.abs(newH - oldH) < 1e-3) {
        let finalCrop = { ...lastValid };

        const applyAxis = (axis: 'X' | 'Y') => {
          let low = 0,
            high = 1;
          let bestValid = { ...finalCrop };

          for (let i = 0; i < 15; i++) {
            const mid = (low + high) / 2;
            const testCrop = { ...finalCrop };

            if (axis === 'X') {
              testCrop.x = finalCrop.x + (percentCrop.x - lastValid.x) * mid;
            } else {
              testCrop.y = finalCrop.y + (percentCrop.y - lastValid.y) * mid;
            }

            if (checkCropValid(toPixel(testCrop), W, H, rotation)) {
              bestValid = { ...testCrop };
              low = mid;
            } else {
              high = mid;
            }
          }
          finalCrop = bestValid;
        };

        const dx = Math.abs(percentCrop.x - lastValid.x);
        const dy = Math.abs(percentCrop.y - lastValid.y);

        if (dx > dy) {
          applyAxis('X');
          applyAxis('Y');
        } else {
          applyAxis('Y');
          applyAxis('X');
        }

        setCrop(finalCrop);
        lastValidCropRef.current = finalCrop;
        return;
      }

      const lastRatio = oldW / oldH;
      const newRatio = newW / newH;
      const isProportional = adjustments.aspectRatio !== null || Math.abs(lastRatio - newRatio) < 0.005;

      if (isProportional) {
        const oldCX = oldL + oldW / 2;
        const oldCY = oldT + oldH / 2;
        const newCX = newL + newW / 2;
        const newCY = newT + newH / 2;

        const dTL = Math.hypot(newL - oldL, newT - oldT);
        const dTR = Math.hypot(newR - oldR, newT - oldT);
        const dBL = Math.hypot(newL - oldL, newB - oldB);
        const dBR = Math.hypot(newR - oldR, newB - oldB);
        const dTC = Math.hypot(newCX - oldCX, newT - oldT);
        const dBC = Math.hypot(newCX - oldCX, newB - oldB);
        const dLC = Math.hypot(newL - oldL, newCY - oldCY);
        const dRC = Math.hypot(newR - oldR, newCY - oldCY);
        const dC = Math.hypot(newCX - oldCX, newCY - oldCY);

        const minD = Math.min(dTL, dTR, dBL, dBR, dTC, dBC, dLC, dRC, dC);

        let targetCrop: PercentCrop = { ...percentCrop };

        if (minD === dTL) {
          targetCrop = { unit: '%', x: oldL, y: oldT, width: newW, height: newH };
        } else if (minD === dTR) {
          targetCrop = { unit: '%', x: oldR - newW, y: oldT, width: newW, height: newH };
        } else if (minD === dBL) {
          targetCrop = { unit: '%', x: oldL, y: oldB - newH, width: newW, height: newH };
        } else if (minD === dBR) {
          targetCrop = { unit: '%', x: oldR - newW, y: oldB - newH, width: newW, height: newH };
        } else if (minD === dTC) {
          targetCrop = { unit: '%', x: oldCX - newW / 2, y: oldT, width: newW, height: newH };
        } else if (minD === dBC) {
          targetCrop = { unit: '%', x: oldCX - newW / 2, y: oldB - newH, width: newW, height: newH };
        } else if (minD === dLC) {
          targetCrop = { unit: '%', x: oldL, y: oldCY - newH / 2, width: newW, height: newH };
        } else if (minD === dRC) {
          targetCrop = { unit: '%', x: oldR - newW, y: oldCY - newH / 2, width: newW, height: newH };
        } else if (minD === dC) {
          targetCrop = { unit: '%', x: oldCX - newW / 2, y: oldCY - newH / 2, width: newW, height: newH };
        }

        const isValidInitially = checkCropValid(toPixel(targetCrop), W, H, rotation);

        if (newW <= oldW && isValidInitially) {
          setCrop(targetCrop);
          lastValidCropRef.current = targetCrop;
        } else {
          let low = 0;
          let high = 1;
          let bestValid = { ...lastValid };

          for (let i = 0; i < 15; i++) {
            const mid = (low + high) / 2;
            const testCrop: PercentCrop = {
              unit: '%',
              x: oldL + (targetCrop.x - oldL) * mid,
              y: oldT + (targetCrop.y - oldT) * mid,
              width: oldW + (targetCrop.width - oldW) * mid,
              height: oldH + (targetCrop.height - oldH) * mid,
            };

            if (checkCropValid(toPixel(testCrop), W, H, rotation)) {
              bestValid = testCrop;
              low = mid;
            } else {
              high = mid;
            }
          }
          setCrop(bestValid);
          lastValidCropRef.current = bestValid;
        }
      } else {
        const eps = 1e-3;
        const tgtL = Math.abs(newL - oldL) < eps ? oldL : newL;
        const tgtT = Math.abs(newT - oldT) < eps ? oldT : newT;
        const tgtR = Math.abs(newR - oldR) < eps ? oldR : newR;
        const tgtB = Math.abs(newB - oldB) < eps ? oldB : newB;

        let currL = tgtL > oldL ? tgtL : oldL;
        let currT = tgtT > oldT ? tgtT : oldT;
        let currR = tgtR < oldR ? tgtR : oldR;
        let currB = tgtB < oldB ? tgtB : oldB;

        const expandEdge = (edge: 'L' | 'T' | 'R' | 'B', target: number) => {
          let low = 0,
            high = 1;
          const startVal = edge === 'L' ? currL : edge === 'T' ? currT : edge === 'R' ? currR : currB;
          let bestVal = startVal;

          for (let i = 0; i < 15; i++) {
            const mid = (low + high) / 2;
            const testVal = startVal + (target - startVal) * mid;

            const testCrop: PercentCrop = {
              unit: '%',
              x: edge === 'L' ? testVal : currL,
              y: edge === 'T' ? testVal : currT,
              width: (edge === 'R' ? testVal : currR) - (edge === 'L' ? testVal : currL),
              height: (edge === 'B' ? testVal : currB) - (edge === 'T' ? testVal : currT),
            };

            if (checkCropValid(toPixel(testCrop), W, H, rotation)) {
              bestVal = testVal;
              low = mid;
            } else {
              high = mid;
            }
          }

          if (edge === 'L') currL = bestVal;
          if (edge === 'T') currT = bestVal;
          if (edge === 'R') currR = bestVal;
          if (edge === 'B') currB = bestVal;
        };

        const expansions: Array<{ edge: 'L' | 'T' | 'R' | 'B'; target: number; delta: number }> = [];
        if (tgtL < oldL) expansions.push({ edge: 'L', target: tgtL, delta: oldL - tgtL });
        if (tgtT < oldT) expansions.push({ edge: 'T', target: tgtT, delta: oldT - tgtT });
        if (tgtR > oldR) expansions.push({ edge: 'R', target: tgtR, delta: tgtR - oldR });
        if (tgtB > oldB) expansions.push({ edge: 'B', target: tgtB, delta: tgtB - oldB });

        expansions.sort((a, b) => b.delta - a.delta);

        for (const exp of expansions) {
          expandEdge(exp.edge, exp.target);
        }

        const finalCrop: PercentCrop = {
          unit: '%',
          x: currL,
          y: currT,
          width: currR - currL,
          height: currB - currT,
        };

        setCrop(finalCrop);
        lastValidCropRef.current = finalCrop;
      }
    },
    [selectedImage, adjustments.orientationSteps, adjustments.rotation, adjustments.aspectRatio, liveRotation],
  );

  const handleCropComplete = useCallback(
    (_: any, completedCrop: PercentCrop) => {
      // ReactCrop reports the crop from its last render, which can lag behind the last validated drag update.
      const pc = lastValidCropRef.current ?? completedCrop;
      if (!pc.width || !pc.height || !selectedImage?.width) {
        return;
      }
      if (liveRotation !== null && liveRotation !== undefined) {
        return;
      }

      const orientationSteps = adjustments.orientationSteps || 0;
      const isSwapped = orientationSteps === 1 || orientationSteps === 3;

      const baseW = isSwapped ? selectedImage.height : selectedImage.width;
      const baseH = isSwapped ? selectedImage.width : selectedImage.height;

      const newPixelCrop: Crop = {
        unit: 'px',
        x: Math.ceil((pc.x / 100) * baseW - 1e-6),
        y: Math.ceil((pc.y / 100) * baseH - 1e-6),
        width: Math.floor((pc.width / 100) * baseW + 1e-6),
        height: Math.floor((pc.height / 100) * baseH + 1e-6),
      };

      setAdjustments((prev: Adjustments) => {
        const nextCrop = normalizeCropChange(
          prev.crop,
          newPixelCrop,
          selectedImage.width,
          selectedImage.height,
          orientationSteps,
          prev.rotation,
        );
        if (nextCrop !== prev.crop) {
          return { ...prev, crop: nextCrop };
        }
        return prev;
      });
    },
    [selectedImage, adjustments.orientationSteps, setAdjustments, liveRotation],
  );

  if (!selectedImage) {
    return null;
  }

  const isZoomActionActive = !isPanningDisabled;
  const isMaxZoom = transformScale >= maxScaleRef.current - 0.5;

  let cursorStyle = 'default';
  if ((isShiftPressed && !isBrushActive && !isCropping) || straightenDragLine) {
    cursorStyle = 'crosshair';
  } else if (isCtrlPressed && !isBrushActive && !isCropping) {
    cursorStyle = isCropPanningRef.current ? 'grabbing' : 'move';
  } else if (isPanningState && isMiddleMousePanning.current) {
    cursorStyle = 'grabbing';
  } else if (isZoomActionActive) {
    if (isPanningState) {
      cursorStyle = 'grabbing';
    } else if (transformScale > 1.01) {
      cursorStyle = 'zoom-out';
    } else {
      cursorStyle = 'zoom-in';
    }
  }

  const isWgpuActive = appSettings?.useWgpuRenderer !== false && wgpuPhase === 'live';
  const isSplitActive = activeCompareView === 'vertical' || activeCompareView === 'horizontal';
  const contentTransform = `translate(${transformStateRef.current.positionX}px, ${transformStateRef.current.positionY}px) scale(${transformStateRef.current.scale})`;
  const originalLayer = originalPreview?.url && (
    <div
      ref={originalContentRef}
      className="absolute inset-0 origin-top-left pointer-events-none"
      style={{ transform: contentTransform }}
    >
      <img
        alt=""
        src={originalPreview.url}
        className="absolute"
        style={{
          left: imageRenderSize.offsetX,
          top: imageRenderSize.offsetY,
          width: imageRenderSize.width,
          height: imageRenderSize.height,
          imageRendering: isMaxZoom ? 'pixelated' : 'auto',
          // Another picture keeps its own shape inside the photo's frame.
          ...(originalPreview.isReference && {
            objectFit: 'contain',
            backgroundColor: appSettings?.editorNeutralGreyBg ? '#808080' : 'var(--app-bg-secondary)',
          }),
        }}
      />
    </div>
  );
  const straightenOverlay = straightenDragLine && (
    <svg className="absolute inset-0 pointer-events-none z-[100]" style={{ width: '100%', height: '100%' }}>
      <line
        x1={straightenDragLine.start.x}
        y1={straightenDragLine.start.y}
        x2={straightenDragLine.end.x}
        y2={straightenDragLine.end.y}
        stroke="#0ea5e9"
        strokeWidth="2"
        strokeDasharray="4 4"
      />
    </svg>
  );
  const hasRenderedAnyPreview = wgpuPhase === 'live' || !!finalPreviewUrl;

  return (
    <div
      className={clsx(
        'flex-1 flex flex-col relative overflow-hidden min-h-0',
        !isInstantTransition && 'transition-all duration-300 ease-in-out',
        isFullScreen
          ? 'rounded-none p-0 gap-0'
          : clsx('rounded-lg p-2 gap-2', appSettings?.useWgpuRenderer !== false ? 'bg-transparent' : 'bg-bg-secondary'),
      )}
    >
      {hasRenderedAnyPreview && <div className="hidden" data-bench-id="editor-first-frame" />}
      <div
        className={clsx(
          'shrink-0 relative z-10',
          !isInstantTransition && 'transition-all duration-300 ease-in-out',
          isFullScreen ? 'max-h-0 opacity-0 m-0' : 'max-h-25 opacity-100',
          toolbarOverflowVisible ? 'overflow-visible' : 'overflow-hidden',
        )}
      >
        <EditorToolbar
          canRedo={editHistory.canRedo}
          canUndo={editHistory.canUndo}
          isAndroid={isAndroid}
          isLoading={isLoading}
          onBackToLibrary={onBackToLibrary}
          onImageSelect={onImageSelect}
          onRedo={editHistory.redo}
          onToggleFullScreen={toggleFullScreen}
          onToggleCompare={toggleCompare}
          onSelectCompareMode={selectCompareMode}
          onUndo={editHistory.undo}
          selectedImage={selectedImage}
          isComparing={showOriginal || compareView !== 'off'}
          compareMode={appSettings?.compareMode ?? 'toggle'}
          showDateView={showExifDateView}
          onToggleDateView={() => setShowExifDateView((prev) => !prev)}
          onZoomChange={handleZoomChange}
        />
      </div>

      <div
        ref={viewportRef}
        className={clsx(
          'flex-1 flex relative overflow-hidden isolate',
          isFullScreen ? 'rounded-none' : 'rounded-lg',
          appSettings?.useWgpuRenderer !== false && !isFullScreen && 'ring-[9999px] ring-bg-secondary',
          !isWgpuActive && (appSettings?.editorNeutralGreyBg ? 'bg-[#808080]' : 'bg-bg-secondary'),
        )}
      >
        {isSideBySide && (
          <div
            ref={originalPaneRef}
            className="flex-1 relative overflow-hidden touch-none border-r border-border-color"
            style={{ cursor: cursorStyle }}
            onContextMenu={handleContextMenu}
            onPointerDownCapture={forwardFromOriginalPane(handlePointerDown)}
            onPointerMove={forwardFromOriginalPane(handlePointerMove)}
            onPointerUp={forwardFromOriginalPane(handlePointerUp)}
            onPointerCancel={forwardFromOriginalPane(handlePointerUp)}
            onClick={forwardFromOriginalPane(handleClick)}
          >
            {activeCompareView === 'sideBySide' && originalLayer}
            {straightenOverlay}
          </div>
        )}
        <div
          className="flex-1 relative overflow-hidden touch-none"
          style={{ cursor: cursorStyle }}
          onContextMenu={handleContextMenu}
          ref={imageContainerRef}
          onPointerDownCapture={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerUp}
          onClick={handleClick}
        >
          {showSpinner && (
            <div
              className={clsx(
                'absolute inset-0 bg-bg-secondary/80 flex items-center justify-center z-50 transition-opacity duration-300',
                isLoaderVisible ? 'opacity-100' : 'opacity-0 pointer-events-none',
              )}
            >
              <Loader2 size={48} className="animate-spin text-accent" />
            </div>
          )}

          <div
            ref={contentRef}
            className="w-full h-full flex items-center justify-center origin-top-left"
            style={{ transform: contentTransform }}
          >
            <ImageCanvas
              appSettings={appSettings}
              activeAiPatchContainerId={activeAiPatchContainerId}
              activeAiSubMaskId={activeAiSubMaskId}
              activeMaskContainerId={activeMaskContainerId}
              activeMaskId={activeMaskId}
              adjustments={adjustments}
              brushSettings={brushSettings}
              crop={crop}
              finalPreviewUrl={finalPreviewUrl}
              handleCropComplete={handleCropComplete}
              imageRenderSize={imageRenderSize}
              isAiEditing={isAiEditing}
              isCropping={isCropping}
              isMaskControlHovered={isMaskControlHovered}
              isMasking={isMasking}
              isStraightenActive={isStraightenActive}
              isRotationActive={isRotationActive}
              isSliderDragging={isSliderDragging}
              maskOverlay={maskOverlay}
              onGenerateAiMask={handleGenerateAiMask}
              onSelectAiPatchContainer={handleSelectAiPatchContainer}
              onSelectMaskContainer={handleSelectMaskContainer}
              onLiveMaskPreview={handleLiveMaskPreview}
              onStampSource={handleStampSource}
              onQuickErase={handleQuickErase}
              onSelectAiSubMask={handleSelectAiSubMask}
              onSelectMask={handleSelectMask}
              onStraighten={handleStraighten}
              selectedImage={selectedImage}
              setCrop={handleCropChange}
              setIsMaskHovered={setIsMaskHovered}
              setIsMaskTouchInteracting={setIsMaskTouchInteracting}
              showOriginal={showOriginal}
              uncroppedAdjustedPreviewUrl={uncroppedAdjustedPreviewUrl}
              updateSubMask={updateSubMaskLocal}
              isWbPickerActive={isWbPickerActive}
              onWbPicked={handleWbPicked}
              setAdjustments={setAdjustments}
              overlayRotation={overlayRotation}
              overlayMode={overlayMode}
              cursorStyle={cursorStyle}
              isMaxZoom={isMaxZoom}
              liveRotation={liveRotation}
              transformScale={transformScale}
              wgpuPhase={wgpuPhase}
              overlayRoot={overlayRoot}
              subscribeViewTransform={subscribeViewTransform}
            />
          </div>
          <div ref={setOverlayRoot} className="absolute inset-0 overflow-hidden pointer-events-none" />
          {isSplitActive && (
            <>
              <div ref={originalClipRef} className="absolute inset-0 pointer-events-none">
                {originalLayer}
              </div>
              <SplitDivider
                boundsRef={splitBoundsRef}
                isDrawnNatively={isWgpuActive && !originalPreview?.isReference}
                isVertical={activeCompareView === 'vertical'}
                position={splitPosition}
                onPositionChange={handleSplitPositionChange}
              />
            </>
          )}
          {activeCompareView !== 'off' && <CompareExitButton />}
          {straightenOverlay}
        </div>
        <WatermarkCanvasOverlay
          imageRenderSize={imageRenderSize}
          subscribeViewTransform={subscribeViewTransform}
          containerRef={imageContainerRef}
          hidden={isCropping || isMasking || isAiEditing || showOriginal || activeCompareView !== 'off'}
        />
        <SpeedEditOverlay />
        <ViewerModePill />
      </div>
    </div>
  );
}
