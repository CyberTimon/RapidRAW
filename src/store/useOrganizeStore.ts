import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { ImageFile } from '../types/library';
import { CatalogApp, KeywordNode, KeywordSet } from '../types/organize';
import { expandGroupedPaths } from '../utils/imageGrouping';
import { useLibraryStore } from './useLibraryStore';
import { useSettingsStore } from './useSettingsStore';
import { useUIStore } from './useUIStore';
import { isProjectPath, photoEditorImage } from './videoIntegration';
import { KeywordWrite, writeKeywordBatch } from '../hooks/useLibraryActions';
import { undoable } from '../utils/libraryOps';
import {
  forgetLibraryChange,
  LibraryChange,
  nextLibraryUndo,
  offerLibraryUndo,
  recordLibraryChange,
} from '../utils/libraryUndo';
import {
  FlatKeyword,
  KeywordChange,
  KeywordPath,
  applyKeywordChange,
  flattenKeywordTree,
  hasKeyword,
  keywordKey,
  keywordLabel,
  keywordLeaf,
  keywordsOf,
} from '../utils/keywords';

interface CatalogImportTarget {
  app: CatalogApp;
  path: string;
}

export interface SmartAlbumDraft {
  id?: string;
  parent?: string | null;
  name: string;
  rule: string;
}

type KeywordChanger = (paths: Array<string>, change: KeywordChange) => Promise<boolean>;

interface OrganizeState {
  keywordTree: Array<KeywordNode>;
  flatKeywords: Array<FlatKeyword>;
  keywordTreeLoaded: boolean;
  painter: KeywordPath | null;
  recentKeywords: Array<KeywordPath>;
  isKeywordSetsOpen: boolean;
  smartAlbumDraft: SmartAlbumDraft | null;
  catalogImport: CatalogImportTarget | null;
  folderOpener: ((path: string) => Promise<void>) | null;
  changeKeywords: KeywordChanger | null;
  metaRevision: number;
  setOrganize: (partial: Partial<OrganizeState>) => void;
}

const MAX_RECENT_KEYWORDS = 12;
const EMPTY_SET: KeywordSet = { name: '', keywords: [] };

export const useOrganizeStore = create<OrganizeState>((set) => ({
  keywordTree: [],
  flatKeywords: [],
  keywordTreeLoaded: false,
  painter: null,
  recentKeywords: [],
  isKeywordSetsOpen: false,
  smartAlbumDraft: null,
  catalogImport: null,
  folderOpener: null,
  changeKeywords: null,
  metaRevision: 0,
  setOrganize: (partial) => set(partial),
}));

export const usePainterArmed = () => useOrganizeStore((state) => state.painter !== null);

export const bumpMetaRevision = () => useOrganizeStore.setState((state) => ({ metaRevision: state.metaRevision + 1 }));

const setOrganize = (partial: Partial<OrganizeState>) => useOrganizeStore.getState().setOrganize(partial);

export const loadKeywordTree = async () => {
  try {
    const keywordTree = await invoke<Array<KeywordNode>>(Invokes.KeywordTree);
    setOrganize({ keywordTree, flatKeywords: flattenKeywordTree(keywordTree), keywordTreeLoaded: true });
  } catch (err) {
    console.error('Failed to load keywords:', err);
  }
};

export const ensureKeywordTree = () => {
  if (!useOrganizeStore.getState().keywordTreeLoaded) void loadKeywordTree();
};

export const rememberKeyword = (path: KeywordPath) => {
  const { recentKeywords } = useOrganizeStore.getState();
  const key = keywordKey(path);
  setOrganize({
    recentKeywords: [path, ...recentKeywords.filter((recent) => keywordKey(recent) !== key)].slice(
      0,
      MAX_RECENT_KEYWORDS,
    ),
  });
};

const keywordTargets = () => {
  const { multiSelectedPaths } = useLibraryStore.getState();
  const editorImage = photoEditorImage();
  const paths = multiSelectedPaths.length > 0 ? multiSelectedPaths : editorImage ? [editorImage.path] : [];
  return paths.filter((path) => !isProjectPath(path));
};

export const toggleKeyword = async (keyword: KeywordPath, paths: Array<string>) => {
  const changeKeywords = useOrganizeStore.getState().changeKeywords;
  if (!changeKeywords || paths.length === 0 || keyword.length === 0) return false;
  const pathSet = new Set(paths);
  const images = useLibraryStore.getState().imageList.filter((image) => pathSet.has(image.path));
  const everyHas = images.length > 0 && images.every((image) => hasKeyword(keywordsOf(image), keyword));
  if (!everyHas) rememberKeyword(keyword);
  return changeKeywords(paths, everyHas ? { remove: [keyword] } : { add: [keyword] });
};

