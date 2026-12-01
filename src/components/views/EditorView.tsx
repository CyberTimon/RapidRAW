import { type RefObject, type PointerEvent as ReactPointerEvent, useLayoutEffect, useRef, useState } from 'react';
import { useShallow } from 'zustand/react/shallow';
import clsx from 'clsx';
import { motion, AnimatePresence } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import { useDroppable } from '@dnd-kit/core';

import Editor from '../panel/Editor';
import BottomBar from '../panel/BottomBar';
import Resizer from '../ui/Resizer';
import { MobilePanelSwitcher } from '../panel/PanelSwitcher';
import ClipBar from '../video/ClipBar';

import { useEditorStore } from '../../store/useEditorStore';
import {
  DEFAULT_PORTRAIT_SPLIT,
  MAX_VIEWER_SHARE,
  MIN_VIEWER_WIDTH,
  clampPortraitSplit,
  isFilmstripDocked,
  usableActivePanel,
  useUIStore,
} from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useLookEditable, useVideoKind } from '../../store/videoIntegration';
import { getImageFlag } from '../../utils/imageFlags';

import { ImageFile } from '../../types/library';
import { Orientation, Panel } from '../../types/ui';
import { ThumbnailAspectRatio } from '../../types/settings';

interface EditorViewProps {
  transformWrapperRef: RefObject<any>;
  wgpuBackgroundRef: RefObject<HTMLDivElement | null>;
  isResizing: boolean;
  layoutMode: 'compact' | 'wide' | 'full';
  isAndroid: boolean;
  compactEditorPanelHeight: number;
  compactEditorPanelCollapsedHeight: number;
  timelineMaxHeight: number;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  sortedImageList: ImageFile[];
  createResizeHandler: (stateKey: string, startSize: number) => (e: ReactPointerEvent<HTMLDivElement>) => void;
  createResizeResetHandler: (stateKey: string) => () => void;
  handleBackToLibrary: () => void;
  handleEditorContextMenu: (...args: any) => void;
  handleThumbnailContextMenu: (...args: any) => void;
  handleMainLibraryContextMenu?: (...args: any) => void;
  handleImageClick: (...args: any) => void;
  handleClearSelection: () => void;
  handleCopyAdjustments: () => void;
  handlePasteAdjustments: () => void;
  handleRate: (...args: any) => void;
  handleZoomChange: (zoom: number) => void;
  handlePanelSelect: (panelId: any) => void;
  requestThumbnails: any;
  renderAppPanel: (panelId: any) => React.ReactNode;
  sidePanels?: React.ReactNode;
  leftPanels?: React.ReactNode;
  leftPanelOpen?: boolean;
  rightPanelOpen?: boolean;
}

const PORTRAIT_ASPECT = 9 / 16;

const columnDrag = (onMove: (x: number) => void) => (event: ReactPointerEvent<HTMLDivElement>) => {
  if (event.pointerType === 'mouse' && event.button !== 0) return;
  event.preventDefault();
  const handle = event.currentTarget;
  const root = document.documentElement.style;
  const previous = { cursor: root.cursor, userSelect: root.userSelect };
  handle.setPointerCapture(event.pointerId);
  root.cursor = 'col-resize';
  root.userSelect = 'none';
  const move = (moveEvent: PointerEvent) => onMove(moveEvent.clientX);
  const end = () => {
    root.cursor = previous.cursor;
    root.userSelect = previous.userSelect;
    handle.removeEventListener('pointermove', move);
    handle.removeEventListener('pointerup', end);
    handle.removeEventListener('pointercancel', end);
  };
  handle.addEventListener('pointermove', move);
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
};

function FilmstripDropzone({ height }: { height: number }) {
  const { t } = useTranslation();
  const { setNodeRef, isOver } = useDroppable({ id: 'layout-bottom', data: { type: 'layout-bottom' } });

  return (
    <motion.div
      ref={setNodeRef}
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      exit={{ opacity: 0 }}
      transition={{ duration: 0.25, ease: 'easeOut' }}
      className={clsx(
        'absolute inset-x-0 bottom-0 z-30 rounded-lg border-2 flex items-center justify-center transition-all duration-200 backdrop-blur-sm overflow-hidden',
        isOver
          ? 'scale-[0.98] border-transparent bg-accent/20 text-accent font-semibold'
          : 'border-dashed border-accent/40 bg-bg-secondary/60 text-text-secondary',
      )}
      style={{ height }}
    >
      <span className="text-xs uppercase tracking-wider pointer-events-none">
        {t('editor.switcher.tooltips.filmstrip')}
      </span>
    </motion.div>
  );
}

