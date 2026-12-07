import { toast } from 'react-toastify';

export interface TagChange {
  add?: string;
  remove?: string;
}

export function applyTagChange(tags: string[] | null | undefined, change: TagChange): string[] | null {
  const next = new Set(tags ?? []);
  if (change.add) next.add(change.add);
  if (change.remove) next.delete(change.remove);
  return next.size > 0 ? [...next].sort() : null;
}

export function reportFailedTagWrites(result: unknown, total: number): string[] {
  const failed = Array.isArray(result) ? result.filter((path): path is string => typeof path === 'string') : [];
  if (failed.length > 0) {
    toast.error(
      failed.length === total
        ? 'Failed to save the keyword'
        : `Failed to save the keyword on ${failed.length} of ${total} photos`,
    );
  }
  return failed;
}

export function keywordAddNeeded(pathsToUpdate: string[], shownTags: { tag: string }[], tag: string): boolean {
  return pathsToUpdate.length > 1 || !shownTags.some((t) => t.tag === tag);
}
