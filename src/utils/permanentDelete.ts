import i18n from 'i18next';
import { useUIStore } from '../store/useUIStore';

/** What the backend did with a delete request. Anything in `notTrashed` is untouched on disk. */
export interface DeleteOutcome {
  trashed: number;
  notTrashed: Array<string>;
  unfinishedRequests: Array<string>;
  trashError: string | null;
}

export type DeleteKind = 'files' | 'folder';

export interface DeleteResult {
  /** The user said no to a permanent delete, so `notTrashed` stays on disk. */
  declined: boolean;
  keptCount: number;
  /** Requested paths that are still on disk. */
  unfinishedRequests: Array<string>;
}

const askToDeletePermanently = (outcome: DeleteOutcome, kind: DeleteKind) =>
  new Promise<boolean>((resolve) => {
    const unsubscribe = useUIStore.subscribe(({ confirmModalState }) => {
      if (confirmModalState.isOpen) return;
      unsubscribe();
      resolve(false);
    });
    const count = outcome.notTrashed.length;
    let message = i18n.t(`permanentDelete.${kind}`, { items: count, error: outcome.trashError ?? '' });
    if (kind === 'files' && outcome.trashed > 0) {
      message += `\n\n${i18n.t('permanentDelete.partial', { count: outcome.trashed })}`;
    }
    useUIStore.getState().setUI({
      confirmModalState: {
        confirmText: i18n.t('permanentDelete.confirm'),
        confirmVariant: 'destructive',
        isOpen: true,
        message,
        onConfirm: () => {
          unsubscribe();
          resolve(true);
        },
        title: i18n.t('permanentDelete.title'),
      },
    });
  });

/**
 * Moves to the trash. If the trash refuses anything, nothing more is deleted until the user agrees:
 * `permanent` runs only after a yes, and only for what the trash left behind.
 */
export const trashOrAskPermanent = async (
  kind: DeleteKind,
  trash: () => Promise<DeleteOutcome>,
  permanent: (outcome: DeleteOutcome) => Promise<unknown>,
): Promise<DeleteResult> => {
  const outcome = await trash();
  if (outcome.notTrashed.length === 0) return { declined: false, keptCount: 0, unfinishedRequests: [] };
  if (!(await askToDeletePermanently(outcome, kind))) {
    return { declined: true, keptCount: outcome.notTrashed.length, unfinishedRequests: outcome.unfinishedRequests };
  }
  await permanent(outcome);
  return { declined: false, keptCount: 0, unfinishedRequests: [] };
};
