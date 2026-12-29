import { useEffect, useRef } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Status } from '../types/export';
import { Invokes } from '../types/invokes';
import { ImageFlag } from '../types/library';
import { LibraryViewMode } from '../types/settings';
import { ImageDefaults, WaveformData } from '../types/editor';
import { Adjustments, MaskContainer } from '../utils/adjustments';
import { AiJobsStatus, JobKind, JobStatus, JobUpdate, OpenedFiles, useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { isLibraryViewId } from '../store/useNavigatorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { getVideo } from '../store/useVideoStore';
import { photoEditorImage, shownContent } from '../store/videoIntegration';
import { adjustmentsFromMetadata, fetchImageDefaults } from '../utils/developDefaults';
import { globalImageCache } from '../utils/ImageLRUCache';
import { KeywordPath, sameKeywords } from '../utils/keywords';
import { refreshLibrarySearch } from './useSortedLibrary';
import { findImageIndex } from '../utils/imageFlags';
import { markGenerated } from '../utils/thumbnails';

const THUMBNAIL_REFRESH_LIMIT = 500;
const FOLDER_CHANGE_SETTLE_MS = 250;
const LIBRARY_VIEW_SETTLE_MS = 1000;
const LIBRARY_VIEW_INTERVAL_MS = 5000;
const LIBRARY_SCAN_JOB_DELAY_MS = 2000;

interface LoadedMetadata {
  flag: ImageFlag | null;
  label: string | null;
  keywords: Array<KeywordPath>;
  from_ai: Array<KeywordPath>;
  needs_ai: boolean;
}

interface ThumbnailPayload {
  path: string;
  thumbnailPath?: string;
  previewPath?: string;
  rating?: number;
  is_edited?: boolean;
  data?: string;
  ratio?: number | null;
}

interface LibraryScanEvent {
  state: 'started' | 'progress' | 'finished';
  id: string;
  label: string | null;
  phase: 'folders' | 'photos';
  current: number;
  total: number;
}

interface LibraryScan {
  startedAt: number;
  jobId: string | null;
  timer: number | null;
  update: JobUpdate;
}

const normalizeFolderPath = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

const isPathInside = (path: string, folder: string) => {
  const normalizedPath = normalizeFolderPath(path);
  const normalizedFolder = normalizeFolderPath(folder);
  return normalizedPath === normalizedFolder || normalizedPath.startsWith(`${normalizedFolder}/`);
};

const parseAnalyticsPacket = async (buffer: ArrayBuffer) => {
  const view = new DataView(buffer);
  let offset = 0;
  const readU32 = () => {
    const value = view.getUint32(offset, true);
    offset += 4;
    return value;
  };

  const pathLength = readU32();
  const path = new TextDecoder().decode(new Uint8Array(buffer, offset, pathLength));
  offset += pathLength;
  const sdrWhite = view.getFloat32(offset, true);
  offset += 4;

  const bins = readU32();
  let histogram: { red: number[]; green: number[]; blue: number[]; luma: number[] } | null = null;
  if (bins > 0) {
    const readChannel = () => {
      const channel = new Array<number>(bins);
      for (let i = 0; i < bins; i++) {
        channel[i] = view.getFloat32(offset, true);
        offset += 4;
      }
      return channel;
    };
    histogram = { red: readChannel(), green: readChannel(), blue: readChannel(), luma: readChannel() };
  }

  const width = readU32();
  const height = readU32();
  let waveform: WaveformData | null = null;
  if (width > 0 && height > 0) {
    const readPlane = () => {
      const length = readU32();
      const plane = new Uint8ClampedArray(buffer, offset, length);
      offset += length;
      return length === width * height * 4 ? createImageBitmap(new ImageData(plane, width, height)) : null;
    };
    const [rgb, luma, parade, vectorscope] = await Promise.all([readPlane(), readPlane(), readPlane(), readPlane()]);
    waveform = { width, height, rgb, luma, parade, vectorscope };
  }

  return { path, sdrWhite, histogram, waveform };
};

interface TauriListenerProps {
  refreshAllFolderTrees: () => void;
  handleSelectSubfolder: (path: string, isNewRoot?: boolean, preloadedImages?: any[], expandParents?: boolean) => void;
  refreshImageList: () => void;
  prevAdjustmentsRef: React.RefObject<{ path: string; adjustments: Adjustments } | null>;
}

export function useTauriListeners({
  refreshAllFolderTrees,
  handleSelectSubfolder,
  refreshImageList,
  prevAdjustmentsRef,
}: TauriListenerProps) {
  const refs = useRef({ refreshAllFolderTrees, handleSelectSubfolder, refreshImageList });

  useEffect(() => {
    refs.current = { refreshAllFolderTrees, handleSelectSubfolder, refreshImageList };
  });

  const refreshOpenUneditedImage = async () => {
    const selectedImage = photoEditorImage();
    if (!selectedImage) return;
    const path = selectedImage.path;
    const [metadata, imageDefaults]: [{ adjustments: unknown }, ImageDefaults] = await Promise.all([
      invoke<{ adjustments: unknown }>(Invokes.LoadMetadata, { path }),
      fetchImageDefaults(path),
    ]);
    if (useEditorStore.getState().selectedImage?.path !== path) return;
    useEditorStore.getState().setEditor({ imageDefaults });
    if (!selectedImage.isReady) return;
    const { selectedImage: current, history, adjustments, setEditor, resetHistory } = useEditorStore.getState();
    if (current?.path !== path || history.length !== 1 || adjustments !== history[0]) return;
    const fresh = adjustmentsFromMetadata(metadata.adjustments);
    if (JSON.stringify(fresh) === JSON.stringify(adjustments)) return;
    if (prevAdjustmentsRef.current) prevAdjustmentsRef.current = { path, adjustments: fresh };
    setEditor({ adjustments: fresh });
    resetHistory(fresh);
  };
  const refreshOpenUneditedImageRef = useRef(refreshOpenUneditedImage);
  refreshOpenUneditedImageRef.current = refreshOpenUneditedImage;

  const thumbnailBuffer = useRef<Record<string, string>>({});
  const mediumThumbnailBuffer = useRef<Record<string, string>>({});
  const thumbnailRatioBuffer = useRef<Record<string, number>>({});
  const ratingBuffer = useRef<Record<string, number>>({});
  const editStatusBuffer = useRef<Record<string, boolean>>({});
  const metadataBuffer = useRef<Record<string, LoadedMetadata>>({});
  const progressBuffer = useRef<{ current: number; total: number } | null>(null);
  const flushHandle = useRef<number | null>(null);

  useEffect(() => {
    let isEffectActive = true;
    let folderChangeTimer: number | null = null;
    let libraryViewTimer: number | null = null;
    let libraryViewRefreshedAt = 0;
    const modelDownloadJobIds: Record<string, string> = {};
    let migraphxCompileJobId: string | null = null;
    const libraryScans: Record<string, LibraryScan> = {};
    const changedFolders = new Set<string>();

    const refreshChangedFolders = () => {
      folderChangeTimer = null;
      const currentPath = useLibraryStore.getState().currentFolderPath;
      const folders = [...changedFolders];
      changedFolders.clear();
      if (!currentPath || currentPath.startsWith('Album: ')) return;
      const recursive = useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive;
      const current = normalizeFolderPath(currentPath);
      const affected = folders.some((folder) =>
        recursive ? isPathInside(folder, currentPath) : normalizeFolderPath(folder) === current,
      );
      if (affected) refs.current.refreshImageList();
    };

    const refreshLibraryView = () => {
      if (libraryViewTimer !== null) return;
      const wait = Math.max(LIBRARY_VIEW_SETTLE_MS, libraryViewRefreshedAt + LIBRARY_VIEW_INTERVAL_MS - Date.now());
      libraryViewTimer = window.setTimeout(() => {
        libraryViewTimer = null;
        if (!isLibraryViewId(useLibraryStore.getState().activeAlbumId)) return;
        libraryViewRefreshedAt = Date.now();
        refs.current.refreshImageList();
      }, wait);
    };

    const refreshIfInside = (target: string | null) => {
      const currentPath = useLibraryStore.getState().currentFolderPath;
      if (!target || !currentPath || currentPath.startsWith('Album: ') || !isPathInside(target, currentPath)) return;
      refs.current.refreshAllFolderTrees();
      refs.current.refreshImageList();
    };

    const refreshAfterExport = () => {
      const { destination, isOriginalFolder } = useProcessStore.getState().exportState;
      refreshIfInside(destination ?? (isOriginalFolder ? useLibraryStore.getState().currentFolderPath : null));
    };

    const flushThumbnailBatch = () => {
      flushHandle.current = null;
      if (!isEffectActive) return;

      const pendingThumbs = thumbnailBuffer.current;
      const pendingMediumThumbs = mediumThumbnailBuffer.current;
      const pendingThumbRatios = thumbnailRatioBuffer.current;
      const pendingRatings = ratingBuffer.current;
      const pendingEdits = editStatusBuffer.current;
      const pendingMetadata = metadataBuffer.current;
      const pendingProgress = progressBuffer.current;

      thumbnailBuffer.current = {};
      mediumThumbnailBuffer.current = {};
      thumbnailRatioBuffer.current = {};
      ratingBuffer.current = {};
      editStatusBuffer.current = {};
      metadataBuffer.current = {};
      progressBuffer.current = null;

      const hasThumbs = Object.keys(pendingThumbs).length > 0;
      if (hasThumbs || pendingProgress) {
        useProcessStore.getState().setProcess((state) => {
          const update: Partial<typeof state> = {};
          if (hasThumbs) {
            Object.assign(state.thumbnails, pendingThumbs);
            Object.assign(state.mediumThumbnails, pendingMediumThumbs);
            let ratiosChanged = false;
            for (const path in pendingThumbRatios) {
              const ratio = pendingThumbRatios[path];
              if (Math.abs((state.thumbnailRatios[path] ?? 0) - ratio) <= 0.01) continue;
              state.thumbnailRatios[path] = ratio;
              ratiosChanged = true;
            }
            if (ratiosChanged) update.thumbnailRatiosVersion = state.thumbnailRatiosVersion + 1;
          }
          if (
            pendingProgress &&
            (state.thumbnailProgress?.current !== pendingProgress.current ||
              state.thumbnailProgress?.total !== pendingProgress.total)
          ) {
            update.thumbnailProgress = pendingProgress;
          }
          return update;
        });
      }

      const ratingPaths = Object.keys(pendingRatings);
      const editPaths = Object.keys(pendingEdits);
      const metadataPaths = Object.keys(pendingMetadata);
      if (ratingPaths.length === 0 && editPaths.length === 0 && metadataPaths.length === 0) return;

      const libraryState = useLibraryStore.getState();

      let nextRatings: Record<string, number> | null = null;
      for (const path of ratingPaths) {
        const rating = pendingRatings[path];
        if ((libraryState.imageRatings[path] ?? 0) !== rating) {
          if (!nextRatings) nextRatings = { ...libraryState.imageRatings };
          nextRatings[path] = rating;
        }
      }

      let nextImageList: typeof libraryState.imageList | null = null;
      if (editPaths.length > 0 || metadataPaths.length > 0) {
        const list = libraryState.imageList;
        for (const path of new Set([...editPaths, ...metadataPaths])) {
          const i = findImageIndex(list, path);
          if (i < 0) continue;
          const img = list[i];
          const hasEdit = img.path in pendingEdits;
          const meta = pendingMetadata[img.path];
          if (!hasEdit && !meta) continue;
          const isEdited = hasEdit ? pendingEdits[img.path] : img.is_edited;
          const flag = meta ? meta.flag : img.flag;
          const label = meta ? (meta.label ?? null) : img.label;
          const keywords = meta?.keywords && !sameKeywords(meta.keywords, img.keywords) ? meta.keywords : img.keywords;
          const fromAi = meta?.from_ai && !sameKeywords(meta.from_ai, img.from_ai) ? meta.from_ai : img.from_ai;
          const needsAi = meta ? meta.needs_ai : img.needs_ai;
          if (
            isEdited === img.is_edited &&
            flag === img.flag &&
            label === img.label &&
            keywords === img.keywords &&
            fromAi === img.from_ai &&
            needsAi === img.needs_ai
          )
            continue;
          if (!nextImageList) nextImageList = list.slice();
          nextImageList[i] = meta
            ? { ...img, flag, is_edited: isEdited, label, keywords, from_ai: fromAi, needs_ai: needsAi }
            : { ...img, is_edited: isEdited };
        }
      }

      if (nextRatings || nextImageList) {
        const update: Partial<typeof libraryState> = {};
        if (nextRatings) update.imageRatings = nextRatings;
        if (nextImageList) update.imageList = nextImageList;
        libraryState.setLibrary(update);
      }
    };

    const scheduleFlush = () => {
      if (flushHandle.current !== null) return;
      flushHandle.current = requestAnimationFrame(flushThumbnailBatch);
    };

    const bufferThumbnail = ({
      path,
      thumbnailPath,
      previewPath,
      rating,
      is_edited,
      data,
      ratio,
    }: ThumbnailPayload) => {
      if (thumbnailPath && previewPath) {
        thumbnailBuffer.current[path] = convertFileSrc(thumbnailPath.replace(/\\/g, '/'));
        mediumThumbnailBuffer.current[path] = convertFileSrc(previewPath.replace(/\\/g, '/'));
        if (ratio) thumbnailRatioBuffer.current[path] = ratio;
        markGenerated(path);
      } else if (data) {
        thumbnailBuffer.current[path] = data;
        mediumThumbnailBuffer.current[path] = data;
        markGenerated(path);
      }
      if (rating !== undefined) {
        ratingBuffer.current[path] = rating;
      }
      if (is_edited !== undefined) {
        editStatusBuffer.current[path] = is_edited;
      }
    };

    const listeners = [
      listen('preview-update-uncropped', (event: any) => {
        if (isEffectActive) useEditorStore.getState().setEditor({ uncroppedAdjustedPreviewUrl: event.payload });
      }),
      listen('open-with-files', (event: any) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ filesToOpen: event.payload as OpenedFiles });
      }),
      listen('external-edit-session', (event: any) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ externalEditSession: event.payload });
      }),
      listen('thumbnail-progress', (event: any) => {
        if (!isEffectActive) return;
        progressBuffer.current = { current: event.payload.current, total: event.payload.total };
        scheduleFlush();
      }),
      listen('thumbnail-generation-complete', () => {
        if (!isEffectActive) return;
        progressBuffer.current = null;
        useProcessStore.getState().setProcess({ thumbnailProgress: { current: 0, total: 0 } });
      }),
      listen<ThumbnailPayload>('thumbnail-generated', (event) => {
        if (!isEffectActive) return;
        bufferThumbnail(event.payload);
        scheduleFlush();
      }),
      listen<ThumbnailPayload[]>('thumbnails-cached', (event) => {
        if (!isEffectActive) return;
        event.payload.forEach((payload) => bufferThumbnail({ ...payload, rating: undefined }));
        scheduleFlush();
      }),
      listen('develop-defaults-changed', () => {
        if (!isEffectActive) return;
        const { imageList, libraryActivePath } = useLibraryStore.getState();
        const focusPath = useEditorStore.getState().selectedImage?.path ?? libraryActivePath;
        const focusIndex = Math.max(
          0,
          imageList.findIndex((image) => image.path === focusPath),
        );
        const start = Math.max(0, focusIndex - THUMBNAIL_REFRESH_LIMIT / 2);
        const paths = imageList
          .slice(start, start + THUMBNAIL_REFRESH_LIMIT)
          .map((image, offset) => ({ path: image.path, distance: Math.abs(start + offset - focusIndex) }))
          .sort((a, b) => a.distance - b.distance)
          .map(({ path }) => path);
        globalImageCache.clear();
        if (paths.length > 0) {
          invoke('update_thumbnail_queue', { paths }).catch((err) =>
            console.error('Failed to refresh thumbnails after default adjustments changed:', err),
          );
        }
        refreshOpenUneditedImageRef
          .current()
          .catch((err) => console.error('Failed to apply new default adjustments to the open image:', err));
      }),
      listen('image-metadata-loaded', (event: any) => {
        if (!isEffectActive) return;
        const { path, rating, flag, is_edited, label, keywords, from_ai, needs_ai } = event.payload;

        ratingBuffer.current[path] = rating;
        editStatusBuffer.current[path] = is_edited;
        metadataBuffer.current[path] = { flag, label, keywords, from_ai, needs_ai };
        scheduleFlush();
      }),
      listen<{ path: string }>('library-folder-changed', (event) => {
        if (!isEffectActive) return;
        changedFolders.add(event.payload.path);
        if (folderChangeTimer === null)
          folderChangeTimer = window.setTimeout(refreshChangedFolders, FOLDER_CHANGE_SETTLE_MS);
        if (Object.keys(libraryScans).length === 0) refreshLibraryView();
        refreshLibrarySearch();
      }),
      listen<LibraryScanEvent>('library-scan', (event) => {
        if (!isEffectActive) return;
        const { state, id, label, phase, current, total } = event.payload;
        const scan = (libraryScans[id] ??= { startedAt: Date.now(), jobId: null, timer: null, update: {} });
        if (state === 'finished' || (state === 'progress' && phase === 'photos' && scan.update.stage !== 'photos'))
          refreshLibraryView();
        scan.update = { detail: label || null, stage: phase, progress: { current, total } };
        if (state === 'finished') {
          if (scan.timer !== null) window.clearTimeout(scan.timer);
          if (scan.jobId) useProcessStore.getState().removeJob(scan.jobId);
          delete libraryScans[id];
          refreshLibrarySearch();
        } else if (scan.jobId) {
          useProcessStore.getState().updateJob(scan.jobId, scan.update);
        } else if (total > 0 && scan.timer === null) {
          scan.timer = window.setTimeout(
            () => {
              scan.timer = null;
              scan.jobId = useProcessStore.getState().startJob(JobKind.LibraryScan, scan.update);
            },
            Math.max(0, LIBRARY_SCAN_JOB_DELAY_MS - (Date.now() - scan.startedAt)),
          );
        }
      }),
      listen<string>('ai-model-download-start', (event) => {
        if (isEffectActive)
          modelDownloadJobIds[event.payload] = useProcessStore
            .getState()
            .startJob(JobKind.ModelDownload, { detail: event.payload });
      }),
      listen<number>('migraphx-compile-start', (event) => {
        if (!isEffectActive) return;
        migraphxCompileJobId = useProcessStore
          .getState()
          .startJob(JobKind.MigraphxCompile, { startedAt: Date.now() - event.payload });
        toast.info(i18n.t('library.jobs.migraphxCompiling'));
      }),
      listen<string | null>('migraphx-compile-finish', (event) => {
        if (!isEffectActive || !migraphxCompileJobId) return;
        const error = event.payload;
        useProcessStore
          .getState()
          .updateJob(migraphxCompileJobId, error ? { status: JobStatus.Error, error } : { status: JobStatus.Success });
        migraphxCompileJobId = null;
        if (!error) toast.success(i18n.t('library.jobs.migraphxReady'));
      }),
      listen<string>('migraphx-unavailable', (event) => {
        if (isEffectActive) toast.error(i18n.t('library.jobs.migraphxFailed', { error: event.payload }));
      }),
      listen<{ name: string; current: number; total: number }>('ai-model-download-progress', (event) => {
        const { name, current, total } = event.payload;
        const jobId = modelDownloadJobIds[name];
        if (isEffectActive && jobId) useProcessStore.getState().updateJob(jobId, { progress: { current, total } });
      }),
      listen<{ name: string; error: string | null; cancelled?: boolean }>('ai-model-download-finish', (event) => {
        if (!isEffectActive) return;
        const { name, error, cancelled } = event.payload;
        const jobId = modelDownloadJobIds[name];
        delete modelDownloadJobIds[name];
        if (jobId)
          useProcessStore
            .getState()
            .updateJob(
              jobId,
              cancelled
                ? { status: JobStatus.Cancelled }
                : error
                  ? { status: JobStatus.Error, error }
                  : { status: JobStatus.Success },
            );
      }),
      listen('batch-export-progress', (event: any) => {
        if (isEffectActive) useProcessStore.getState().setExportState({ progress: event.payload });
      }),
      listen<{ exported: number; skipped: number }>('export-complete', (event) => {
        if (!isEffectActive) return;
        useProcessStore.getState().setExportState({
          status: Status.Success,
          exportedCount: event.payload.exported,
          skippedCount: event.payload.skipped,
        });
        refreshAfterExport();
      }),
      listen('export-error', (event: any) => {
        if (!isEffectActive) return;
        useProcessStore.getState().setExportState({
          status: Status.Error,
          errorMessage: typeof event.payload === 'string' ? event.payload : 'Unknown error',
        });
        refreshAfterExport();
      }),
      listen('export-cancelling', () => {
        if (isEffectActive) useProcessStore.getState().setExportState({ status: Status.Cancelling });
      }),
      listen('export-cancelled', () => {
        if (!isEffectActive) return;
        useProcessStore.getState().setExportState({ status: Status.Cancelled });
        refreshAfterExport();
      }),
      listen<string>('video-frame-exported', (event) => {
        if (isEffectActive) refreshIfInside(event.payload);
      }),
      listen('import-start', (event: any) => {
        if (isEffectActive)
          useProcessStore.getState().setImportState({
            errorMessage: '',
            path: '',
            progress: { current: 0, total: event.payload.total },
            status: Status.Importing,
          });
      }),
      listen('import-progress', (event: any) => {
        if (isEffectActive)
          useProcessStore.getState().setImportState({
            path: event.payload.path,
            progress: { current: event.payload.current, total: event.payload.total },
          });
      }),
      listen('import-complete', () => {
        if (isEffectActive) {
          useProcessStore.getState().setImportState({ status: Status.Success });
          refs.current.refreshAllFolderTrees();
          const currentPath = useLibraryStore.getState().currentFolderPath;
          if (currentPath) {
            refs.current.handleSelectSubfolder(currentPath, false);
          }
        }
      }),
      listen('import-error', (event: any) => {
        if (isEffectActive)
          useProcessStore.getState().setImportState({
            status: Status.Error,
            errorMessage: typeof event.payload === 'string' ? event.payload : 'Unknown error',
          });
      }),
      listen<{ path: string; progress: number }>('ai-denoise-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore
          .getState()
          .setEditor((state) => ({ aiDenoiseProgress: { ...state.aiDenoiseProgress, [path]: progress } }));
      }),
      listen<string>('ai-denoise-ready', (event) => {
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [event.payload]: _, ...aiDenoiseProgress } = state.aiDenoiseProgress;
          return {
            aiDenoiseProgress,
            ...(state.selectedImage?.path === event.payload ? { adjustments: { ...state.adjustments } } : {}),
          };
        });
      }),
      listen<{ path: string; error: string }>('ai-denoise-error', (event) => {
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`AI denoise failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiDenoiseProgress } = state.aiDenoiseProgress;
          return {
            aiDenoiseProgress,
            ...(state.selectedImage?.path === path
              ? { adjustments: { ...state.adjustments, aiDenoiseEnabled: false } }
              : {}),
          };
        });
      }),
      listen<{ path: string; progress: number }>('ai-upscale-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore
          .getState()
          .setEditor((state) => ({ aiUpscaleProgress: { ...state.aiUpscaleProgress, [path]: progress } }));
      }),
      listen<string>('ai-upscale-ready', (event) => {
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [event.payload]: _, ...aiUpscaleProgress } = state.aiUpscaleProgress;
          return {
            aiUpscaleProgress,
            ...(state.selectedImage?.path === event.payload ? { adjustments: { ...state.adjustments } } : {}),
          };
        });
      }),
      listen<{ path: string; error: string }>('ai-upscale-error', (event) => {
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`RapidRes failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiUpscaleProgress } = state.aiUpscaleProgress;
          return {
            aiUpscaleProgress,
            ...(state.selectedImage?.path === path
              ? { adjustments: { ...state.adjustments, aiUpscaleEnabled: false } }
              : {}),
          };
        });
      }),
      listen<{ path: string; progress: number }>('ai-shake-reduction-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore.getState().setEditor((state) => ({
          aiShakeReductionProgress: { ...state.aiShakeReductionProgress, [path]: progress },
        }));
      }),
      listen<string>('ai-shake-reduction-ready', (event) => {
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [event.payload]: _, ...aiShakeReductionProgress } = state.aiShakeReductionProgress;
          return {
            aiShakeReductionProgress,
            ...(state.selectedImage?.path === event.payload ? { adjustments: { ...state.adjustments } } : {}),
          };
        });
      }),
      listen<{ path: string; error: string }>('ai-shake-reduction-error', (event) => {
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`Shake Reduction failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiShakeReductionProgress } = state.aiShakeReductionProgress;
          return {
            aiShakeReductionProgress,
            ...(state.selectedImage?.path === path
              ? { adjustments: { ...state.adjustments, shakeReductionEnabled: false } }
              : {}),
          };
        });
      }),
      listen<AiJobsStatus>('ai-jobs-status', (event) => {
        if (!isEffectActive) return;
        const { aiJobs, setProcess } = useProcessStore.getState();
        const selectedPath = useEditorStore.getState().selectedImage?.path;
        event.payload.failed
          .filter((job) => job.path === selectedPath && !aiJobs.failed.some((prev) => prev.path === job.path))
          .forEach((job) => toast.error(`AI Processing Failed: ${job.error}`));
        setProcess({ aiJobs: event.payload });
      }),
      listen<{ added: string[]; removed: string[]; resolved: boolean }>('ai-jobs-pending', (event) => {
        if (!isEffectActive) return;
        const { added, removed, resolved } = event.payload;
        useProcessStore.getState().setProcess((state) => {
          const aiPendingPaths = { ...state.aiPendingPaths };
          added.forEach((path) => (aiPendingPaths[path] = true));
          removed.forEach((path) => delete aiPendingPaths[path]);
          return { aiPendingPaths };
        });

        const removedPaths = new Set(removed);
        const { imageList, setLibrary } = useLibraryStore.getState();
        if (imageList.some((img) => removedPaths.has(img.path) && img.needs_ai === resolved)) {
          setLibrary({
            imageList: imageList.map((img) => (removedPaths.has(img.path) ? { ...img, needs_ai: !resolved } : img)),
          });
        }
      }),
      listen<{ path: string; subMasks: Record<string, any>; maps: Record<string, string>; noResults: string[] }>(
        'ai-job-result',
        (event) => {
          const { path, subMasks, maps, noResults } = event.payload;
          const { patchesSentToBackend, setEditor } = useEditorStore.getState();
          if (!isEffectActive || photoEditorImage()?.path !== path) return;

          noResults.forEach((noResult) => toast.error(`AI Mask: ${noResult}`));
          Object.keys(subMasks).forEach((id) => patchesSentToBackend.delete(id));
          setEditor((state) => ({
            adjustments: {
              ...state.adjustments,
              ...maps,
              masks: state.adjustments.masks?.map((container: MaskContainer) => ({
                ...container,
                subMasks: container.subMasks.map((subMask) =>
                  subMasks[subMask.id]
                    ? { ...subMask, parameters: { ...subMask.parameters, ...subMasks[subMask.id] } }
                    : subMask,
                ),
              })),
            },
          }));
        },
      ),
      listen('viewer-closed', () => {
        if (isEffectActive) {
          useUIStore.getState().setUI({ isViewerOpen: false });
        }
      }),
      listen('display-changed', () => {
        if (isEffectActive) {
          const editorState = useEditorStore.getState();
          editorState.setEditor({ displayRevision: editorState.displayRevision + 1 });
        }
      }),
      listen('wgpu-frame-ready', (event: any) => {
        const editorState = useEditorStore.getState();
        if (
          isEffectActive &&
          editorState.wgpuPhase === 'hidden' &&
          event.payload?.path === shownContent(editorState.selectedImage?.path)
        ) {
          editorState.setEditor({ wgpuPhase: 'arming' });
        }
      }),
      listen('merge-progress', (event: { payload: string }) => {
        if (isEffectActive) {
          useUIStore.getState().setUI((state) => {
            if (!state.mergeModalState.isOpen) return state;
            return { mergeModalState: { ...state.mergeModalState, progressMessage: event.payload } };
          });
        }
      }),
    ];

    invoke<AiJobsStatus>(Invokes.GetAiJobsStatus)
      .then((aiJobs) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ aiJobs });
      })
      .catch((err) => console.error('Failed to load AI job status:', err));
    let analyticsSequence = 0;
    let latestAppliedAnalytics = 0;
    const analyticsChannel = new Channel<ArrayBuffer>();
    analyticsChannel.onmessage = async (buffer) => {
      const sequence = ++analyticsSequence;
      const { path, sdrWhite, histogram, waveform } = await parseAnalyticsPacket(buffer);
      if (!isEffectActive || sequence < latestAppliedAnalytics) return;
      if (path !== useEditorStore.getState().selectedImage?.path && path !== getVideo().session?.path) return;
      latestAppliedAnalytics = sequence;
      const update: { histogram?: any; waveform?: WaveformData; scopeWhite: number } = { scopeWhite: sdrWhite };
      if (histogram) update.histogram = histogram;
      if (waveform) update.waveform = waveform;
      useEditorStore.getState().setEditor(update);
    };
    invoke(Invokes.SubscribeAnalytics, { channel: analyticsChannel }).catch((err) =>
      console.error('Failed to subscribe to analytics:', err),
    );

    invoke<string[]>(Invokes.GetPendingAiPaths)
      .then((paths) => {
        if (isEffectActive) {
          useProcessStore
            .getState()
            .setProcess({ aiPendingPaths: Object.fromEntries(paths.map((path) => [path, true as const])) });
        }
      })
      .catch((err) => console.error('Failed to load pending AI jobs:', err));

    return () => {
      isEffectActive = false;
      if (folderChangeTimer !== null) window.clearTimeout(folderChangeTimer);
      if (libraryViewTimer !== null) window.clearTimeout(libraryViewTimer);
      Object.values(libraryScans).forEach((scan) => {
        if (scan.timer !== null) window.clearTimeout(scan.timer);
        if (scan.jobId) useProcessStore.getState().removeJob(scan.jobId);
      });
      if (flushHandle.current !== null) {
        cancelAnimationFrame(flushHandle.current);
        flushHandle.current = null;
      }
      thumbnailBuffer.current = {};
      mediumThumbnailBuffer.current = {};
      thumbnailRatioBuffer.current = {};
      ratingBuffer.current = {};
      editStatusBuffer.current = {};
      metadataBuffer.current = {};
      progressBuffer.current = null;
      listeners.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, []);
}
