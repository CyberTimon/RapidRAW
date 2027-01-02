import i18n from 'i18next';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import { KeywordFlags, KeywordNode, LibraryRootInfo as LibraryRoot } from '../types/organize';
import { FolderNode, ImageFlag } from '../types/library';
import { findAlbum, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { followProjectCopy, followProjectDelete, followProjectRename } from '../store/videoIntegration';
import {
  QUICK_ALBUM_ID,
  albumParentId,
  findAlbumItem,
  findKeyword,
  isAlbumInside,
  keywordChip,
  keywordParentId,
  loadAlbums,
  loadCounts,
  useNavigatorStore,
} from '../store/useNavigatorStore';
import { loadKeywordTree, useOrganizeStore } from '../store/useOrganizeStore';
import { confirmPermanentDelete, transferFiles } from '../hooks/useFileOperations';
import { refreshLibrarySearch } from '../hooks/useSortedLibrary';
import { writeKeywords } from '../hooks/useLibraryActions';
import { expandGroupedPaths } from './imageGrouping';
import { flattenKeywordTree, hasKeyword, KeywordPath, keywordsOf } from './keywords';
import { offerLibraryUndo, recordLibraryChange } from './libraryUndo';

export const reportLibraryError = (err: unknown) => {
  console.error(err);
  toast.error(i18n.t('library.navigator.failed', { err: String(err) }));
};

export const undoable = async (
  label: string,
  apply: () => Promise<unknown>,
  revert: () => Promise<unknown>,
  { record = true, message, movesFiles }: { record?: boolean; message?: string; movesFiles?: boolean } = {},
) => {
  try {
    if ((await apply()) === false) return false;
    if (!record) return true;
    const change = { label, movesFiles, undo: revert, redo: apply };
    recordLibraryChange(change);
    if (message) offerLibraryUndo(change, message);
    return true;
  } catch (err) {
    reportLibraryError(err);
    return false;
  }
};

const LISTED_NAMES = 3;

export const nameList = (names: string[]) => {
  const listed = new Intl.ListFormat(i18n.language, { style: 'short', type: 'conjunction' }).format(
    names.slice(0, LISTED_NAMES),
  );
  return names.length > LISTED_NAMES ? `${listed} …` : listed;
};

const normalizePath = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

export const samePath = (a: string, b: string) => normalizePath(a) === normalizePath(b);

export const isPathWithin = (path: string, folder: string) => {
  const normalized = normalizePath(path);
  const base = normalizePath(folder);
  return normalized === base || normalized.startsWith(`${base}/`);
};

export const rootContaining = (roots: LibraryRoot[], path: string) =>
  roots
    .filter((root) => isPathWithin(path, root.path))
    .reduce<LibraryRoot | null>(
      (deepest, root) => (!deepest || root.path.length > deepest.path.length ? root : deepest),
      null,
    );

export const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

export const parentFolder = (path: string) => {
  const trimmed = path.replace(/[\\/]+$/, '');
  const index = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return index > 0 ? trimmed.slice(0, index) : trimmed;
};

const joinPath = (folder: string, name: string) =>
  `${folder.replace(/[\\/]+$/, '')}${folder.includes('\\') ? '\\' : '/'}${name}`;

const relocatedPath = (path: string, from: string, to: string) =>
  isPathWithin(path, from) ? to + path.slice(from.replace(/[\\/]+$/, '').length) : path;

const refreshOpenList = () => useUIStore.getState().libraryRefreshHandler?.();

const refreshAlbums = async (affectedId?: string) => {
  await Promise.all([loadAlbums(), loadCounts()]);
  if (affectedId && useLibraryStore.getState().activeAlbumId === affectedId) await refreshOpenList();
};

const albumName = (id: string) =>
  id === QUICK_ALBUM_ID
    ? i18n.t('library.navigator.views.quick')
    : (findAlbumItem(useLibraryStore.getState().albumTree, id)?.name ?? '');

export const addToAlbum = async (albumId: string, paths: string[], notify = false) => {
  const members = new Set((findAlbum(useLibraryStore.getState().albumTree, albumId)?.images ?? []).map(normalizePath));
  const added = [...new Set(paths)].filter((path) => !members.has(normalizePath(path)));
  const name = albumName(albumId);
  if (added.length === 0) {
    if (notify && paths.length > 0)
      toast.info(i18n.t('library.navigator.alreadyInAlbum', { name }), { toastId: 'already-in-album' });
    return;
  }
  await undoable(
    i18n.t('library.navigator.actions.addToAlbum', { count: added.length, name }),
    () => invoke(Invokes.AddToAlbum, { albumId, paths: added }).then(() => refreshAlbums(albumId)),
    () => invoke(Invokes.AlbumRemove, { albumId, paths: added }).then(() => refreshAlbums(albumId)),
    { message: notify ? i18n.t('library.navigator.undo.addedToAlbum', { count: added.length, name }) : undefined },
  );
};

export const removeFromAlbum = async (albumId: string, paths: string[]) => {
  const album = findAlbum(useLibraryStore.getState().albumTree, albumId);
  const members = album && album.kind !== 'smart' ? new Set(album.images.map(normalizePath)) : null;
  const removed = [...new Set(paths)].filter((path) => !members || members.has(normalizePath(path)));
  if (removed.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.removeFromAlbum', { count: removed.length, name: albumName(albumId) }),
    () => invoke(Invokes.AlbumRemove, { albumId, paths: removed }).then(() => refreshAlbums(albumId)),
    () => invoke(Invokes.AddToAlbum, { albumId, paths: removed }).then(() => refreshAlbums(albumId)),
  );
};

export const createAlbum = async (
  parent: string | null,
  name: string,
  kind: 'album' | 'group' | 'smart',
  rule?: string,
) => {
  let id: string | null = null;
  let removed: unknown[] | null = null;
  await undoable(
    i18n.t('library.navigator.actions.create', { name }),
    async () => {
      if (removed) await invoke(Invokes.AlbumRestore, { items: removed });
      else id = await invoke<string>(Invokes.AlbumCreate, { parent, name, kind, rule });
      await refreshAlbums();
    },
    async () => {
      removed = await invoke<unknown[]>(Invokes.AlbumDelete, { ids: [id] });
      await refreshAlbums();
    },
  );
  return id;
};

const updateAlbum = (id: string, patch: Record<string, unknown>) =>
  invoke(Invokes.AlbumUpdate, { id, patch }).then(() => refreshAlbums('rule' in patch ? id : undefined));

export const editSmartAlbum = async (id: string, name: string, rule: string) => {
  const album = findAlbum(useLibraryStore.getState().albumTree, id);
  if (!album) return false;
  const previous = { name: album.name, rule: album.rule ?? '' };
  if (previous.name === name && previous.rule === rule) return true;
  return undoable(
    i18n.t('library.navigator.actions.edit', { name: previous.name }),
    () => updateAlbum(id, { name, rule }),
    () => updateAlbum(id, previous),
  );
};

export const renameAlbum = async (id: string, name: string) => {
  const previous = findAlbumItem(useLibraryStore.getState().albumTree, id)?.name;
  if (previous === undefined || previous === name) return;
  await undoable(
    i18n.t('library.navigator.actions.rename', { name: previous }),
    () => updateAlbum(id, { name }),
    () => updateAlbum(id, { name: previous }),
  );
};

export const setAlbumIcon = async (id: string, icon: string | undefined) => {
  const item = findAlbumItem(useLibraryStore.getState().albumTree, id);
  if (!item || item.icon === icon) return;
  const previous = item.icon ?? null;
  await undoable(
    i18n.t('library.navigator.actions.changeIcon', { name: item.name }),
    () => updateAlbum(id, { icon: icon ?? null }),
    () => updateAlbum(id, { icon: previous }),
  );
};

export const moveAlbums = async (ids: string[], parent: string | null) => {
  const tree = useLibraryStore.getState().albumTree;
  const moves = ids
    .map((id) => ({ id, from: albumParentId(tree, id), name: findAlbumItem(tree, id)?.name ?? '' }))
    .filter(
      ({ id, from }) =>
        from !== undefined && from !== parent && id !== parent && !(parent && isAlbumInside(tree, parent, id)),
    );
  if (moves.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.move', { name: nameList(moves.map((move) => move.name)) }),
    async () => {
      for (const { id } of moves) await invoke(Invokes.AlbumUpdate, { id, patch: { parent } });
      await refreshAlbums();
    },
    async () => {
      for (const { id, from } of moves) await invoke(Invokes.AlbumUpdate, { id, patch: { parent: from } });
      await refreshAlbums();
    },
  );
};

export const deleteAlbums = async (ids: string[]) => {
  const tree = useLibraryStore.getState().albumTree;
  const names = ids.map((id) => findAlbumItem(tree, id)?.name ?? '');
  let removed: unknown[] = [];
  await undoable(
    i18n.t('library.navigator.actions.delete', { name: nameList(names) }),
    async () => {
      removed = await invoke<unknown[]>(Invokes.AlbumDelete, { ids });
      await refreshAlbums();
    },
    () => invoke(Invokes.AlbumRestore, { items: removed }).then(() => refreshAlbums()),
    { message: i18n.t('library.navigator.undo.deleted', { name: nameList(names) }) },
  );
  useNavigatorStore.setState((state) => ({
    selectedAlbumIds: state.selectedAlbumIds.filter((id) => !ids.includes(id)),
  }));
};

export const setTargetAlbum = (id: string) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (appSettings) handleSettingsChange({ ...appSettings, targetAlbumId: id === QUICK_ALBUM_ID ? null : id });
};

