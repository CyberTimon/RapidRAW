import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';
import { AlbumItem } from '../types/library';
import { Facet, FacetKind, LibraryCounts, LibraryView, LibraryViewKind } from '../types/navigator';
import { KeywordNode, LibraryChangedEvent, LibraryRootInfo as LibraryRoot } from '../types/organize';
import { SearchCriteria, findAlbum, useLibraryStore } from './useLibraryStore';
import { loadKeywordTree } from './useOrganizeStore';
import { useSettingsStore } from './useSettingsStore';
import { useUIStore } from './useUIStore';
import { keywordValue } from '../utils/keywords';
import { describePill } from '../utils/libraryFilter';
import { conditionQuery, newCondition } from '../utils/smartRules';

const LIBRARY_VIEW_PREFIX = 'library:';
const PATHS_VIEW_PREFIX = 'paths:';
export const QUICK_ALBUM_ID = 'quick';
export const OPENED_ALBUM_ID = 'opened-files';

export type SystemView = Exclude<LibraryViewKind, 'album'> | 'quick';

interface NavigatorActions {
  openView(view: SystemView): void;
  openFolder(path: string): void;
  openPaths(id: string, name: string, paths: string[]): void;
  refreshTrees(): Promise<void>;
}

interface NavigatorState {
  roots: LibraryRoot[] | null;
  counts: LibraryCounts | null;
  facets: Partial<Record<FacetKind, Facet[]>>;
  facetKinds: FacetKind[] | null;
  areFacetKindsStale: boolean;
  openFacets: FacetKind[];
  staleFacets: FacetKind[];
  fileDropFolder: string | null;
  selectedAlbumIds: string[];
  actions: NavigatorActions | null;
}

export const useNavigatorStore = create<NavigatorState>(() => ({
  roots: null,
  counts: null,
  facets: {},
  facetKinds: null,
  areFacetKindsStale: false,
  openFacets: [],
  staleFacets: [],
  fileDropFolder: null,
  selectedAlbumIds: [],
  actions: null,
}));

export const isLibraryViewId = (id: string | null | undefined): id is string =>
  !!id && id.startsWith(LIBRARY_VIEW_PREFIX);

export const isPathsViewId = (id: string | null | undefined): id is string => !!id && id.startsWith(PATHS_VIEW_PREFIX);

export const pathsViewId = (key: string) => `${PATHS_VIEW_PREFIX}${key}`;

export const systemViewId = (view: SystemView) => (view === 'quick' ? QUICK_ALBUM_ID : `${LIBRARY_VIEW_PREFIX}${view}`);

export const libraryViewFor = (albumId: string): LibraryView | null => {
  if (isLibraryViewId(albumId)) return { kind: albumId.slice(LIBRARY_VIEW_PREFIX.length) as LibraryViewKind };
  if (albumId === OPENED_ALBUM_ID) return null;
  if (albumId === QUICK_ALBUM_ID) return { kind: 'album', id: albumId };
  return findAlbum(useLibraryStore.getState().albumTree, albumId)?.kind ? { kind: 'album', id: albumId } : null;
};

export const findAlbumItem = (items: AlbumItem[], id: string): AlbumItem | null => {
  for (const item of items) {
    if (item.id === id) return item;
    if (item.type === 'group') {
      const found = findAlbumItem(item.children, id);
      if (found) return found;
    }
  }
  return null;
};

export const albumParentId = (
  items: AlbumItem[],
  id: string,
  parent: string | null = null,
): string | null | undefined => {
  for (const item of items) {
    if (item.id === id) return parent;
    if (item.type === 'group') {
      const found = albumParentId(item.children, id, item.id);
      if (found !== undefined) return found;
    }
  }
  return undefined;
};

export const isAlbumInside = (items: AlbumItem[], id: string, ancestorId: string): boolean => {
  const ancestor = findAlbumItem(items, ancestorId);
  return !!ancestor && ancestor.type === 'group' && !!findAlbumItem(ancestor.children, id);
};

