import React, { useEffect, useMemo } from 'react';
import { List, RowComponentProps } from 'react-window';
import { Image as ImageIcon, MapPinOff, PanelRightClose, CheckCircle2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { ImageFile } from '../../../../types/library';
import { useProcessStore } from '../../../../store/useProcessStore';
import { getImageTimestamp } from '../../../../utils/gpsUtils';
import { IconAperture, IconFocalLength, IconIso, IconShutter } from '../../editor/ExifIcons';

interface UnlocatedPhotoCardProps {
  photo: ImageFile;
  filename: string;
  timestamp: string | null;
  exif?: Record<string, string>;
  isSelected: boolean;
  cardHeight: number;
  onSelect: (e: React.MouseEvent) => void;
  onDoubleClick?: () => void;
  onContextMenu?: (e: React.MouseEvent) => void;
  onMouseDown: (e: React.MouseEvent) => void;
  onRequestThumb: (path: string) => void;
}

const UnlocatedPhotoCard: React.FC<UnlocatedPhotoCardProps> = React.memo(
  ({
    photo,
    filename,
    timestamp,
    exif,
    isSelected,
    cardHeight,
    onSelect,
    onDoubleClick,
    onContextMenu,
    onMouseDown,
    onRequestThumb,
  }) => {
    const thumbUrl = useProcessStore((s) => s.mediumThumbnails[photo.path] || s.thumbnails[photo.path]);

    useEffect(() => {
      if (!thumbUrl) {
        onRequestThumb(photo.path);
      }
    }, [photo.path, thumbUrl, onRequestThumb]);

    const { shutter, fNumber, iso, focal } = useMemo(() => {
      const e = exif || photo.exif || {};
      let fNum = e.FNumber ? String(e.FNumber) : '';
      if (fNum && !fNum.toLowerCase().startsWith('f')) fNum = `f/${fNum}`;
      const focalVal = e.FocalLengthIn35mmFilm || e.FocalLength || '';
      const focalStr = focalVal ? (String(focalVal).endsWith('mm') ? String(focalVal) : `${focalVal}mm`) : '';
      return {
        shutter: e.ExposureTime || '',
        fNumber: fNum,
        iso: e.PhotographicSensitivity || e.ISOSpeedRatings || '',
        focal: focalStr,
      };
    }, [exif, photo.exif]);

    return (
      <div
        onMouseDown={onMouseDown}
        onClick={onSelect}
        onDoubleClick={onDoubleClick}
        onContextMenu={onContextMenu}
        style={{ width: '100%', height: cardHeight }}
        className={clsx(
          'shrink-0 bg-surface rounded-md overflow-hidden cursor-pointer active:cursor-grabbing group relative flex flex-col transition-shadow duration-150 shadow-sm hover:shadow-md select-none',
          isSelected && 'ring-2 ring-accent z-10 shadow-md',
        )}
      >
        <div className="relative w-full flex-1 min-h-0 z-0 bg-surface">
          {thumbUrl ? (
            <img
              src={thumbUrl}
              alt={filename}
              draggable={false}
              className="w-full h-full object-contain relative group-hover:scale-[1.02] select-none pointer-events-none"
              loading="lazy"
            />
          ) : (
            <div className="w-full h-full flex items-center justify-center bg-surface">
              <ImageIcon className="text-text-secondary animate-pulse" />
            </div>
          )}
        </div>

        <div className="absolute bottom-0 left-0 right-0 h-16 transition-opacity duration-300 pointer-events-none z-10 bg-linear-to-t from-black/75 to-transparent group-hover:opacity-0" />

        <div className="absolute bottom-0 left-0 right-0 flex flex-col p-2 pb-1.5 transition-all duration-300 ease-in-out z-20 bg-transparent group-hover:bg-surface/85 backdrop-blur-none group-hover:backdrop-blur-md border-t border-transparent group-hover:border-border-color/50">
          <div className="flex items-end justify-between shrink-0">
            <span
              className="truncate pr-2 text-xs font-medium text-white transition-colors duration-300"
              title={filename}
            >
              {filename}
            </span>
          </div>

          <div className="grid transition-[grid-template-rows,opacity] duration-300 ease-in-out shrink-0 grid-rows-[0fr] opacity-0 group-hover:grid-rows-[1fr] group-hover:opacity-100">
            <div className="overflow-hidden min-h-0">
              <div className="pt-1.5 pb-0.5 flex flex-wrap items-center gap-x-2.5 shrink-0 text-text-secondary">
                {shutter && (
                  <div className="flex items-center gap-1">
                    <IconShutter className="w-2.5 h-2.5 text-text-secondary shrink-0" />
                    <span className="text-[9px] font-medium tracking-wide text-text-primary">{shutter}</span>
                  </div>
                )}
                {fNumber && (
                  <div className="flex items-center gap-1">
                    <IconAperture className="w-2.5 h-2.5 text-text-secondary shrink-0" />
                    <span className="text-[9px] font-medium tracking-wide text-text-primary">{fNumber}</span>
                  </div>
                )}
                {iso && (
                  <div className="flex items-center gap-1">
                    <IconIso className="w-2.5 h-2.5 text-text-secondary shrink-0" />
                    <span className="text-[9px] font-medium tracking-wide text-text-primary">{iso}</span>
                  </div>
                )}
                {focal && (
                  <div className="flex items-center gap-1">
                    <IconFocalLength className="w-2.5 h-2.5 text-text-secondary shrink-0" />
                    <span className="text-[9px] font-medium tracking-wide text-text-primary">{focal}</span>
                  </div>
                )}
                {!shutter && !fNumber && !iso && !focal && timestamp && (
                  <span className="text-[9px] font-medium tracking-wide text-text-secondary">{timestamp}</span>
                )}
              </div>
            </div>
          </div>
        </div>

        <div
          className={clsx(
            'absolute inset-0 rounded-md pointer-events-none z-30 transition-all duration-150 ring-2 ring-inset',
            isSelected ? 'ring-accent' : 'ring-transparent group-hover:ring-hover-color',
          )}
        />
      </div>
    );
  },
);

interface UnlocatedDockRowData {
  unlocatedPhotos: ImageFile[];
  selectedDockPaths: Set<string>;
  exifByPath?: Record<string, Record<string, string>>;
  dockWidth: number;
  handlePhotoSelect: (path: string, e: React.MouseEvent) => void;
  onImageDoubleClick?: (path: string) => void;
  onContextMenu?: (e: React.MouseEvent, path: string) => void;
  handlePhotoMouseDown: (photo: ImageFile, e: React.MouseEvent) => void;
  queueThumbnailRequest: (path: string) => void;
}

function UnlocatedDockRow(props: RowComponentProps<UnlocatedDockRowData>) {
  const {
    index,
    style,
    unlocatedPhotos,
    selectedDockPaths,
    exifByPath,
    dockWidth,
    handlePhotoSelect,
    onImageDoubleClick,
    onContextMenu,
    handlePhotoMouseDown,
    queueThumbnailRequest,
  } = props;

  const photo = unlocatedPhotos[index];
  if (!photo) return null;

  const isSelected = selectedDockPaths.has(photo.path);
  const filename = photo.path.split(/[\\/]/).pop() || '';
  const exif = exifByPath?.[photo.path] || photo.exif || undefined;
  const timestamp = getImageTimestamp(photo, exif);
  const cardHeight = Math.max(120, dockWidth - 16);

  return (
    <div style={style} className="px-2 py-1 box-border">
      <UnlocatedPhotoCard
        photo={photo}
        filename={filename}
        timestamp={timestamp}
        exif={exif}
        isSelected={isSelected}
        cardHeight={cardHeight}
        onSelect={(e) => handlePhotoSelect(photo.path, e)}
        onDoubleClick={() => onImageDoubleClick?.(photo.path)}
        onContextMenu={(e) => onContextMenu?.(e, photo.path)}
        onMouseDown={(e) => handlePhotoMouseDown(photo, e)}
        onRequestThumb={queueThumbnailRequest}
      />
    </div>
  );
}

export interface UnlocatedDockProps {
  dockRef: React.RefObject<HTMLDivElement | null>;
  dockListContainerRef: React.RefObject<HTMLDivElement | null>;
  isDockOpen: boolean;
  dockWidth: number;
  dockListHeight: number;
  isResizingState: boolean;
  isDraggingOverMap: boolean;
  isDraggingOverUnlocatedDock: boolean;
  unlocatedPhotos: ImageFile[];
  selectedDockPaths: Set<string>;
  exifByPath: Record<string, Record<string, string>>;
  onStartResizing: (e: React.MouseEvent) => void;
  onCloseDock: () => void;
  onToggleSelectAll: () => void;
  onPhotoSelect: (path: string, e: React.MouseEvent) => void;
  onImageDoubleClick: (path: string) => void;
  onContextMenu: (e: React.MouseEvent, path: string) => void;
  onPhotoMouseDown: (photo: ImageFile, e: React.MouseEvent) => void;
  onQueueThumbnailRequest: (path: string) => void;
  onCancelMapDragOverlay: () => void;
  onHtmlDrop: (e: React.DragEvent) => void;
}

export const UnlocatedDock: React.FC<UnlocatedDockProps> = React.memo(
  ({
    dockRef,
    dockListContainerRef,
    isDockOpen,
    dockWidth,
    dockListHeight,
    isResizingState,
    isDraggingOverMap,
    isDraggingOverUnlocatedDock,
    unlocatedPhotos,
    selectedDockPaths,
    exifByPath,
    onStartResizing,
    onCloseDock,
    onToggleSelectAll,
    onPhotoSelect,
    onImageDoubleClick,
    onContextMenu,
    onPhotoMouseDown,
    onQueueThumbnailRequest,
    onCancelMapDragOverlay,
    onHtmlDrop,
  }) => {
    const { t } = useTranslation();

    const isAllSelected = useMemo(
      () => unlocatedPhotos.length > 0 && unlocatedPhotos.every((p) => selectedDockPaths.has(p.path)),
      [unlocatedPhotos, selectedDockPaths],
    );

    const dockRowProps = useMemo(
      () => ({
        unlocatedPhotos,
        selectedDockPaths,
        exifByPath,
        dockWidth,
        handlePhotoSelect: onPhotoSelect,
        onImageDoubleClick,
        onContextMenu,
        handlePhotoMouseDown: onPhotoMouseDown,
        queueThumbnailRequest: onQueueThumbnailRequest,
      }),
      [
        unlocatedPhotos,
        selectedDockPaths,
        exifByPath,
        dockWidth,
        onPhotoSelect,
        onImageDoubleClick,
        onContextMenu,
        onPhotoMouseDown,
        onQueueThumbnailRequest,
      ],
    );

    return (
      <div
        ref={dockRef}
        style={{ width: isDockOpen ? dockWidth : 0 }}
        onDragOver={(e) => {
          e.preventDefault();
          e.dataTransfer.dropEffect = 'none';
          if (isDraggingOverMap) onCancelMapDragOverlay();
        }}
        onDragEnter={(e) => {
          e.preventDefault();
          if (isDraggingOverMap) onCancelMapDragOverlay();
        }}
        onDrop={onHtmlDrop}
        className={`relative shrink-0 border-l border-surface/50 bg-bg-secondary/70 backdrop-blur-md flex flex-col ${
          isResizingState ? '' : 'transition-[width] duration-200 ease-out'
        } z-[1000] ${isDockOpen ? '' : 'overflow-hidden border-none'}`}
      >
        {isDockOpen && (
          <>
            {isDraggingOverUnlocatedDock && (
              <div className="absolute inset-0 z-50 pointer-events-none border-2 border-amber-500 border-dashed bg-amber-500/10 flex items-center justify-center p-4">
                <div className="bg-surface/95 border border-amber-500 text-text-primary px-3 py-2 rounded-xl shadow-2xl flex items-center gap-2 text-center animate-in fade-in zoom-in-95 duration-150">
                  <MapPinOff className="w-4 h-4 text-amber-500 shrink-0 animate-bounce" />
                  <span className="text-xs font-semibold">
                    {t('library.map.dropToRemoveGps', { defaultValue: 'Drop here to remove GPS' })}
                  </span>
                </div>
              </div>
            )}

            <div
              onMouseDown={onStartResizing}
              className="absolute top-0 bottom-0 -left-1 w-2.5 cursor-col-resize hover:bg-accent/50 active:bg-accent transition-colors z-40"
              title={t('library.map.resizeDock', { defaultValue: 'Drag to resize' })}
            />

            <div className="p-3 border-b border-surface/50 flex flex-col gap-1 shrink-0 bg-surface/30">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <MapPinOff className="w-4 h-4 text-amber-500 shrink-0" />
                  <span className="text-xs font-bold text-text-primary uppercase tracking-wide">
                    {t('library.map.unlocatedDockTitle', { defaultValue: 'Unlocated' })}
                  </span>
                  <span className="px-2 py-0.5 text-[10px] font-bold rounded-full bg-surface border border-border-color/30 text-text-secondary">
                    {unlocatedPhotos.length}
                  </span>
                </div>
                <button
                  onClick={onCloseDock}
                  className="w-6 h-6 rounded flex items-center justify-center text-text-secondary hover:text-text-primary hover:bg-surface/60 transition"
                  title={t('library.map.closeDock', { defaultValue: 'Close panel' })}
                >
                  <PanelRightClose className="w-4 h-4" />
                </button>
              </div>

              <div className="flex items-center justify-between mt-1 text-[11px] text-text-secondary">
                <span>
                  {t('library.map.unlocatedDockSubtitle', {
                    defaultValue: 'Drag onto map to geotag',
                  })}
                </span>
                {unlocatedPhotos.length > 1 && (
                  <button
                    onClick={onToggleSelectAll}
                    className="text-accent hover:underline text-[10px] font-medium shrink-0 ml-2"
                  >
                    {isAllSelected
                      ? t('library.map.deselectAll', { defaultValue: 'Deselect all' })
                      : t('library.map.selectAll', { defaultValue: 'Select all' })}
                  </button>
                )}
              </div>
            </div>

            <div ref={dockListContainerRef} className="flex-1 w-full min-h-0 overflow-hidden">
              {unlocatedPhotos.length === 0 ? (
                <div className="m-auto text-center p-6 flex flex-col items-center">
                  <CheckCircle2 className="w-10 h-10 text-emerald-500 mb-2 opacity-80" />
                  <p className="text-xs font-semibold text-text-primary">
                    {t('library.map.allGeotagged', {
                      defaultValue: 'All photos have GPS coordinates',
                    })}
                  </p>
                </div>
              ) : dockListHeight > 0 ? (
                <List
                  rowCount={unlocatedPhotos.length}
                  rowHeight={Math.max(120, dockWidth - 16) + 8}
                  rowComponent={UnlocatedDockRow}
                  rowProps={dockRowProps}
                  className="custom-scrollbar"
                  style={{ height: dockListHeight, width: '100%' }}
                />
              ) : null}
            </div>
          </>
        )}
      </div>
    );
  },
);