const refreshKeywordData = async () => {
  await loadKeywordTree();
  refreshLibrarySearch();
};

export const assignKeyword = async (paths: string[], keyword: KeywordPath) => {
  const { imageList } = useLibraryStore.getState();
  const grouping = useSettingsStore.getState().appSettings?.grouping ?? 'off';
  const images = new Map(imageList.map((image) => [image.path, image]));
  const targets = expandGroupedPaths(imageList, paths, grouping).filter(
    (path) => !hasKeyword(keywordsOf(images.get(path)), keyword),
  );
  if (targets.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.assignKeyword', { count: targets.length, name: keyword[keyword.length - 1] }),
    () => writeKeywords(targets, { add: [keyword] }),
    () => writeKeywords(targets, { remove: [keyword] }),
  );
};

const keywordTree = () => useOrganizeStore.getState().keywordTree;

const followKeywordMove = (keyword: KeywordNode | null, to: KeywordPath | null) => {
  if (!keyword) return;
  const chips = new Map(
    flattenKeywordTree([keyword]).map(({ path }) => [
      keywordChip(path),
      to ? [keywordChip([...to, ...path.slice(keyword.path.length)])] : [],
    ]),
  );
  useLibraryStore.getState().setSearchCriteria((prev) => ({
    ...prev,
    tags: [...new Set(prev.tags.flatMap((tag) => chips.get(tag) ?? [tag]))],
  }));
};

