import { useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { dirname, homeDir } from '@tauri-apps/api/path';
import { toast } from 'react-toastify';
import { findAlbum, selectionWith, useLibraryStore } from '../store/useLibraryStore';
import { canvasToolState, useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { confirmProjectLeave, enterLibrary, routeLibraryOpen } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { LibraryViewMode } from '../types/settings';
import { AlbumItem, ImageFile } from '../types/library';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { loadImage } from '../utils/backendPayload';
import { adjustmentsFromMetadata } from '../utils/developDefaults';
import { isSameValue } from '../utils/editHistory';
import { globalImageCache } from '../utils/ImageLRUCache';
import { decodeImage } from '../utils/decodeImage';
import { debouncedSave, debouncedSetHistory } from './useEditorActions';
import { notifyEmbeddedPreview } from './useImageLoader';
import { clearLibrarySelection } from './useLibraryActions';
import { computeSortedLibrary } from './useSortedLibrary';
import { getScopeFlags, isSourceView, ScopeFlags, SourceView } from '../utils/imageFlags';
import { getImmichAlbumImages, isImmichAlbumId } from '../utils/immichApi';

export interface AppNavigationProps {
  clearThumbnailQueue: () => void;
  refs: {
    transformWrapperRef: React.RefObject<any>;
    preloadedDataRef: React.RefObject<any>;
    cachedEditStateRef: React.RefObject<any>;
    selectedImagePathRef: React.RefObject<string | null>;
    isBackendReadyRef: React.RefObject<boolean>;
    latestRenderedJobIdRef: React.RefObject<number>;
    previewJobIdRef: React.RefObject<number>;
    currentResRef: React.RefObject<number>;
    prevAdjustmentsRef: React.RefObject<any>;
  };
}

let latestScopeFlagsRequest = 0;

const loadScopeFlags = (path: string) => {
  const request = ++latestScopeFlagsRequest;
  invoke<ScopeFlags>(Invokes.GetFlaggedPaths, { path })
    .then((scopeFlags) => {
      const { currentFolderPath, setLibrary } = useLibraryStore.getState();
      if (request === latestScopeFlagsRequest && currentFolderPath === path) setLibrary({ scopeFlags });
    })
    .catch((err) => console.error('Failed to count flagged images:', err));
};

let exifLoadGeneration = 0;
let imageSelectGeneration = 0;

const EXIF_CHUNK_SIZE = 250;

const loadExifForImages = async (
  files: ImageFile[],
  expectedFolderPath: string | null,
  sortKey: string,
  setLibrary: (updater: any) => void,
) => {
  const exifSortKeys = ['date_taken', 'iso', 'shutter_speed', 'aperture', 'focal_length'];
  const isExifSortActive = exifSortKeys.includes(sortKey);
  const generation = ++exifLoadGeneration;

  const previousExif = useLibraryStore.getState().exifByPath;
  const knownExif: Record<string, Record<string, string>> = {};
  for (const file of files) {
    const exif = previousExif[file.path] || file.exif;
    if (exif) knownExif[file.path] = exif;
  }

  if (files.length === 0) {
    setLibrary({ imageList: files, exifByPath: knownExif });
    return;
  }

  const paths = files.map((f: ImageFile) => f.path);

  if (isExifSortActive) {
    for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) {
      const chunk = paths.slice(i, i + EXIF_CHUNK_SIZE);
      try {
        const chunkExif: Record<string, Record<string, string>> = await invoke(Invokes.ReadExifForPaths, {
          paths: chunk,
        });
        Object.assign(knownExif, chunkExif);
      } catch (err) {
        console.error('Failed to read EXIF chunk:', err);
      }
    }

    if (generation !== exifLoadGeneration) return;
    setLibrary({ imageList: files, exifByPath: knownExif });
  } else {
    setLibrary({ imageList: files, exifByPath: knownExif });

    setTimeout(() => {
      const fetchExifInChunks = async () => {
        for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) {
          if (generation !== exifLoadGeneration) break;
          if (useLibraryStore.getState().currentFolderPath !== expectedFolderPath) break;

          const chunk = paths.slice(i, i + EXIF_CHUNK_SIZE);
          try {
            const chunkExif: Record<string, Record<string, string>> = await invoke(Invokes.ReadExifForPaths, {
              paths: chunk,
            });
            if (generation !== exifLoadGeneration) break;
            setLibrary((state: any) => ({ exifByPath: { ...state.exifByPath, ...chunkExif } }));
            await new Promise((resolve) => setTimeout(resolve, 50));
          } catch (err) {
            console.error('Failed to read EXIF chunk:', err);
          }
        }
      };
      fetchExifInChunks();
    }, 500);
  }
};

