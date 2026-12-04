import { create } from 'zustand';
import {
  FilterCriteria,
  ImageFile,
  RawStatus,
  SortCriteria,
  SortDirection,
  Album,
  AlbumItem,
  ColumnWidths,
} from '../types/library';
import { Adjustments, INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { ScopeFlags, SourceView } from '../utils/imageFlags';

export interface NavHistoryItem {
  type: 'folder' | 'album';
  path: string;
  albumName?: string;
  images?: string[];
  flagView?: SourceView | null;
}

interface SearchCriteria {
  tags: string[];
  text: string;
  mode: 'AND' | 'OR';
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
  multiSelectedPaths: Array<string>;
  selectionAnchorPath: string | null;
  libraryActivePath: string | null;
  libraryActiveAdjustments: Adjustments;

  // Sidebar source view: shows only images with this flag or color label from the current folder and its
  // subfolders, or album.
  flagView: SourceView | null;
  // Flagged and color-labelled images in the current folder and its subfolders; null until they have been scanned.
  scopeFlags: ScopeFlags | null;

  // Sorting & Filtering
  sortCriteria: SortCriteria;
  filterCriteria: FilterCriteria;
  searchCriteria: SearchCriteria;

  // UI State specific to the Library View
  isTreeLoading: boolean;
  isViewLoading: boolean;
  libraryScrollTop: number;
  listColumnWidths: ColumnWidths;
  libraryGridRows: Array<Array<{ path: string; center: number }>>;

  // Navigation History
  navHistory: NavHistoryItem[];
  navIndex: number;

  // Actions
  setLibrary: (updater: Partial<LibraryState> | ((state: LibraryState) => Partial<LibraryState>)) => void;
  clearSelection: () => void;
  setFilterCriteria: (criteria: Partial<FilterCriteria> | ((prev: FilterCriteria) => FilterCriteria)) => void;
  setSearchCriteria: (criteria: Partial<SearchCriteria> | ((prev: SearchCriteria) => SearchCriteria)) => void;
  setSortCriteria: (criteria: Partial<SortCriteria> | ((prev: SortCriteria) => SortCriteria)) => void;
  pushNavHistory: (item: NavHistoryItem) => void;
}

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
  multiSelectedPaths: [],
  selectionAnchorPath: null,
  libraryActivePath: null,
  libraryActiveAdjustments: INITIAL_ADJUSTMENTS,

  flagView: null,
  scopeFlags: null,

  sortCriteria: { key: 'name', order: SortDirection.Ascending },
  filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
  searchCriteria: { tags: [], text: '', mode: 'OR' },

  isTreeLoading: false,
  isViewLoading: false,
  libraryScrollTop: 0,
  libraryGridRows: [],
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

  setFilterCriteria: (criteria) =>
    set((state) => ({
      filterCriteria:
        typeof criteria === 'function' ? criteria(state.filterCriteria) : { ...state.filterCriteria, ...criteria },
    })),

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
      if (
        current &&
        current.path === item.path &&
        current.type === item.type &&
        (current.flagView ?? null) === (item.flagView ?? null)
      ) {
        return state;
      }

      const newHistory = state.navHistory.slice(0, state.navIndex + 1);
      newHistory.push(item);
      return { navHistory: newHistory, navIndex: newHistory.length - 1 };
    }),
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
