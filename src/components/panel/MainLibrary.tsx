import React, { useState, useEffect, useMemo } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { open } from '@tauri-apps/plugin-shell';
import {
  CheckCheck,
  Folder,
  FolderInput,
  Home,
  Images,
  Loader2,
  RefreshCw,
  Settings,
  Search,
  Users,
  LayoutGrid,
  Columns,
  SlidersHorizontal,
  Rows3,
  X,
} from 'lucide-react';
import CullingView from './library/CullingView';
import { motion, AnimatePresence } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import Button from '../ui/Button';
import { ThemeProps, THEMES, DEFAULT_THEME_ID } from '../../utils/themes';
import {
  AppSettings,
  LibraryViewMode,
  ThumbnailSize,
  ThumbnailAspectRatio,
  LibraryDisplayMode,
  THUMBNAIL_SIZE_STEPS,
} from '../../types/settings';
import { ImageFile, ImageFlag, RawStatus, EditedStatus, FlagStatus } from '../../types/library';
import { colorOfView } from '../../utils/imageFlags';
import { GroupBadgeInfo, GroupId } from '../../utils/imageGrouping';
import { ImportState, Status } from '../../types/export';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Job, useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { useShortcut } from '../../hooks/useShortcuts';
import SettingsPanel from './SettingsPanel';

import LibraryGrid from './library/LibraryGrid';
import { JobsMenu } from './library/JobsMenu';
import { SearchInput, ViewOptionsDropdown } from './library/LibraryHeader';

interface MainLibraryProps {
  activePath: string | null;
  aiModelDownloadStatus: string | null;
  aiTaggingJob: Job | null;
  appSettings: AppSettings | null;
  currentFolderPath: string | null;
  groupBadgeInfo: Map<GroupId, GroupBadgeInfo> | null;
  imageList: Array<ImageFile>;
  imageRatings: Record<string, number>;
  importState: ImportState;
  isLoading: boolean;
  isAndroid: boolean;
  isTreeLoading: boolean;
  libraryViewMode: LibraryViewMode;
  multiSelectedPaths: Array<string>;
  onClearSelection(): void;
  onContextMenu(event: any, path: string): void;
  onNavigateToFolder(path: string): void;
  onContinueSession(): void;
  onEmptyAreaContextMenu(event: any): void;
  onGoHome(): void;
  onImageClick(path: string, event: any): void;
  onImageDoubleClick(path: string): void;
  onImportClick(): void;
  onLibraryRefresh(): void;
  onOpenFolder(): void;
  onSettingsChange(settings: AppSettings): Promise<void>;
  onThumbnailAspectRatioChange(aspectRatio: ThumbnailAspectRatio): void;
  onThumbnailSizeChange(size: ThumbnailSize): void;
  onRequestThumbnails?(paths: string[]): void;
  rootPaths: string[];
  setLibraryViewMode(mode: LibraryViewMode): void;
  theme: string;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  thumbnailSize: ThumbnailSize;
  onNavigateToCommunity(): void;
}

interface DisplayModeSwitchProps {
  displayMode: LibraryDisplayMode;
  setDisplayMode: (mode: LibraryDisplayMode) => void;
  t: any;
}

function DisplayModeSwitch({ displayMode, setDisplayMode, t }: DisplayModeSwitchProps) {
  const options = useMemo(
    () => [
      {
        id: LibraryDisplayMode.Grid,
        Icon: LayoutGrid,
        tooltip: t('library.viewMode.grid', { defaultValue: 'Grid View' }),
      },
      {
        id: LibraryDisplayMode.List,
        Icon: Rows3,
        tooltip: t('library.viewMode.list', { defaultValue: 'List View' }),
      },
      {
        id: LibraryDisplayMode.Cull,
        Icon: Columns,
        tooltip: t('library.viewMode.culling', { defaultValue: 'Culling View' }),
      },
    ],
    [t],
  );

  const selectedIndex = options.findIndex((opt) => opt.id === displayMode);
  const safeIndex = selectedIndex >= 0 ? selectedIndex : 0;

  return (
    <div className="flex items-center bg-surface p-1 rounded-lg border border-border-color/20 h-14 w-40 select-none">
      <div className="relative flex w-full h-full">
        <motion.div
          className="absolute top-0 bottom-0 z-0 bg-bg-primary rounded-md shadow-sm"
          initial={false}
          animate={{
            x: `${safeIndex * 100}%`,
            width: `${100 / options.length}%`,
          }}
          transition={{ type: 'spring', bounce: 0.2, duration: 0.6 }}
        />
        {options.map((opt) => {
          const Icon = opt.Icon;
          const isActive = displayMode === opt.id;
          return (
            <button
              key={opt.id}
              onClick={() => setDisplayMode(opt.id)}
              className={`relative z-10 flex-1 h-full flex items-center justify-center rounded-md transition-colors duration-200 outline-none focus:outline-none ${
                isActive ? 'text-text-primary' : 'text-text-secondary hover:text-text-primary'
              }`}
              data-tooltip={opt.tooltip}
              style={{ WebkitTapHighlightColor: 'transparent' }}
            >
              <Icon className="w-5 h-5" />
            </button>
          );
        })}
      </div>
    </div>
  );
}

