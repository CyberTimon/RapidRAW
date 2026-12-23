import { create } from 'zustand';
import {
  ExifSortValues,
  ImageFile,
  RatingOperator,
  SortCriteria,
  SortDirection,
  Album,
  AlbumItem,
  ColumnWidths,
} from '../types/library';
import { Adjustments, INITIAL_ADJUSTMENTS } from '../utils/adjustments';

interface NavHistoryItem {
  type: 'folder' | 'album';
  path: string;
  albumName?: string;
  images?: string[];
  scrollTop?: number;
}

export interface LibraryGridLayout {
  rows: Array<{ type: string; images?: ImageFile[]; justifiedWidths?: number[] }>;
  rowTops: number[];
  itemWidth: number;
  gap: number;
  viewportHeight: number;
}

export interface SearchCriteria {
  tags: string[];
  text: string;
}

export interface SearchMatches {
  query: string;
  scope: string;
  paths: Set<string> | null;
}

interface LibraryState {
  // Paths & Trees
  rootPaths: string[];
  currentFolderPath: string | null;
  expandedFolders: Set<string>;
  folderTrees: any[];
  pinnedFolderTrees: any[];

  // Albums
  albumTree: AlbumItem[];
  activeAlbumId: string | null;
  expandedAlbumGroups: Set<string>;

  // Images & Selection
  imageList: Array<ImageFile>;
  imageRatings: Record<string, number>;
  exifByPath: Record<string, Record<string, string>>;
  exifSortValues: Record<string, ExifSortValues>;
  multiSelectedPaths: Array<string>;
  selectionAnchorPath: string | null;
  libraryActivePath: string | null;
  libraryActiveAdjustments: Adjustments;

  // Sorting & Filtering
  sortCriteria: SortCriteria;
  searchCriteria: SearchCriteria;
  ratingOperator: RatingOperator;
  searchMatches: SearchMatches | null;
  pathFilter: Set<string> | null;

  // UI State specific to the Library View
  isTreeLoading: boolean;
  isViewLoading: boolean;
  libraryScrollTop: number;
  listColumnWidths: ColumnWidths;
  libraryGridLayout: LibraryGridLayout | null;

  // Navigation History
  navHistory: NavHistoryItem[];
  navIndex: number;

  // Actions
  setLibrary: (updater: Partial<LibraryState> | ((state: LibraryState) => Partial<LibraryState>)) => void;
  clearSelection: () => void;
  setSearchCriteria: (criteria: Partial<SearchCriteria> | ((prev: SearchCriteria) => SearchCriteria)) => void;
  setSortCriteria: (criteria: Partial<SortCriteria> | ((prev: SortCriteria) => SortCriteria)) => void;
  pushNavHistory: (item: NavHistoryItem) => void;
  moveNavHistory: (index: number) => void;
}

const withCurrentScroll = (state: LibraryState) =>
  state.navHistory.map((item, i) => (i === state.navIndex ? { ...item, scrollTop: state.libraryScrollTop } : item));

export const useLibraryStore = create<LibraryState>((set) => ({
  rootPaths: [],
  currentFolderPath: null,
  expandedFolders: new Set<string>(),
  folderTrees: [],
  pinnedFolderTrees: [],

  albumTree: [],
  activeAlbumId: null,
  expandedAlbumGroups: new Set<string>(),

  imageList: [],
  imageRatings: {},
  exifByPath: {},
  exifSortValues: {},
  multiSelectedPaths: [],
  selectionAnchorPath: null,
  libraryActivePath: null,
  libraryActiveAdjustments: INITIAL_ADJUSTMENTS,

  sortCriteria: { key: 'name', order: SortDirection.Ascending },
  searchCriteria: { tags: [], text: '' },
  ratingOperator: 'gte',
  searchMatches: null,
  pathFilter: null,

  isTreeLoading: false,
  isViewLoading: false,
  libraryScrollTop: 0,
  libraryGridLayout: null,
  listColumnWidths: {
    thumbnail: 4,
    name: 20,
    date: 15,
    rating: 8,
    color: 8,
    shutter: 10,
    aperture: 10,
    iso: 10,
    focal: 15,
  },

  navHistory: [],
  navIndex: -1,

  setLibrary: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  clearSelection: () => set({ multiSelectedPaths: [], libraryActivePath: null }),

  setSearchCriteria: (criteria) =>
    set((state) => ({
      searchCriteria:
        typeof criteria === 'function' ? criteria(state.searchCriteria) : { ...state.searchCriteria, ...criteria },
    })),

  setSortCriteria: (criteria) =>
    set((state) => ({
      sortCriteria:
        typeof criteria === 'function' ? criteria(state.sortCriteria) : { ...state.sortCriteria, ...criteria },
    })),

  pushNavHistory: (item) =>
    set((state) => {
      const current = state.navHistory[state.navIndex];
      if (current && current.path === item.path && current.type === item.type) return state;

      const newHistory = withCurrentScroll(state).slice(0, state.navIndex + 1);
      newHistory.push(item);
      return { navHistory: newHistory, navIndex: newHistory.length - 1 };
    }),

  moveNavHistory: (index) => set((state) => ({ navHistory: withCurrentScroll(state), navIndex: index })),
}));

export const findAlbum = (items: Array<AlbumItem>, id: string): Album | null => {
  for (const item of items) {
    const found = item.type === 'album' ? (item.id === id ? item : null) : findAlbum(item.children, id);
    if (found) return found;
  }
  return null;
};

export const selectionWith = (path: string) => {
  const { multiSelectedPaths } = useLibraryStore.getState();
  return multiSelectedPaths.includes(path) ? multiSelectedPaths : [path];
};