const keywordCall = (command: Invokes, args: Record<string, unknown>) => invoke(command, args).then(refreshKeywordData);

export const createKeyword = async (parent: string | null, name: string) => {
  let id: string | null = null;
  await undoable(
    i18n.t('library.navigator.actions.create', { name }),
    async () => {
      const result = await invoke<{ id: string; created: boolean }>(Invokes.KeywordCreate, { parent, name });
      id = result.id;
      await refreshKeywordData();
      return result.created;
    },
    () => keywordCall(Invokes.KeywordDelete, { id }),
  );
};

export const renameKeyword = async (node: KeywordNode, name: string) => {
  if (name === node.name) return;
  let id = node.id;
  const rename = async (to: string) => {
    const renamed = findKeyword(keywordTree(), id);
    id = await invoke<string>(Invokes.KeywordRename, { id, name: to });
    followKeywordMove(renamed, [...node.path.slice(0, -1), to]);
    await refreshKeywordData();
  };
  await undoable(
    i18n.t('library.navigator.actions.rename', { name: node.name }),
    () => rename(name),
    () => rename(node.name),
  );
};

export const moveKeyword = async (node: KeywordNode, parent: string | null) => {
  const from = keywordParentId(keywordTree(), node.id);
  const target = parent ? findKeywordIn(node, parent) : null;
  if (from === undefined || from === parent || node.id === parent || target) return;
  let id = node.id;
  const move = async (to: string | null) => {
    const moved = findKeyword(keywordTree(), id);
    const into = to ? findKeyword(keywordTree(), to) : null;
    id = await invoke<string>(Invokes.KeywordMove, { id, parent: to });
    followKeywordMove(moved, [...(into?.path ?? []), node.name]);
    await refreshKeywordData();
  };
  await undoable(
    i18n.t('library.navigator.actions.move', { name: node.name }),
    () => move(parent),
    () => move(from),
  );
};

const findKeywordIn = (node: KeywordNode, id: string): KeywordNode | null => {
  for (const child of node.children) {
    if (child.id === id) return child;
    const found = findKeywordIn(child, id);
    if (found) return found;
  }
  return null;
};

