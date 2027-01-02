import AppErrorBoundary from '../ui/AppErrorBoundary';
import { useLayoutEffect, useRef } from 'react';
import { Star, Copy, ClipboardPaste, Check, Settings, Filter, Maximize2, PanelLeft, PanelRight } from 'lucide-react';
import clsx from 'clsx';
import { motion, AnimatePresence } from 'framer-motion';
import { useShallow } from 'zustand/react/shallow';
import { useTranslation } from 'react-i18next';

import Filmstrip from './Filmstrip';
import ViewerZoom from './ViewerZoom';
import Timeline from '../video/timeline/Timeline';
import { useVideoKind } from '../../store/videoIntegration';
import { ImageFile, ImageFlag } from '../../types/library';
import { SelectedImage } from '../../types/editor';
import { ThumbnailAspectRatio } from '../../types/settings';
import FlagToggles from './library/FlagToggles';
import Text from '../ui/Text';
import { useLibraryActions } from '../../hooks/useLibraryActions';
import { useShortcut, useShortcuts } from '../../hooks/useShortcuts';
import type { ShortcutAction } from '../../utils/keyboardUtils';
import { isFilmstripDocked, toggleBottomPanel, toggleSidePanel, useUIStore } from '../../store/useUIStore';
import { Panel } from '../../types/ui';
import { PanelTabButton, panelOption } from './PanelSwitcher';
import { QuickFilterControls, useQuickFilterToggle } from './QuickFilter';
import {
  OverflowBar,
  OverflowItem,
  OverflowMore,
  actionOption,
  regionProps,
  useOverflowItem,
  useOverflowRoom,
} from '../ui/Overflow';
import { useContextMenu } from '../../context/ContextMenuContext';
import { flagMenu, ratingMenu } from '../../utils/metadataMenus';

interface BottomBarProps {
  filmstripHeight?: number;
  imageList?: Array<ImageFile>;
  imageRatings?: Record<string, number> | null;
  isCopied: boolean;
  isCopyDisabled: boolean;
  isExportDisabled?: boolean;
  isFilmstripVisible?: boolean;
  isLibraryView?: boolean;
  isLoading?: boolean;
  isPasted: boolean;
  isPasteDisabled: boolean;
  isRatingDisabled?: boolean;
  flag?: ImageFlag | null;
  isResetDisabled?: boolean;
  isResizing?: boolean;
  multiSelectedPaths?: Array<string>;
  onClearSelection?(): void;
  onContextMenu?(event: any, path: string): void;
  onEmptyAreaContextMenu?(event: any): void;
  onCopy(): void;
  onExportClick?(): void;
  onImageSelect?(path: string, event: any): void;
  onOpenCopyPasteSettings?(): void;
  onRequestThumbnails?(paths: string[]): void;
  onPaste(): void;
  onRate(rate: number): void;
  onReset?(): void;
  onZoomChange?(zoomValue: number, fitToWindow?: boolean): void;
  rating: number;
  selectedImage?: SelectedImage;
  showFilmstrip?: boolean;
  layoutMode: 'compact' | 'wide' | 'full';
  showZoomControls?: boolean;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  totalImages?: number;
}

const PRIORITY = {
  counter: 1,
  zoom: 2,
  filterControls: 3,
  gear: 4,
  filter: 5,
  flags: 6,
  clipboard: 7,
  rating: 8,
  panels: 9,
  filmstrip: 10,
};

const COLLAPSED_TIMELINE_HEIGHT = 56;

interface StarRatingProps {
  disabled: boolean;
  onRate(rate: number): void;
  rating: number;
}

const StarRating = ({ rating, onRate, disabled }: StarRatingProps) => {
  const { t } = useTranslation();
  const shortcut = useShortcuts();

  return (
    <div className={clsx('flex items-center gap-1', disabled && 'cursor-not-allowed')}>
      {[...Array(5)].map((_, index: number) => {
        const starValue = index + 1;
        return (
          <button
            className="disabled:cursor-not-allowed"
            disabled={disabled}
            key={starValue}
            onClick={() => !disabled && onRate(starValue)}
            data-tooltip={
              disabled
                ? t('ui.bottomBar.tooltips.selectToRate')
                : t('ui.bottomBar.tooltips.rateStars', { count: starValue })
            }
            {...shortcut(disabled ? null : `rate_${starValue}`)}
          >
            <Star
              size={18}
              className={clsx(
                'transition-colors duration-150',
                disabled
                  ? 'text-text-secondary opacity-40'
                  : starValue <= rating
                    ? 'fill-accent text-accent'
                    : 'text-text-secondary hover:text-accent',
              )}
            />
          </button>
        );
      })}
    </div>
  );
};