export const findKeyword = (nodes: KeywordNode[], id: string): KeywordNode | null => {
  for (const node of nodes) {
    if (node.id === id) return node;
    const found = findKeyword(node.children, id);
    if (found) return found;
  }
  return null;
};

export const keywordParentId = (
  nodes: KeywordNode[],
  id: string,
  parent: string | null = null,
): string | null | undefined => {
  for (const node of nodes) {
    if (node.id === id) return parent;
    const found = keywordParentId(node.children, id, node.id);
    if (found !== undefined) return found;
  }
  return undefined;
};

const resolveTargetAlbum = (id: string | null | undefined, albumTree: AlbumItem[]) =>
  id && id !== OPENED_ALBUM_ID && findAlbumItem(albumTree, id)?.type === 'album' ? id : QUICK_ALBUM_ID;

export const targetAlbumId = () =>
  resolveTargetAlbum(useSettingsStore.getState().appSettings?.targetAlbumId, useLibraryStore.getState().albumTree);

export const useTargetAlbumId = () => {
  const id = useSettingsStore((state) => state.appSettings?.targetAlbumId);
  const albumTree = useLibraryStore((state) => state.albumTree);
  return resolveTargetAlbum(id, albumTree);
};

const load = <T>(command: Invokes, args?: Record<string, unknown>) =>
  invoke<T>(command, args).catch((err) => {
    console.error(`${command} failed:`, err);
    return null;
  });

type Reload = (since?: number) => Promise<void>;

const coalesced = (run: () => Promise<void>): Reload => {
  let last: { startedAt: number; done: Promise<void> } | null = null;
  let queued: Promise<void> | null = null;
  return (since = performance.now()) => {
    if (last && last.startedAt >= since) return last.done;
    if (!queued) {
      queued = (last?.done ?? Promise.resolve()).then(() => {
        queued = null;
        const entry = { startedAt: performance.now(), done: run() };
        last = entry;
        return entry.done;
      });
    }
    return queued;
  };
};

const rootKey = (roots: LibraryRoot[] | null) => (roots ?? []).map((root) => `${root.path}:${root.state}`).join('\n');

export const loadRoots = async (refreshTrees = false) => {
  const roots = await load<LibraryRoot[]>(Invokes.LibraryRoots);
  if (!roots) return;
  const previous = useNavigatorStore.getState().roots;
  const changed = rootKey(previous) !== rootKey(roots);
  useNavigatorStore.setState({ roots });
  if (!refreshTrees || !changed) return;
  if (previous && isLibraryViewId(useLibraryStore.getState().activeAlbumId))
    void useUIStore.getState().libraryRefreshHandler?.();
  await useNavigatorStore.getState().actions?.refreshTrees();
};

const reloadCounts = coalesced(async () => {
  const counts = await load<LibraryCounts>(Invokes.LibraryCounts);
  if (counts) useNavigatorStore.setState({ counts });
});

export const loadCounts = () => reloadCounts();

const reloadAlbums = coalesced(async () => {
  const albumTree = await load<AlbumItem[]>(Invokes.GetAlbums);
  if (albumTree) useLibraryStore.getState().setLibrary({ albumTree });
});

export const loadAlbums = () => reloadAlbums();

const reloadKeywords = coalesced(() => loadKeywordTree());

export const createVirtualCopy = async (sourcePath: string, snapshotId?: string) => {
  const { activeAlbumId } = useLibraryStore.getState();
  const albumId =
    activeAlbumId && !isLibraryViewId(activeAlbumId) && !isPathsViewId(activeAlbumId) ? activeAlbumId : null;
  const copyPath = await (snapshotId
    ? invoke<string>(Invokes.SnapshotToVirtualCopy, { path: sourcePath, id: snapshotId, targetAlbumId: albumId })
    : invoke<string>(Invokes.CreateVirtualCopy, { sourceVirtualPath: sourcePath, targetAlbumId: albumId }));
  if (albumId) await loadAlbums();
  return copyPath;
};

const loadFacets = async (kind: FacetKind) => {
  const facets = await load<Facet[]>(Invokes.LibraryFacets, { kind });
  if (facets)
    useNavigatorStore.setState((state) => ({
      facets: { ...state.facets, [kind]: facets },
      staleFacets: state.staleFacets.filter((stale) => stale !== kind),
    }));
};

