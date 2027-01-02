import React, { useState, useEffect, useCallback, useMemo } from 'react';
import {
  Ban,
  Clapperboard,
  Flag,
  Image as ImageIcon,
  Folder,
  FolderOpen,
  Star as StarIcon,
  CloudOff,
  Unplug,
} from 'lucide-react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { useDraggable } from '@dnd-kit/core';
import { COLOR_LABELS, Color } from '../../../utils/adjustments';
import { ThumbnailBadges, ThumbnailRing } from './ThumbnailParts';
import { ThumbnailAspectRatio, ExifOverlay } from '../../../types/settings';
import { ImageFile, ImageFlag, ColumnWidths } from '../../../types/library';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights, TEXT_COLOR_KEYS } from '../../../types/typography';
import { formatAperture, formatFocalLength, videoFacts } from '../../../utils/exif';
import { useProcessStore } from '../../../store/useProcessStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { libraryName } from '../../../store/videoIntegration';
import { isImmichAlbumId } from '../../../utils/immichApi';
import { photoItems, videoFactItems } from '../editor/ExifIcons';
import { useCtrlClickMenuGuard } from '../../../hooks/useCtrlClickMenuGuard';
import { VideoBadge, VideoSkim } from './VideoOverlays';
import { usePainterArmed } from '../../../store/useOrganizeStore';
import { retryThumbnail } from '../../../utils/thumbnails';

const BRUSH_PATHS = [
  'm14.622 17.897-10.68-2.913',
  'M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z',
  'M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15',
];

const brushLayer = (stroke: string, width: number) =>
  `<g fill="none" stroke="${stroke}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round">${BRUSH_PATHS.map((d) => `<path d="${d}"/>`).join('')}</g>`;

const BRUSH_CURSOR = `url("data:image/svg+xml,${encodeURIComponent(
  `<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">${brushLayer('black', 4)}${brushLayer('white', 2)}</svg>`,
)}") 4 18, crosshair`;

const usePaintCursor = () => {
  return usePainterArmed() ? { cursor: BRUSH_CURSOR } : undefined;
};

const LIST_DATE_FORMAT = new Intl.DateTimeFormat(undefined, { year: 'numeric', month: 'short', day: 'numeric' });
const LIST_TIME_FORMAT = new Intl.DateTimeFormat([], { hour: '2-digit', minute: '2-digit' });

const useMountedUntilCollapsed = (visible: boolean) => {
  const [mounted, setMounted] = useState(visible);
  if (visible && !mounted) setMounted(true);
  const onTransitionEnd = (event: React.TransitionEvent) => {
    if (!visible && event.target === event.currentTarget) setMounted(false);
  };
  return [visible || mounted, onTransitionEnd] as const;
};

interface ImageLayer {
  id: string;
  url: string;
  opacity: number;
}

