import { createElement, useEffect } from 'react';
import { listen } from '@tauri-apps/api/event';
import i18n from 'i18next';
import type { ParseKeys } from 'i18next';
import { toast } from 'react-toastify';
import ActionToast from '../components/ui/ActionToast';
import { JobKind, JobStatus, useProcessStore } from '../store/useProcessStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import {
  SystemView,
  loadNavigator,
  loadRoots,
  refreshLibrary,
  systemViewId,
  useNavigatorStore,
} from '../store/useNavigatorStore';
import { takeUserImport } from '../store/useOrganizeStore';
import { LibraryChangedEvent, LibraryJobEvent } from '../types/organize';
import { adoptLibraryFolders } from '../utils/libraryOps';
import { comboCandidates, comboMapFor } from '../utils/keyboardUtils';
import { nextLibraryRedo, nextLibraryUndo, redoLibraryChange, undoLibraryChange } from '../utils/libraryUndo';

export const SYSTEM_VIEW_LABELS: Record<SystemView, ParseKeys> = {
  all: 'library.navigator.views.all',
  recentlyAdded: 'library.navigator.views.recentlyAdded',
  quick: 'library.navigator.views.quick',
  recentlyEdited: 'library.navigator.views.recentlyEdited',
};

const LIBRARY_JOB_KINDS: Record<string, JobKind> = {
  keywordRewrite: JobKind.KeywordRewrite,
  import: JobKind.Import,
  keywordSuggestions: JobKind.KeywordSuggestions,
};

const NON_TEXT_INPUTS = new Set(['checkbox', 'radio', 'range', 'button', 'submit', 'reset', 'color', 'file']);

const isTyping = (target: EventTarget | null) =>
  target instanceof HTMLTextAreaElement ||
  (target instanceof HTMLInputElement && !NON_TEXT_INPUTS.has(target.type)) ||
  (target instanceof HTMLElement && target.isContentEditable);

interface ImportReport {
  matched: number;
  albumsCreated: number;
  smartAlbumsCreated: number;
  albumsFromSmart: number;
  keywordsCreated: number;
  updates: number;
  cancelled: boolean;
  folders?: string[];
}

const announceImport = (id: string, label: string, report: ImportReport) => {
  if (takeUserImport(id)) {
    toast.success(
      createElement(ActionToast, {
        message: i18n.t('library.importCatalog.done'),
        detail: i18n.t('library.importCatalog.doneDetail', {
          photos: report.matched,
          albums: report.albumsCreated + report.smartAlbumsCreated + report.albumsFromSmart,
          keywords: report.keywordsCreated,
        }),
        action: i18n.t('library.importCatalog.showPhotos'),
        onAction: () => useNavigatorStore.getState().actions?.openView('all'),
      }),
      { autoClose: 10000 },
    );
  } else if (report.updates > 0) {
    toast.info(i18n.t('library.importCatalog.synced', { count: report.updates, name: label }));
  }
};

const trackLibraryJob = ({ id, kind, label, state, current, total, detail }: LibraryJobEvent) => {
  const jobKind = LIBRARY_JOB_KINDS[kind];
  if (!jobKind) return;
  const { jobs, startJob, updateJob } = useProcessStore.getState();
  const progress = { current, total };
  const existing = Object.values(jobs).find((job) => job.libraryJobId === id);
  if (existing && existing.finishedAt !== null) return;
  const jobId = existing?.id ?? startJob(jobKind, { libraryJobId: id, detail: label || null, progress });
  if (state === 'finished') {
    updateJob(jobId, { status: JobStatus.Success, progress });
    const report: ImportReport | null = jobKind === JobKind.Import && detail ? JSON.parse(detail) : null;
    if (report && !report.cancelled) {
      void adoptLibraryFolders(report.folders ?? []);
      announceImport(id, label, report);
    }
    if (jobKind !== JobKind.KeywordSuggestions) refreshLibrary('albums', 'keywords', 'counts');
    if (jobKind === JobKind.KeywordRewrite) void useUIStore.getState().libraryRefreshHandler?.();
  } else if (state === 'cancelled') {
    updateJob(jobId, { status: JobStatus.Cancelled });
  } else if (state === 'failed') {
    const wasCancelled = existing?.status === JobStatus.Cancelling;
    updateJob(
      jobId,
      wasCancelled ? { status: JobStatus.Cancelled } : { status: JobStatus.Error, error: detail || null },
    );
  } else {
    updateJob(jobId, { progress });
  }
};

interface LibraryNavigatorProps {
  handleSelectAlbum(albumId: string, albumName: string, imagePaths: string[]): Promise<unknown>;
  handleSelectSubfolder(path: string): Promise<unknown>;
  refreshAllFolderTrees(): Promise<void>;
}

export function useLibraryNavigator({
  handleSelectAlbum,
  handleSelectSubfolder,
  refreshAllFolderTrees,
}: LibraryNavigatorProps) {
  useEffect(() => {
    useNavigatorStore.setState({
      actions: {
        openView: (view) => void handleSelectAlbum(systemViewId(view), i18n.t(SYSTEM_VIEW_LABELS[view]), []),
        openFolder: (path) => void handleSelectSubfolder(path),
        openPaths: (id, name, paths) => void handleSelectAlbum(id, name, paths),
        refreshTrees: refreshAllFolderTrees,
      },
    });
  }, [handleSelectAlbum, handleSelectSubfolder, refreshAllFolderTrees]);

  useEffect(() => {
    void loadNavigator();
    const listeners = [
      listen<LibraryChangedEvent>('library-changed', (event) => refreshLibrary(event.payload.what)),
      listen<LibraryJobEvent>('library-job', (event) => trackLibraryJob(event.payload)),
      listen<{ state: string }>('library-scan', (event) => {
        if (event.payload.state !== 'progress') void loadRoots(true);
      }),
    ];
    const unsubscribe = useLibraryStore.subscribe((state, previous) => {
      if (previous.rootPaths.length === 0 && state.rootPaths.length > 0) void loadRoots(true);
    });
    return () => {
      unsubscribe();
      listeners.forEach((listener) => void listener.then((unlisten) => unlisten()));
    };
  }, []);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      const ui = useUIStore.getState();
      if (
        event.defaultPrevented ||
        ui.activeView !== 'library' ||
        ui.openModals > 0 ||
        ui.isSettingsOpen ||
        isTyping(event.target)
      )
        return;
      const { appSettings, osPlatform } = useSettingsStore.getState();
      const comboMap = comboMapFor('photo', appSettings?.keybinds, osPlatform);
      const combos = comboCandidates(event, osPlatform).map((combo) => combo.join('+'));
      const action = combos.map((combo) => comboMap.get(combo)).find(Boolean);
      if (action === 'undo' && nextLibraryUndo()) {
        event.preventDefault();
        void undoLibraryChange();
      } else if ((action === 'redo' || combos.includes('ctrl+shift+KeyZ')) && nextLibraryRedo()) {
        event.preventDefault();
        void redoLibraryChange();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, []);
}