export function useAppNavigation({ clearThumbnailQueue, refs }: AppNavigationProps) {
  const {
    transformWrapperRef,
    preloadedDataRef,
    cachedEditStateRef,
    selectedImagePathRef,
    isBackendReadyRef,
    latestRenderedJobIdRef,
    previewJobIdRef,
    currentResRef,
    prevAdjustmentsRef,
  } = refs;

  const goHome = useCallback(() => {
    enterLibrary();
    useLibraryStore.getState().setLibrary({
      rootPaths: [],
      currentFolderPath: null,
      activeAlbumId: null,
      imageList: [],
      imageRatings: {},
      folderTrees: [],
      multiSelectedPaths: [],
      libraryActivePath: null,
      expandedFolders: new Set(),
      flagView: null,
      scopeFlags: null,
    });
    useUIStore.getState().setUI({ isLibraryExportPanelVisible: false });
  }, []);

  const handleGoHome = useCallback(() => {
    void confirmProjectLeave().then((confirmed) => {
      if (confirmed) goHome();
    });
  }, [goHome]);

  const backToLibrary = useCallback(() => {
    const projectPath = enterLibrary();
    const { selectedImage } = useEditorStore.getState();
    const { setLibrary } = useLibraryStore.getState();
    const { setUI } = useUIStore.getState();

    if (!projectPath && selectedImage?.path && cachedEditStateRef.current) {
      globalImageCache.set(selectedImage.path, cachedEditStateRef.current);
    }
    if (transformWrapperRef.current) {
      transformWrapperRef.current.resetTransform(0);
    }
    useEditorStore.getState().setEditor({
      zoom: 1,
      showOriginal: false,
      previewOverride: null,
    });

    debouncedSave.flush();
    debouncedSetHistory.flush();

    const lastActivePath = projectPath ?? selectedImage?.path ?? null;
    const isStillVisible =
      lastActivePath !== null &&
      computeSortedLibrary(useLibraryStore.getState(), useSettingsStore.getState()).some(
        (img) => img.path === lastActivePath,
      );

    if (isStillVisible) {
      setLibrary({ libraryActivePath: lastActivePath });
    } else if (!projectPath) {
      clearLibrarySelection();
    }
    setUI({ activeView: 'library', slideDirection: 1 });
  }, [refs]);

  const handleBackToLibrary = useCallback(() => {
    void confirmProjectLeave().then((confirmed) => {
      if (confirmed) backToLibrary();
    });
  }, [backToLibrary]);

  const handleImageSelect = useCallback(
    async (path: string, openInEditor: boolean = true) => {
      if (routeLibraryOpen(path, openInEditor)) return;
      const generation = ++imageSelectGeneration;
      const { selectedImage, isSliderDragging, resetHistory, stashHistory, setEditor } = useEditorStore.getState();
      const { setLibrary } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();
      const wasEditorVisible = useUIStore.getState().activeView === 'editor';

      if (openInEditor) {
        setUI({ activeView: 'editor' });
      }

      if (selectedImage?.path === path) return;

      debouncedSave.flush();

      if (selectedImage?.path && cachedEditStateRef.current) {
        globalImageCache.set(selectedImage.path, cachedEditStateRef.current);
      }

      const cachedThumb = useProcessStore.getState().thumbnails[path];
      const cachedMedium = useProcessStore.getState().mediumThumbnails[path] || cachedThumb;

      const cached = globalImageCache.get(path);
      const isFrontendCached = Boolean(cached && cached.selectedImage?.isReady);
      const canKeepWgpuLive =
        useSettingsStore.getState().appSettings?.useWgpuRenderer !== false &&
        wasEditorVisible &&
        useEditorStore.getState().wgpuPhase === 'live';
      const isCachedInBackend = canKeepWgpuLive
        ? await invoke<boolean>('is_image_cached', { path }).catch(() => false)
        : false;

      if (generation !== imageSelectGeneration) return;

      const keepWgpuLive = canKeepWgpuLive && isCachedInBackend && useEditorStore.getState().wgpuPhase === 'live';

      if (!keepWgpuLive) {
        await decodeImage((isFrontendCached && cached?.finalPreviewUrl) || cachedMedium);
        if (generation !== imageSelectGeneration) return;
        setEditor({ wgpuPhase: 'hidden' });
      }

      stashHistory();
      selectedImagePathRef.current = path;

      setLibrary({
        multiSelectedPaths: selectionWith(path),
        libraryActivePath: path,
        selectionAnchorPath: path,
      });

      setEditor({
        showOriginal: false,
        activeMaskId: null,
        activeMaskContainerId: null,
        activeAiPatchContainerId: null,
        activeAiSubMaskId: null,
        ...canvasToolState(),
        activeRelightLightId: null,
        previewOverride: null,
      });

      setUI({
        isLibraryExportPanelVisible: false,
        compactEditorPanelHeightOverride: null,
      });

      if (isFrontendCached && cached) {
        setEditor({
          selectedImage: {
            ...cached.selectedImage,
            thumbnailUrl: cachedMedium || cached.selectedImage.thumbnailUrl,
          },
          originalSize: cached.originalSize,
          histogram: cached.histogram,
          waveform: cached.waveform,
          finalPreviewUrl: cached.finalPreviewUrl,
          uncroppedAdjustedPreviewUrl: cached.uncroppedPreviewUrl,
        });

        setEditor({ adjustments: cached.adjustments });
        resetHistory(cached.adjustments, path);
        prevAdjustmentsRef.current = { path, adjustments: cached.adjustments };

        setLibrary({ isViewLoading: false });

        latestRenderedJobIdRef.current = previewJobIdRef.current;
        isBackendReadyRef.current = false;
        currentResRef.current = Infinity;

        loadImage(path)
          .then((_result: any) => {
            if (selectedImagePathRef.current !== path) return;
            isBackendReadyRef.current = true;
            currentResRef.current = 0;
            setEditor({ originalSize: { width: _result.width, height: _result.height } });
            notifyEmbeddedPreview(_result);
          })
          .catch((err: any) => {
            if (selectedImagePathRef.current !== path) return;
            if (!String(err).includes('cancelled')) console.error('Background load_image failed on cache hit:', err);
            isBackendReadyRef.current = true;
            currentResRef.current = 0;
          });

        invoke(Invokes.LoadMetadata, { path })
          .then((metadata: any) => {
            if (selectedImagePathRef.current !== path) return;
            const freshAdjustments = adjustmentsFromMetadata(metadata.adjustments);
            if (!isSliderDragging && !isSameValue(cached.adjustments, freshAdjustments)) {
              setEditor({ adjustments: freshAdjustments });
              resetHistory(freshAdjustments, path);
              prevAdjustmentsRef.current = { path, adjustments: freshAdjustments };
              globalImageCache.set(path, { ...cached, adjustments: freshAdjustments });
            }
          })
          .catch((err) => console.error('Failed background metadata sync on cache hit:', err));

        return;
      }

      isBackendReadyRef.current = true;

      const imageFile = useLibraryStore.getState().imageList.find((img) => img.path === path);
      setEditor({
        selectedImage: {
          exif: null,
          group_id: imageFile?.group_id ?? null,
          height: 0,
          isRaw: false,
          isReady: false,
          metadata: null,
          path,
          thumbnailUrl: cachedMedium,
          width: 0,
        },
        originalSize: { width: 0, height: 0 },
        histogram: null,
        waveform: null,
        uncroppedAdjustedPreviewUrl: null,
      });

      setLibrary({ isViewLoading: true });

      setEditor((state) => {
        const prev = state.finalPreviewUrl;
        if (prev?.startsWith('blob:') && !globalImageCache.isProtected(prev)) {
          setTimeout(() => {
            if (!globalImageCache.isProtected(prev)) {
              URL.revokeObjectURL(prev);
            }
          }, 250);
        }
        return { finalPreviewUrl: null };
      });

      setEditor((state) => {
        if (state.interactivePatch?.url) URL.revokeObjectURL(state.interactivePatch.url);
        return { interactivePatch: null };
      });
    },
    [refs],
  );

  const handleSelectSubfolder = useCallback(
    async (
      path: string | null,
      isNewRoot = false,
      preloadedImages?: ImageFile[],
      expandParents = true,
      preserveEditor = false,
      skipHistory = false,
      flagView: SourceView | null = null,
    ) => {
      if (!preserveEditor && !(await confirmProjectLeave())) return;
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      const { pinnedFolders } = appSettings || { pinnedFolders: [] };
      const { setLibrary, sortCriteria, flagView: currentFlagView } = useLibraryStore.getState();
      // A refresh (preserveEditor) keeps the active flag view; any other navigation sets it explicitly.
      const effectiveFlagView = preserveEditor ? currentFlagView : flagView;
      const { setUI } = useUIStore.getState();
      const { setProcess } = useProcessStore.getState();
      const { selectedImage, resetHistory, stashHistory, setEditor } = useEditorStore.getState();
      const libraryViewMode = appSettings?.libraryViewMode;

      if (!skipHistory && path) {
        useLibraryStore.getState().pushNavHistory({ type: 'folder', path, flagView: effectiveFlagView });
      }

      const projectPath = preserveEditor ? null : enterLibrary();

      if (!preserveEditor) {
        await invoke('cancel_thumbnail_generation');
        clearThumbnailQueue();
        setLibrary({ isViewLoading: true, activeAlbumId: null, libraryScrollTop: 0 });
        setProcess({ thumbnails: {}, mediumThumbnails: {} });
        globalImageCache.clear();
        setUI({ activeView: 'library' });
      } else {
        setLibrary({ isViewLoading: true, activeAlbumId: null });
      }

      try {
        const {
          rootPaths,
          expandedFolders: currentExpandedFolders,
          currentFolderPath: previousFolderPath,
        } = useLibraryStore.getState();
        let newExpandedFolders = new Set(currentExpandedFolders);

        if (isNewRoot && path) {
          newExpandedFolders = new Set([path]);
          if (appSettings) {
            handleSettingsChange({ ...appSettings, lastRootPath: path } as any);
          }
        } else if (path && expandParents) {
          const allRoots = [...(rootPaths || []), ...(pinnedFolders || [])].filter(Boolean) as string[];
          const isInsideRoot = (r: string) =>
            path === r || (path.startsWith(r) && (/[\\/]$/.test(r) || ['/', '\\'].includes(path[r.length])));
          const relevantRoot = allRoots
            .filter(isInsideRoot)
            .reduce<string | undefined>((best, r) => (!best || r.length > best.length ? r : best), undefined);

          if (relevantRoot) {
            const separator = path.includes('/') ? '/' : '\\';
            const parentSeparatorIndex = path.lastIndexOf(separator);

            if (parentSeparatorIndex > -1 && path.length > relevantRoot.length) {
              let current = path.substring(0, parentSeparatorIndex);
              while (current && current.length >= relevantRoot.length) {
                newExpandedFolders.add(current);
                const nextParentIndex = current.lastIndexOf(separator);
                if (nextParentIndex === -1 || current === relevantRoot) break;
                current = current.substring(0, nextParentIndex);
              }
            }
            newExpandedFolders.add(relevantRoot);
          }
        }

        setLibrary({
          currentFolderPath: path,
          flagView: effectiveFlagView,
          ...(path === previousFolderPath ? {} : { scopeFlags: null }),
          expandedFolders: newExpandedFolders,
          ...(preserveEditor ? {} : { imageList: [], multiSelectedPaths: [], libraryActivePath: null }),
        });

        if (!preserveEditor && !projectPath && selectedImage) {
          debouncedSave.flush();
          stashHistory();
          setEditor({ selectedImage: null, finalPreviewUrl: null, uncroppedAdjustedPreviewUrl: null, histogram: null });
          setEditor({ adjustments: INITIAL_ADJUSTMENTS });
          resetHistory(INITIAL_ADJUSTMENTS, null);
        }

        const command =
          libraryViewMode === LibraryViewMode.Recursive || effectiveFlagView
            ? Invokes.ListImagesRecursive
            : Invokes.ListImagesInDir;

        let files: ImageFile[];
        if (preloadedImages) {
          files = preloadedImages;
        } else {
          files = await invoke(command, { path });
          // The user may have switched views while the (possibly recursive) listing was running.
          const latest = useLibraryStore.getState();
          if (latest.currentFolderPath !== path || latest.flagView !== effectiveFlagView) return;
        }

        const initialRatings: Record<string, number> = {};
        files.forEach((f) => {
          if (f.rating !== undefined) {
            initialRatings[f.path] = f.rating;
          }
        });
        setLibrary({ imageRatings: initialRatings });

        if (command === Invokes.ListImagesRecursive) {
          latestScopeFlagsRequest += 1;
          setLibrary({ scopeFlags: getScopeFlags(files) });
        } else if (path) {
          loadScopeFlags(path);
        }

        await loadExifForImages(files, path, sortCriteria.key, setLibrary);

        if (!preserveEditor) {
          invoke(Invokes.StartBackgroundIndexing, { folderPath: path }).catch((err) => {
            console.error('Failed to start background indexing:', err);
          });
        }
      } catch (err) {
        console.error('Failed to load folder contents:', err);
        toast.error('Failed to load images from the selected folder.');
      } finally {
        if (useLibraryStore.getState().currentFolderPath === path) {
          useLibraryStore.getState().setLibrary({ isViewLoading: false });
        }
      }
    },
    [clearThumbnailQueue, refs],
  );

  const handleSelectAlbum = useCallback(
    async (
      albumId: string,
      albumName: string,
      imagePaths: string[],
      preserveEditor = false,
      skipHistory = false,
      flagView: SourceView | null = null,
    ) => {
      if (!preserveEditor && !(await confirmProjectLeave())) return;
      const { setLibrary, sortCriteria, flagView: currentFlagView } = useLibraryStore.getState();
      const effectiveFlagView = preserveEditor ? currentFlagView : flagView;
      const { setUI } = useUIStore.getState();

      if (!skipHistory) {
        useLibraryStore.getState().pushNavHistory({
          type: 'album',
          path: albumId,
          albumName,
          images: imagePaths,
          flagView: effectiveFlagView,
        });
      }

      if (!preserveEditor) {
        enterLibrary();
        await invoke('cancel_thumbnail_generation');
        clearThumbnailQueue();
        setLibrary({ libraryScrollTop: 0 });
        globalImageCache.clear();
        setUI({ activeView: 'library' });
      }

      const albumFolderPath = `Album: ${albumName}`;
      const isCurrentAlbum = () => {
        const { currentFolderPath, activeAlbumId } = useLibraryStore.getState();
        return currentFolderPath === albumFolderPath && activeAlbumId === albumId;
      };

      setLibrary({
        isViewLoading: true,
        currentFolderPath: albumFolderPath,
        activeAlbumId: albumId,
        flagView: effectiveFlagView,
        ...(preserveEditor ? {} : { scopeFlags: null }),
      });
      latestScopeFlagsRequest += 1;

      try {
        const files: ImageFile[] = isImmichAlbumId(albumId)
          ? await getImmichAlbumImages(albumId)
          : await invoke(Invokes.GetAlbumImages, { paths: imagePaths });
        if (!isCurrentAlbum()) return true;

        const initialRatings: Record<string, number> = {};
        files.forEach((f) => {
          if (f.rating !== undefined) initialRatings[f.path] = f.rating;
        });

        setLibrary({
          imageRatings: initialRatings,
          ...(preserveEditor ? {} : { multiSelectedPaths: [], libraryActivePath: null }),
        });

        await loadExifForImages(files, albumFolderPath, sortCriteria.key, setLibrary);
        // An album has no subfolders to scan: the counts come straight from its image list.
        setLibrary({ scopeFlags: {} });
        return true;
      } catch (err) {
        console.error('Failed to load album images:', err);
        toast.error(`Failed to load album: ${err}`);
        return false;
      } finally {
        if (isCurrentAlbum()) {
          setLibrary({ isViewLoading: false });
        }
      }
    },
    [clearThumbnailQueue],
  );

  const handleSelectFlagView = useCallback(
    async (flagView: SourceView | null) => {
      const { currentFolderPath, activeAlbumId, albumTree, libraryActivePath } = useLibraryStore.getState();
      if (!currentFolderPath) return;

      // Remember what the user is working on, so switching between the folder and its flag views
      // keeps that image selected (and scrolled into view) instead of making them look for it again.
      const editedPath = useEditorStore.getState().selectedImage?.path ?? null;
      const wasInEditor = useUIStore.getState().activeView === 'editor' && editedPath !== null;
      const activePath = (wasInEditor ? editedPath : libraryActivePath) ?? editedPath;

      if (activeAlbumId) {
        const album = findAlbum(albumTree, activeAlbumId);
        if (album) {
          await handleSelectAlbum(album.id, album.name, album.images, false, false, flagView);
        } else if (isImmichAlbumId(activeAlbumId)) {
          await handleSelectAlbum(activeAlbumId, currentFolderPath.slice('Album: '.length), [], false, false, flagView);
        } else {
          return;
        }
      } else {
        await handleSelectSubfolder(currentFolderPath, false, undefined, false, false, false, flagView);
      }

      const library = useLibraryStore.getState();
      if (!activePath || library.currentFolderPath !== currentFolderPath || library.flagView !== flagView) return;

      const visiblePaths = new Set(
        computeSortedLibrary(library, useSettingsStore.getState()).map((img: ImageFile) => img.path),
      );
      if (!visiblePaths.has(activePath)) return;

      if (wasInEditor) {
        await handleImageSelect(activePath);
        return;
      }

      // A single selection lets the grid scroll the image into view.
      library.setLibrary({
        multiSelectedPaths: [activePath],
        libraryActivePath: activePath,
        selectionAnchorPath: activePath,
      });
    },
    [handleSelectSubfolder, handleSelectAlbum, handleImageSelect],
  );

  const revisit = useCallback(
    (targetIndex: number) => {
      const { navHistory, albumTree, setLibrary } = useLibraryStore.getState();
      const target = navHistory[targetIndex];
      if (!target) return;
      setLibrary({ navIndex: targetIndex });

      if (target.type === 'folder') {
        handleSelectSubfolder(target.path, false, undefined, true, false, true, target.flagView ?? null);
      } else {
        const album = findAlbum(albumTree, target.path);
        handleSelectAlbum(
          target.path,
          album?.name ?? target.albumName!,
          album?.images ?? target.images!,
          false,
          true,
          target.flagView ?? null,
        );
      }
    },
    [handleSelectSubfolder, handleSelectAlbum],
  );

  const handleNavBack = useCallback(async () => revisit(useLibraryStore.getState().navIndex - 1), [revisit]);

  const handleNavForward = useCallback(async () => revisit(useLibraryStore.getState().navIndex + 1), [revisit]);

  const handleOpenContainingFolder = useCallback(
    async (filePath: string) => {
      const folderPath = await dirname(filePath);
      if (!folderPath || useLibraryStore.getState().currentFolderPath === folderPath) return;
      await handleSelectSubfolder(folderPath, false, undefined, true, true);
    },
    [handleSelectSubfolder],
  );

  const handleOpenFolder = useCallback(async () => {
    const isAndroid = useSettingsStore.getState().osPlatform === 'android';

    try {
      let selectedPath = '';
      if (isAndroid) {
        selectedPath = await invoke<string>(Invokes.GetOrCreateInternalLibraryRoot);
      } else {
        const selected = await open({ directory: true, multiple: false, defaultPath: await homeDir() });
        if (typeof selected === 'string') {
          selectedPath = selected;
        }
      }

      if (selectedPath) {
        const { appSettings, handleSettingsChange } = useSettingsStore.getState();
        const { rootPaths, setLibrary } = useLibraryStore.getState();
        if (!rootPaths.includes(selectedPath)) {
          const newRootPaths = [...rootPaths, selectedPath];
          setLibrary({ rootPaths: newRootPaths });

          if (appSettings) {
            handleSettingsChange({ ...appSettings, rootFolders: newRootPaths } as any);
          }

          setLibrary({ isTreeLoading: true });
          try {
            const newTree = await invoke(Invokes.GetFolderTree, {
              path: selectedPath,
              expandedFolders: [selectedPath],
              showImageCounts:
                appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
            });
            setLibrary({ folderTrees: [...useLibraryStore.getState().folderTrees, newTree] });
          } catch (e) {
            toast.error(`Failed to load folder tree: ${e}`);
          } finally {
            setLibrary({ isTreeLoading: false });
          }
        }
        await handleSelectSubfolder(selectedPath, true);
      }
    } catch (err) {
      console.error(isAndroid ? 'Failed to open Android library root:' : 'Failed to open directory dialog:', err);
      toast.error(isAndroid ? 'Failed to open library.' : 'Failed to open folder selection dialog.');
    }
  }, [handleSelectSubfolder]);

  const handleContinueSession = () => {
    const restore = async () => {
      const { appSettings } = useSettingsStore.getState();
      const { setLibrary } = useLibraryStore.getState();

      const rootFolders = appSettings?.rootFolders?.length
        ? appSettings.rootFolders
        : appSettings?.lastRootPath
          ? [appSettings.lastRootPath]
          : [];

      if (rootFolders.length === 0) return;

      const folderState = appSettings?.lastFolderState;
      const pathToSelect = folderState?.currentFolderPath || rootFolders[0];
      const flagView: SourceView | null = isSourceView(folderState?.flagView) ? folderState.flagView : null;

      // The library shows as soon as rootPaths is set, but the folder tree and the image list of a
      // large folder can take a while: show it as loading instead of as an empty folder.
      setLibrary({ rootPaths: rootFolders, isViewLoading: true });

      if (folderState?.expandedFolders) {
        const newExpandedFolders = new Set<string>(folderState.expandedFolders);
        setLibrary({ expandedFolders: newExpandedFolders });
      } else {
        setLibrary({ expandedFolders: new Set(rootFolders) });
      }

      setLibrary({ isTreeLoading: true });
      try {
        let treesData;
        if (preloadedDataRef.current?.rootPaths?.join() === rootFolders.join() && preloadedDataRef.current.trees) {
          treesData = await preloadedDataRef.current.trees;
          preloadedDataRef.current.trees = undefined;
        } else {
          const expandedArr = folderState?.expandedFolders
            ? Array.from(new Set(folderState.expandedFolders))
            : rootFolders;
          treesData = await invoke(Invokes.GetPinnedFolderTrees, {
            paths: rootFolders,
            expandedFolders: expandedArr,
            showImageCounts: appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
          });
        }
        setLibrary({ folderTrees: treesData });
      } catch (err) {
        console.error('Failed to restore folder trees:', err);
      } finally {
        setLibrary({ isTreeLoading: false });
      }

      let preloadedImages: ImageFile[] | undefined = undefined;
      if (preloadedDataRef.current?.currentPath === pathToSelect && preloadedDataRef.current.images) {
        try {
          preloadedImages = await preloadedDataRef.current.images;
          preloadedDataRef.current.images = undefined;
        } catch (e) {
          console.error('Failed to retrieve preloaded images', e);
        }
      }

      if (pathToSelect && pathToSelect.startsWith('Album: ')) {
        const activeAlbumId = folderState?.activeAlbumId;
        if (activeAlbumId) {
          try {
            const albumTree = await invoke<Array<AlbumItem>>(Invokes.GetAlbums);
            setLibrary({ albumTree });

            const album = findAlbum(albumTree, activeAlbumId);
            if (album) {
              await handleSelectAlbum(album.id, album.name, album.images, false, false, flagView);
            } else if (
              !isImmichAlbumId(activeAlbumId) ||
              !(await handleSelectAlbum(
                activeAlbumId,
                pathToSelect.slice('Album: '.length),
                [],
                false,
                false,
                flagView,
              ))
            ) {
              await handleSelectSubfolder(rootFolders[0], false, undefined, false);
            }
          } catch (e) {
            console.error('Failed to restore album session:', e);
            await handleSelectSubfolder(rootFolders[0], false, undefined, false);
          }
        } else {
          await handleSelectSubfolder(rootFolders[0], false, undefined, false);
        }
      } else {
        await handleSelectSubfolder(pathToSelect, false, preloadedImages, false, false, false, flagView);
      }

      // Back on the image last worked on: open it in the editor again when that is where the
      // session ended, otherwise select it so the library scrolls to it.
      const activeImagePath: string | undefined = folderState?.activeImagePath;
      const library = useLibraryStore.getState();
      if (activeImagePath && library.imageList.some((image) => image.path === activeImagePath)) {
        library.setLibrary({
          libraryActivePath: activeImagePath,
          multiSelectedPaths: [activeImagePath],
          selectionAnchorPath: activeImagePath,
        });
        if (folderState?.inEditor) {
          await handleImageSelect(activeImagePath);
        }
      }
    };

    restore().catch((err) => {
      console.error('Failed to restore session:', err);
      toast.error('Failed to restore session. A folder may have been moved or deleted.');
      handleGoHome();
      useLibraryStore.getState().setLibrary({ isTreeLoading: false, isViewLoading: false });
    });
  };

  return {
    handleGoHome,
    handleBackToLibrary,
    handleImageSelect,
    handleSelectSubfolder,
    handleSelectAlbum,
    handleSelectFlagView,
    handleOpenFolder,
    handleOpenContainingFolder,
    handleNavBack,
    handleNavForward,
    handleContinueSession,
  };
}