const loadFacetKinds = coalesced(async () => {
  const facetKinds = await load<FacetKind[]>(Invokes.LibraryFacetKinds);
  if (facetKinds) useNavigatorStore.setState({ facetKinds, areFacetKindsStale: false });
});

const isBrowseByOpen = () => !!useSettingsStore.getState().appSettings?.openTreeSections?.includes('browseBy');

const reloadOpenFacets = () => {
  const { facets, openFacets } = useNavigatorStore.getState();
  const isOpen = isBrowseByOpen();
  const shown = isOpen ? openFacets : [];
  useNavigatorStore.setState({
    staleFacets: (Object.keys(facets) as FacetKind[]).filter((kind) => !shown.includes(kind)),
    areFacetKindsStale: !isOpen,
  });
  return Promise.all([...(isOpen ? [loadFacetKinds()] : []), ...shown.map(loadFacets)]);
};

export const setFacetOpen = (kind: FacetKind, open: boolean) => {
  const { facets, staleFacets, openFacets } = useNavigatorStore.getState();
  const others = openFacets.filter((entry) => entry !== kind);
  useNavigatorStore.setState({ openFacets: open ? [...others, kind] : others });
  if (open && (!facets[kind] || staleFacets.includes(kind))) void loadFacets(kind);
};

export const refreshStaleFacets = () => {
  const { facetKinds, areFacetKindsStale, openFacets, staleFacets } = useNavigatorStore.getState();
  if (!facetKinds || areFacetKindsStale) void loadFacetKinds();
  openFacets.filter((kind) => staleFacets.includes(kind)).forEach((kind) => void loadFacets(kind));
};

const RELOADERS: Record<LibraryChangedEvent['what'], Array<(since: number) => Promise<unknown>>> = {
  albums: [reloadAlbums, reloadCounts],
  keywords: [reloadKeywords],
  roots: [() => loadRoots(true), reloadCounts],
  counts: [reloadCounts, reloadKeywords, reloadOpenFacets],
};

const REFRESH_SETTLE_MS = 150;
const pendingChanges = new Set<LibraryChangedEvent['what']>();
let pendingSince = 0;
let refreshTimer: number | null = null;

export const refreshLibrary = (...kinds: Array<LibraryChangedEvent['what']>) => {
  kinds.forEach((kind) => pendingChanges.add(kind));
  pendingSince = performance.now();
  if (refreshTimer !== null) return;
  refreshTimer = window.setTimeout(() => {
    refreshTimer = null;
    const reloaders = new Set([...pendingChanges].flatMap((kind) => RELOADERS[kind]));
    pendingChanges.clear();
    reloaders.forEach((reload) => void reload(pendingSince));
  }, REFRESH_SETTLE_MS);
};

export const loadNavigator = () => Promise.all([loadRoots(), loadCounts(), loadKeywordTree(), loadAlbums()]);

export const keywordChip = (path: string[]) => conditionQuery({ ...newCondition('kw'), value: keywordValue(path) });

const browseLibrary = (criteria: Partial<SearchCriteria>) => {
  const { activeAlbumId, setSearchCriteria } = useLibraryStore.getState();
  setSearchCriteria(criteria);
  if (activeAlbumId !== systemViewId('all')) useNavigatorStore.getState().actions?.openView('all');
};

export const showLibraryPhotos = (chip: string) => browseLibrary({ tags: [chip], text: '' });

export const filterLibrary = (chip: string, additive: boolean) => {
  const { tags } = useLibraryStore.getState().searchCriteria;
  const isActive = tags.includes(chip);
  const { key } = describePill(chip);
  const siblings = key ? tags.filter((tag) => tag !== chip && describePill(tag).key === key) : [];
  const next =
    additive || (isActive && siblings.length === 0)
      ? isActive
        ? tags.filter((tag) => tag !== chip)
        : [...tags, chip]
      : [...tags.filter((tag) => tag !== chip && !siblings.includes(tag)), chip];
  browseLibrary({ tags: next });
};