export const mergeKeyword = (node: KeywordNode, into: KeywordNode) => {
  let merged: unknown = null;
  return undoable(
    i18n.t('library.navigator.actions.merge', { name: node.name, target: into.name }),
    async () => {
      merged = await invoke(Invokes.KeywordMerge, { id: node.id, into: into.id });
      followKeywordMove(node, into.path);
      await refreshKeywordData();
    },
    () => keywordCall(Invokes.KeywordRestore, { deleted: merged }),
    { message: i18n.t('library.navigator.undo.merged', { name: node.name, target: into.name }) },
  );
};

export const deleteKeyword = (node: KeywordNode) => {
  let deleted: unknown = null;
  return undoable(
    i18n.t('library.navigator.actions.delete', { name: node.name }),
    async () => {
      deleted = await invoke(Invokes.KeywordDelete, { id: node.id });
      followKeywordMove(node, null);
      await refreshKeywordData();
    },
    () => keywordCall(Invokes.KeywordRestore, { deleted }),
    { message: i18n.t('library.navigator.undo.deleted', { name: node.name }) },
  );
};

export const setKeywordSynonyms = (node: KeywordNode, synonyms: string[]) =>
  undoable(
    i18n.t('library.navigator.actions.edit', { name: node.name }),
    () => keywordCall(Invokes.KeywordSetSynonyms, { id: node.id, list: synonyms }),
    () => keywordCall(Invokes.KeywordSetSynonyms, { id: node.id, list: node.synonyms }),
  );

export const setKeywordFlags = (node: KeywordNode, flags: KeywordFlags) =>
  undoable(
    i18n.t('library.navigator.actions.edit', { name: node.name }),
    () => keywordCall(Invokes.KeywordSetFlags, { id: node.id, flags }),
    () => keywordCall(Invokes.KeywordSetFlags, { id: node.id, flags: node.flags }),
  );

const navigatorActions = () => useNavigatorStore.getState().actions;

const refreshFolders = async () => {
  await navigatorActions()?.refreshTrees();
  await refreshOpenList();
};

const followFolderMove = (from: string, to: string) => {
  const { currentFolderPath, expandedFolders, setLibrary } = useLibraryStore.getState();
  setLibrary({
    expandedFolders: new Set([...expandedFolders].map((path) => relocatedPath(path, from, to))),
    ...(currentFolderPath && !currentFolderPath.startsWith('Album: ')
      ? { currentFolderPath: relocatedPath(currentFolderPath, from, to) }
      : {}),
  });
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  const pins: string[] = appSettings?.pinnedFolders ?? [];
  if (appSettings && pins.some((pin) => isPathWithin(pin, from))) {
    handleSettingsChange({ ...appSettings, pinnedFolders: pins.map((pin) => relocatedPath(pin, from, to)) });
  }
};

const findFolderNode = (nodes: FolderNode[], path: string): FolderNode | null => {
  for (const node of nodes) {
    if (samePath(node.path, path)) return node;
    if (isPathWithin(path, node.path)) {
      const found = findFolderNode(node.children ?? [], path);
      if (found) return found;
    }
  }
  return null;
};

const mergeFolderChildren = (previous: FolderNode[] | undefined, fresh: FolderNode[]): FolderNode[] => {
  const known = new Map(previous?.map((node) => [node.path, node]));
  return fresh.map((child) => {
    const loaded = known.get(child.path)?.children;
    if (!loaded?.length) return child;
    return {
      ...child,
      children: child.children?.length ? mergeFolderChildren(loaded, child.children) : loaded,
    };
  });
};

const withFolderChildren = (node: FolderNode, path: string, children: FolderNode[]): FolderNode => {
  if (node.path === path) return { ...node, children: mergeFolderChildren(node.children, children) };
  if (!node.children?.length || !isPathWithin(path, node.path)) return node;
  return { ...node, children: node.children.map((child) => withFolderChildren(child, path, children)) };
};

export const loadFolderChildren = async (path: string) => {
  const showImageCounts = useSettingsStore.getState().appSettings?.enableFolderImageCounts ?? false;
  const children = await invoke<FolderNode[]>(Invokes.GetFolderChildren, {
    path,
    expandedFolders: [...useLibraryStore.getState().expandedFolders],
    showImageCounts,
  });
  useLibraryStore.getState().setLibrary((state) => ({
    folderTrees: state.folderTrees.map((tree) => withFolderChildren(tree, path, children)),
    pinnedFolderTrees: state.pinnedFolderTrees.map((tree) => withFolderChildren(tree, path, children)),
  }));
};