function ThumbnailProgressCount() {
  const current = useProcessStore((state) => state.thumbnailProgress?.current ?? 0);
  const total = useProcessStore((state) => state.thumbnailProgress?.total ?? 0);
  return (
    <Text variant={TextVariants.small} color={TextColors.secondary} className="whitespace-nowrap">
      ({current}/{total})
    </Text>
  );
}

// Shown while a folder's image list is being read. It fades in after a short delay so a quick
// folder switch does not flash it.
function LibraryLoadingState({ onContextMenu }: { onContextMenu(event: React.MouseEvent): void }) {
  const { t } = useTranslation();
  return (
    <motion.div
      className="flex-1 flex flex-col items-center justify-center"
      onContextMenu={onContextMenu}
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      transition={{ delay: 0.25, duration: 0.3 }}
    >
      <Loader2 className="h-12 w-12 text-secondary animate-spin mb-4" />
      <Text variant={TextVariants.heading} color={TextColors.secondary}>
        {t('library.status.loadingImages')}
      </Text>
      <Text className="mt-2">{t('library.status.moment')}</Text>
    </motion.div>
  );
}
const compareVersions = (v1: string, v2: string) => {
  const parts1 = v1.split('.').map(Number);
  const parts2 = v2.split('.').map(Number);
  const len = Math.max(parts1.length, parts2.length);
  for (let i = 0; i < len; i++) {
    const p1 = parts1[i] || 0;
    const p2 = parts2[i] || 0;
    if (p1 < p2) return -1;
    if (p1 > p2) return 1;
  }
  return 0;
};