const ThumbnailComponent = ({
  isActive,
  isSelected,
  isForcedHover,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
  selectionModeActive,
  onLoad,
  path,
  rating,
  flag,
  label,
  aspectRatio: thumbnailAspectRatio,
  isEdited,
  isCloudPlaceholder,
  isOffline,
  isVideo,
  isVideoProject,
  groupBadgeLabel,
  isBest,
  showFileInfo = true,
}: any) => {
  const { t } = useTranslation();
  const data = useProcessStore((s) => s.thumbnails[path]);
  const exif = useLibraryStore((s) => s.exifByPath[path]);
  const handleClick = (e: React.MouseEvent) => {
    if (selectionModeActive) {
      const state = useLibraryStore.getState();
      const newSet = new Set(state.multiSelectedPaths);
      if (newSet.has(path)) newSet.delete(path);
      else newSet.add(path);
      const newArr = Array.from(newSet);
      state.setLibrary({ multiSelectedPaths: newArr });
    } else {
      onImageClick(path, e);
    }
  };
  const ctrlClickMenuGuard = useCtrlClickMenuGuard(handleClick);
  const isAiPending = useProcessStore((s) => !!s.aiPendingPaths[path]);
  const isAiPaused = useProcessStore((s) => s.aiJobs.paused);
  const cloudTooltip = useLibraryStore((s) =>
    isImmichAlbumId(s.activeAlbumId) ? 'library.items.immichPlaceholder' : 'library.items.cloudPlaceholder',
  );
  const isUnavailable = isCloudPlaceholder || isOffline;
  const unavailableTooltip = t(isOffline ? 'library.navigator.views.offline' : cloudTooltip);
  const UnavailableIcon = isOffline ? Unplug : CloudOff;
  const exifOverlay = useSettingsStore((s) => s.appSettings?.exifOverlay || ExifOverlay.Off);
  const displayEditIcon = useSettingsStore((s) => s.appSettings?.displayEditIcon ?? true);
  const paintCursor = usePaintCursor();
  const showEditIcon = isEdited && displayEditIcon;

  const [showPlaceholder, setShowPlaceholder] = useState(false);
  const [layers, setLayers] = useState<ImageLayer[]>([]);

  const [currentPath, setCurrentPath] = useState(path);
  if (currentPath !== path) {
    setCurrentPath(path);
    setLayers([]);
    setShowPlaceholder(false);
  }

  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: `image-${path}`,
    data: { type: 'library-image', path },
  });

  const baseName = useMemo(() => libraryName(path), [path]);
  const isVirtualCopy = path.includes('?vc=');

  const { items, duration } = useMemo(() => {
    const facts = videoFacts(exif);
    return {
      items: facts ? videoFactItems(facts, t, 'duration') : photoItems(exif, t),
      duration: facts?.duration ?? '',
    };
  }, [exif, t]);
  const hidesExif = (isVideo || isVideoProject) && items.every((item) => !item.value);

  useEffect(() => {
    if (data) {
      setShowPlaceholder(false);
      return;
    }
    const timer = setTimeout(() => {
      setShowPlaceholder(true);
    }, 500);
    return () => clearTimeout(timer);
  }, [data]);

  useEffect(() => {
    if (!data) {
      setLayers((prev) => (prev.length > 0 ? [] : prev));
      return;
    }

    setLayers((prev) => {
      if (prev.some((l) => l.id === data)) return prev;
      return [...prev, { id: data, url: data, opacity: prev.length > 0 || showPlaceholder ? 0 : 1 }];
    });
  }, [data, path, showPlaceholder]);

  useEffect(() => {
    const layerToFadeIn = layers.find((l) => l.opacity === 0);
    if (layerToFadeIn) {
      const frame = requestAnimationFrame(() => {
        setLayers((prev) => prev.map((l) => (l.id === layerToFadeIn.id ? { ...l, opacity: 1 } : l)));
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [layers]);

  const handleTransitionEnd = useCallback((finishedId: string) => {
    setLayers((prev) => {
      const finishedIndex = prev.findIndex((l) => l.id === finishedId);
      if (finishedIndex < 0 || prev.length <= 1) return prev;
      return prev.slice(finishedIndex);
    });
  }, []);

  const handleLayerError = useCallback(
    (failedId: string) => {
      setLayers((prev) => prev.filter((l) => l.id !== failedId));
      retryThumbnail(path);
    },
    [path],
  );

  const isAlways = exifOverlay === ExifOverlay.Always;
  const isHover = exifOverlay === ExifOverlay.Hover;
  const [showSizer, onSizerTransitionEnd] = useMountedUntilCollapsed(showFileInfo && isAlways);
  const [showExifItems, onExifTransitionEnd] = useMountedUntilCollapsed(isAlways || isHover);

  const isRejected = flag === ImageFlag.Reject;
  const hasImage = layers.length > 0;

  return (
    <div
      ref={setNodeRef}
      {...listeners}
      {...attributes}
      className={clsx(
        'w-full h-full bg-surface rounded-md overflow-hidden cursor-pointer group relative flex flex-col transition-all duration-150 [-webkit-mask-image:-webkit-radial-gradient(white,black)]',
        isDragging && 'opacity-50 ring-2 ring-accent z-50',
      )}
      data-bench-id="thumbnail"
      style={paintCursor}
      {...ctrlClickMenuGuard}
      onClick={(e: any) => {
        e.stopPropagation();
        handleClick(e);
      }}
      onContextMenu={(e: any) => onContextMenu(e, path)}
      onDoubleClick={() => onImageDoubleClick(path)}
    >
      {selectionModeActive && (
        <div
          className={clsx(
            'absolute top-2 left-2 z-20 w-6 h-6 rounded-full border-2 flex items-center justify-center pointer-events-none',
            isSelected ? 'bg-accent border-white' : 'bg-black/40 border-white/60',
          )}
        >
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth={3}
            strokeLinecap="round"
            strokeLinejoin="round"
            className={clsx('w-4 h-4', isSelected ? 'block text-button-text' : 'hidden')}
          >
            <polyline points="20 6 9 17 4 12" />
          </svg>
        </div>
      )}
      <div
        className={clsx(
          'relative w-full flex-1 min-h-0 z-0 bg-surface transition-opacity duration-200',
          isRejected && !isForcedHover && 'opacity-40 group-hover:opacity-100',
        )}
      >
        {layers.length > 0 && (
          <div className="absolute inset-0 w-full h-full">
            {layers.map((layer) => (
              <div
                key={layer.id}
                className="absolute inset-0 w-full h-full"
                style={{
                  opacity: layer.opacity,
                  transition: 'opacity 300ms ease-in-out',
                }}
                onTransitionEnd={() => handleTransitionEnd(layer.id)}
              >
                <img
                  alt={path.split(/[\\/]/).pop()}
                  className={clsx(
                    'w-full h-full transition-transform duration-300 relative',
                    thumbnailAspectRatio === ThumbnailAspectRatio.Contain ? 'object-contain' : 'object-cover',
                    isForcedHover ? 'scale-[1.02]' : 'group-hover:scale-[1.02]',
                  )}
                  decoding="async"
                  loading="lazy"
                  src={layer.url}
                  onError={() => handleLayerError(layer.id)}
                  onLoad={() => onLoad(path)}
                />
              </div>
            ))}
          </div>
        )}

        {isVideo && !isUnavailable && layers.length > 0 && (
          <VideoSkim path={path} fit={thumbnailAspectRatio === ThumbnailAspectRatio.Contain ? 'contain' : 'cover'} />
        )}

        {layers.length === 0 &&
          showPlaceholder &&
          (isUnavailable ? (
            <div
              className="absolute inset-0 w-full h-full flex items-center justify-center bg-surface"
              data-tooltip={unavailableTooltip}
            >
              <UnavailableIcon className="text-text-secondary" />
            </div>
          ) : (
            <div className="absolute inset-0 w-full h-full flex items-center justify-center bg-surface">
              {isVideoProject ? (
                <Clapperboard className="text-text-secondary" />
              ) : (
                <ImageIcon className="text-text-secondary animate-pulse" />
              )}
            </div>
          ))}

        {(isBest || (hasImage && (isVideo || isVideoProject || isUnavailable))) && (
          <div
            className={clsx(
              'absolute top-1.5 z-10 flex items-center gap-1 pointer-events-none',
              selectionModeActive ? 'left-10' : 'left-1.5',
            )}
          >
            {isBest && (
              <div className="rounded-full h-5 px-1.5 flex items-center justify-center gap-1 bg-green-600/90 shadow-md">
                <StarIcon size={12} className="text-white fill-white" />
                <Text variant={TextVariants.small} color={TextColors.white}>
                  {t('library.review.best')}
                </Text>
              </div>
            )}
            {hasImage && (isVideo || isVideoProject) && <VideoBadge project={isVideoProject} duration={duration} />}
            {hasImage && isUnavailable && (
              <div
                className="rounded-full h-5 w-5 flex items-center justify-center bg-black/40 shadow-md"
                data-tooltip={unavailableTooltip}
              >
                <UnavailableIcon size={12} className="text-white" />
              </div>
            )}
          </div>
        )}
      </div>

      <ThumbnailBadges
        rating={rating}
        flag={flag}
        color={label}
        isEdited={!!showEditIcon}
        groupLabel={groupBadgeLabel}
        aiPending={isAiPending}
        aiPaused={isAiPaused}
      />

      <div
        className={clsx(
          'absolute bottom-0 left-0 right-0 h-16 transition-opacity duration-300 pointer-events-none z-10',
          'bg-linear-to-t from-black/70 to-transparent',
          !showFileInfo || isAlways ? 'opacity-0' : isHover ? 'opacity-100 group-hover:opacity-0' : 'opacity-100',
        )}
      />

      <div
        className={clsx(
          'w-full transition-[grid-template-rows] duration-300 ease-in-out grid shrink-0 z-0',
          showFileInfo && isAlways ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]',
        )}
        aria-hidden="true"
        onTransitionEnd={onSizerTransitionEnd}
      >
        <div className="min-h-0 overflow-hidden pointer-events-none invisible">
          {showSizer && (
            <div className="flex flex-col p-2 pb-1.5">
              <div className="flex items-end justify-between shrink-0">
                <Text variant={TextVariants.small} className="truncate pr-2">
                  {baseName}
                </Text>
                {isVirtualCopy && (
                  <Text variant={TextVariants.small} className="px-1.5 py-0.5 font-bold">
                    VC
                  </Text>
                )}
              </div>
              <div className="pt-1.5 pb-0.5 flex flex-wrap items-center gap-x-2.5 shrink-0">
                {items.map(({ key, icon: Icon, value }) => (
                  <div key={key} className="flex items-center gap-1">
                    <Icon className="w-2.5 h-2.5" />
                    <Text variant={TextVariants.small} className="text-[9px] font-medium tracking-wide">
                      {value || '-'}
                    </Text>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      </div>

      <div
        className={clsx(
          'absolute bottom-0 left-0 right-0 flex flex-col p-2 pb-1.5 transition-all duration-300 ease-in-out z-20',
          !showFileInfo
            ? 'opacity-0 translate-y-2 bg-transparent border-t border-transparent pointer-events-none'
            : isAlways
              ? 'bg-surface border-t border-border-color/50 pointer-events-auto'
              : isHover
                ? 'bg-transparent group-hover:bg-surface/60 backdrop-blur-none group-hover:backdrop-blur-md border-t border-transparent group-hover:border-border-color/50 pointer-events-none group-hover:pointer-events-auto'
                : 'bg-transparent border-t border-transparent pointer-events-none',
        )}
      >
        <div className="flex items-end justify-between shrink-0">
          <Text
            variant={TextVariants.small}
            color={isAlways ? TextColors.primary : TextColors.white}
            className={clsx('truncate pr-2 transition-colors duration-300', isHover && 'group-hover:text-text-primary')}
          >
            {baseName}
          </Text>
          {isVirtualCopy && (
            <Text
              as="div"
              variant={TextVariants.small}
              weight={TextWeights.bold}
              className={clsx(
                'shrink-0 px-1.5 py-0.5 rounded-full transition-colors duration-300 font-bold pointer-events-auto',
                isAlways
                  ? 'bg-border-color/30 text-text-primary shadow-none'
                  : isHover
                    ? 'bg-black/30 text-white backdrop-blur-xs shadow-md group-hover:bg-border-color/30 group-hover:text-text-primary group-hover:shadow-none group-hover:backdrop-blur-none'
                    : 'bg-black/30 text-white backdrop-blur-xs shadow-md',
              )}
              data-tooltip={t('library.items.tooltipVirtualCopy')}
            >
              VC
            </Text>
          )}
        </div>

        <div
          className={clsx(
            'grid transition-[grid-template-rows,opacity] duration-300 ease-in-out shrink-0',
            isAlways
              ? 'grid-rows-[1fr] opacity-100'
              : isHover
                ? 'grid-rows-[0fr] opacity-0 group-hover:grid-rows-[1fr] group-hover:opacity-100'
                : 'grid-rows-[0fr] opacity-0',
          )}
          onTransitionEnd={onExifTransitionEnd}
        >
          <div className="overflow-hidden min-h-0">
            <div
              className={clsx(
                'pt-1.5 pb-0.5 flex flex-wrap items-center gap-x-2.5 shrink-0 transition-transform duration-300 ease-in-out',
                isAlways ? 'translate-y-0' : isHover ? 'translate-y-3 group-hover:translate-y-0' : 'translate-y-3',
                hidesExif && 'invisible',
              )}
            >
              {showExifItems &&
                items.map(({ key, icon: Icon, value, tooltip }) => (
                  <div key={key} className="flex items-center gap-1 text-text-secondary" data-tooltip={tooltip}>
                    <Icon className="w-2.5 h-2.5" />
                    <Text variant={TextVariants.small} className="text-[9px] font-medium tracking-wide">
                      {value || '-'}
                    </Text>
                  </div>
                ))}
            </div>
          </div>
        </div>
      </div>

      {isVirtualCopy && (
        <Text
          as="div"
          variant={TextVariants.small}
          weight={TextWeights.bold}
          className={clsx(
            'absolute bottom-1.5 right-1.5 z-20 px-1.5 py-0.5 rounded-full bg-black/30 text-white backdrop-blur-xs shadow-md transition-opacity duration-300',
            showFileInfo ? 'opacity-0 pointer-events-none' : 'opacity-100 pointer-events-auto',
          )}
          data-tooltip={t('library.items.tooltipVirtualCopy')}
        >
          VC
        </Text>
      )}

      <ThumbnailRing isActive={isActive} isSelected={isSelected} isForcedHover={isForcedHover} />
    </div>
  );
};

const ListItemComponent = ({
  isActive,
  isSelected,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
  selectionModeActive,
  onLoad,
  path,
  rating,
  flag,
  label,
  modified,
  aspectRatio: thumbnailAspectRatio,
  columnWidths,
  isCloudPlaceholder,
  isOffline,
  isPrevSelected,
  isNextSelected,
}: any) => {
  const { t } = useTranslation();
  const data = useProcessStore((s) => s.thumbnails[path]);
  const exif = useLibraryStore((s) => s.exifByPath[path]);
  const handleClick = (e: React.MouseEvent) => {
    if (selectionModeActive) {
      const state = useLibraryStore.getState();
      const newSet = new Set(state.multiSelectedPaths);
      if (newSet.has(path)) newSet.delete(path);
      else newSet.add(path);
      const newArr = Array.from(newSet);
      state.setLibrary({ multiSelectedPaths: newArr });
    } else {
      onImageClick(path, e);
    }
  };
  const ctrlClickMenuGuard = useCtrlClickMenuGuard(handleClick);
  const cloudTooltip = useLibraryStore((s) =>
    isImmichAlbumId(s.activeAlbumId) ? 'library.items.immichPlaceholder' : 'library.items.cloudPlaceholder',
  );
  const isUnavailable = isCloudPlaceholder || isOffline;
  const unavailableTooltip = t(isOffline ? 'library.navigator.views.offline' : cloudTooltip);
  const UnavailableIcon = isOffline ? Unplug : CloudOff;
  const exifOverlay = useSettingsStore((s) => s.appSettings?.exifOverlay || ExifOverlay.Off);
  const paintCursor = usePaintCursor();

  const [showPlaceholder, setShowPlaceholder] = useState(false);
  const [layers, setLayers] = useState<ImageLayer[]>([]);

  const [currentPath, setCurrentPath] = useState(path);
  if (currentPath !== path) {
    setCurrentPath(path);
    setLayers([]);
    setShowPlaceholder(false);
  }

  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: `image-${path}`,
    data: { type: 'library-image', path },
  });

  const baseName = useMemo(() => libraryName(path), [path]);
  const isVirtualCopy = path.includes('?vc=');

  const { shutter, fNumber, iso, focal } = useMemo(() => {
    const e = exif || {};
    return {
      shutter: e.ExposureTime || '',
      fNumber: formatAperture(e.FNumber),
      iso: e.PhotographicSensitivity || e.ISOSpeedRatings || '',
      focal: e.FocalLengthIn35mmFilm || e.FocalLength || '',
    };
  }, [exif]);

  const showExifCols = exifOverlay !== ExifOverlay.Off;
  const totalBase =
    columnWidths.thumbnail +
    columnWidths.name +
    columnWidths.date +
    columnWidths.rating +
    columnWidths.color +
    (showExifCols ? columnWidths.shutter + columnWidths.aperture + columnWidths.iso + columnWidths.focal : 0);
  const getW = (key: keyof ColumnWidths) => `${(columnWidths[key] / totalBase) * 100}%`;

  useEffect(() => {
    if (data) {
      setShowPlaceholder(false);
      return;
    }
    const timer = setTimeout(() => {
      setShowPlaceholder(true);
    }, 500);
    return () => clearTimeout(timer);
  }, [data]);

  useEffect(() => {
    if (!data) {
      setLayers((prev) => (prev.length > 0 ? [] : prev));
      return;
    }

    setLayers((prev) => {
      if (prev.some((l) => l.id === data)) return prev;
      return [...prev, { id: data, url: data, opacity: prev.length > 0 || showPlaceholder ? 0 : 1 }];
    });
  }, [data, path, showPlaceholder]);

  useEffect(() => {
    const layerToFadeIn = layers.find((l) => l.opacity === 0);
    if (layerToFadeIn) {
      const frame = requestAnimationFrame(() => {
        setLayers((prev) => prev.map((l) => (l.id === layerToFadeIn.id ? { ...l, opacity: 1 } : l)));
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [layers]);

  const handleTransitionEnd = useCallback((finishedId: string) => {
    setLayers((prev) => {
      const finishedIndex = prev.findIndex((l) => l.id === finishedId);
      if (finishedIndex < 0 || prev.length <= 1) return prev;
      return prev.slice(finishedIndex);
    });
  }, []);

  const handleLayerError = useCallback(
    (failedId: string) => {
      setLayers((prev) => prev.filter((l) => l.id !== failedId));
      retryThumbnail(path);
    },
    [path],
  );

  const colorLabel = COLOR_LABELS.find((c: Color) => c.name === label);
  const isRejected = flag === ImageFlag.Reject;

  const dateObj = new Date(modified > 1e11 ? modified : modified * 1000);
  const dateStr = Number.isNaN(dateObj.getTime())
    ? dateObj.toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' }) +
      ' ' +
      dateObj.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    : LIST_DATE_FORMAT.format(dateObj) + ' ' + LIST_TIME_FORMAT.format(dateObj);

  let roundingClass = 'rounded-md';
  if (isSelected || isActive) {
    if (isPrevSelected && isNextSelected) {
      roundingClass = 'rounded-none';
    } else if (isPrevSelected) {
      roundingClass = 'rounded-b-md';
    } else if (isNextSelected) {
      roundingClass = 'rounded-t-md';
    }
  }

  const borderClass =
    (isSelected || isActive) && isNextSelected ? 'border-b border-transparent' : 'border-b border-border-color/30';

  const stateClass = isActive
    ? `ring-1 ring-inset ring-accent bg-accent/10 ${roundingClass}`
    : isSelected
      ? `ring-1 ring-inset ring-accent/50 bg-accent/5 ${roundingClass}`
      : 'hover:bg-surface/80 hover:rounded-md';

  return (
    <div
      ref={setNodeRef}
      {...listeners}
      {...attributes}
      className={`flex items-center w-full h-full cursor-pointer transition-all duration-150 ${borderClass} ${roundingClass} ${stateClass} ${isDragging ? 'opacity-50 ring-2 ring-accent z-50' : ''}`}
      style={paintCursor}
      {...ctrlClickMenuGuard}
      onClick={(e: any) => {
        e.stopPropagation();
        handleClick(e);
      }}
      onContextMenu={(e: any) => onContextMenu(e, path)}
      onDoubleClick={() => onImageDoubleClick(path)}
    >
      {selectionModeActive && (
        <div className="flex items-center justify-center w-8 h-full shrink-0">
          <div
            className={clsx(
              'w-5 h-5 rounded-full border-2 flex items-center justify-center',
              isSelected ? 'bg-accent border-white' : 'bg-black/20 border-white/60',
            )}
          >
            <svg
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth={3}
              strokeLinecap="round"
              strokeLinejoin="round"
              className={clsx('w-3 h-3', isSelected ? 'block text-button-text' : 'hidden')}
            >
              <polyline points="20 6 9 17 4 12" />
            </svg>
          </div>
        </div>
      )}
      <div
        style={{ width: getW('thumbnail') }}
        className="flex items-center justify-center p-1.5 h-full overflow-hidden"
      >
        <div
          className={clsx(
            'w-full h-full relative overflow-hidden rounded-sm bg-surface flex items-center justify-center',
            isRejected && 'opacity-40',
          )}
        >
          {layers.length > 0 && (
            <div className="absolute inset-0 w-full h-full flex items-center justify-center">
              {layers.map((layer) => (
                <div
                  key={layer.id}
                  className="absolute inset-0 w-full h-full"
                  style={{ opacity: layer.opacity, transition: 'opacity 300ms ease-in-out' }}
                  onTransitionEnd={() => handleTransitionEnd(layer.id)}
                >
                  <img
                    alt={baseName}
                    className={`w-full h-full relative ${
                      thumbnailAspectRatio === ThumbnailAspectRatio.Cover ? 'object-cover' : 'object-contain'
                    }`}
                    decoding="async"
                    loading="lazy"
                    src={layer.url}
                    onError={() => handleLayerError(layer.id)}
                    onLoad={() => onLoad(path)}
                  />
                </div>
              ))}
            </div>
          )}

          {layers.length === 0 &&
            showPlaceholder &&
            (isUnavailable ? (
              <div
                className="absolute inset-0 w-full h-full flex items-center justify-center"
                data-tooltip={unavailableTooltip}
              >
                <UnavailableIcon size={14} className="text-text-secondary" />
              </div>
            ) : (
              <div className="absolute inset-0 w-full h-full flex items-center justify-center">
                <ImageIcon size={14} className="text-text-secondary animate-pulse" />
              </div>
            ))}

          {isUnavailable && layers.length > 0 && (
            <div
              className="absolute top-0.5 left-0.5 z-10 rounded-full h-3.5 w-3.5 flex items-center justify-center bg-black/40 pointer-events-none"
              data-tooltip={unavailableTooltip}
            >
              <UnavailableIcon size={9} className="text-white" />
            </div>
          )}
        </div>
      </div>

      <div style={{ width: getW('name') }} className="flex items-center gap-2 px-3 h-full overflow-hidden">
        <Text variant={TextVariants.small} className="truncate" weight={TextWeights.medium} color={TextColors.primary}>
          {baseName}
        </Text>
        {isVirtualCopy && (
          <Text
            as="div"
            variant={TextVariants.small}
            color={TextColors.secondary}
            weight={TextWeights.bold}
            className="shrink-0 bg-bg-primary px-1.5 py-0.5 rounded-full leading-none border border-border-color"
            data-tooltip={t('library.items.tooltipVirtualCopy')}
          >
            VC
          </Text>
        )}
      </div>

      <div style={{ width: getW('date') }} className="flex items-center px-3 h-full overflow-hidden">
        <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
          {dateStr}
        </Text>
      </div>

      <div style={{ width: getW('rating') }} className="flex items-center px-3 h-full overflow-hidden">
        {isRejected ? (
          <div className="flex items-center gap-1">
            <Ban size={12} className="text-text-secondary" />
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {t('library.items.rejected')}
            </Text>
          </div>
        ) : (
          <div className="flex items-center gap-1">
            {flag === ImageFlag.Pick && <Flag size={12} className="text-accent fill-accent" />}
            {rating > 0 && (
              <>
                <StarIcon size={12} className="text-accent fill-accent" />
                <Text variant={TextVariants.small} color={TextColors.primary} weight={TextWeights.medium}>
                  {rating}
                </Text>
              </>
            )}
          </div>
        )}
      </div>

      <div style={{ width: getW('color') }} className="flex items-center px-3 h-full overflow-hidden">
        {colorLabel && (
          <div className="flex items-center gap-1.5">
            <div
              className="w-2.5 h-2.5 rounded-full shrink-0 ring-1 ring-black/20"
              style={{ backgroundColor: colorLabel.color }}
            />
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {t(`contextMenus.colors.${colorLabel.name}`, {
                defaultValue: colorLabel.name.charAt(0).toUpperCase() + colorLabel.name.slice(1),
              })}
            </Text>
          </div>
        )}
      </div>

      {showExifCols && (
        <>
          <div style={{ width: getW('shutter') }} className="flex items-center px-3 h-full overflow-hidden">
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {shutter}
            </Text>
          </div>
          <div style={{ width: getW('aperture') }} className="flex items-center px-3 h-full overflow-hidden">
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {fNumber}
            </Text>
          </div>
          <div style={{ width: getW('iso') }} className="flex items-center px-3 h-full overflow-hidden">
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {iso}
            </Text>
          </div>
          <div style={{ width: getW('focal') }} className="flex items-center px-3 h-full overflow-hidden">
            <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate">
              {formatFocalLength(focal)}
            </Text>
          </div>
        </>
      )}
    </div>
  );
};

export const Thumbnail = React.memo(ThumbnailComponent);
const ListItem = React.memo(ListItemComponent);

export const Row = ({
  index,
  style,
  ariaAttributes,
  rows,
  activePath,
  multiSelectedSet,
  onContextMenu,
  onImageClick,
  onImageDoubleClick,
  selectionModeActive,
  thumbnailAspectRatio,
  onImageLoad,
  imageRatings,
  baseFolderPath,
  itemWidth,
  itemHeight,
  outerPadding,
  gap,
  isListView,
  columnWidths,
  onRequestThumbnails,
  onToggleRecursiveFolder,
  groupBadgeInfo,
  renderItemActions,
  showFileInfo,
}: any) => {
  const { t } = useTranslation();
  const row = rows[index];

  useEffect(() => {
    if (!row || row.type !== 'images') return;
    onRequestThumbnails?.(row.images.map((img: ImageFile) => img.path));
  }, [row, onRequestThumbnails]);

  const cloudPathsKey =
    row && row.type === 'images'
      ? row.images
          .filter((img: ImageFile) => img.is_cloud_placeholder)
          .map((img: ImageFile) => img.path)
          .join('\n')
      : '';

  useEffect(() => {
    if (!cloudPathsKey) return;
    const cloudPaths = cloudPathsKey.split('\n');

    const interval = setInterval(() => onRequestThumbnails?.(cloudPaths), 5000);

    return () => clearInterval(interval);
  }, [cloudPathsKey, onRequestThumbnails]);

  if (row.type === 'footer') return null;
  const shiftedStyle = {
    ...style,
    transform: (style.transform as string).replace(
      /translateY\(([^)]+)\)/,
      (_: string, y: string) => `translateY(${parseFloat(y) + outerPadding}px)`,
    ),
  };

  if (row.type === 'header') {
    let displayPath = row.title ?? row.path;
    if (baseFolderPath && row.path?.startsWith(baseFolderPath)) {
      displayPath = row.path.substring(baseFolderPath.length);
      if (displayPath.startsWith('/') || displayPath.startsWith('\\')) {
        displayPath = displayPath.substring(1);
      }
    }
    if (!displayPath) displayPath = t('library.items.currentFolder');

    return (
      <div
        {...ariaAttributes}
        style={{
          ...shiftedStyle,
          left: 0,
          width: '100%',
          paddingLeft: outerPadding === 0 ? 12 : outerPadding,
          paddingRight: outerPadding === 0 ? 12 : outerPadding,
          boxSizing: 'border-box',
        }}
        className="flex items-end pb-2 pt-2"
      >
        <div className="flex items-center gap-2 w-full border-b border-border-color/50 pb-1">
          {row.path && (
            <button
              type="button"
              className={`${TEXT_COLOR_KEYS[TextColors.secondary]} p-0.5 rounded transition-colors hover:bg-surface-hover cursor-pointer`}
              onClick={(event) => {
                event.stopPropagation();
                onToggleRecursiveFolder(row.path);
              }}
              data-tooltip={row.isExpanded ? t('library.items.collapseFolder') : t('library.items.expandFolder')}
            >
              {row.isExpanded ? <FolderOpen size={16} /> : <Folder size={16} />}
            </button>
          )}
          <Text variant={TextVariants.label} weight={TextWeights.semibold} className="truncate" data-tooltip={row.path}>
            {displayPath}
          </Text>
          <Text variant={TextVariants.small} color={TextColors.secondary} className="ml-auto">
            {t(row.title ? 'library.duplicates.photos' : 'library.items.imagesCount', { count: row.count })}
          </Text>
        </div>
      </div>
    );
  }

  return (
    <div
      {...ariaAttributes}
      style={{
        ...shiftedStyle,
        left: outerPadding,
        right: outerPadding,
        width: isListView ? '100%' : 'auto',
        display: 'flex',
        gap: gap,
        paddingLeft: isListView ? '8px' : '0px',
        paddingRight: isListView ? '8px' : '0px',
        boxSizing: 'border-box',
      }}
    >
      {row.images.map((imageFile: ImageFile, imageIndex: number) => {
        let isPrevSelected = false;
        let isNextSelected = false;

        if (isListView) {
          const prevRow = index > 0 ? rows[index - 1] : null;
          const nextRow = index < rows.length - 1 ? rows[index + 1] : null;

          if (prevRow && prevRow.type === 'images' && prevRow.images.length > 0) {
            isPrevSelected = multiSelectedSet.has(prevRow.images[0].path);
          }
          if (nextRow && nextRow.type === 'images' && nextRow.images.length > 0) {
            isNextSelected = multiSelectedSet.has(nextRow.images[0].path);
          }
        }

        const currentItemWidth = row.justifiedWidths ? row.justifiedWidths[imageIndex] : itemWidth;

        return (
          <div
            key={imageFile.path}
            style={{
              width: isListView ? '100%' : currentItemWidth,
              height: isListView ? itemHeight : row.rowHeight || itemHeight,
            }}
          >
            {isListView ? (
              <ListItem
                isActive={activePath === imageFile.path}
                isSelected={multiSelectedSet.has(imageFile.path)}
                onContextMenu={onContextMenu}
                onImageClick={onImageClick}
                onImageDoubleClick={onImageDoubleClick}
                selectionModeActive={selectionModeActive}
                onLoad={onImageLoad}
                path={imageFile.path}
                rating={imageRatings?.[imageFile.path] || 0}
                flag={imageFile.flag}
                label={imageFile.label}
                aspectRatio={thumbnailAspectRatio}
                modified={imageFile.modified}
                columnWidths={columnWidths}
                isCloudPlaceholder={imageFile.is_cloud_placeholder}
                isOffline={imageFile.is_offline}
                isPrevSelected={isPrevSelected}
                isNextSelected={isNextSelected}
              />
            ) : (
              <Thumbnail
                isActive={activePath === imageFile.path}
                isSelected={multiSelectedSet.has(imageFile.path)}
                onContextMenu={onContextMenu}
                onImageClick={onImageClick}
                onImageDoubleClick={onImageDoubleClick}
                selectionModeActive={selectionModeActive}
                onLoad={onImageLoad}
                path={imageFile.path}
                rating={imageRatings?.[imageFile.path] || 0}
                flag={imageFile.flag}
                label={imageFile.label}
                isEdited={imageFile.is_edited}
                aspectRatio={thumbnailAspectRatio}
                isCloudPlaceholder={imageFile.is_cloud_placeholder}
                isOffline={imageFile.is_offline}
                isVideo={imageFile.is_video}
                isVideoProject={imageFile.is_video_project}
                groupBadgeLabel={imageFile.group_id && groupBadgeInfo?.get(imageFile.group_id)?.label}
                isBest={row.section?.bestPath === imageFile.path}
                showFileInfo={showFileInfo}
              />
            )}
            {row.section && renderItemActions?.(imageFile, row.section, currentItemWidth)}
          </div>
        );
      })}
    </div>
  );
};