export const moveFolder = async (source: string, destination: string) => {
  const target = joinPath(destination, baseName(source));
  if (isPathWithin(destination, source) || samePath(parentFolder(source), destination)) return;
  const { folderTrees, pinnedFolderTrees } = useLibraryStore.getState();
  const destinationNode = findFolderNode([...folderTrees, ...pinnedFolderTrees], destination);
  if (destinationNode?.children?.some((child) => samePath(child.path, target))) {
    toast.error(i18n.t('library.navigator.cantMoveFolder', { name: baseName(source) }));
    return;
  }
  let moved = target;
  const relocate = async (from: string, into: string) => {
    let to = joinPath(into, baseName(from));
    await followProjectRename([from], async () => {
      to = await invoke<string>(Invokes.MoveFolder, { path: from, destination: into });
      return [to];
    });
    followFolderMove(from, to);
    await refreshFolders();
    return to;
  };
  await undoable(
    i18n.t('library.navigator.actions.move', { name: baseName(source) }),
    async () => {
      moved = await relocate(source, destination);
    },
    () => relocate(moved, parentFolder(source)),
    { movesFiles: true },
  );
};

export const copyFilesInto = async (paths: string[], destination: string) => {
  const sources = [...new Set(paths.map((path) => path.split('?vc=')[0]))].filter(
    (path) => !samePath(parentFolder(path), destination),
  );
  if (sources.length === 0) return;
  const copies = sources.map((path) => joinPath(destination, baseName(path)));
  const copy = async () => {
    await transferFiles(JobKind.Copy, sources, destination);
    await refreshFolders();
  };
  await undoable(
    i18n.t('library.navigator.actions.copyFiles', { count: sources.length, name: baseName(destination) }),
    copy,
    async () => {
      const notTrashed = await invoke<string[]>(Invokes.DeleteFilesFromDisk, { paths: copies, permanently: false });
      await refreshFolders();
      if (notTrashed.length === 0) return;
      confirmPermanentDelete(i18n.t('library.delete.trashFailedMessage', { count: notTrashed.length }), async () => {
        await invoke(Invokes.DeleteFilesFromDisk, { paths: notTrashed, permanently: true }).catch((err) =>
          toast.error(String(err)),
        );
        await refreshFolders();
      });
    },
    { movesFiles: true },
  );
};

export const removeFolder = async (path: string, onRemoved: () => unknown) => {
  const remove = async (permanently: boolean) => {
    let removed = false;
    await followProjectDelete([path], async () => {
      removed = await invoke<boolean>(Invokes.DeleteFolder, { path, permanently });
    });
    if (removed) await onRemoved();
    return removed;
  };
  if (await remove(false)) return;
  confirmPermanentDelete(i18n.t('library.delete.trashFailedFolderMessage'), () =>
    remove(true).catch((err) => toast.error(i18n.t('contextMenus.toasts.failedDeleteFolder', { err }))),
  );
};

export const copyFolder = async (source: string, destination: string) => {
  let copied = '';
  await undoable(
    i18n.t('library.navigator.actions.copy', { name: baseName(source) }),
    async () => {
      copied = await useProcessStore
        .getState()
        .runJob(JobKind.Copy, { detail: destination }, () =>
          followProjectCopy([source], () => invoke<string>(Invokes.CopyFolder, { path: source, destination })),
        );
      await refreshFolders();
    },
    () =>
      removeFolder(copied, async () => {
        const { currentFolderPath, setLibrary } = useLibraryStore.getState();
        if (currentFolderPath && isPathWithin(currentFolderPath, copied))
          setLibrary({ currentFolderPath: destination });
        await refreshFolders();
      }),
    { movesFiles: true },
  );
};

const transferMove = async (paths: string[], destination: string) => {
  const renames = (await transferFiles(JobKind.Move, paths, destination)) as Record<string, string>;
  useLibraryStore.getState().setLibrary({ multiSelectedPaths: [] });
  await refreshFolders();
  return renames;
};

