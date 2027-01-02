import { create } from 'zustand';
import { useSettingsStore } from './useSettingsStore';
import { useLibraryStore } from './useLibraryStore';
import { useUIStore } from './useUIStore';
import {
  getImmichApiKey,
  getImmichSyncStatus,
  ImmichAlbum,
  ImmichSyncStatus,
  ImmichTimelineMonth,
  isImmichAlbumId,
  listImmichAlbums,
  listImmichTimeline,
  syncImmichNow,
} from '../utils/immichApi';

interface ImmichState {
  isConfigured: boolean;
  albums: ImmichAlbum[];
  isLoading: boolean;
  error: string | null;
  timeline: ImmichTimelineMonth[];
  syncStatus: ImmichSyncStatus;
  isSyncing: boolean;
  sync(retryFailed: boolean): Promise<void>;
  setSyncStatus(syncStatus: ImmichSyncStatus): void;
  loadTimeline(): Promise<void>;
  refresh(): Promise<void>;
  loadAlbums(): Promise<void>;
}

export const useImmichStore = create<ImmichState>((set, get) => ({
  isConfigured: false,
  albums: [],
  isLoading: false,
  error: null,
  timeline: [],
  syncStatus: { offline: false, pending: 0, failed: [] },
  isSyncing: false,
  setSyncStatus: (syncStatus) => set({ syncStatus }),
  sync: async (retryFailed) => {
    if (get().isSyncing && !retryFailed) return;
    set({ isSyncing: true });
    try {
      await syncImmichNow(retryFailed);
      await get().loadAlbums();
      if (isImmichAlbumId(useLibraryStore.getState().activeAlbumId)) {
        await useUIStore.getState().libraryRefreshHandler?.();
      }
    } catch (err) {
      console.error('Failed to sync with Immich:', err);
    } finally {
      set({ isSyncing: false });
    }
  },
  loadTimeline: async () => {
    try {
      set({ timeline: await listImmichTimeline() });
    } catch (err) {
      console.error('Failed to load the Immich timeline:', err);
    }
  },

  refresh: async () => {
    try {
      const serverUrl = useSettingsStore.getState().appSettings?.immich?.serverUrl?.trim() ?? '';
      const apiKey = serverUrl ? (await getImmichApiKey()).apiKey : '';
      const isConfigured = !!serverUrl && !!apiKey.trim();
      set({ isConfigured, ...(isConfigured ? {} : { albums: [], error: null }) });
      if (isConfigured) {
        set({ syncStatus: await getImmichSyncStatus() });
        await get().loadAlbums();
      }
    } catch (err) {
      console.error('Failed to read Immich settings:', err);
    }
  },

  loadAlbums: async () => {
    set({ isLoading: true, error: null });
    try {
      set({ albums: await listImmichAlbums() });
    } catch (err) {
      set({ error: String(err) });
    } finally {
      set({ isLoading: false });
    }
  },
}));
