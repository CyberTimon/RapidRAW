import React, { useEffect, useState, useRef, useMemo, useCallback } from 'react';
import { useTranslation } from 'react-i18next';
import { List, useListCallbackRef } from 'react-window';
import {
  Loader2,
  Star as StarIcon,
  ZoomIn,
  ZoomOut,
  Link,
  SquarePen,
  Tag,
  X,
  Check,
  Plus,
  SlidersHorizontal,
  Info,
  Minus,
  Undo,
} from 'lucide-react';
import { motion, AnimatePresence } from 'framer-motion';
import clsx from 'clsx';
import { ImageFile, ImageFlag } from '../../../types/library';
import { ThumbnailAspectRatio } from '../../../types/settings';
import FlagToggles from './FlagToggles';
import FlagBadges from './FlagBadges';
import { Thumbnail } from './LibraryItems';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useEditorStore } from '../../../store/useEditorStore';
import { useProcessStore } from '../../../store/useProcessStore';
import { loadCullingPreview } from '../../../utils/cullingPreview';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { actionFor, comboMapFor } from '../../../utils/keyboardUtils';
import { useShortcut } from '../../../hooks/useShortcuts';
import { NON_TEXT_INPUT_TYPES } from '../../../hooks/useKeyboardShortcuts';
import { editLabel, isProjectPath, libraryName } from '../../../store/videoIntegration';
import { useLibraryActions } from '../../../hooks/useLibraryActions';
import { COLOR_LABELS, Color } from '../../../utils/adjustments';
import { libraryTimeline, useLibraryHistory } from '../../../utils/libraryUndo';
import {
  KeywordPath,
  hasKeyword,
  keywordKey,
  keywordLabel,
  keywordLeaf,
  keywordsOf,
  sortKeywords,
} from '../../../utils/keywords';
import KeywordField from './KeywordField';
import KeywordSuggestionChips from './KeywordSuggestionChips';
import { useAutoSuggestions } from '../../../store/useKeywordSuggestions';
import { videoFacts } from '../../../utils/exif';
import { photoItems, videoFactItems } from '../editor/ExifIcons';
import { VideoBadge, VideoSkim } from './VideoOverlays';

const NOOP = () => {};

const DEFAULT_SLOTS = 6;
const MAX_SLOTS = 12;
const ROW_LENGTHS = [1, 1, 2, 2, 2, 3, 3, 4, 4, 3, 4, 4, 4];
const MAX_PREVIEW_REQUESTS = 2;

const previewQueue: Array<() => Promise<void>> = [];
let previewRequests = 0;

const runPreviewQueue = () => {
  while (previewRequests < MAX_PREVIEW_REQUESTS && previewQueue.length > 0) {
    const request = previewQueue.shift()!;
    previewRequests++;
    void request().finally(() => {
      previewRequests--;
      runPreviewQueue();
    });
  }
};

const queuePreview = (request: () => Promise<void>) => {
  previewQueue.push(request);
  runPreviewQueue();
  return () => {
    const index = previewQueue.indexOf(request);
    if (index !== -1) previewQueue.splice(index, 1);
  };
};

function arrangeSlots(
  slots: string[],
  previousSelection: string[],
  selection: string[],
  listOrder: Map<string, number>,
  slotCount: number,
): string[] {
  const byListOrder = (a: string, b: string) => (listOrder.get(a) ?? 0) - (listOrder.get(b) ?? 0);
  const before = new Set(previousSelection);
  const fresh = selection.filter((p) => !before.has(p) && listOrder.has(p));
  if (fresh.length > 1) {
    return selection
      .filter((p) => listOrder.has(p))
      .sort(byListOrder)
      .slice(0, slotCount);
  }

  const selected = new Set(selection);
  const next: Array<string | null> = slots.slice(0, slotCount).map((p) => (selected.has(p) ? p : null));

  const [added] = fresh;
  if (added && !next.includes(added)) {
    let index = next.indexOf(null);
    if (index === -1 && next.length < slotCount) index = next.length;
    if (index === -1) {
      const oldest = next.reduce((a, b) => (selection.indexOf(a!) <= selection.indexOf(b!) ? a : b));
      index = next.indexOf(oldest);
    }
    next[index] = added;
  }

  const queue = selection.filter((p) => listOrder.has(p) && !next.includes(p)).sort(byListOrder);
  const filled = next.map((p) => p ?? queue.shift() ?? null);
  while (filled.length < slotCount && queue.length > 0) filled.push(queue.shift()!);
  return filled.filter((p): p is string => !!p);
}

const EDITED_PREVIEW_DELAY_MS = 800;
const LIVE_PREVIEW_SETTLE_MS = 3000;

interface SyncViewport {
  isActive: boolean;
  zoom: number;
  pan: { x: number; y: number };
  isDragging: boolean;
}

