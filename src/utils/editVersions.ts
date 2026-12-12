import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { useEditorStore, debouncedSave, debouncedSetHistory, type EditVersionsState } from '../store/useEditorStore';
import { adjustmentsFromMetadata } from './developDefaults';
import { globalImageCache } from './ImageLRUCache';
import { photoEditorImage } from '../store/videoIntegration';
import { getCompareAdjustments, getCompareState } from '../hooks/useEditorActions';
import { useSettingsStore } from '../store/useSettingsStore';

export type EditVersionAction =
  { kind: 'create' } | { kind: 'duplicate' } | { kind: 'select'; index: number } | { kind: 'delete'; index: number };

interface EditVersionsView {
  active: number;
  versions: unknown[];
  names: string[];
}

const toState = (path: string, view: EditVersionsView): EditVersionsState => ({
  path,
  active: view.active,
  versions: view.versions.map(adjustmentsFromMetadata),
  names: view.names,
});

export const MAX_VERSION_NAME_LENGTH = 64;

export const defaultVersionName = (index: number) => i18n.t('editor.versions.version', { number: index + 1 });

/** The name the user gave version `index`, or its numbered default. */
export const versionName = (editVersions: EditVersionsState | null, index: number) =>
  editVersions?.names[index] || defaultVersionName(index);

/** The version's number, a vertical divider and its name, for menus that only take text. */
export const numberedVersionName = (editVersions: EditVersionsState | null, index: number) =>
  `${index + 1} | ${versionName(editVersions, index)}`;

export const loadEditVersions = async (path: string) => {
  try {
    const view = await invoke<EditVersionsView>(Invokes.GetEditVersions, { path });
    if (useEditorStore.getState().selectedImage?.path !== path) return;
    useEditorStore.getState().setEditor({ editVersions: toState(path, view) });
  } catch (err) {
    console.error('Failed to load edit versions:', err);
  }
};

/** Where the version being compared against ends up after `action`. */
const nextCompareVersion = (
  compareVersion: number | null,
  previousActive: number,
  action: EditVersionAction,
  active: number,
): number | null => {
  if (compareVersion === null) return null;
  let next: number | null = compareVersion;
  if (action.kind === 'duplicate' && compareVersion > previousActive) next = compareVersion + 1;
  if (action.kind === 'delete') {
    if (compareVersion === action.index) next = null;
    else if (compareVersion > action.index) next = compareVersion - 1;
  }
  // Selecting the version being compared flips the two.
  if (next === active) next = action.kind === 'select' && active !== previousActive ? previousActive : null;
  return next;
};

const runAction = async (action: EditVersionAction) => {
  const image = photoEditorImage();
  if (!image) return;
  const { path } = image;

  // The live edit travels with the request, so a pending auto-save must not land afterwards.
  debouncedSetHistory.flush();
  debouncedSave.cancel();
  const before = useEditorStore.getState();

  try {
    const view = await invoke<EditVersionsView>(Invokes.ChangeEditVersion, {
      path,
      action,
      adjustments: before.adjustments,
    });
    const editor = useEditorStore.getState();
    if (editor.selectedImage?.path !== path) return;

    globalImageCache.delete(path);
    const editVersions = toState(path, view);
    const live = editVersions.versions[editVersions.active];
    const compareVersion = nextCompareVersion(
      editor.compareVersion,
      before.editVersions?.path === path ? before.editVersions.active : 0,
      action,
      editVersions.active,
    );

    editor.setEditor((state) => ({
      editVersions,
      compareVersion,
      activeMaskContainerId: null,
      activeMaskId: null,
      activeAiPatchContainerId: null,
      activeAiSubMaskId: null,
      ...(state.showOriginal
        ? {
            previewOverride: getCompareAdjustments({
              adjustments: live,
              compareVersion,
              editVersions,
              selectedImage: state.selectedImage,
            }),
          }
        : {}),
    }));
    editor.resetHistory(live);
  } catch (err) {
    toast.error(i18n.t('editor.versions.failed', { error: String(err) }));
  }
};

const runRename = async (index: number, name: string) => {
  const image = photoEditorImage();
  if (!image) return;
  const { path } = image;
  try {
    const view = await invoke<EditVersionsView>(Invokes.RenameEditVersion, { path, index, name });
    const editor = useEditorStore.getState();
    if (editor.selectedImage?.path !== path) return;
    // Only the names change: the edit and its history stay as they are.
    editor.setEditor((state) => ({
      editVersions:
        state.editVersions?.path === path ? { ...state.editVersions, names: view.names } : toState(path, view),
    }));
  } catch (err) {
    toast.error(i18n.t('editor.versions.renameFailed', { error: String(err) }));
  }
};

let queue: Promise<void> = Promise.resolve();

/** Runs one action at a time, so each one sends the edit the previous one left. */
export const changeEditVersion = (action: EditVersionAction) => {
  queue = queue.then(() => runAction(action));
  return queue;
};

/** A blank name brings back the numbered default. */
export const renameEditVersion = (index: number, name: string) => {
  queue = queue.then(() => runRename(index, name));
  return queue;
};

export type CompareTarget = { kind: 'original' } | { kind: 'version'; index: number } | { kind: 'reference' };

/**
 * Compares the live edit with the unedited photo, another version or the chosen picture.
 * A full-screen toggle shows only one side at a time, so picking a target opens the split view.
 */
export const compareWith = (target: CompareTarget) => {
  const savedMode = useSettingsStore.getState().appSettings?.compareMode ?? 'toggle';
  useEditorStore.getState().setEditor((state) => {
    const choice = {
      compareVersion: target.kind === 'version' ? target.index : null,
      isComparingReference: target.kind === 'reference' && !!state.compareReference,
    };
    const currentMode = state.showOriginal ? 'toggle' : state.compareView !== 'off' ? state.compareView : savedMode;
    return {
      ...choice,
      ...getCompareState(currentMode === 'toggle' ? 'vertical' : currentMode, { ...state, ...choice }),
    };
  });
};

export const exitCompare = () =>
  useEditorStore.getState().setEditor({ showOriginal: false, previewOverride: null, compareView: 'off' });

export const COMPARE_IMAGE_EXTENSIONS = ['jpg', 'jpeg', 'png', 'webp'];

/** Asks for a picture to compare with, then shows it next to the photo. */
export const pickCompareImage = async () => {
  try {
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [
        {
          name: i18n.t('editor.versions.compareImageFilter'),
          extensions: [...COMPARE_IMAGE_EXTENSIONS, ...COMPARE_IMAGE_EXTENSIONS.map((ext) => ext.toUpperCase())],
        },
      ],
    });
    if (typeof selected !== 'string') return;
    const bytes = await invoke<ArrayBuffer>(Invokes.ReadCompareImage, { path: selected });
    const extension = selected.split('.').pop()?.toLowerCase();
    const type = extension === 'png' ? 'image/png' : extension === 'webp' ? 'image/webp' : 'image/jpeg';
    const name = selected.split(/[\\/]/).pop() ?? selected;
    useEditorStore
      .getState()
      .setEditor({ compareReference: { path: selected, name, blob: new Blob([bytes], { type }) } });
    compareWith({ kind: 'reference' });
  } catch (err) {
    toast.error(i18n.t('editor.versions.compareImageFailed', { error: String(err) }));
  }
};