export const moveFiles = async (paths: string[], destination: string) => {
  try {
    const renames = await transferMove(paths, destination);
    const originals = Object.keys(renames);
    if (originals.length === 0) return true;
    const byFolder = new Map<string, string[]>();
    originals.forEach((original) => {
      const folder = parentFolder(original);
      byFolder.set(folder, [...(byFolder.get(folder) ?? []), renames[original]]);
    });
    recordLibraryChange({
      label: i18n.t('library.navigator.actions.moveFiles', { count: originals.length, name: baseName(destination) }),
      movesFiles: true,
      undo: async () => {
        for (const [folder, current] of byFolder) await transferMove(current, folder);
      },
      redo: () => transferMove(originals, destination),
    });
    return true;
  } catch (err) {
    reportLibraryError(err);
    return false;
  }
};

const setLibraryFolders = async (folders: string[]) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  useLibraryStore.getState().setLibrary({ rootPaths: folders });
  useNavigatorStore.setState((state) => ({
    roots: state.roots?.filter((root) => folders.some((folder) => samePath(folder, root.path))) ?? null,
  }));
  await handleSettingsChange({ ...appSettings, rootFolders: folders });
};

const libraryFolders = () => useSettingsStore.getState().appSettings?.rootFolders ?? [];

export const addFolderToLibrary = (path: string, record = true) =>
  undoable(
    i18n.t('library.navigator.actions.addFolder', { name: baseName(path) }),
    () => setLibraryFolders([...libraryFolders().filter((folder) => !samePath(folder, path)), path]),
    () => setLibraryFolders(libraryFolders().filter((folder) => !samePath(folder, path))),
    { record },
  );

export const adoptLibraryFolders = async (folders: string[]) => {
  const current = libraryFolders();
  const added = folders.filter(
    (folder) => !current.some((existing) => samePath(existing, folder) || isPathWithin(folder, existing)),
  );
  if (added.length > 0) await setLibraryFolders([...current, ...added]);
};

export const removeFolderFromLibrary = (root: LibraryRoot) =>
  undoable(
    i18n.t('library.navigator.actions.removeFolder', { name: root.name }),
    () => setLibraryFolders(libraryFolders().filter((folder) => !samePath(folder, root.path))),
    () => setLibraryFolders([...libraryFolders(), root.path]),
    { message: i18n.t('library.navigator.undo.removedFolder', { name: root.name }) },
  );

export const rescanFolder = (path: string) =>
  invoke(Invokes.LibraryRescan, { path })
    .then(() => navigatorActions()?.refreshTrees())
    .catch(reportLibraryError);

const writeFlags = async (changes: Array<{ path: string; flag: ImageFlag | null }>) => {
  const groups = new Map<ImageFlag | null, string[]>();
  changes.forEach(({ path, flag }) => groups.set(flag, [...(groups.get(flag) ?? []), path]));
  for (const [flag, paths] of groups) await invoke(Invokes.SetFlagForPaths, { paths, flag });
  const flags = new Map(changes.map(({ path, flag }) => [path, flag]));
  useLibraryStore.getState().setLibrary((state) => ({
    imageList: state.imageList.map((image) =>
      flags.has(image.path) ? { ...image, flag: flags.get(image.path) ?? null } : image,
    ),
  }));
};

const writeRatings = async (changes: Array<{ path: string; rating: number }>) => {
  const groups = new Map<number, string[]>();
  changes.forEach(({ path, rating }) => groups.set(rating, [...(groups.get(rating) ?? []), path]));
  for (const [rating, paths] of groups) await invoke(Invokes.SetRatingForPaths, { paths, rating });
  useLibraryStore.getState().setLibrary((state) => ({
    imageRatings: { ...state.imageRatings, ...Object.fromEntries(changes.map(({ path, rating }) => [path, rating])) },
  }));
};

export const setPhotoRatings = (changes: Array<{ path: string; rating: number }>, label: string) => {
  const { imageRatings } = useLibraryStore.getState();
  const before = changes.map(({ path }) => ({ path, rating: imageRatings[path] || 0 }));
  return undoable(
    label,
    () => writeRatings(changes),
    () => writeRatings(before),
  );
};

export const setPhotoFlags = (changes: Array<{ path: string; flag: ImageFlag | null }>, label: string) => {
  const { imageList } = useLibraryStore.getState();
  const before = changes.map(({ path }) => ({
    path,
    flag: imageList.find((image) => image.path === path)?.flag ?? null,
  }));
  return undoable(
    label,
    () => writeFlags(changes),
    () => writeFlags(before),
  );
};