export const activeKeywordSetIndex = () => {
  const settings = useSettingsStore.getState().appSettings;
  const sets = settings?.keywordSets ?? [];
  return Math.max(Math.min(settings?.activeKeywordSet ?? 0, sets.length - 1), 0);
};

export const activeKeywordSet = (): KeywordSet =>
  useSettingsStore.getState().appSettings?.keywordSets?.[activeKeywordSetIndex()] ?? EMPTY_SET;

export const toggleSetKeyword = (index: number) => {
  const keyword = activeKeywordSet().keywords[index];
  if (!keyword || keyword.length === 0) return false;
  void toggleKeyword(keyword, keywordTargets());
  return true;
};

export const addToKeywordSet = (index: number, keyword: KeywordPath) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  const sets = appSettings.keywordSets?.length ? appSettings.keywordSets : [EMPTY_SET];
  const set = sets[index];
  if (!set || hasKeyword(set.keywords, keyword)) return;
  const slot = set.keywords.findIndex((entry) => entry.length === 0);
  const keywords =
    slot === -1 ? [...set.keywords, keyword] : set.keywords.map((entry, at) => (at === slot ? keyword : entry));
  void handleSettingsChange({
    ...appSettings,
    keywordSets: sets.map((entry, at) => (at === index ? { ...entry, keywords } : entry)),
  });
};

type Presence = 'none' | 'manual' | 'ai';

interface PaintRun {
  keyword: KeywordPath;
  before: Map<string, Presence>;
  after: Map<string, Presence>;
  change: LibraryChange;
}

let paintRun: PaintRun | null = null;

const presenceOf = (image: ImageFile | undefined, keyword: KeywordPath): Presence =>
  !hasKeyword(keywordsOf(image), keyword) ? 'none' : hasKeyword(image?.from_ai ?? [], keyword) ? 'ai' : 'manual';

const paintWrites = (
  keyword: KeywordPath,
  target: Map<string, Presence>,
  current: Map<string, Presence>,
): Array<KeywordWrite> => {
  const moved = [...target].filter(([path, state]) => (state === 'none') !== (current.get(path) === 'none'));
  const pathsIn = (state: Presence) => moved.filter(([, value]) => value === state).map(([path]) => path);
  return [
    { paths: pathsIn('none'), change: { remove: [keyword] } },
    { paths: pathsIn('manual'), change: { add: [keyword] } },
    { paths: pathsIn('ai'), change: { add: [keyword] }, fromAi: true },
  ];
};

const startPaintRun = (keyword: KeywordPath): PaintRun => {
  const run: PaintRun = {
    keyword,
    before: new Map(),
    after: new Map(),
    change: {
      label: i18n.t('library.keywording.painterArmed', { keyword: keywordLabel(keyword) }),
      undo: () => writeKeywordBatch(paintWrites(keyword, run.before, run.after)),
      redo: () => writeKeywordBatch(paintWrites(keyword, run.after, run.before)),
    },
  };
  recordLibraryChange(run.change);
  return run;
};

const paint = async (keyword: KeywordPath, paths: Array<string>) => {
  const listed = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const images = paths.flatMap((path) => listed.get(path) ?? []);
  const isAdding = images.length === 0 || images.some((image) => !hasKeyword(keywordsOf(image), keyword));
  const before = new Map(images.map((image) => [image.path, presenceOf(image, keyword)]));
  if (!(await writeKeywordBatch([{ paths, change: isAdding ? { add: [keyword] } : { remove: [keyword] } }]))) return;
  if (isAdding) rememberKeyword(keyword);
  const current = paintRun;
  const run =
    current && keywordKey(current.keyword) === keywordKey(keyword) && nextLibraryUndo() === current.change
      ? current
      : startPaintRun(keyword);
  paintRun = run;
  before.forEach((state, path) => {
    if (!run.before.has(path)) run.before.set(path, state);
    run.after.set(path, isAdding ? 'manual' : 'none');
  });
  const count = [...run.after].filter(
    ([path, state]) => (state === 'none') !== (run.before.get(path) === 'none'),
  ).length;
  if (count === 0) {
    forgetLibraryChange(run.change);
    paintRun = null;
    return;
  }
  offerLibraryUndo(run.change, i18n.t('library.keywording.undo.painted', { count, name: keywordLeaf(keyword) }));
};

export const paintKeyword = (path: string) => {
  const { painter } = useOrganizeStore.getState();
  if (!painter || isProjectPath(path)) return false;
  void paint(painter, expandTargets([path]));
  return true;
};