export default function EditorView({
  transformWrapperRef,
  wgpuBackgroundRef,
  isResizing,
  layoutMode,
  isAndroid,
  compactEditorPanelHeight,
  compactEditorPanelCollapsedHeight,
  timelineMaxHeight,
  thumbnailAspectRatio,
  sortedImageList,
  createResizeHandler,
  createResizeResetHandler,
  handleBackToLibrary,
  handleEditorContextMenu,
  handleThumbnailContextMenu,
  handleMainLibraryContextMenu,
  handleImageClick,
  handleClearSelection,
  handleCopyAdjustments,
  handlePasteAdjustments,
  handleRate,
  handleZoomChange,
  handlePanelSelect,
  requestThumbnails,
  renderAppPanel,
  sidePanels,
  leftPanels,
  leftPanelOpen = false,
  rightPanelOpen = true,
}: EditorViewProps) {
  const { selectedImage } = useEditorStore(
    useShallow((state) => ({
      selectedImage: state.selectedImage,
    })),
  );

  const {
    isFullScreen,
    isInstantTransition,
    uiVisibility,
    bottomPanelHeight,
    timelineHeight,
    timelineCollapsed,
    activePanel,
    isFilmstripInSidePanel,
    isDraggingFilmstrip,
    viewerWidth,
    portraitSplit,
    setUI,
  } = useUIStore(
    useShallow((state) => ({
      isFullScreen: state.isFullScreen,
      isInstantTransition: state.isInstantTransition,
      uiVisibility: state.uiVisibility,
      bottomPanelHeight: state.bottomPanelHeight,
      timelineHeight: state.timelineHeight,
      timelineCollapsed: state.timelineCollapsed,
      activePanel: usableActivePanel(state),
      isFilmstripInSidePanel: layoutMode === 'full' && isFilmstripDocked(state),
      isDraggingFilmstrip: state.activeLayoutDragItem === Panel.Filmstrip,
      viewerWidth: state.viewerWidth,
      portraitSplit: state.portraitSplit,
      setUI: state.setUI,
    })),
  );

  const { multiSelectedPaths, imageRatings, flag, isViewLoading } = useLibraryStore(
    useShallow((state) => ({
      multiSelectedPaths: state.multiSelectedPaths,
      imageRatings: state.imageRatings,
      flag: getImageFlag(state.imageList, selectedImage?.path),
      isViewLoading: state.isViewLoading,
    })),
  );

  const videoKind = useVideoKind();
  const hasVideoTimeline = videoKind === 'project';
  const hasClipBar = videoKind === 'clip';
  const isLookEditable = useLookEditable();
  const bottomHeight = hasVideoTimeline ? Math.min(timelineHeight, timelineMaxHeight) : bottomPanelHeight;
  const besideViewer = !!sidePanels && layoutMode !== 'compact';
  const gridRef = useRef<HTMLDivElement>(null);
  const leftRef = useRef<HTMLDivElement>(null);
  const panelsRef = useRef<HTMLDivElement>(null);
  const [gridHeight, setGridHeight] = useState(() => window.innerHeight);

  useLayoutEffect(() => {
    const grid = gridRef.current;
    if (!besideViewer || !grid) return;
    const observer = new ResizeObserver(([entry]) => setGridHeight(entry.contentRect.height));
    observer.observe(grid);
    return () => observer.disconnect();
  }, [besideViewer]);

  const viewerColumn = `clamp(${MIN_VIEWER_WIDTH}px, ${viewerWidth ?? Math.round(gridHeight * PORTRAIT_ASPECT)}px, ${MAX_VIEWER_SHARE * 100}%)`;
  const leftOpen = !!leftPanels && leftPanelOpen;
  const panelColumns =
    leftOpen && rightPanelOpen
      ? `minmax(0, ${portraitSplit}fr) 0.5rem minmax(0, ${1 - portraitSplit}fr)`
      : leftOpen
        ? 'minmax(0, 1fr) 0px auto'
        : `${leftPanels ? 'auto' : '0px'} 0px minmax(0, 1fr)`;

  const dragSplit = columnDrag((x) => {
    const left = leftRef.current?.getBoundingClientRect();
    const panels = panelsRef.current?.getBoundingClientRect();
    if (!left || !panels || panels.right <= left.left) return;
    setUI({ portraitSplit: clampPortraitSplit((x - left.left) / (panels.right - left.left)) });
  });
  const dragViewer = columnDrag((x) => {
    const grid = gridRef.current?.getBoundingClientRect();
    if (!grid) return;
    const width = Math.min(Math.max(grid.right - x, MIN_VIEWER_WIDTH), grid.width * MAX_VIEWER_SHARE);
    setUI({ viewerWidth: Math.round(width) });
  });

  const { isCopied, isPasted } = useProcessStore(
    useShallow((state) => ({
      isCopied: state.isCopied,
      isPasted: state.isPasted,
    })),
  );

  const editorNode = (
    <Editor
      onBackToLibrary={handleBackToLibrary}
      onContextMenu={handleEditorContextMenu}
      onImageSelect={handleImageClick}
      transformWrapperRef={transformWrapperRef}
      wgpuBackgroundRef={wgpuBackgroundRef}
    />
  );

  const editorBottomBarComponent = (
    <BottomBar
      filmstripHeight={bottomHeight}
      imageList={sortedImageList}
      imageRatings={imageRatings}
      isCopied={isCopied}
      isCopyDisabled={!selectedImage || !isLookEditable}
      isFilmstripVisible={hasVideoTimeline ? !timelineCollapsed : uiVisibility.filmstrip}
      isLoading={isViewLoading}
      isPasted={isPasted}
      isPasteDisabled={useEditorStore.getState().copiedAdjustments === null || !isLookEditable}
      isRatingDisabled={!selectedImage}
      isResizing={isResizing}
      multiSelectedPaths={multiSelectedPaths}
      onClearSelection={handleClearSelection}
      onContextMenu={handleThumbnailContextMenu}
      onEmptyAreaContextMenu={handleMainLibraryContextMenu}
      onCopy={handleCopyAdjustments}
      onOpenCopyPasteSettings={() => setUI({ isCopyPasteSettingsModalOpen: true })}
      onImageSelect={handleImageClick}
      onPaste={() => handlePasteAdjustments()}
      onRate={handleRate}
      onRequestThumbnails={requestThumbnails}
      onZoomChange={handleZoomChange}
      rating={imageRatings[selectedImage?.path || ''] || 0}
      flag={flag}
      selectedImage={selectedImage ?? undefined}
      showFilmstrip={layoutMode !== 'compact'}
      layoutMode={layoutMode}
      showZoomControls={!isAndroid && videoKind !== 'project'}
      thumbnailAspectRatio={thumbnailAspectRatio}
      totalImages={sortedImageList.length}
    />
  );

  const editorBottomBarNode = (
    <div
      className={clsx(
        'flex flex-col w-full overflow-hidden shrink-0',
        !isResizing && !isInstantTransition && 'transition-all duration-300 ease-in-out',
      )}
      style={{
        maxHeight: isFullScreen ? '0px' : hasVideoTimeline ? `${bottomHeight + 100}px` : '500px',
        opacity: isFullScreen ? 0 : 1,
        gridArea: besideViewer ? 'timeline' : undefined,
      }}
    >
      {layoutMode !== 'compact' &&
        (isFilmstripInSidePanel && !hasVideoTimeline ? (
          <div className="h-2 shrink-0" />
        ) : (
          <Resizer
            direction={Orientation.Horizontal}
            onMouseDown={createResizeHandler(hasVideoTimeline ? 'timeline' : 'bottom', bottomHeight)}
            onDoubleClick={createResizeResetHandler(hasVideoTimeline ? 'timeline' : 'bottom')}
          />
        ))}
      {editorBottomBarComponent}
    </div>
  );

  const clipBarNode = hasClipBar ? (
    <div
      className={clsx(
        'shrink-0 overflow-hidden',
        !isResizing && !isInstantTransition && 'transition-all duration-300 ease-in-out',
      )}
      style={{ maxHeight: isFullScreen ? 0 : 56, opacity: isFullScreen ? 0 : 1 }}
    >
      <div className={layoutMode === 'compact' ? undefined : 'pt-2'}>
        <ClipBar compact={layoutMode === 'compact'} />
      </div>
    </div>
  ) : null;

  const editorMobilePanelNode =
    layoutMode === 'compact' ? (
      <div
        className={clsx(
          'flex overflow-hidden shrink-0 flex-col bg-bg-secondary rounded-lg',
          !isResizing && !isInstantTransition && 'transition-all duration-300 ease-in-out',
        )}
        style={{
          height: isFullScreen ? 0 : activePanel ? compactEditorPanelHeight : compactEditorPanelCollapsedHeight,
          opacity: isFullScreen ? 0 : 1,
        }}
      >
        {activePanel && !isFullScreen && (
          <Resizer
            direction={Orientation.Horizontal}
            onMouseDown={createResizeHandler('compact', compactEditorPanelHeight)}
            onDoubleClick={createResizeResetHandler('compact')}
          />
        )}
        <div className="min-h-0 flex-1 overflow-hidden relative">
          <AnimatePresence mode="wait">
            {activePanel && (
              <motion.div
                key={activePanel}
                initial={{ opacity: 0, y: 10 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -10 }}
                transition={{ duration: 0.15 }}
                className="absolute inset-0 overflow-y-auto custom-scrollbar"
              >
                {renderAppPanel(activePanel)}
              </motion.div>
            )}
          </AnimatePresence>
        </div>
        <MobilePanelSwitcher activePanel={activePanel} onPanelSelect={handlePanelSelect} />
        <div className="shrink-0 border-t border-surface">{editorBottomBarComponent}</div>
      </div>
    ) : null;

  return (
    <div
      ref={gridRef}
      className={clsx(
        'grow h-full min-h-0',
        besideViewer ? 'grid' : ['flex', layoutMode === 'compact' ? 'flex-col gap-2' : 'flex-col'],
      )}
      style={
        besideViewer
          ? {
              gridTemplateColumns: `${panelColumns} 0.5rem ${viewerColumn}`,
              gridTemplateRows: 'minmax(0, 1fr) auto',
              gridTemplateAreas: '"left split panels handle viewer" "timeline timeline timeline handle viewer"',
            }
          : undefined
      }
    >
      <div
        className={clsx(
          'relative flex-1 flex flex-col min-w-0',
          (layoutMode === 'compact' || besideViewer) && 'min-h-0',
        )}
        style={besideViewer ? { gridArea: 'viewer' } : undefined}
      >
        {editorNode}
        <AnimatePresence>
          {isFilmstripInSidePanel && isDraggingFilmstrip && <FilmstripDropzone height={bottomPanelHeight} />}
        </AnimatePresence>
      </div>
      {clipBarNode}
      {besideViewer && (
        <div ref={leftRef} className="flex min-w-0 min-h-0" style={{ gridArea: 'left' }}>
          {leftPanels}
        </div>
      )}
      {besideViewer && (
        <div
          className="cursor-col-resize"
          style={{ gridArea: 'split' }}
          onPointerDown={dragSplit}
          onDoubleClick={() => setUI({ portraitSplit: DEFAULT_PORTRAIT_SPLIT })}
        />
      )}
      {besideViewer && (
        <div ref={panelsRef} className="flex min-w-0 min-h-0" style={{ gridArea: 'panels' }}>
          {sidePanels}
        </div>
      )}
      {besideViewer && (
        <div
          className="cursor-col-resize"
          style={{ gridArea: 'handle' }}
          onPointerDown={dragViewer}
          onDoubleClick={() => setUI({ viewerWidth: null })}
        />
      )}
      {layoutMode === 'compact' ? editorMobilePanelNode : editorBottomBarNode}
    </div>
  );
}
