import { invoke } from '@tauri-apps/api/core';
import type { LucideIcon } from 'lucide-react';
import { Invokes } from '../../../types/invokes';
import { AlbumKind } from '../../../types/library';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useUIStore } from '../../../store/useUIStore';
import { OPENED_ALBUM_ID, findKeyword, loadAlbums, useNavigatorStore } from '../../../store/useNavigatorStore';
import { useOrganizeStore } from '../../../store/useOrganizeStore';
import { isImmichAlbumId } from '../../../utils/immichApi';
import { addToAlbum, assignKeyword, moveAlbums, moveKeyword, reportLibraryError } from '../../../utils/libraryOps';

export type NavigatorDragData =
  | { type: 'navigator-album'; id: string; label: string; icon: LucideIcon }
  | { type: 'navigator-keyword'; id: string; path: string[]; label: string; icon: LucideIcon }
  | { type: 'navigator-folder'; path: string; label: string; icon: LucideIcon };

export type NavigatorDropData =
  | { type: 'album'; id: string; kind?: AlbumKind | 'group' }
  | { type: 'albums-root' }
  | { type: 'keyword'; id: string; path: string[] }
  | { type: 'keywords-root' }
  | { type: 'folder'; path: string };

const NAVIGATOR_DRAGS = new Set(['navigator-album', 'navigator-keyword', 'navigator-folder']);

export const isNavigatorDrag = (data: unknown): data is NavigatorDragData =>
  !!data && NAVIGATOR_DRAGS.has((data as { type?: string }).type ?? '');

const isPhotoAlbum = (kind: AlbumKind | 'group' | undefined) => kind !== 'group' && kind !== 'smart';

const addToImmichAlbum = (albumId: string, paths: string[]) =>
  invoke(Invokes.AddToAlbum, { albumId, paths })
    .then(loadAlbums)
    .then(() => useUIStore.getState().libraryRefreshHandler?.())
    .catch(reportLibraryError);

export const dropPhotosOnNavigator = (paths: string[], drop: NavigatorDropData | undefined) => {
  if (!drop || paths.length === 0) return;
  if (drop.type === 'keyword') void assignKeyword(paths, drop.path);
  else if (drop.type === 'album' && isImmichAlbumId(drop.id)) void addToImmichAlbum(drop.id, paths);
  else if (drop.type === 'album' && isPhotoAlbum(drop.kind) && drop.id !== OPENED_ALBUM_ID)
    void addToAlbum(drop.id, paths);
};

const photoTargets = (photo: string) => {
  const { multiSelectedPaths } = useLibraryStore.getState();
  return multiSelectedPaths.includes(photo) ? multiSelectedPaths : [photo];
};

export const dropNavigatorItem = (
  drag: Exclude<NavigatorDragData, { type: 'navigator-folder' }>,
  drop: NavigatorDropData | undefined,
  photo: string | null,
) => {
  if (drag.type === 'navigator-album') {
    const { selectedAlbumIds } = useNavigatorStore.getState();
    const ids = selectedAlbumIds.includes(drag.id) ? selectedAlbumIds : [drag.id];
    if (drop?.type === 'albums-root') void moveAlbums(ids, null);
    else if (drop?.type === 'album' && drop.kind === 'group') void moveAlbums(ids, drop.id);
    return;
  }
  const node = findKeyword(useOrganizeStore.getState().keywordTree, drag.id);
  if (!node) return;
  if (drop?.type === 'keywords-root') void moveKeyword(node, null);
  else if (drop?.type === 'keyword') void moveKeyword(node, drop.id);
  else if (photo) void assignKeyword(photoTargets(photo), node.path);
};