const QuickFilterMenu = ({ canSave = false }: { canSave?: boolean }) => (
  <div className="bg-surface/95 px-3 py-1 rounded-lg">
    <QuickFilterControls className="flex items-center gap-3 h-8 whitespace-nowrap" canSave={canSave} />
  </div>
);

const EditorQuickFilterMenu = () => <QuickFilterMenu canSave />;

const QUICK_FILTER_POPOVER = [{ customComponent: QuickFilterMenu }];
const EDITOR_QUICK_FILTER_POPOVER = [{ customComponent: EditorQuickFilterMenu }];

function QuickFilter({ canSave }: { canSave: boolean }) {
  const popover = canSave ? EDITOR_QUICK_FILTER_POPOVER : QUICK_FILTER_POPOVER;
  const { t } = useTranslation();
  const { showMenuAt } = useContextMenu();
  const { isExpanded, toggle } = useQuickFilterToggle('quickFilter');
  const controls = useOverflowItem({ priority: PRIORITY.filterControls, active: isExpanded });
  const room = useOverflowRoom();
  const natural = useRef(0);
  const inline = isExpanded && !controls.hidden;

  useLayoutEffect(() => {
    if (controls.ref.current && !controls.hidden) natural.current = controls.ref.current.scrollWidth;
  });

  const handleClick = (event: React.MouseEvent<HTMLButtonElement>) => {
    if (isExpanded ? !controls.hidden : room(natural.current, PRIORITY.filterControls)) {
      toggle();
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    showMenuAt(rect, popover, 'above-center');
  };

  return (
    <OverflowItem
      priority={PRIORITY.filter}
      className="gap-3"
      menu={() => [{ icon: Filter, label: t('ui.bottomBar.tooltips.quickFilter'), submenu: popover }]}
    >
      <div className="h-5 w-px bg-surface" />
      <div
        className={clsx(
          'flex items-center transition-all duration-300',
          inline ? 'bg-surface rounded-md' : 'bg-transparent',
        )}
      >
        <button
          className={clsx(
            'relative w-8 h-8 flex items-center justify-center rounded-md transition-colors shrink-0',
            inline ? 'text-text-primary' : 'text-text-secondary hover:bg-surface hover:text-text-primary',
          )}
          onClick={handleClick}
          data-tooltip={t('ui.bottomBar.tooltips.quickFilter')}
        >
          <Filter size={18} />
        </button>
        <div
          ref={controls.ref}
          className={clsx(
            'shrink-0 flex items-center transition-all duration-300 ease-in-out overflow-hidden',
            isExpanded ? 'max-w-xl opacity-100' : 'max-w-0 opacity-0',
            controls.hidden && 'hidden',
          )}
        >
          <QuickFilterControls className="flex items-center gap-3 h-8 pl-1 pr-2 whitespace-nowrap" canSave={canSave} />
        </div>
      </div>
    </OverflowItem>
  );
}

interface ClipboardButtonProps {
  icon: React.ElementType;
  done: boolean;
  disabled: boolean;
  onClick(): void;
  tooltip: string;
  shortcut: ShortcutAction;
}

const ClipboardButton = ({ icon: Icon, done, disabled, onClick, tooltip, shortcut }: ClipboardButtonProps) => {
  const shortcutProps = useShortcut(disabled ? null : shortcut);
  return (
    <button
      className="relative w-8 h-8 flex items-center justify-center rounded-md text-text-secondary hover:bg-surface hover:text-text-primary transition-colors disabled:opacity-40 disabled:hover:bg-transparent disabled:cursor-not-allowed"
      disabled={disabled}
      onClick={onClick}
      data-tooltip={tooltip}
      {...shortcutProps}
    >
      <AnimatePresence mode="wait" initial={false}>
        <motion.div
          key={done ? 'done' : 'idle'}
          initial={{ opacity: 0, scale: 0.5 }}
          animate={{ opacity: 1, scale: 1 }}
          exit={{ opacity: 0, scale: 0.5 }}
          transition={{ duration: 0.15 }}
          className="absolute"
        >
          {done ? <Check size={18} className="text-green-500" /> : <Icon size={18} />}
        </motion.div>
      </AnimatePresence>
    </button>
  );
};

interface PanelToggleButtonProps {
  onClick: () => void;
  Icon: React.ElementType;
  tooltip: string;
  disabled?: boolean;
  shortcut: ShortcutAction;
}

const PanelToggleButton = ({ onClick, Icon, tooltip, disabled = false, shortcut }: PanelToggleButtonProps) => {
  const shortcutProps = useShortcut(disabled ? null : shortcut);
  return (
    <button
      className={clsx(
        'p-1.5 rounded-md transition-colors',
        disabled
          ? 'text-text-secondary opacity-40 cursor-not-allowed'
          : 'text-text-secondary hover:bg-surface hover:text-text-primary',
      )}
      onClick={() => !disabled && onClick()}
      disabled={disabled}
      data-tooltip={tooltip}
      {...shortcutProps}
    >
      <Icon size={18} />
    </button>
  );
};

export default function BottomBar({
  filmstripHeight,
  imageList = [],
  imageRatings,
  isCopied,
  isCopyDisabled,
  isFilmstripVisible,
  isLibraryView = false,
  isLoading = false,
  isPasted,
  isPasteDisabled,
  isRatingDisabled = false,
  flag = null,
  isResizing,
  multiSelectedPaths = [],
  onClearSelection,
  onContextMenu,
  onEmptyAreaContextMenu,
  onCopy,
  onImageSelect,
  onOpenCopyPasteSettings,
  onRequestThumbnails,
  onPaste,
  onRate,
  onZoomChange = () => {},
  rating,
  selectedImage,
  showFilmstrip = true,
  layoutMode,
  showZoomControls = true,
  thumbnailAspectRatio,
  totalImages,
}: BottomBarProps) {
  const { t } = useTranslation();
  const { handleToggleFlag, handleSetFlag } = useLibraryActions();

  const { isInstantTransition, uiVisibility } = useUIStore(
    useShallow((state) => ({
      isInstantTransition: state.isInstantTransition,
      uiVisibility: state.uiVisibility,
    })),
  );

  const isDocked = useUIStore(isFilmstripDocked);
  const isProjectSession = useVideoKind() === 'project';
  const hasVideoTimeline = isProjectSession && showFilmstrip;
  const hasBottomFilmstrip = hasVideoTimeline || (showFilmstrip && !(layoutMode === 'full' && isDocked));
  const isLeftOpen = uiVisibility.leftPanel;
  const isRightOpen = uiVisibility.rightPanel;
  const isBottomOpen = uiVisibility.filmstrip;
  const panelToggles: Array<PanelToggleButtonProps & { side: 'left' | 'right' }> = [
    ...(layoutMode === 'full'
      ? [
          {
            side: 'left' as const,
            onClick: () => toggleSidePanel('left'),
            Icon: PanelLeft,
            shortcut: 'toggle_left_panel' as const,
            tooltip: isLeftOpen ? t('ui.bottomBar.tooltips.collapseLeft') : t('ui.bottomBar.tooltips.expandLeft'),
          },
        ]
      : []),
    ...(layoutMode === 'full' || layoutMode === 'wide'
      ? [
          {
            side: 'right' as const,
            onClick: () => toggleSidePanel('right'),
            Icon: PanelRight,
            shortcut: 'toggle_right_panel' as const,
            tooltip: isRightOpen ? t('ui.bottomBar.tooltips.collapseRight') : t('ui.bottomBar.tooltips.expandRight'),
          },
        ]
      : []),
  ];
  const showFilmstripTab = layoutMode !== 'compact' && hasBottomFilmstrip;
  const handleEmptyDoubleClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    if (
      showFilmstripTab &&
      !isLibraryView &&
      (target === e.currentTarget || target.parentElement === e.currentTarget)
    ) {
      toggleBottomPanel();
    }
  };
  const numSelected = multiSelectedPaths.length;
  const total = totalImages ?? 0;
  const showSelectionCounter = numSelected > 1;

  const currentHeight = filmstripHeight ?? 120;
  const isCollapsed = !isFilmstripVisible;
  const effectiveHeight = isFilmstripVisible ? currentHeight : hasVideoTimeline ? COLLAPSED_TIMELINE_HEIGHT : 0;
  const shouldAnimate = !isInstantTransition && (!isResizing || isCollapsed);

  return (
    <div className="shrink-0 bg-bg-secondary rounded-lg flex flex-col">
      {!isLibraryView && hasBottomFilmstrip && (
        <div
          className={clsx(
            'overflow-hidden shrink-0 relative',
            shouldAnimate && 'transition-all duration-300 ease-in-out',
          )}
          style={{ height: `${effectiveHeight}px` }}
        >
          <div
            className={clsx(
              'w-full p-2 duration-300 ease-in-out',
              shouldAnimate ? 'transition-all' : 'transition-opacity',
              isCollapsed && !hasVideoTimeline ? 'opacity-0 pointer-events-none' : 'opacity-100 pointer-events-auto',
            )}
            style={{ height: `${currentHeight}px` }}
          >
            {hasVideoTimeline ? (
              <AppErrorBoundary scope="timeline">
                <Timeline />
              </AppErrorBoundary>
            ) : (
              <Filmstrip
                imageList={imageList}
                imageRatings={imageRatings}
                isLoading={isLoading}
                multiSelectedPaths={multiSelectedPaths}
                onClearSelection={onClearSelection}
                onContextMenu={onContextMenu}
                onEmptyAreaContextMenu={onEmptyAreaContextMenu}
                onImageSelect={onImageSelect}
                onRequestThumbnails={onRequestThumbnails}
                selectedImage={selectedImage}
                thumbnailAspectRatio={thumbnailAspectRatio}
              />
            )}
          </div>
        </div>
      )}

      {!hasVideoTimeline && (
        <OverflowBar
          className={clsx(
            'shrink-0 h-12 flex items-center gap-3 px-3',
            !isLibraryView && 'border-t transition-colors duration-300',
            !isLibraryView && hasBottomFilmstrip && isFilmstripVisible ? 'border-surface' : 'border-transparent',
          )}
          onDoubleClick={handleEmptyDoubleClick}
        >
          <div {...regionProps} className="flex-1 flex items-center gap-3 h-8">
            {!isProjectSession && (
              <>
                <OverflowItem
                  priority={PRIORITY.rating}
                  menu={() => [{ ...ratingMenu(t, onRate), disabled: isRatingDisabled }]}
                >
                  <StarRating rating={rating} onRate={onRate} disabled={isRatingDisabled} />
                </OverflowItem>
                <OverflowItem
                  priority={PRIORITY.flags}
                  className="gap-3"
                  menu={() => [{ ...flagMenu(t, (option) => handleSetFlag(option)), disabled: isRatingDisabled }]}
                >
                  <FlagToggles
                    flag={flag}
                    onToggle={(option) => handleToggleFlag(option)}
                    inactiveClassName="text-text-secondary hover:text-accent"
                    disabled={isRatingDisabled}
                    showShortcuts
                  />
                  <div className="h-5 w-px bg-surface" />
                </OverflowItem>
              </>
            )}
            <OverflowItem
              priority={PRIORITY.clipboard}
              className="gap-2"
              menu={() => [
                actionOption({
                  icon: Copy,
                  label: t('ui.bottomBar.tooltips.copySettings'),
                  onClick: onCopy,
                  shortcut: 'copy_adjustments',
                  disabled: isCopyDisabled,
                }),
                actionOption({
                  icon: ClipboardPaste,
                  label: t('ui.bottomBar.tooltips.pasteSettings'),
                  onClick: onPaste,
                  shortcut: 'paste_adjustments',
                  disabled: isPasteDisabled,
                }),
              ]}
            >
              <ClipboardButton
                icon={Copy}
                done={isCopied}
                disabled={isCopyDisabled}
                onClick={onCopy}
                tooltip={t('ui.bottomBar.tooltips.copySettings')}
                shortcut={['video_copy_adjustments', 'copy_adjustments']}
              />
              <ClipboardButton
                icon={ClipboardPaste}
                done={isPasted}
                disabled={isPasteDisabled}
                onClick={onPaste}
                tooltip={t('ui.bottomBar.tooltips.pasteSettings')}
                shortcut="paste_adjustments"
              />
            </OverflowItem>
            {onOpenCopyPasteSettings && (
              <OverflowItem
                priority={PRIORITY.gear}
                menu={() => [
                  actionOption({
                    icon: Settings,
                    label: t('ui.bottomBar.tooltips.copyPasteSettings'),
                    onClick: onOpenCopyPasteSettings,
                  }),
                ]}
              >
                <button
                  className="w-8 h-8 flex items-center justify-center rounded-md text-text-secondary hover:bg-surface hover:text-text-primary transition-colors"
                  onClick={onOpenCopyPasteSettings}
                  data-tooltip={t('ui.bottomBar.tooltips.copyPasteSettings')}
                >
                  <Settings size={18} />
                </button>
              </OverflowItem>
            )}
            {!isProjectSession && (
              <>
                <QuickFilter canSave={!isLibraryView} />
                <OverflowItem
                  priority={PRIORITY.counter}
                  active={showSelectionCounter}
                  className={clsx(
                    'transition-all duration-300 ease-out overflow-hidden',
                    showSelectionCounter ? 'max-w-xs opacity-100' : 'max-w-0 opacity-0',
                  )}
                >
                  <div className="h-5 w-px bg-surface mr-3"></div>
                  <Text as="span" className="whitespace-nowrap">
                    {t('ui.bottomBar.imagesSelected', { current: numSelected, total })}
                  </Text>
                </OverflowItem>
              </>
            )}
          </div>

          <div {...regionProps} className="flex-1 flex items-center justify-end gap-3">
            {!isLibraryView && showZoomControls && (
              <OverflowItem
                priority={PRIORITY.zoom}
                flexible
                className="flex-1 min-w-34 max-w-60 gap-3"
                menu={() => [
                  actionOption({
                    icon: Maximize2,
                    label: t('ui.bottomBar.tooltips.resetZoom'),
                    onClick: () => onZoomChange?.(0, true),
                    shortcut: 'zoom_fit',
                  }),
                ]}
              >
                <ViewerZoom className="flex-1 min-w-30" isLoading={isLoading} onZoomChange={onZoomChange} />
                <div className="h-5 w-px shrink-0 bg-surface"></div>
              </OverflowItem>
            )}

            {panelToggles.length > 0 && (
              <OverflowItem
                priority={PRIORITY.panels}
                className="gap-1"
                menu={() =>
                  panelToggles.map(({ Icon, tooltip, onClick, shortcut, disabled }) =>
                    actionOption({ icon: Icon, label: tooltip, onClick, shortcut, disabled }),
                  )
                }
              >
                {panelToggles.map(({ side, ...toggle }) => (
                  <PanelToggleButton key={side} {...toggle} />
                ))}
              </OverflowItem>
            )}

            {showFilmstripTab && (
              <OverflowItem
                priority={PRIORITY.filmstrip}
                className="gap-3"
                menu={() =>
                  isLibraryView
                    ? []
                    : [panelOption(t, Panel.Filmstrip, toggleBottomPanel, isBottomOpen, 'toggle_bottom_panel')]
                }
              >
                <div className="h-5 w-px shrink-0 bg-surface"></div>
                <PanelTabButton
                  panel={Panel.Filmstrip}
                  isActive={isBottomOpen && !isLibraryView}
                  indicatorId="active-indicator-filmstrip"
                  onClick={toggleBottomPanel}
                  shortcut="toggle_bottom_panel"
                  isDraggable={layoutMode === 'full'}
                  isDisabled={isLibraryView}
                  isCompact
                  dragId={isLibraryView ? `layout-tab-${Panel.Filmstrip}-library` : undefined}
                />
              </OverflowItem>
            )}
            <OverflowMore className="w-8 h-8" iconSize={18} />
          </div>
        </OverflowBar>
      )}
    </div>
  );
}
