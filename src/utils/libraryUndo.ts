import { createElement } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import ActionToast from '../components/ui/ActionToast';
import { debouncedSetHistory } from '../store/useEditorStore';

export interface LibraryChange {
  label: string;
  movesFiles?: boolean;
  undo(): Promise<unknown>;
  redo(): Promise<unknown>;
}

interface RecordedChange {
  change: LibraryChange;
  at: number;
  undoneAt?: number;
}

export interface LibraryHistory {
  past: RecordedChange[];
  future: RecordedChange[];
}

const HISTORY_LIMIT = 100;
const TOAST_ID = 'library-undo';

export const useLibraryHistory = create<LibraryHistory>(() => ({ past: [], future: [] }));
let isStepping = false;
let recordings = 0;

export const recordLibraryChange = (change: LibraryChange) => {
  debouncedSetHistory.flush();
  recordings += 1;
  useLibraryHistory.setState(({ past }) => ({
    past: [...past, { change, at: Date.now() }].slice(-HISTORY_LIMIT),
    future: [],
  }));
};

export const forgetLibraryChange = (change: LibraryChange) =>
  useLibraryHistory.setState(({ past }) => ({ past: past.filter((recorded) => recorded.change !== change) }));

export const nextLibraryUndo = () => useLibraryHistory.getState().past.at(-1)?.change ?? null;

export const nextLibraryRedo = () => useLibraryHistory.getState().future.at(-1)?.change ?? null;

const reachable = (recorded: RecordedChange | undefined, fromEditor: boolean) =>
  recorded && !(fromEditor && recorded.change.movesFiles) ? recorded : undefined;

export const libraryTimeline = ({ past, future }: LibraryHistory, fromEditor = false) => ({
  current: reachable(past.at(-1), fromEditor)?.at ?? null,
  next: reachable(future.at(-1), fromEditor)?.undoneAt ?? null,
  newest: future[0]?.at ?? past.at(-1)?.at ?? 0,
});

const showUndoToast = (message: string, action: string, onAction: () => void) => {
  const content = createElement(ActionToast, {
    message,
    action,
    onAction: () => {
      toast.dismiss(TOAST_ID);
      onAction();
    },
  });
  if (toast.isActive(TOAST_ID)) toast.update(TOAST_ID, { render: content, autoClose: 5000 });
  else toast(content, { toastId: TOAST_ID });
};

const showStepToast = (change: LibraryChange, wasUndo: boolean) =>
  showUndoToast(
    wasUndo
      ? i18n.t('library.navigator.undo.undone', { action: change.label })
      : i18n.t('library.navigator.undo.redone', { action: change.label }),
    wasUndo ? i18n.t('library.navigator.undo.redo') : i18n.t('library.filterExit.undo'),
    () => void (wasUndo ? redoLibraryChange() : undoLibraryChange()),
  );

export const offerLibraryUndo = (change: LibraryChange, message: string) =>
  showUndoToast(message, i18n.t('library.filterExit.undo'), () => {
    if (nextLibraryUndo() === change) void undoLibraryChange();
  });

const push = (toPast: boolean, recorded: RecordedChange) =>
  useLibraryHistory.setState((state) =>
    toPast ? { past: [...state.past, recorded] } : { future: [...state.future, recorded] },
  );

const step = async (isUndo: boolean) => {
  const { past, future } = useLibraryHistory.getState();
  const recorded = (isUndo ? past : future).at(-1);
  if (isStepping || !recorded) return;
  isStepping = true;
  const steppedAt = Date.now();
  const recordingsBefore = recordings;
  useLibraryHistory.setState(isUndo ? { past: past.slice(0, -1) } : { future: future.slice(0, -1) });
  try {
    if ((await (isUndo ? recorded.change.undo() : recorded.change.redo())) === false) {
      push(isUndo, recorded);
      return;
    }
    if (!isUndo) push(true, recorded);
    else if (recordings === recordingsBefore) push(false, { ...recorded, undoneAt: steppedAt });
    showStepToast(recorded.change, isUndo);
  } catch (err) {
    console.error('Library undo failed:', err);
    toast.error(i18n.t('library.navigator.failed', { err: String(err) }));
  } finally {
    isStepping = false;
  }
};

export const undoLibraryChange = () => step(true);

export const redoLibraryChange = () => step(false);
