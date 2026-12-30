import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import type { Snapshot } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';
import { debouncedSave, useEditorStore } from './useEditorStore';
import { createVirtualCopy } from './useNavigatorStore';
import { useUIStore } from './useUIStore';

interface SnapshotState {
  path: string | null;
  snapshots: Snapshot[];
  renamingId: string | null;
}

export const useSnapshotStore = create<SnapshotState>(() => ({ path: null, snapshots: [], renamingId: null }));

const isOpenPath = (path: string) => useEditorStore.getState().selectedImage?.path === path;

const snapshotStates = new Map<string, Promise<unknown>>();

export const loadSnapshots = (path: string) => {
  if (useSnapshotStore.getState().path !== path) snapshotStates.clear();
  return invoke<Snapshot[]>(Invokes.SnapshotList, { path })
    .then((snapshots) => {
      if (isOpenPath(path)) {
        useSnapshotStore.setState((state) => ({
          path,
          snapshots,
          renamingId: state.path === path ? state.renamingId : null,
        }));
      }
    })
    .catch((err) => console.error('Failed to load snapshots:', err));
};

const run = (path: string, action: () => Promise<unknown>) =>
  action()
    .catch((err) => toast.error(i18n.t('editor.snapshots.failed', { err: String(err) })))
    .finally(() => loadSnapshots(path));

export const setRenamingSnapshot = (renamingId: string | null) => useSnapshotStore.setState({ renamingId });

export const createSnapshot = (path: string, from: { stepId?: string; adjustments?: Adjustments } = {}) => {
  debouncedSave.flush();
  return run(path, async () => {
    const existing = await invoke<Snapshot[]>(Invokes.SnapshotList, { path });
    const names = new Set(existing.map((snapshot) => snapshot.name));
    let number = existing.length + 1;
    while (names.has(i18n.t('editor.snapshots.defaultName', { number }))) number += 1;
    const name = i18n.t('editor.snapshots.defaultName', { number });
    const created = await (from.stepId
      ? invoke<Pick<Snapshot, 'id'>>(Invokes.SnapshotFromStep, { path, stepId: from.stepId, name })
      : invoke<Pick<Snapshot, 'id'>>(Invokes.SnapshotCreate, { path, name, adjustments: from.adjustments }));
    if (isOpenPath(path)) setRenamingSnapshot(created.id);
  });
};

export const prefetchSnapshot = (path: string, { id, at }: Snapshot) => {
  const key = `${path}\n${id}\n${at}`;
  let state = snapshotStates.get(key);
  if (!state) {
    state = invoke<unknown>(Invokes.SnapshotState, { path, id });
    state.catch(() => snapshotStates.delete(key));
    snapshotStates.set(key, state);
  }
  return state;
};

export const applySnapshot = (path: string, snapshot: Snapshot, onApplied: (adjustments: unknown) => void) => {
  debouncedSave.flush();
  return prefetchSnapshot(path, snapshot)
    .then((state) => {
      if (isOpenPath(path)) onApplied(state);
    })
    .catch((err) => toast.error(i18n.t('editor.snapshots.failed', { err: String(err) })));
};

export const updateSnapshot = (path: string, id: string) => {
  debouncedSave.flush();
  return run(path, () => invoke(Invokes.SnapshotUpdate, { path, id }));
};

export const renameSnapshot = (path: string, id: string, name: string) =>
  run(path, () => invoke(Invokes.SnapshotRename, { path, id, name }));

export const deleteSnapshot = (path: string, id: string) =>
  run(path, () => invoke(Invokes.SnapshotDelete, { path, id }));

export const snapshotToVirtualCopy = (path: string, id: string) =>
  run(path, () => createVirtualCopy(path, id).then(() => useUIStore.getState().libraryRefreshHandler?.()));