export default function MainLibrary(props: MainLibraryProps) {
  const { t } = useTranslation();
  const settingsShortcut = useShortcut('open_settings');
  const setUI = useUIStore((state) => state.setUI);
  const [appVersion, setAppVersion] = useState('');
  const [isUpdateAvailable, setIsUpdateAvailable] = useState(false);
  const [latestVersion, setLatestVersion] = useState('');
  const [isBusyDelayed, setIsBusyDelayed] = useState(false);
  const [isBusyLoaderMounted, setIsBusyLoaderMounted] = useState(false);
  const [isProgressHovered, setIsProgressHovered] = useState(false);
  const [selectionModeActive, setSelectionModeActive] = useState(false);
  const isSettingsOpen = useUIStore((state) => state.isSettingsOpen);

  const libraryDisplayMode = props.appSettings?.libraryDisplayMode || LibraryDisplayMode.Grid;

  const setLibraryDisplayMode = (mode: LibraryDisplayMode) => {
    if (props.appSettings) {
      props.onSettingsChange({
        ...props.appSettings,
        libraryDisplayMode: mode,
      });
    }
  };

  const searchCriteria = useLibraryStore((state) => state.searchCriteria);
  const flagView = useLibraryStore((state) => state.flagView);
  const flagViewColor = colorOfView(flagView);
  const flagViewLabel = flagViewColor
    ? t(`contextMenus.colors.${flagViewColor}`, {
        defaultValue: flagViewColor.charAt(0).toUpperCase() + flagViewColor.slice(1),
      })
    : t(flagView === ImageFlag.Pick ? 'library.folders.flagViews.picked' : 'library.folders.flagViews.rejected');
  const activeAlbumId = useLibraryStore((state) => state.activeAlbumId);
  const isViewLoading = useLibraryStore((state) => state.isViewLoading);
  const setLibrary = useLibraryStore((state) => state.setLibrary);
  const hasUnfilteredImages = useLibraryStore((state) => state.imageList.length > 0);
  const isAlbumOpen = useLibraryStore((state) => state.activeAlbumId !== null);

  const translatedRatingFilterOptions = useMemo(
    () => [
      { value: 0, label: t('library.filters.rating.all') },
      { value: -1, label: t('library.filters.rating.unrated') },
      { value: 1, label: t('library.filters.rating.oneAndUp') },
      { value: 2, label: t('library.filters.rating.twoAndUp') },
      { value: 3, label: t('library.filters.rating.threeAndUp') },
      { value: 4, label: t('library.filters.rating.fourAndUp') },
      { value: 5, label: t('library.filters.rating.fiveOnly') },
    ],
    [t],
  );

  const translatedRawStatusOptions = useMemo(
    () => [
      { key: RawStatus.All, label: t('library.filters.raw.all') },
      { key: RawStatus.RawOnly, label: t('library.filters.raw.rawOnly') },
      { key: RawStatus.NonRawOnly, label: t('library.filters.raw.nonRawOnly') },
    ],
    [t],
  );

  const translatedEditedStatusOptions = useMemo(
    () => [
      { key: EditedStatus.All, label: t('library.filters.edited.all') },
      { key: EditedStatus.EditedOnly, label: t('library.filters.edited.editedOnly') },
      { key: EditedStatus.UneditedOnly, label: t('library.filters.edited.uneditedOnly') },
    ],
    [t],
  );

  const translatedFlagStatusOptions = useMemo(
    () => [
      { key: FlagStatus.All, label: t('library.filters.flag.all') },
      { key: FlagStatus.Picked, label: t('library.filters.flag.picked') },
      { key: FlagStatus.ExcludeRejected, label: t('library.filters.flag.excludeRejected') },
      { key: FlagStatus.Rejected, label: t('library.filters.flag.rejected') },
    ],
    [t],
  );

  const translatedThumbnailAspectRatioOptions = useMemo(
    () => [
      { id: ThumbnailAspectRatio.Contain, label: t('library.thumbnailFit.originalRatio') },
      { id: ThumbnailAspectRatio.Cover, label: t('library.thumbnailFit.fillSquare') },
      { id: ThumbnailAspectRatio.Justified, label: t('library.thumbnailFit.justified') },
    ],
    [t],
  );

  const translatedSortOptions = useMemo(
    () => [
      { key: 'name', label: t('library.sort.fileName') },
      { key: 'date', label: t('library.sort.dateModified') },
      { key: 'rating', label: t('library.sort.rating') },
      { key: 'date_taken', label: t('library.sort.dateTaken') },
      { key: 'focal_length', label: t('library.sort.focalLength') },
      { key: 'iso', label: t('library.sort.iso') },
      { key: 'shutter_speed', label: t('library.sort.shutterSpeed') },
      { key: 'aperture', label: t('library.sort.aperture') },
      { key: 'edited', label: t('library.sort.editedStatus') },
    ],
    [t],
  );

  const hasThumbnailWork = useProcessStore((state) => (state.thumbnailProgress?.total ?? 0) > 0);
  const isGeneratingThumbnails = useProcessStore(
    (state) =>
      (state.thumbnailProgress?.total ?? 0) > 0 &&
      (state.thumbnailProgress?.current ?? 0) < (state.thumbnailProgress?.total ?? 0),
  );
  const isBusy = props.isLoading || isGeneratingThumbnails;

  useEffect(() => {
    let timer: number | undefined;

    if (isBusy) {
      timer = window.setTimeout(() => setIsBusyDelayed(true), 1000);
    } else {
      timer = window.setTimeout(() => setIsBusyDelayed(false), 500);
    }

    return () => clearTimeout(timer);
  }, [isBusy]);

  useEffect(() => {
    if (isBusyDelayed) {
      setIsBusyLoaderMounted(true);
    }
  }, [isBusyDelayed]);

  useEffect(() => {
    getVersion()
      .then(setAppVersion)
      .catch((error) => console.error('Failed to read app version:', error));
  }, []);

  const settingsLoaded = !!props.appSettings;
  const checkForUpdates = props.appSettings?.checkForUpdates ?? true;

  useEffect(() => {
    if (!appVersion || !settingsLoaded || !checkForUpdates) return;

    let cancelled = false;
    const checkVersion = async () => {
      try {
        const response = await fetch('https://api.github.com/repos/CyberTimon/RapidRAW/releases/latest');
        if (!response.ok) {
          console.error('Failed to fetch latest release info from GitHub.');
          return;
        }
        const data = await response.json();
        const latestTag = data.tag_name;
        if (!latestTag || cancelled) return;

        const latestVersionStr = latestTag.startsWith('v') ? latestTag.substring(1) : latestTag;
        setLatestVersion(latestVersionStr);
        setIsUpdateAvailable(compareVersions(appVersion, latestVersionStr) < 0);
      } catch (error) {
        console.error('Error checking for updates:', error);
      }
    };

    checkVersion();
    return () => {
      cancelled = true;
      setLatestVersion('');
      setIsUpdateAvailable(false);
    };
  }, [appVersion, settingsLoaded, checkForUpdates]);

  if (!props.rootPaths || props.rootPaths.length === 0) {
    if (!props.appSettings) {
      return null;
    }
    const hasLastPath = !!props.appSettings.lastRootPath || !!props.appSettings.rootFolders?.length;
    const currentThemeId = props.theme || DEFAULT_THEME_ID;
    const selectedTheme: ThemeProps | undefined =
      THEMES.find((t: ThemeProps) => t.id === currentThemeId) ||
      THEMES.find((t: ThemeProps) => t.id === DEFAULT_THEME_ID);
    const splashImage = selectedTheme?.splashImage;

    return (
      <div className="flex-1 flex h-full p-2 bg-transparent">
        <div className="flex w-full h-full bg-bg-secondary rounded-lg border border-border-color/25 overflow-hidden">
          <div className="w-1/2 hidden md:block relative overflow-hidden bg-black">
            <AnimatePresence>
              <motion.img
                alt="Splash screen background"
                className="absolute inset-0 w-full h-full object-cover"
                key={splashImage}
                src={splashImage}
              />
            </AnimatePresence>
          </div>

          <div className="w-full md:w-1/2 relative overflow-hidden isolate rounded-lg md:rounded-l-none md:rounded-r-lg">
            <div className="absolute inset-0 -z-10 pointer-events-none overflow-hidden rounded-lg md:rounded-l-none md:rounded-r-lg">
              <AnimatePresence>
                {splashImage && (
                  <motion.img
                    key={splashImage + '-ambient'}
                    src={splashImage}
                    className="absolute inset-0 w-full h-full object-cover blur-2xl opacity-50 pointer-events-none scale-110"
                    aria-hidden="true"
                  />
                )}
              </AnimatePresence>
              <div className="absolute inset-0 bg-bg-secondary/90"></div>
            </div>

            <div className="w-full h-full flex flex-col p-8 lg:p-16 overflow-y-auto custom-scrollbar relative z-10">
              {isSettingsOpen && props.appSettings ? (
                <SettingsPanel
                  appSettings={props.appSettings}
                  onBack={() => setUI({ isSettingsOpen: false })}
                  onLibraryRefresh={props.onLibraryRefresh}
                  onSettingsChange={props.onSettingsChange}
                  rootPaths={props.rootPaths}
                />
              ) : (
                <>
                  <div className="my-auto text-left relative z-10">
                    <Text variant={TextVariants.displayLarge}>{t('library.splash.brand')}</Text>
                    <Text
                      variant={TextVariants.heading}
                      color={TextColors.secondary}
                      weight={TextWeights.normal}
                      className="mb-10 max-w-md drop-shadow-sm"
                    >
                      {hasLastPath ? (
                        <>
                          {t('library.splash.welcomeBack')}
                          <br />
                          {t('library.splash.welcomeBackDesc')}
                        </>
                      ) : props.isAndroid ? (
                        t('library.splash.descriptionAndroid')
                      ) : (
                        t('library.splash.descriptionDesktop')
                      )}
                    </Text>
                    <div className="flex flex-col w-full max-w-xs gap-4 relative z-10">
                      {hasLastPath && (
                        <Button
                          className="rounded-md h-11 w-full flex justify-center items-center shadow-md transition-transform duration-200 hover:scale-[1.01] active:scale-[.98]"
                          onClick={props.onContinueSession}
                          size="lg"
                        >
                          <RefreshCw size={20} className="mr-2" /> {t('library.splash.continueSession')}
                        </Button>
                      )}
                      <div className="flex items-center gap-2">
                        <Button
                          className={`rounded-md grow flex justify-center items-center shadow-md h-11 transition-transform duration-200 hover:scale-[1.01] active:scale-[.98] ${
                            hasLastPath ? 'bg-surface text-text-primary' : ''
                          }`}
                          onClick={props.onOpenFolder}
                          size="lg"
                        >
                          <Folder size={20} className="mr-2" />
                          {props.isAndroid
                            ? t('library.splash.openLibrary')
                            : hasLastPath
                              ? t('library.splash.addFolder')
                              : t('library.splash.openFolder')}
                        </Button>
                        <Button
                          className="px-3 bg-surface text-text-primary shadow-md h-11 transition-transform duration-200 hover:scale-[1.03] active:scale-[.96]"
                          onClick={() => setUI({ isSettingsOpen: true })}
                          size="lg"
                          data-tooltip={t('settings.general.title')}
                          {...settingsShortcut}
                          variant="ghost"
                        >
                          <Settings size={20} />
                        </Button>
                      </div>
                    </div>
                  </div>

                  <Text
                    variant={TextVariants.small}
                    as="div"
                    className="absolute bottom-8 left-8 lg:left-16 space-y-1 z-10 drop-shadow-sm"
                  >
                    <p>
                      {t('library.splash.imagesBy')}{' '}
                      <a
                        href="https://instagram.com/timonkaech.photography"
                        className="hover:underline"
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        {'Timon Käch'}
                      </a>
                    </p>
                    {appVersion && (
                      <div className="flex items-center space-x-2">
                        <p>
                          <span
                            className={`group transition-all duration-300 ease-in-out rounded-md py-1 ${
                              isUpdateAvailable
                                ? 'cursor-pointer border border-yellow-500 px-2 hover:bg-yellow-500/20'
                                : ''
                            }`}
                            onClick={() => {
                              if (isUpdateAvailable) {
                                open('https://www.getrapidraw.com/download');
                              }
                            }}
                            data-tooltip={
                              isUpdateAvailable
                                ? t('library.splash.downloadVersion', { version: latestVersion })
                                : latestVersion
                                  ? t('library.splash.latestVersion')
                                  : undefined
                            }
                          >
                            <span className={isUpdateAvailable ? 'group-hover:hidden' : ''}>
                              {t('library.splash.version', { version: appVersion })}
                            </span>
                            {isUpdateAvailable && (
                              <span className="hidden group-hover:inline text-yellow-400">
                                {t('library.splash.newVersionAvailable')}
                              </span>
                            )}
                          </span>
                        </p>
                        <span>-</span>
                        <p>
                          <a
                            href="https://ko-fi.com/cybertimon"
                            className="hover:underline"
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            {t('library.splash.donate')}
                          </a>
                          <span className="mx-1">{t('library.splash.or')}</span>
                          <a
                            href="https://github.com/CyberTimon/RapidRAW"
                            className="hover:underline"
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            {t('library.splash.contribute')}
                          </a>
                        </p>
                      </div>
                    )}
                  </Text>
                </>
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="relative z-20 flex-1 flex flex-col min-w-0 min-h-0 bg-bg-secondary rounded-lg overflow-visible">
      <header
        className="p-3 shrink-0 flex justify-between items-center border-b border-surface gap-4"
        onMouseEnter={() => setIsProgressHovered(true)}
        onMouseLeave={() => setIsProgressHovered(false)}
      >
        {selectionModeActive && props.isAndroid ? (
          <>
            <div className="min-w-0">
              <Text variant={TextVariants.headline}>{t('library.header.selectItems')}</Text>
            </div>
            <div className="flex items-center gap-3 shrink-0">
              {props.multiSelectedPaths.length < props.imageList.length && (
                <Button
                  className="h-12 px-4 bg-surface text-text-primary shadow-none"
                  onClick={() => setLibrary({ multiSelectedPaths: props.imageList.map((img: ImageFile) => img.path) })}
                >
                  <CheckCheck size={16} className="mr-2" />
                  {t('library.header.selectAll')}
                </Button>
              )}
              {props.multiSelectedPaths.length === props.imageList.length && props.imageList.length > 0 && (
                <Button
                  className="h-12 px-4 bg-surface text-text-primary shadow-none"
                  onClick={() => setLibrary({ multiSelectedPaths: [] })}
                >
                  {t('library.header.deselectAll')}
                </Button>
              )}
              <Button
                className="h-12 px-4 bg-surface text-text-primary shadow-none"
                onClick={() => {
                  setSelectionModeActive(false);
                  if (props.multiSelectedPaths.length > 0) props.onClearSelection();
                }}
              >
                <X size={16} className="mr-2" />
                {t('library.header.cancel')}
              </Button>
            </div>
          </>
        ) : (
          <>
            <div className="min-w-0">
              <Text variant={TextVariants.headline}>{t('library.header.title')}</Text>
              {!props.isAndroid && (
                <div className="flex items-center gap-2">
                  {props.currentFolderPath ? (
                    <Text className="truncate" data-tooltip={props.currentFolderPath}>
                      {props.currentFolderPath}
                      {flagView && ` · ${flagViewLabel}`}
                    </Text>
                  ) : (
                    <p className="text-sm invisible select-none pointer-events-none h-5 overflow-hidden"></p>
                  )}
                  <div
                    className={`flex items-center gap-2 overflow-hidden transition-all duration-300 whitespace-nowrap ${
                      isBusyDelayed ? 'max-w-xs opacity-100' : 'max-w-0 opacity-0'
                    }`}
                    onTransitionEnd={(e) => {
                      if (e.propertyName === 'opacity' && !isBusyDelayed) {
                        setIsBusyLoaderMounted(false);
                      }
                    }}
                  >
                    {isBusyLoaderMounted && <Loader2 size={14} className="animate-spin text-text-secondary shrink-0" />}
                    <div
                      className={`flex items-center transition-all duration-300 ease-out overflow-hidden ${
                        isProgressHovered && isBusyDelayed && hasThumbnailWork
                          ? 'max-w-xs opacity-100'
                          : 'max-w-0 opacity-0'
                      }`}
                    >
                      <ThumbnailProgressCount />
                    </div>
                  </div>
                </div>
              )}
            </div>
            <div className="flex items-center gap-4 shrink-0">
              <DisplayModeSwitch displayMode={libraryDisplayMode} setDisplayMode={setLibraryDisplayMode} t={t} />

              <div className="flex items-center bg-surface p-1 rounded-lg gap-1 border border-border-color/20">
                <SearchInput indexingProgress={props.aiTaggingJob?.progress} isIndexing={!!props.aiTaggingJob} />
                <ViewOptionsDropdown
                  libraryViewMode={props.libraryViewMode}
                  onSelectSize={props.onThumbnailSizeChange}
                  onSelectAspectRatio={props.onThumbnailAspectRatioChange}
                  onLibraryRefresh={props.onLibraryRefresh}
                  setLibraryViewMode={props.setLibraryViewMode}
                  thumbnailSize={props.thumbnailSize}
                  thumbnailAspectRatio={props.thumbnailAspectRatio}
                  thumbnailSizeOptions={THUMBNAIL_SIZE_STEPS}
                  thumbnailAspectRatioOptions={translatedThumbnailAspectRatioOptions}
                  ratingFilterOptions={translatedRatingFilterOptions}
                  rawStatusOptions={translatedRawStatusOptions}
                  editedStatusOptions={translatedEditedStatusOptions}
                  flagStatusOptions={translatedFlagStatusOptions}
                  sortOptions={translatedSortOptions}
                />
                <JobsMenu onNavigateToFolder={props.onNavigateToFolder} />
                {props.isAndroid && (
                  <Button
                    className="h-12 w-12 bg-accent text-button-text shadow-none p-0 flex items-center justify-center"
                    onClick={() => setSelectionModeActive(true)}
                    data-tooltip={t('library.tooltips.select')}
                  >
                    <CheckCheck className="w-6 h-6" />
                  </Button>
                )}
                {!props.isAndroid && (
                  <Button
                    className="h-12 w-12 bg-transparent text-text-primary shadow-none p-0 flex items-center justify-center"
                    onClick={props.onNavigateToCommunity}
                    data-tooltip={t('library.tooltips.communityPresets')}
                  >
                    <Users className="w-5 h-5" />
                  </Button>
                )}
                <Button
                  className="h-12 w-12 bg-transparent text-text-primary shadow-none p-0 flex items-center justify-center"
                  onClick={props.onGoHome}
                  data-tooltip={t('library.tooltips.goHome')}
                >
                  <Home className="w-5 h-5" />
                </Button>
              </div>
            </div>
          </>
        )}
      </header>

      {props.imageList.length > 0 ? (
        libraryDisplayMode === LibraryDisplayMode.Cull ? (
          <CullingView {...props} />
        ) : (
          <LibraryGrid
            {...props}
            libraryViewMode={flagView && !activeAlbumId ? LibraryViewMode.Recursive : props.libraryViewMode}
            libraryDisplayMode={libraryDisplayMode}
            selectionModeActive={selectionModeActive}
            thumbnailSizeOptions={THUMBNAIL_SIZE_STEPS}
          />
        )
      ) : props.aiTaggingJob || props.aiModelDownloadStatus || props.importState.status === Status.Importing ? (
        <div className="flex-1 flex flex-col items-center justify-center" onContextMenu={props.onEmptyAreaContextMenu}>
          <Loader2 className="h-12 w-12 text-secondary animate-spin mb-4" />
          <Text variant={TextVariants.heading} color={TextColors.secondary}>
            {props.aiModelDownloadStatus
              ? t('library.status.downloading', { status: props.aiModelDownloadStatus })
              : props.aiTaggingJob
                ? t('library.status.indexing', {
                    current: props.aiTaggingJob.progress.current,
                    total: props.aiTaggingJob.progress.total,
                  })
                : props.importState.status === Status.Importing &&
                    props.importState?.progress?.total &&
                    props.importState.progress.total > 0
                  ? t('library.status.importing', {
                      current: props.importState.progress?.current,
                      total: props.importState.progress?.total,
                    })
                  : t('library.status.processing')}
          </Text>
          <Text className="mt-2">{t('library.status.moment')}</Text>
        </div>
      ) : isViewLoading ? (
        <LibraryLoadingState onContextMenu={props.onEmptyAreaContextMenu} />
      ) : searchCriteria.tags.length > 0 || searchCriteria.text ? (
        <div
          className="flex-1 flex flex-col items-center justify-center text-text-secondary text-center"
          onContextMenu={props.onEmptyAreaContextMenu}
        >
          <Search className="h-12 w-12 text-secondary mb-4" />
          <Text variant={TextVariants.heading} color={TextColors.secondary}>
            {t('library.search.noResults')}
          </Text>
          <Text className="mt-2 max-w-sm">
            {t('library.search.noResultsDesc')}
            {!props.appSettings?.enableAiTagging && t('library.search.noResultsAiHint')}
          </Text>
        </div>
      ) : (
        <div className="flex-1 flex flex-col items-center justify-center" onContextMenu={props.onEmptyAreaContextMenu}>
          {hasUnfilteredImages || flagView ? (
            <SlidersHorizontal className="h-12 w-12 mb-4 text-text-secondary" />
          ) : (
            <Images className="h-12 w-12 mb-4 text-text-secondary" />
          )}
          <Text>
            {flagView
              ? t(colorOfView(flagView) ? 'library.folders.flagViews.colorEmpty' : 'library.folders.flagViews.empty')
              : hasUnfilteredImages
                ? t('library.filters.noMatch')
                : isAlbumOpen
                  ? t('library.grid.emptyAlbum')
                  : t('library.grid.emptyFolder')}
          </Text>
        </div>
      )}
      {props.isAndroid && (
        <Button
          className="absolute bottom-18 right-8 h-12 w-12 bg-accent text-button-text shadow-lg p-0 flex items-center justify-center z-50 border border-border-color/50"
          onClick={(e) => {
            e.stopPropagation();
            props.onImportClick();
          }}
          data-tooltip={t('library.tooltips.importImages')}
        >
          <FolderInput className="w-6 h-6" />
        </Button>
      )}
    </div>
  );
}