export const setPainter = (painter: KeywordPath | null) => {
  paintRun = null;
  setOrganize({ painter });
};

export const openKeywordSets = () => setOrganize({ isKeywordSetsOpen: true });

export const openSmartAlbumEditor = (draft?: Partial<SmartAlbumDraft>) =>
  setOrganize({ smartAlbumDraft: { name: '', rule: '', parent: null, ...draft } });

const CATALOG_EXTENSIONS: Record<CatalogApp, Array<string>> = {
  lightroom: ['lrcat'],
  darktable: ['db'],
  digikam: ['db'],
  captureone: ['cosessiondb', 'cocatalogdb', 'cocatalog'],
};

const userImports = new Set<string>();

export const noteUserImport = (jobId: string) => userImports.add(jobId);

export const takeUserImport = (jobId: string) => userImports.delete(jobId);

export const openCatalogImport = async (app: CatalogApp) => {
  try {
    const path = await openDialog({
      multiple: false,
      directory: false,
      title: i18n.t(`library.importCatalog.title.${app}`),
      filters: [{ name: i18n.t(`library.importCatalog.fileTypes.${app}`), extensions: CATALOG_EXTENSIONS[app] }],
    });
    if (typeof path === 'string') setOrganize({ catalogImport: { app, path } });
  } catch (err) {
    console.error('Failed to choose a catalog:', err);
  }
};

export const setFolderOpener = (folderOpener: ((path: string) => Promise<void>) | null) =>
  setOrganize({ folderOpener });

const parentFolder = (path: string) => {
  const physical = path.split('?vc=')[0];
  const cut = Math.max(physical.lastIndexOf('/'), physical.lastIndexOf('\\'));
  return cut === -1 ? physical : physical.slice(0, cut);
};

export const canGoToFolder = (path: string) =>
  !!useOrganizeStore.getState().folderOpener &&
  !isProjectPath(path) &&
  parentFolder(path) !== useLibraryStore.getState().currentFolderPath;

export const goToFolder = async (path: string) => {
  const { folderOpener } = useOrganizeStore.getState();
  if (!folderOpener) return;
  useLibraryStore.getState().setSearchCriteria({ tags: [], text: '' });
  await folderOpener(path);
  const { imageList, setLibrary } = useLibraryStore.getState();
  if (!imageList.some((image) => image.path === path)) return;
  setLibrary({ multiSelectedPaths: [path], libraryActivePath: path, selectionAnchorPath: path });
  useUIStore.getState().imageSelectHandler?.(path, false);
};

const expandTargets = (paths: Array<string>) =>
  expandGroupedPaths(
    useLibraryStore.getState().imageList,
    paths.filter((path) => !isProjectPath(path)),
    useSettingsStore.getState().appSettings?.grouping ?? 'off',
  );

const updateImages = (paths: Set<string>, update: (image: ImageFile) => ImageFile) =>
  useLibraryStore.getState().setLibrary((state) => ({
    imageList: state.imageList.map((image) => (paths.has(image.path) ? update(image) : image)),
  }));

interface PhotoKeywords {
  path: string;
  keywords: Array<KeywordPath>;
}

const groupByKeywords = (entries: Array<PhotoKeywords>) => {
  const groups = new Map<string, PhotoKeywords & { paths: Array<string> }>();
  for (const entry of entries) {
    if (entry.keywords.length === 0) continue;
    const key = entry.keywords.map(keywordKey).sort().join('\u001e');
    const group = groups.get(key);
    if (group) group.paths.push(entry.path);
    else groups.set(key, { ...entry, paths: [entry.path] });
  }
  return [...groups.values()];
};

const restoreAiKeywords = (entries: Array<PhotoKeywords>) =>
  writeKeywordBatch(
    groupByKeywords(entries).map((group) => ({
      paths: group.paths,
      change: { add: group.keywords },
      fromAi: true,
    })),
  );

export const removeAiKeywords = async (paths: Array<string>) => {
  const targets = new Set(expandTargets(paths));
  const removed = useLibraryStore
    .getState()
    .imageList.filter((image) => targets.has(image.path) && (image.from_ai?.length ?? 0) > 0)
    .map((image) => ({ path: image.path, keywords: image.from_ai }));
  if (removed.length === 0) return;
  await undoable(
    i18n.t('library.keywording.removeAi'),
    async () => {
      await invoke(Invokes.RemoveAiKeywords, { paths: [...targets] });
      updateImages(targets, (image) => applyKeywordChange(image, { remove: image.from_ai ?? [] }));
    },
    () => restoreAiKeywords(removed),
    { message: i18n.t('library.keywording.aiRemoved', { count: removed.length }) },
  );
};