function CullingPreview({
  image,
  rating,
  isActive,
  isRowHovered,
  syncViewport,
  setSyncViewport,
  onImageClick,
  onContextMenu,
  onImageDoubleClick,
  hoveredPath,
  setHoveredCullingPath,
  showRateBar,
  setShowRateBar,
  showInfoBar,
  setShowInfoBar,
  onRemove,
}: {
  image: ImageFile;
  rating: number;
  isActive: boolean;
  isRowHovered: boolean;
  syncViewport: SyncViewport;
  setSyncViewport: React.Dispatch<React.SetStateAction<SyncViewport>>;
  onImageClick: (path: string, event: React.MouseEvent) => void;
  onContextMenu: (e: React.MouseEvent, path: string, forceSingleSelection?: boolean) => void;
  onImageDoubleClick: (path: string) => void;
  hoveredPath: string | null;
  setHoveredCullingPath: (path: string | null) => void;
  showRateBar: boolean;
  setShowRateBar: React.Dispatch<React.SetStateAction<boolean>>;
  showInfoBar: boolean;
  setShowInfoBar: React.Dispatch<React.SetStateAction<boolean>>;
  onRemove?: () => void;
}) {
  const { t } = useTranslation();
  const thumbUrl = useProcessStore((s) => s.mediumThumbnails[image.path] || s.thumbnails[image.path]);
  const initialPreview = useProcessStore((s) => s.previews[image.path]);
  const setPreview = useProcessStore((s) => s.setPreview);
  const safeThumbKey = thumbUrl || '';
  const [highResSrc, setHighResSrc] = useState<string | null>(
    initialPreview?.thumbKey === safeThumbKey ? initialPreview.url : null,
  );
  const isEditorOpen = useUIStore((s) => s.activeView === 'editor');
  const hasSelectedImage = useEditorStore((s) => !!s.selectedImage);
  const isHidden = isEditorOpen && hasSelectedImage;

  const editorPatchUrl = useEditorStore((s) =>
    s.selectedImage?.path === image.path ? (s.interactivePatch?.url ?? null) : null,
  );
  const editorPreviewUrl = useEditorStore((s) => (s.selectedImage?.path === image.path ? s.finalPreviewUrl : null));
  const [liveSrc, setLiveSrc] = useState<string | null>(null);
  const lastLiveEditRef = useRef(0);
  const [isLoading, setIsLoading] = useState(!highResSrc);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [isDragging, setIsDragging] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const imageRef = useRef<HTMLImageElement>(null);
  const dragStartMouse = useRef({ x: 0, y: 0 });
  const dragStartPan = useRef({ x: 0, y: 0 });
  const hasDragged = useRef(false);
  const zoomRef = useRef(zoom);
  const panRef = useRef(pan);
  const [fitScale, setFitScale] = useState<number | null>(null);
  const { handleRate, handleToggleFlag, handleSetColorLabel, handleKeywordsChanged } = useLibraryActions();
  const removeShortcut = useShortcut('cull_remove');
  const currentColor = image.label ?? null;

  const colorLabel = useMemo(() => {
    return COLOR_LABELS.find((c: Color) => c.name === currentColor) || null;
  }, [currentColor]);

  const displayEditIcon = useSettingsStore((s) => s.appSettings?.displayEditIcon ?? true);
  const showEditIcon = image.is_edited && displayEditIcon;
  const hasRating = rating > 0 && image.flag !== ImageFlag.Reject;
  const hasAnyOverlay = showEditIcon || !!colorLabel || hasRating || !!image.flag;

  const currentKeywords = useMemo(() => sortKeywords(keywordsOf(image)), [image]);
  const keywordPaths = useMemo(() => [image.path], [image.path]);

  const imageExif = useLibraryStore((s) => s.exifByPath[image.path]);
  const { exifHeading, items, duration } = useMemo(() => {
    const facts = videoFacts(imageExif);
    return {
      exifHeading: facts ? t('video.mediaPool.kinds.video') : t('library.culling.cameraSettings'),
      items: (facts ? videoFactItems(facts, t, 'resolution') : photoItems(imageExif, t)).filter((item) => item.value),
      duration: facts?.duration ?? '',
    };
  }, [imageExif, t]);
  const hasExif = items.length > 0;
  const isVideo = image.is_video || image.is_video_project;

  const imageWidth = (image as any).width || imageExif?.ExifImageWidth || imageExif?.PixelXDimension;
  const imageHeight = (image as any).height || imageExif?.ExifImageHeight || imageExif?.PixelYDimension;

  const handleAddKeywords = (list: Array<KeywordPath>) => {
    const missing = list.filter((keyword) => !hasKeyword(currentKeywords, keyword));
    return missing.length === 0 || handleKeywordsChanged([image.path], { add: missing });
  };

  const handleRemoveKeyword = (keyword: KeywordPath) => handleKeywordsChanged([image.path], { remove: [keyword] });

  useEffect(() => {
    zoomRef.current = zoom;
    panRef.current = pan;
  }, [zoom, pan]);

  const baseName = libraryName(image.path);
  const isVirtualCopy = image.path.includes('?vc=');

  const updateFitScale = useCallback(() => {
    if (!containerRef.current || !imageRef.current) return;
    const { naturalWidth, naturalHeight } = imageRef.current;
    if (!naturalWidth || !naturalHeight) return;

    const { clientWidth, clientHeight } = containerRef.current;
    const scale = Math.min(clientWidth / naturalWidth, clientHeight / naturalHeight);
    setFitScale(scale);
  }, []);

  useEffect(() => {
    if (imageRef.current && imageRef.current.complete) {
      updateFitScale();
    }
  }, [highResSrc, updateFitScale]);

  useEffect(() => {
    const observer = new ResizeObserver(() => {
      updateFitScale();
    });
    if (containerRef.current) {
      observer.observe(containerRef.current);
    }
    return () => observer.disconnect();
  }, [updateFitScale]);

  const clearLivePreview = useCallback(() => {
    lastLiveEditRef.current = 0;
    setLiveSrc(null);
  }, []);

  useEffect(() => {
    if (!editorPatchUrl) return;
    lastLiveEditRef.current = Date.now();
    setLiveSrc(editorPatchUrl);
  }, [editorPatchUrl]);

  useEffect(() => {
    if (editorPreviewUrl && lastLiveEditRef.current) setLiveSrc(editorPreviewUrl);
  }, [editorPreviewUrl]);

  useEffect(() => {
    if (!liveSrc || isLoading || !highResSrc) return;
    const editAt = lastLiveEditRef.current;
    const timer = setTimeout(() => {
      if (lastLiveEditRef.current === editAt && !useEditorStore.getState().isSliderDragging) {
        clearLivePreview();
      }
    }, LIVE_PREVIEW_SETTLE_MS);
    return () => clearTimeout(timer);
  }, [liveSrc, isLoading, highResSrc, clearLivePreview]);

  useEffect(() => {
    if (isHidden) return;
    if (isProjectPath(image.path)) {
      setHighResSrc(null);
      setIsLoading(false);
      return;
    }
    const thumbKeyAt = Date.now();
    const currentPreview = useProcessStore.getState().previews[image.path];
    if (currentPreview && currentPreview.thumbKey === safeThumbKey) {
      setHighResSrc(currentPreview.url);
      setIsLoading(false);
      setPreview(image.path, currentPreview.url, safeThumbKey);
      clearLivePreview();
      return;
    }

    let active = true;
    setIsLoading(true);
    setHighResSrc(null);

    let dequeue: (() => void) | undefined;
    const load = () => {
      if (useEditorStore.getState().isSliderDragging) {
        delayTimeout = setTimeout(load, EDITED_PREVIEW_DELAY_MS);
        return;
      }
      dequeue = queuePreview(() =>
        loadCullingPreview(image.path, safeThumbKey)
          .then((url) => {
            if (!active) return;
            setHighResSrc(url);
            if (lastLiveEditRef.current <= thumbKeyAt) clearLivePreview();
          })
          .catch((err) => console.error('Fallback preview generation also failed:', err))
          .finally(() => {
            if (active) setIsLoading(false);
          }),
      );
    };

    const delay = lastLiveEditRef.current ? EDITED_PREVIEW_DELAY_MS : 200;
    let delayTimeout = setTimeout(load, delay);

    return () => {
      active = false;
      clearTimeout(delayTimeout);
      dequeue?.();
    };
  }, [image.path, safeThumbKey, setPreview, isHidden, clearLivePreview]);

  useEffect(() => {
    if (syncViewport.isActive) {
      setZoom(syncViewport.zoom);
      setPan(syncViewport.pan);
    }
  }, [syncViewport.isActive, syncViewport.zoom, syncViewport.pan]);

  const updateViewport = (newZoom: number, newPan: { x: number; y: number }) => {
    setZoom(newZoom);
    setPan(newPan);
    if (syncViewport.isActive) {
      setSyncViewport((prev) => ({ ...prev, isActive: true, zoom: newZoom, pan: newPan }));
    }
  };

  useEffect(() => {
    if (!isDragging) return;
    const handleWindowMouseMove = (e: MouseEvent) => {
      const dx = e.clientX - dragStartMouse.current.x;
      const dy = e.clientY - dragStartMouse.current.y;

      if (Math.abs(dx) > 2 || Math.abs(dy) > 2) {
        hasDragged.current = true;
      }

      const newPan = {
        x: dragStartPan.current.x + dx,
        y: dragStartPan.current.y + dy,
      };

      updateViewport(zoomRef.current, newPan);
    };

    const handleWindowMouseUp = () => {
      setIsDragging(false);
      setSyncViewport((prev) => (prev.isActive ? { ...prev, isDragging: false } : prev));
    };

    window.addEventListener('mousemove', handleWindowMouseMove);
    window.addEventListener('mouseup', handleWindowMouseUp);
    return () => {
      window.removeEventListener('mousemove', handleWindowMouseMove);
      window.removeEventListener('mouseup', handleWindowMouseUp);
    };
  }, [isDragging, setSyncViewport]);

  const handleMouseDown = (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    setIsDragging(true);
    hasDragged.current = false;
    dragStartMouse.current = { x: e.clientX, y: e.clientY };
    dragStartPan.current = { x: panRef.current.x, y: panRef.current.y };
    setSyncViewport((prev) => (prev.isActive ? { ...prev, isDragging: true } : prev));
  };

  const handleClick = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (hasDragged.current) return;

    if (showRateBar || showInfoBar) {
      if (showRateBar) setShowRateBar(false);
      if (showInfoBar) setShowInfoBar(false);
      return;
    }

    if (Math.abs(zoom - 1) > 0.01 || pan.x !== 0 || pan.y !== 0) {
      updateViewport(1, { x: 0, y: 0 });
    } else {
      const targetZoom = fitScale ? 1 / fitScale : 2;
      if (containerRef.current) {
        const rect = containerRef.current.getBoundingClientRect();
        const mouseX = e.clientX - rect.left - rect.width / 2;
        const mouseY = e.clientY - rect.top - rect.height / 2;

        const newPanX = -mouseX * (targetZoom - 1);
        const newPanY = -mouseY * (targetZoom - 1);

        updateViewport(targetZoom, { x: newPanX, y: newPanY });
      } else {
        updateViewport(targetZoom, { x: 0, y: 0 });
      }
    }
  };

  const maxCSSScale = fitScale ? 10 / fitScale : 10;
  const isMaxZoom = zoom >= maxCSSScale;

  const handleWheel = (e: React.WheelEvent) => {
    e.stopPropagation();
    if (!containerRef.current) return;
    const rect = containerRef.current.getBoundingClientRect();
    const mouseX = e.clientX - rect.left - rect.width / 2;
    const mouseY = e.clientY - rect.top - rect.height / 2;

    const zoomFactor = Math.exp(-e.deltaY * 0.002);

    const minCSSScale = fitScale ? 0.01 / fitScale : 0.1;

    const newZoom = Math.min(Math.max(minCSSScale, zoom * zoomFactor), maxCSSScale);
    const scaleRatio = newZoom / zoom;

    const mouseFromCenterX = mouseX - pan.x;
    const mouseFromCenterY = mouseY - pan.y;
    const newPanX = mouseX - mouseFromCenterX * scaleRatio;
    const newPanY = mouseY - mouseFromCenterY * scaleRatio;

    updateViewport(newZoom, { x: newPanX, y: newPanY });
  };

  const handleZoomIn = (e: React.MouseEvent) => {
    e.stopPropagation();
    const newZoom = Math.min(maxCSSScale, zoom * 1.25);
    const ratio = newZoom / zoom;
    updateViewport(newZoom, { x: pan.x * ratio, y: pan.y * ratio });
  };

  const handleZoomOut = (e: React.MouseEvent) => {
    e.stopPropagation();
    const minCSSScale = fitScale ? 0.01 / fitScale : 0.1;
    const newZoom = Math.max(minCSSScale, zoom / 1.25);
    const ratio = newZoom / zoom;
    updateViewport(newZoom, { x: pan.x * ratio, y: pan.y * ratio });
  };

  const handleToggle1to1 = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!fitScale) return;

    const currentAbsoluteZoom = zoom * fitScale;
    if (Math.abs(currentAbsoluteZoom - 1) < 0.05) {
      updateViewport(1, { x: 0, y: 0 });
    } else {
      updateViewport(1 / fitScale, { x: 0, y: 0 });
    }
  };

  const toggleSync = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (syncViewport.isActive) {
      setSyncViewport((prev) => ({ ...prev, isActive: false }));
    } else {
      setSyncViewport({ isActive: true, zoom, pan, isDragging: false });
    }
  };

  const effectiveDragging = isDragging || (syncViewport.isActive && syncViewport.isDragging);

  const SCALE_FACTOR = 4;
  const imageTransformStyle: React.CSSProperties = {
    position: 'relative',
    width: `${SCALE_FACTOR * 100}%`,
    height: `${SCALE_FACTOR * 100}%`,
    flexShrink: 0,
    transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom / SCALE_FACTOR})`,
    transition: effectiveDragging ? 'none' : 'transform 0.1s ease-out',
    transformOrigin: 'center center',
    willChange: 'transform',
  };

  const isHovered = hoveredPath === image.path;
  const isActiveFallback = isActive && !hoveredPath;
  const displayMenu = isHovered || isActiveFallback;

  const isRateMenuVisible = showRateBar && displayMenu;
  const isInfoMenuVisible = showInfoBar && displayMenu;

  useAutoSuggestions(isRateMenuVisible ? keywordPaths : [], 'culling');

  return (
    <div
      ref={containerRef}
      data-culling-path={image.path}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onContextMenu(e, image.path, true);
      }}
      onClick={handleClick}
      onWheel={handleWheel}
      onMouseDown={handleMouseDown}
      onMouseEnter={() => setHoveredCullingPath(image.path)}
      onMouseLeave={() => setHoveredCullingPath(null)}
      className="@container relative flex items-center justify-center w-full h-full overflow-hidden group bg-bg-primary rounded-lg shadow-sm border border-border-color/10 cursor-grab active:cursor-grabbing select-none"
    >
      <div
        className="absolute inset-0 opacity-20 pointer-events-none z-0"
        style={{
          backgroundImage: 'radial-gradient(#444 1px, transparent 1px)',
          backgroundSize: '24px 24px',
        }}
      />

      <motion.div
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        transition={{ duration: 0.2 }}
        className="absolute inset-0 flex items-center justify-center pointer-events-none z-10"
        style={{ isolation: 'isolate' }}
      >
        <div style={imageTransformStyle}>
          {thumbUrl && (
            <img
              src={thumbUrl}
              className="absolute inset-0 w-full h-full object-contain"
              alt={t('library.culling.altThumbnailLoading')}
              draggable={false}
            />
          )}

          {highResSrc && (
            <motion.img
              ref={imageRef}
              onLoad={updateFitScale}
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              transition={{ duration: 0.3 }}
              src={highResSrc}
              className="absolute inset-0 w-full h-full object-contain"
              style={{ imageRendering: isMaxZoom ? 'pixelated' : 'auto' }}
              alt={t('library.culling.altCullingPreviewHighRes')}
              draggable={false}
            />
          )}

          {liveSrc && (
            <img
              src={liveSrc}
              className="absolute inset-0 w-full h-full object-contain"
              alt=""
              aria-hidden
              draggable={false}
            />
          )}
        </div>
      </motion.div>

      {image.is_video && !image.is_cloud_placeholder && zoom === 1 && thumbUrl && (
        <VideoSkim path={image.path} fit="contain" className="z-10" />
      )}

      {isVideo && (
        <VideoBadge
          project={image.is_video_project}
          duration={duration}
          className="absolute top-2 left-2 z-20 pointer-events-none"
        />
      )}

      {onRemove && (
        <button
          onClick={(e) => {
            e.stopPropagation();
            if (e.detail < 2) onRemove();
          }}
          onMouseDown={(e) => e.stopPropagation()}
          className="absolute top-2 right-2 z-20 p-1.5 rounded-full bg-black/55 backdrop-blur-md border border-white/15 text-white/80 hover:text-white hover:bg-black/75 transition-opacity duration-200 opacity-0 group-hover:opacity-100 pointer-events-auto"
          aria-label={t('library.culling.removeFromComparison')}
          data-tooltip={t('library.culling.removeFromComparison')}
          {...removeShortcut}
        >
          <X size={14} />
        </button>
      )}

      <AnimatePresence>
        {isInfoMenuVisible && (
          <motion.div
            initial={{ opacity: 0, y: 10, scale: 0.95 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 10, scale: 0.95 }}
            transition={{ duration: 0.15 }}
            className="absolute bottom-[5.75rem] left-1/2 -translate-x-1/2 flex flex-col gap-4 bg-bg-primary/70 backdrop-blur-md p-4 rounded-xl border border-white/10 shadow-xl z-30 pointer-events-auto w-64 max-h-[70%] overflow-y-auto custom-scrollbar"
            onMouseDown={(e) => e.stopPropagation()}
            onWheel={(e) => e.stopPropagation()}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <Text variant={TextVariants.small} weight={TextWeights.semibold} className="text-white">
                {t('library.culling.metadata')}
              </Text>
              <button
                onClick={() => setShowInfoBar(false)}
                className="text-white/50 hover:text-white transition-colors"
              >
                <X size={14} />
              </button>
            </div>

            <div className="flex flex-col gap-4">
              {imageWidth && imageHeight && (
                <div>
                  <Text
                    variant={TextVariants.small}
                    className="text-white/50 text-[10px] uppercase tracking-wider mb-1.5 block"
                  >
                    {t('library.culling.dimensions')}
                  </Text>
                  <Text variant={TextVariants.small} className="text-white">
                    {imageWidth} × {imageHeight}
                  </Text>
                </div>
              )}

              {hasExif && (
                <div>
                  <Text
                    variant={TextVariants.small}
                    className="text-white/50 text-[10px] uppercase tracking-wider mb-1.5 block"
                  >
                    {exifHeading}
                  </Text>
                  <div className="grid grid-cols-2 gap-3">
                    {items.map(({ key, icon: Icon, value, tooltip }) => (
                      <div key={key} className="flex items-center gap-1.5 text-white/90" title={tooltip}>
                        <span className="opacity-70">
                          <Icon className="w-4 h-4" />
                        </span>
                        <Text variant={TextVariants.small}>{value}</Text>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {!hasExif && !imageWidth && !imageHeight && (
                <Text variant={TextVariants.small} className="text-white/50 italic">
                  {t('library.culling.noMetadataAvailable')}
                </Text>
              )}
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <AnimatePresence>
        {isRateMenuVisible && (
          <motion.div
            initial={{ opacity: 0, y: 10, scale: 0.95 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 10, scale: 0.95 }}
            transition={{ duration: 0.15 }}
            className="absolute bottom-[5.75rem] left-1/2 -translate-x-1/2 flex flex-col gap-4 bg-bg-primary/70 backdrop-blur-md p-4 rounded-xl border border-white/10 shadow-xl z-30 pointer-events-auto w-64 max-h-[70%] overflow-y-auto custom-scrollbar"
            onMouseDown={(e) => e.stopPropagation()}
            onWheel={(e) => e.stopPropagation()}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between">
              <Text variant={TextVariants.small} weight={TextWeights.semibold} className="text-white">
                {t('library.culling.rateAndLabel')}
              </Text>
              <button
                onClick={() => setShowRateBar(false)}
                className="text-white/50 hover:text-white transition-colors"
              >
                <X size={14} />
              </button>
            </div>

            <div>
              <Text
                variant={TextVariants.small}
                className="text-white/50 text-[10px] uppercase tracking-wider mb-1.5 block"
              >
                {t('library.culling.rating')}
              </Text>
              <div className="flex items-center gap-1.5">
                {[1, 2, 3, 4, 5].map((star) => (
                  <button
                    key={star}
                    onClick={() => handleRate(star, [image.path])}
                    className="focus:outline-hidden transition-transform active:scale-95 hover:scale-110"
                  >
                    <StarIcon
                      size={18}
                      className={clsx(
                        'transition-colors duration-200',
                        star <= rating
                          ? 'fill-accent text-accent'
                          : 'fill-transparent text-white/30 hover:text-white/80',
                      )}
                    />
                  </button>
                ))}
                <div className="w-px h-4 bg-white/20 mx-1" />
                <FlagToggles
                  flag={image.flag}
                  onToggle={(flag) => handleToggleFlag(flag, [image.path])}
                  inactiveClassName="text-white/30 hover:text-white/80"
                />
              </div>
            </div>

            <div>
              <Text
                variant={TextVariants.small}
                className="text-white/50 text-[10px] uppercase tracking-wider mb-1.5 block"
              >
                {t('library.culling.colorLabel')}
              </Text>
              <div className="flex flex-wrap gap-2">
                <button
                  onClick={() => handleSetColorLabel(null, [image.path])}
                  className={clsx(
                    'w-5 h-5 rounded-full flex items-center justify-center transition-all hover:scale-110',
                    currentColor === null
                      ? 'ring-2 ring-white/50 ring-offset-1 ring-offset-bg-primary'
                      : 'opacity-50 hover:opacity-100 hover:ring-2 hover:ring-white/30',
                  )}
                  data-tooltip={t('library.culling.none')}
                >
                  <X size={12} className="text-white/50" />
                </button>
                {COLOR_LABELS.map((color: Color) => (
                  <button
                    key={color.name}
                    onClick={() => handleSetColorLabel(color.name, [image.path])}
                    className={clsx(
                      'w-5 h-5 rounded-full transition-all hover:scale-110',
                      currentColor === color.name
                        ? 'ring-2 ring-white ring-offset-1 ring-offset-bg-primary'
                        : 'hover:ring-2 hover:ring-white/30',
                    )}
                    style={{ backgroundColor: color.color }}
                    data-tooltip={color.name}
                  >
                    {currentColor === color.name && <Check size={12} className="text-black/50 mx-auto" />}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <Text
                variant={TextVariants.small}
                className="text-white/50 text-[10px] uppercase tracking-wider mb-1.5 block"
              >
                {t('library.keywording.title')}
              </Text>
              <div className="flex flex-wrap gap-1 mb-2">
                <AnimatePresence>
                  {currentKeywords.map((keyword) => (
                    <motion.div
                      key={keywordKey(keyword)}
                      layout
                      initial={{ opacity: 0, scale: 0.8 }}
                      animate={{ opacity: 1, scale: 1 }}
                      exit={{ opacity: 0, scale: 0.8 }}
                      className="flex items-center gap-1 bg-white/10 px-2 py-0.5 rounded-md border border-transparent hover:border-white/20 transition-colors"
                      data-tooltip={keywordLabel(keyword)}
                    >
                      <Text as="span" variant={TextVariants.small} className="text-white/90 text-xs">
                        {keywordLeaf(keyword)}
                      </Text>
                      <button
                        onClick={() => void handleRemoveKeyword(keyword)}
                        className="text-white/50 hover:text-white"
                        aria-label={t('library.keywording.remove', { keyword: keywordLeaf(keyword) })}
                        data-tooltip={t('library.keywording.remove', { keyword: keywordLeaf(keyword) })}
                      >
                        <X size={10} />
                      </button>
                    </motion.div>
                  ))}
                </AnimatePresence>
                {currentKeywords.length === 0 && (
                  <Text variant={TextVariants.small} className="italic text-white/40 text-xs">
                    {t('library.keywording.none')}
                  </Text>
                )}
              </div>
              <KeywordField
                key={image.path}
                className="bg-bg-primary/40 border border-white/10 rounded-md px-2 py-1.5 focus-within:border-accent/50 transition-colors"
                inputClassName="text-xs text-white! placeholder:text-white/40!"
                onSubmit={(keyword) => handleAddKeywords([keyword])}
                onSubmitList={handleAddKeywords}
                placeholder={t('library.keywording.placeholder')}
                addLabel={t('library.keywording.add')}
              />
              <KeywordSuggestionChips
                className="mt-2"
                paths={keywordPaths}
                existing={currentKeywords}
                onAccept={async (keyword) => handleAddKeywords([keyword])}
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      <div
        className={clsx(
          'absolute bottom-4 left-1/2 -translate-x-1/2 flex flex-col bg-bg-primary/70 backdrop-blur-md rounded-xl border border-white/10 shadow-xl overflow-hidden z-20 pointer-events-auto cursor-pointer transition-opacity duration-200 max-w-[calc(100%-1.5rem)]',
          isRateMenuVisible || isInfoMenuVisible ? 'opacity-100' : 'opacity-0 group-hover:opacity-100',
        )}
        onClick={(e) => {
          e.stopPropagation();
          onImageClick(image.path, e);
        }}
        onMouseDown={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 px-3 py-1.5 min-w-0 @max-[8rem]:gap-1 @max-[8rem]:px-2">
          <AnimatePresence>
            {isLoading && (
              <motion.div
                initial={{ opacity: 0, width: 0 }}
                animate={{ opacity: 1, width: 'auto' }}
                exit={{ opacity: 0, width: 0 }}
                className="flex items-center justify-center overflow-hidden"
              >
                <Loader2 className="w-4 h-4 animate-spin text-white mr-1" />
              </motion.div>
            )}
          </AnimatePresence>

          <Text
            variant={TextVariants.small}
            className="hidden @[20rem]:block text-white truncate shrink min-w-0 max-w-20 sm:max-w-28 md:max-w-37.5"
            data-tooltip={baseName}
          >
            {baseName}
          </Text>

          {isVirtualCopy && (
            <div className="hidden @[20rem]:block bg-white/20 text-white px-1.5 py-0.5 rounded-sm shrink-0 ml-1">
              <Text variant={TextVariants.small} weight={TextWeights.bold} className="text-[9px] leading-none">
                {t('library.culling.vc')}
              </Text>
            </div>
          )}

          {hasAnyOverlay && (
            <div className="rounded-full h-5 px-1.5 hidden @[24rem]:flex items-center justify-center gap-0 shadow-md bg-surface/30 pointer-events-auto shrink-0 ml-1">
              {showEditIcon && (
                <div className="text-white flex items-center shrink-0">
                  <SlidersHorizontal size={12} />
                </div>
              )}

              {colorLabel && (
                <div className={clsx('flex items-center justify-center shrink-0', showEditIcon && 'ml-1.5')}>
                  <div
                    className="w-3 h-3 rounded-full transition-colors duration-200"
                    style={{ backgroundColor: colorLabel.color }}
                  />
                </div>
              )}

              {hasRating && (
                <div className={clsx('flex items-center gap-0.5 shrink-0', (showEditIcon || colorLabel) && 'ml-1.5')}>
                  <Text variant={TextVariants.small} color={TextColors.white}>
                    {rating}
                  </Text>
                  <StarIcon size={12} className="text-white fill-white" />
                </div>
              )}

              <FlagBadges flag={image.flag} hasPrecedingBadge={!!showEditIcon || !!colorLabel || hasRating} />
            </div>
          )}

          <div className="hidden @[20rem]:block w-px h-5 bg-white/20 mx-1 shrink-0"></div>

          <button
            onClick={(e) => {
              e.stopPropagation();
              setShowInfoBar((prev) => {
                if (!prev) setShowRateBar(false);
                return !prev;
              });
            }}
            className={clsx(
              'p-1.5 rounded-full transition-colors shrink-0',
              showInfoBar ? 'bg-accent text-button-text' : 'text-white/60 hover:bg-white/10 hover:text-white',
            )}
            data-tooltip={t('library.culling.metadata')}
          >
            <Info size={14} />
          </button>

          <button
            onClick={(e) => {
              e.stopPropagation();
              setShowRateBar((prev) => {
                if (!prev) setShowInfoBar(false);
                return !prev;
              });
            }}
            className={clsx(
              'p-1.5 rounded-full transition-colors shrink-0',
              showRateBar ? 'bg-accent text-button-text' : 'text-white/60 hover:bg-white/10 hover:text-white',
            )}
            data-tooltip={t('library.culling.rateAndLabel')}
          >
            <Tag size={14} />
          </button>

          <div className="hidden @[20rem]:block w-px h-5 bg-white/20 mx-1 shrink-0"></div>

          <button
            onClick={toggleSync}
            className={clsx(
              'hidden @[15rem]:block p-1.5 rounded-full transition-colors shrink-0',
              syncViewport.isActive ? 'bg-accent text-button-text' : 'text-white/60 hover:bg-white/10 hover:text-white',
            )}
            data-tooltip={t('library.culling.syncZoomAndPan')}
          >
            <Link size={14} />
          </button>

          <button
            onClick={handleZoomOut}
            className="hidden @[15rem]:block p-1.5 text-white/60 hover:bg-white/10 hover:text-white rounded-full transition-colors shrink-0"
          >
            <ZoomOut size={16} />
          </button>

          <button
            onClick={handleToggle1to1}
            className="hidden @[18rem]:block text-xs font-mono text-white/90 w-8 text-center select-none shrink-0 hover:bg-white/10 hover:text-white rounded-md py-1 transition-colors cursor-pointer"
            data-tooltip={t('library.culling.toggleFit')}
          >
            {fitScale ? Math.round(zoom * fitScale * 100) : Math.round(zoom * 100)}%
          </button>

          <button
            onClick={handleZoomIn}
            className="hidden @[15rem]:block p-1.5 text-white/60 hover:bg-white/10 hover:text-white rounded-full transition-colors shrink-0"
          >
            <ZoomIn size={16} />
          </button>
        </div>

        <div className="h-px mx-3 bg-white/10 shrink-0" />

        <button
          onClick={(e) => {
            e.stopPropagation();
            onImageDoubleClick(image.path);
          }}
          className="flex items-center justify-center gap-1.5 w-full px-3 py-1.5 text-white/60 hover:bg-white/10 hover:text-white transition-colors"
        >
          <span className="hidden @[8rem]:inline text-xs truncate">{editLabel(t, image.path)}</span>
          <SquarePen size={12} className="shrink-0" />
        </button>
      </div>

      <div
        className={clsx(
          'absolute inset-0 rounded-lg pointer-events-none z-30 transition-all duration-150 ring-2 ring-inset',
          isRowHovered ? 'ring-hover-color' : 'ring-transparent',
        )}
      />
    </div>
  );
}

const Row = ({
  index,
  style,
  imageList,
  multiSelectedPaths,
  activePath,
  onContextMenu,
  onImageDoubleClick,
  thumbnailAspectRatio,
  imageRatings,
  onImageClick,
  queueThumbnailRequest,
  hoveredCullingPath,
}: any) => {
  const image: ImageFile = imageList[index];
  const isSelected = multiSelectedPaths.includes(image.path);
  const imagePath = image?.path;
  const isCloudPlaceholder = !!image?.is_cloud_placeholder;

  useEffect(() => {
    if (!image || !queueThumbnailRequest) return;
    queueThumbnailRequest(image.path);
  }, [image, queueThumbnailRequest]);

  useEffect(() => {
    if (!imagePath || !isCloudPlaceholder || !queueThumbnailRequest) return;
    const interval = setInterval(() => {
      queueThumbnailRequest(imagePath);
    }, 5000);
    return () => clearInterval(interval);
  }, [imagePath, isCloudPlaceholder, queueThumbnailRequest]);

  return (
    <div style={style} className="px-2 py-1 box-border" data-culling-row={image.path}>
      <div className="w-full h-full">
        <Thumbnail
          path={image.path}
          isSelected={isSelected}
          isActive={activePath === image.path}
          isForcedHover={hoveredCullingPath === image.path}
          onImageClick={onImageClick}
          onContextMenu={onContextMenu}
          onImageDoubleClick={onImageDoubleClick}
          onLoad={NOOP}
          rating={imageRatings?.[image.path] || 0}
          flag={image.flag}
          label={image.label}
          isEdited={image.is_edited}
          aspectRatio={thumbnailAspectRatio}
          isCloudPlaceholder={image.is_cloud_placeholder}
          isVideo={image.is_video}
          isVideoProject={image.is_video_project}
        />
      </div>
    </div>
  );
};

export default function CullingView(props: any) {
  const { t } = useTranslation();
  const {
    imageList,
    multiSelectedPaths,
    activePath,
    onImageClick,
    imageRatings,
    thumbnailAspectRatio,
    onContextMenu,
    onImageDoubleClick,
    onRequestThumbnails,
    onClearSelection,
    onEmptyAreaContextMenu,
  } = props;

  const containerRef = useRef<HTMLDivElement>(null);
  const [listHeight, setListHeight] = useState(0);
  const [sidebarWidth, setSidebarWidth] = useState(224);
  const isResizing = useRef(false);

  const requestQueueRef = useRef<Set<string>>(new Set());
  const requestTimeoutRef = useRef<any>(null);

  const [hoveredCullingPath, setHoveredCullingPath] = useState<string | null>(null);
  const [hoveredRowPath, setHoveredRowPath] = useState<string | null>(null);

  const [syncViewport, setSyncViewport] = useState<SyncViewport>({
    isActive: false,
    zoom: 1,
    pan: { x: 0, y: 0 },
    isDragging: false,
  });

  const [showRateBar, setShowRateBar] = useState(false);
  const [showInfoBar, setShowInfoBar] = useState(false);

  const [listHandle, setListHandle] = useListCallbackRef();
  const prevActivePath = useRef<string | null>(null);
  const prevListElement = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!listHandle?.element || imageList.length === 0 || !activePath) return;

    const element = listHandle.element as HTMLElement;
    const isPathChanged = activePath !== prevActivePath.current;
    const isElementChanged = element !== prevListElement.current;

    if (isPathChanged || isElementChanged) {
      const isInitial = prevActivePath.current === null || isElementChanged;
      prevActivePath.current = activePath;
      prevListElement.current = element;

      const index = imageList.findIndex((img: ImageFile) => img.path === activePath);
      if (index !== -1) {
        const rowHeight = sidebarWidth - 24;
        const targetTop = index * rowHeight;
        const clientHeight = element.clientHeight;
        const scrollTop = element.scrollTop;
        const itemBottom = targetTop + rowHeight;
        const SCROLL_OFFSET = 40;

        if (isInitial) {
          element.scrollTo({
            top: Math.max(0, targetTop - clientHeight / 2 + rowHeight / 2),
            behavior: 'instant',
          });
        } else if (itemBottom > scrollTop + clientHeight) {
          element.scrollTo({
            top: itemBottom - clientHeight + SCROLL_OFFSET,
            behavior: 'smooth',
          });
        } else if (targetTop < scrollTop) {
          element.scrollTo({
            top: Math.max(0, targetTop - SCROLL_OFFSET),
            behavior: 'smooth',
          });
        }
      }
    }
  }, [activePath, listHandle, imageList, sidebarWidth]);

  const queueThumbnailRequest = useCallback(
    (path: string) => {
      if (!onRequestThumbnails) return;
      requestQueueRef.current.add(path);
      if (!requestTimeoutRef.current) {
        requestTimeoutRef.current = setTimeout(() => {
          const paths = Array.from(requestQueueRef.current);
          if (paths.length > 0) {
            onRequestThumbnails(paths);
            requestQueueRef.current.clear();
          }
          requestTimeoutRef.current = null;
        }, 50);
      }
    },
    [onRequestThumbnails],
  );

  useEffect(
    () => () => {
      if (requestTimeoutRef.current) clearTimeout(requestTimeoutRef.current);
      requestTimeoutRef.current = null;
      requestQueueRef.current.clear();
    },
    [],
  );

  useEffect(() => {
    const updateHeight = () => {
      if (containerRef.current) {
        setListHeight(containerRef.current.clientHeight);
      }
    };
    updateHeight();
    window.addEventListener('resize', updateHeight);
    return () => window.removeEventListener('resize', updateHeight);
  }, []);

  const resize = useCallback((mouseMoveEvent: MouseEvent) => {
    if (!isResizing.current) return;
    const newWidth = window.innerWidth - mouseMoveEvent.clientX;
    if (newWidth >= 160 && newWidth <= 450) {
      setSidebarWidth(newWidth);
    }
  }, []);

  const stopResizing = useCallback(() => {
    isResizing.current = false;
    document.removeEventListener('mousemove', resize);
    document.removeEventListener('mouseup', stopResizing);
  }, [resize]);

  const startResizing = useCallback(
    (mouseDownEvent: React.MouseEvent) => {
      mouseDownEvent.preventDefault();
      isResizing.current = true;
      document.addEventListener('mousemove', resize);
      document.addEventListener('mouseup', stopResizing);
    },
    [resize, stopResizing],
  );

  useEffect(() => {
    return () => {
      document.removeEventListener('mousemove', resize);
      document.removeEventListener('mouseup', stopResizing);
    };
  }, [resize, stopResizing]);

  const effectiveAspectRatio =
    thumbnailAspectRatio === ThumbnailAspectRatio.Justified ? ThumbnailAspectRatio.Contain : thumbnailAspectRatio;

  const rowProps = useMemo(
    () => ({
      imageList,
      multiSelectedPaths,
      activePath,
      thumbnailAspectRatio: effectiveAspectRatio,
      imageRatings,
      onContextMenu,
      onImageDoubleClick,
      onImageClick,
      queueThumbnailRequest,
      sidebarWidth,
      hoveredCullingPath,
    }),
    [
      imageList,
      multiSelectedPaths,
      activePath,
      effectiveAspectRatio,
      imageRatings,
      onContextMenu,
      onImageDoubleClick,
      onImageClick,
      queueThumbnailRequest,
      sidebarWidth,
      hoveredCullingPath,
    ],
  );

  const cullingSlots = useSettingsStore((s) => s.appSettings?.cullingSlots);
  const slotCount = Math.min(Math.max(cullingSlots ?? DEFAULT_SLOTS, 1), MAX_SLOTS);
  const changeSlotCount = (delta: number) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!appSettings) return;
    const current = appSettings.cullingSlots ?? DEFAULT_SLOTS;
    handleSettingsChange({ ...appSettings, cullingSlots: Math.min(Math.max(current + delta, 1), MAX_SLOTS) });
  };
  const [removedFrames, setRemovedFrames] = useState<Array<{ path: string; slot: number; at: number }>>([]);
  const previousSelection = useRef<string[]>([]);

  const listOrder = useMemo(
    () => new Map<string, number>(imageList.map((img: ImageFile, index: number) => [img.path, index])),
    [imageList],
  );
  const restorableFrames = useMemo(
    () => removedFrames.filter((frame) => listOrder.has(frame.path)),
    [removedFrames, listOrder],
  );
  const visibleSelection: string[] = useMemo(
    () => multiSelectedPaths.filter((p: string) => listOrder.has(p)),
    [multiSelectedPaths, listOrder],
  );
  const selectedCount = visibleSelection.length;
  const [slots, setSlots] = useState<string[]>(() => arrangeSlots([], [], multiSelectedPaths, listOrder, slotCount));

  useEffect(() => {
    const before = previousSelection.current;
    const known = new Set(before);
    if (multiSelectedPaths.some((p: string) => !known.has(p))) setRemovedFrames([]);
    setSlots((prev) => arrangeSlots(prev, before, multiSelectedPaths, listOrder, slotCount));
    previousSelection.current = multiSelectedPaths;
  }, [multiSelectedPaths, listOrder, slotCount]);

  const shownSlots = useMemo(
    () => arrangeSlots(slots, multiSelectedPaths, visibleSelection, listOrder, slotCount),
    [slots, multiSelectedPaths, visibleSelection, listOrder, slotCount],
  );

  const removeFrame = useCallback(
    (path: string) => {
      const slot = shownSlots.indexOf(path);
      if (slot === -1 || selectedCount < 2) return;
      const { multiSelectedPaths: selection, libraryActivePath, setLibrary } = useLibraryStore.getState();
      const nextSelection = selection.filter((p) => p !== path);
      const nextSlots = arrangeSlots(shownSlots, selection, nextSelection, listOrder, slotCount);
      previousSelection.current = nextSelection;
      setSlots(nextSlots);
      setRemovedFrames((prev) => [...prev, { path, slot, at: Date.now() }]);
      const successor = nextSlots.length === shownSlots.length ? nextSlots[slot] : null;
      setHoveredCullingPath((hovered) => (hovered === path ? successor : hovered));
      setLibrary({
        multiSelectedPaths: nextSelection,
        libraryActivePath:
          libraryActivePath === path
            ? (successor ?? nextSlots[Math.min(slot, nextSlots.length - 1)] ?? null)
            : libraryActivePath,
      });
    },
    [shownSlots, selectedCount, listOrder, slotCount],
  );

  const undoRemove = useCallback(() => {
    const last = restorableFrames[restorableFrames.length - 1];
    if (!last) return;
    setRemovedFrames(restorableFrames.slice(0, -1));
    const { multiSelectedPaths: selection, setLibrary } = useLibraryStore.getState();
    const nextSelection = selection.includes(last.path) ? selection : [...selection, last.path];
    const nextSlots = shownSlots.filter((p) => p !== last.path);
    if (nextSlots.length < slotCount) nextSlots.splice(Math.min(last.slot, nextSlots.length), 0, last.path);
    else nextSlots[Math.min(last.slot, slotCount - 1)] = last.path;
    previousSelection.current = nextSelection;
    setSlots(nextSlots);
    setLibrary({ multiSelectedPaths: nextSelection, libraryActivePath: last.path });
  }, [restorableFrames, shownSlots, slotCount]);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      const ui = useUIStore.getState();
      if (ui.activeView !== 'library' || ui.openModals > 0 || ui.isSettingsOpen) return;
      const target = e.target;
      if (
        target instanceof HTMLTextAreaElement ||
        (target instanceof HTMLInputElement && !NON_TEXT_INPUT_TYPES.has(target.type))
      )
        return;

      const { appSettings, osPlatform } = useSettingsStore.getState();
      const comboMap = comboMapFor('photo', appSettings?.keybinds, osPlatform);
      const action = actionFor(e, comboMap, osPlatform);

      if (action === 'cull_remove') {
        const path = hoveredCullingPath ?? activePath;
        if (e.repeat || !path || !shownSlots.includes(path)) return;
        e.preventDefault();
        removeFrame(path);
      } else if (
        action === 'undo' &&
        restorableFrames.length > 0 &&
        restorableFrames[restorableFrames.length - 1].at > (libraryTimeline(useLibraryHistory.getState()).current ?? 0)
      ) {
        e.preventDefault();
        undoRemove();
      }
    };
    window.addEventListener('keydown', handleKeyDown, true);
    return () => window.removeEventListener('keydown', handleKeyDown, true);
  }, [hoveredCullingPath, activePath, shownSlots, restorableFrames, removeFrame, undoRemove]);

  const displayImages: ImageFile[] = shownSlots
    .map((p) => imageList[listOrder.get(p) ?? -1])
    .filter((img): img is ImageFile => !!img);
  const displayCount = displayImages.length;
  const rowCount = Math.ceil(displayCount / (ROW_LENGTHS[displayCount] ?? 4));
  const rowLength = (row: number) =>
    Math.ceil(((row + 1) * displayCount) / rowCount) - Math.ceil((row * displayCount) / rowCount);
  const longRow = rowLength(0);
  const shortRow = rowLength(rowCount - 1);
  const gridColumns = longRow === shortRow ? longRow : longRow * shortRow;
  const columnSpans = Array.from({ length: rowCount }, (_, row) =>
    Array<number>(rowLength(row)).fill(gridColumns / rowLength(row)),
  ).flat();
  const undoShortcut = useShortcut(restorableFrames.length > 0 ? 'undo' : null);

  const handleSidebarEmptyClick = (e: React.MouseEvent) => {
    const target = e.target as HTMLElement;
    if (!target.closest('[data-bench-id="thumbnail"]') && !target.closest('button')) {
      onClearSelection?.();
    }
  };

  const handleSidebarEmptyContextMenu = (e: React.MouseEvent) => {
    const target = e.target as HTMLElement;
    if (!target.closest('[data-bench-id="thumbnail"]') && !target.closest('button')) {
      onEmptyAreaContextMenu?.(e);
    }
  };

  return (
    <div className="flex w-full h-full min-h-0 bg-transparent">
      <div className="flex-1 flex flex-col overflow-hidden relative bg-transparent">
        {(displayCount > 0 || restorableFrames.length > 0) && (
          <div className="flex items-center justify-between gap-3 px-3 pt-2 shrink-0 select-none">
            <Text variant={TextVariants.small} color={TextColors.secondary}>
              {displayCount < selectedCount &&
                t('library.culling.shownOfSelected', { shown: displayCount, total: selectedCount })}
            </Text>
            <div className="flex items-center gap-1">
              <button
                onClick={undoRemove}
                disabled={restorableFrames.length === 0}
                className="p-1.5 rounded-md text-text-secondary hover:bg-surface hover:text-text-primary disabled:opacity-40 disabled:hover:bg-transparent disabled:cursor-default transition-colors"
                aria-label={t('library.culling.undoRemove')}
                data-tooltip={t('library.culling.undoRemove')}
                {...undoShortcut}
              >
                <Undo size={14} />
              </button>
              <div className="w-px h-4 bg-border-color mx-1" />
              <div className="flex items-center">
                <button
                  onClick={() => changeSlotCount(-1)}
                  disabled={slotCount <= 1}
                  className="p-1.5 rounded-md text-text-secondary hover:bg-surface hover:text-text-primary disabled:opacity-40 disabled:hover:bg-transparent disabled:cursor-default transition-colors"
                  aria-label={t('library.culling.fewerSideBySide')}
                  data-tooltip={t('library.culling.fewerSideBySide')}
                >
                  <Minus size={14} />
                </button>
                <Text variant={TextVariants.small} color={TextColors.primary} className="w-6 text-center tabular-nums">
                  {slotCount}
                </Text>
                <button
                  onClick={() => changeSlotCount(1)}
                  disabled={slotCount >= MAX_SLOTS}
                  className="p-1.5 rounded-md text-text-secondary hover:bg-surface hover:text-text-primary disabled:opacity-40 disabled:hover:bg-transparent disabled:cursor-default transition-colors"
                  aria-label={t('library.culling.moreSideBySide')}
                  data-tooltip={t('library.culling.moreSideBySide')}
                >
                  <Plus size={14} />
                </button>
              </div>
            </div>
          </div>
        )}
        {displayCount === 0 ? (
          <div className="m-auto text-center">
            <Text variant={TextVariants.heading} color={TextColors.secondary}>
              {t('library.culling.selectImagesToCompare')}
            </Text>
          </div>
        ) : (
          <div
            className="grid gap-2 w-full flex-1 min-h-0 p-2"
            style={{
              gridTemplateColumns: `repeat(${gridColumns}, minmax(0, 1fr))`,
              gridTemplateRows: `repeat(${rowCount}, minmax(0, 1fr))`,
            }}
            onMouseOver={(e) => {
              const path = (e.target as HTMLElement).closest<HTMLElement>('[data-culling-path]')?.dataset.cullingPath;
              if (path && path !== hoveredCullingPath) setHoveredCullingPath(path);
            }}
          >
            {displayImages.map((img, index) => (
              <div key={img.path} className="min-w-0 min-h-0" style={{ gridColumn: `span ${columnSpans[index]}` }}>
                <CullingPreview
                  image={img}
                  rating={imageRatings?.[img.path] || 0}
                  onImageClick={onImageClick}
                  onContextMenu={onContextMenu}
                  onImageDoubleClick={onImageDoubleClick}
                  isActive={activePath === img.path}
                  isRowHovered={displayCount > 1 && hoveredRowPath === img.path}
                  onRemove={selectedCount > 1 ? () => removeFrame(img.path) : undefined}
                  syncViewport={syncViewport}
                  setSyncViewport={setSyncViewport}
                  hoveredPath={hoveredCullingPath}
                  setHoveredCullingPath={setHoveredCullingPath}
                  showRateBar={showRateBar}
                  setShowRateBar={setShowRateBar}
                  showInfoBar={showInfoBar}
                  setShowInfoBar={setShowInfoBar}
                />
              </div>
            ))}
          </div>
        )}
      </div>

      <div
        ref={containerRef}
        style={{ width: sidebarWidth }}
        className="relative shrink-0 border-l border-surface/50 bg-bg-secondary/50 flex flex-col"
        onClick={handleSidebarEmptyClick}
        onContextMenu={handleSidebarEmptyContextMenu}
        onMouseOver={(e) => {
          const row = (e.target as HTMLElement).closest<HTMLElement>('[data-culling-row]');
          setHoveredRowPath(row?.dataset.cullingRow ?? null);
        }}
        onMouseLeave={() => setHoveredRowPath(null)}
      >
        <div
          onMouseDown={startResizing}
          className="absolute top-0 bottom-0 left-0 w-1 cursor-col-resize hover:bg-surface/50 active:bg-surface transition-colors z-40"
        />
        <div key={`${sidebarWidth}-${thumbnailAspectRatio}`} style={{ height: listHeight, width: '100%' }}>
          <List
            listRef={setListHandle}
            rowCount={imageList.length}
            rowHeight={sidebarWidth - 24}
            rowComponent={Row}
            rowProps={rowProps}
            className="custom-scrollbar"
          />
        </div>
      </div>
    </div>
  );
}
