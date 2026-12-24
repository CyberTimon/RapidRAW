import { useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import debounce from 'lodash.debounce';
import { SearchCriteria, SearchMatches, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { systemViewId } from '../store/useNavigatorStore';
import { reviewKindOf, shownGroups, useReviewStore } from '../store/useReviewStore';
import { Invokes } from '../types/invokes';
import { ExifSortValues, FlagStatus, ImageFlag, SortDirection, ImageFile, RatingOperator } from '../types/library';
import { AppSettings, GroupingMode, LibraryViewMode } from '../types/settings';
import { buildImageGroups, GroupBadgeInfo, GroupId } from '../utils/imageGrouping';
import { compilePills } from '../utils/libraryFilter';
import { loadSortValues } from '../utils/thumbnails';

const SEARCH_DEBOUNCE_MS = 120;
const ALBUM_PREFIX = 'Album: ';

const withTyped = (terms: Array<string>, text: string) => {
  const typed = text.trim();
  return [...terms, typed && terms.length > 0 ? `(${typed})` : typed].filter(Boolean).join(' ');
};

export const serverQuery = ({ tags, text }: SearchCriteria) => withTyped(compilePills(tags).server, text);

const viewRule = ({ tags, text }: SearchCriteria) => withTyped(compilePills(tags).rule, text);

export const currentViewRule = () => viewRule(useLibraryStore.getState().searchCriteria);

interface SearchState {
  currentFolderPath: string | null;
  activeAlbumId: string | null;
  searchCriteria: SearchCriteria;
  searchMatches: SearchMatches | null;
}

type ViewSettings = Pick<AppSettings, 'grouping' | 'groupEditedFiles' | 'libraryViewMode'> | null | undefined;

const currentQuery = (state: SearchState) => serverQuery(state.searchCriteria);

const searchScopeKey = (libraryState: SearchState, appSettings: ViewSettings) => {
  const folder = libraryState.currentFolderPath;
  if (!folder) return null;
  if (folder.startsWith(ALBUM_PREFIX)) return `album:${libraryState.activeAlbumId ?? folder}`;
  return `${appSettings?.libraryViewMode === LibraryViewMode.Recursive ? 'tree' : 'folder'}:${folder}`;
};

const searchFilterOf = (libraryState: SearchState, appSettings: ViewSettings): Set<string> | null | undefined => {
  if (!currentQuery(libraryState)) return null;
  const answer = libraryState.searchMatches;
  return answer && answer.scope === searchScopeKey(libraryState, appSettings) ? answer.paths : undefined;
};

export const isSearchPending = (libraryState: SearchState, appSettings: ViewSettings) => {
  const query = currentQuery(libraryState);
  const scope = searchScopeKey(libraryState, appSettings);
  const answer = libraryState.searchMatches;
  return !!query && !!scope && (answer?.query !== query || answer.scope !== scope);
};

let searchGeneration = 0;
let answeredGeneration = 0;
let lastRequestKey: string | null = null;

const storeSearchAnswer = (generation: number, query: string, scope: string, paths: Set<string> | null) => {
  const state = useLibraryStore.getState();
  if (
    generation < answeredGeneration ||
    query !== currentQuery(state) ||
    scope !== searchScopeKey(state, useSettingsStore.getState().appSettings)
  )
    return;
  answeredGeneration = generation;
  state.setLibrary({ searchMatches: { query, scope, paths } });
};

export const runLibrarySearch = (): Promise<void> => {
  const generation = ++searchGeneration;
  const state = useLibraryStore.getState();
  const { currentFolderPath, imageList, isViewLoading, searchMatches, setLibrary } = state;
  const appSettings = useSettingsStore.getState().appSettings;
  const query = currentQuery(state);
  const scope = searchScopeKey(state, appSettings);
  if (!scope || !currentFolderPath) {
    if (searchMatches) setLibrary({ searchMatches: null });
    return Promise.resolve();
  }
  if (!query) {
    if (searchMatches?.query || searchMatches?.scope !== scope) storeSearchAnswer(generation, '', scope, null);
    return Promise.resolve();
  }
  const isAlbum = currentFolderPath.startsWith(ALBUM_PREFIX);
  if (isAlbum && isViewLoading) return Promise.resolve();
  const request =
    state.activeAlbumId === systemViewId('all')
      ? { library: true }
      : isAlbum
        ? { paths: imageList.map((image) => image.path) }
        : { folder: currentFolderPath, recursive: appSettings?.libraryViewMode === LibraryViewMode.Recursive };
  lastRequestKey = `${scope}\n${query}`;
  return invoke<Array<string>>(Invokes.LibraryQuery, { query, scope: request }).then(
    (paths) => storeSearchAnswer(generation, query, scope, new Set(paths)),
    (err) => {
      console.error('Library search failed:', err);
      storeSearchAnswer(generation, query, scope, null);
    },
  );
};

const scheduleLibrarySearch = debounce(runLibrarySearch, SEARCH_DEBOUNCE_MS, { maxWait: SEARCH_DEBOUNCE_MS * 4 });

export const refreshLibrarySearch = () => {
  const state = useLibraryStore.getState();
  const query = currentQuery(state);
  const scope = searchScopeKey(state, useSettingsStore.getState().appSettings);
  if (query && (state.searchMatches?.scope === scope || lastRequestKey === `${scope}\n${query}`)) {
    scheduleLibrarySearch();
  } else {
    scheduleLibrarySearch.cancel();
    runLibrarySearch();
  }
};

const nameCollator = new Intl.Collator(undefined, { numeric: true });

const EXIF_SORT_KEYS = new Set(['date_taken', 'iso', 'shutter_speed', 'aperture', 'focal_length']);
const NUMERIC_SORT_KEYS = new Set(['iso', 'shutter_speed', 'aperture', 'focal_length', 'rating']);
const NO_EXIF: Record<string, ExifSortValues> = {};

export const matchesRatingFilter = (rating: number, filter: number, operator: RatingOperator = 'gte') => {
  if (filter === -1) return rating === 0;
  if (filter <= 0) return true;
  if (operator === 'eq') return rating === filter;
  if (operator === 'lte') return rating <= filter;
  return rating >= filter;
};

export const matchesFlagFilter = (flag: ImageFlag | null, status: FlagStatus | undefined) => {
  if (status === FlagStatus.Picked) return flag === ImageFlag.Pick;
  if (status === FlagStatus.ExcludeRejected) return flag !== ImageFlag.Reject;
  if (status === FlagStatus.Rejected) return flag === ImageFlag.Reject;
  return true;
};

export const matchesColorFilter = (label: string | null | undefined, colors: Array<string> | undefined) => {
  if (!colors || colors.length === 0) return true;
  return label ? colors.includes(label) : colors.includes('none');
};

export interface GroupedLibrary {
  displayList: ImageFile[];
  badges: Map<GroupId, GroupBadgeInfo> | null;
}

interface FilterState extends SearchState {
  imageList: ImageFile[];
  imageRatings: Record<string, number>;
  pathFilter: Set<string> | null;
}

function filterLibrary(libraryState: FilterState, appSettings: ViewSettings): ImageFile[] {
  const { imageList, imageRatings, searchCriteria, pathFilter } = libraryState;

  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const isGroupingActive = groupingMode !== 'off';

  const { client } = compilePills(searchCriteria.tags);
  const matchesFilter = (image: ImageFile) => client.every((matches) => matches(image, imageRatings[image.path] || 0));

  const searchFilter = searchFilterOf(libraryState, appSettings);
  const matches: Set<string> | null = searchFilter === undefined ? new Set<string>() : searchFilter;

  let processedList = imageList.filter(
    (image: ImageFile) => (!pathFilter || pathFilter.has(image.path)) && matchesFilter(image),
  );
  let searchMatchingGroupIds: Set<string> | null = null;

  if (isGroupingActive) {
    const groupEditedFiles = appSettings?.groupEditedFiles ?? true;
    const groupingResult = buildImageGroups(processedList, groupingMode, groupEditedFiles);
    processedList = groupingResult.displayList;

    if (matches) {
      searchMatchingGroupIds = new Set<string>();
      for (const image of imageList) {
        if (image.group_id && matches.has(image.path)) searchMatchingGroupIds.add(image.group_id);
      }
    }
  }

  return !matches
    ? [...processedList]
    : processedList.filter((image: ImageFile) => {
        if (searchMatchingGroupIds && image.group_id && searchMatchingGroupIds.has(image.group_id)) return true;
        return matches.has(image.path);
      });
}

function computeGroupedLibrary(
  libraryState: any,
  settingsState: any,
  options: { includeBadges: boolean } = { includeBadges: true },
): GroupedLibrary {
  const { imageList, imageRatings, sortCriteria } = libraryState;
  const sortValues: Record<string, ExifSortValues> = libraryState.exifSortValues ?? NO_EXIF;
  const { appSettings } = settingsState;
  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const list = filterLibrary(libraryState, appSettings);
  const badges =
    groupingMode !== 'off' && options.includeBadges
      ? buildImageGroups(imageList, groupingMode, appSettings?.groupEditedFiles ?? true).badges
      : null;
  const reviewKind = reviewKindOf(libraryState.activeAlbumId);
  if (reviewKind) {
    const groups = shownGroups(useReviewStore.getState().groups[reviewKind], list);
    return { displayList: groups.flatMap(({ images }) => images), badges };
  }

  const getRatingSortValue = (image: ImageFile) =>
    image.flag === ImageFlag.Reject ? -1 : imageRatings[image.path] || 0;

  const { key, order } = sortCriteria;

  const getNumericSortValue = (image: ImageFile): number => {
    const values = sortValues[image.path];
    switch (key) {
      case 'iso':
        return values?.[1] ?? 0;
      case 'shutter_speed':
        return values?.[2] ?? 0;
      case 'aperture':
        return values?.[3] ?? 0;
      case 'focal_length':
        return values?.[4] ?? 0;
      case 'rating':
        return getRatingSortValue(image);
      default:
        return 0;
    }
  };

  const names = new Map<ImageFile, string>();
  const values = new Map<ImageFile, number>();
  const dates = new Map<ImageFile, string>();
  for (const image of list) {
    if (NUMERIC_SORT_KEYS.has(key)) values.set(image, getNumericSortValue(image));
    if (key === 'date_taken') dates.set(image, sortValues[image.path]?.[0] ?? '');
  }
  const nameOf = (image: ImageFile) => {
    let name = names.get(image);
    if (name === undefined) {
      const { path } = image;
      name = path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1) || path;
      names.set(image, name);
    }
    return name;
  };
  const compareNames = (a: ImageFile, b: ImageFile) => {
    const nameA = nameOf(a);
    const nameB = nameOf(b);
    return nameCollator.compare(nameA, nameB) || nameA.localeCompare(nameB);
  };

  list.sort((a, b) => {
    let comparison: number;

    switch (key) {
      case 'date_taken': {
        const dateA = dates.get(a)!;
        const dateB = dates.get(b)!;
        if (dateA !== dateB) comparison = dateA < dateB ? -1 : 1;
        else comparison = a.modified - b.modified;
        break;
      }
      case 'iso':
      case 'shutter_speed':
      case 'aperture':
      case 'focal_length':
      case 'rating':
        comparison = values.get(a)! - values.get(b)!;
        break;
      case 'date':
        comparison = a.modified - b.modified;
        break;
      case 'edited':
        comparison = a.is_edited === b.is_edited ? 0 : a.is_edited ? 1 : -1;
        break;
      default: {
        comparison = compareNames(a, b);
        break;
      }
    }

    if (comparison === 0 && key !== 'name') {
      return compareNames(a, b);
    }

    return order === SortDirection.Ascending ? comparison : -comparison;
  });

  return { displayList: list, badges };
}

export function computeSortedLibrary(libraryState: any, settingsState: any): ImageFile[] {
  return computeGroupedLibrary(libraryState, settingsState, { includeBadges: false }).displayList;
}

export function useSortedLibrary() {
  const imageList = useLibraryStore((state) => state.imageList);
  const imageRatings = useLibraryStore((state) => state.imageRatings);
  const searchCriteria = useLibraryStore((state) => state.searchCriteria);
  const searchMatches = useLibraryStore((state) => state.searchMatches);
  const pathFilter = useLibraryStore((state) => state.pathFilter);
  const sortCriteria = useLibraryStore((state) => state.sortCriteria);
  const currentFolderPath = useLibraryStore((state) => state.currentFolderPath);
  const activeAlbumId = useLibraryStore((state) => state.activeAlbumId);
  const reviewKind = reviewKindOf(activeAlbumId);
  const reviewGroups = useReviewStore((state) => (reviewKind ? state.groups[reviewKind] : null));
  const isViewLoading = useLibraryStore((state) => state.isViewLoading);
  const needsExif = useLibraryStore((state) => EXIF_SORT_KEYS.has(state.sortCriteria.key));
  const exifSortValues = useLibraryStore((state) => (needsExif ? state.exifSortValues : NO_EXIF));

  const grouping = useSettingsStore((state) => state.appSettings?.grouping);
  const groupEditedFiles = useSettingsStore((state) => state.appSettings?.groupEditedFiles ?? true);
  const libraryViewMode = useSettingsStore((state) => state.appSettings?.libraryViewMode);
  const viewSettings = useMemo(
    () => ({ grouping, groupEditedFiles, libraryViewMode }),
    [grouping, groupEditedFiles, libraryViewMode],
  );

  const groupingMode: GroupingMode = grouping ?? 'off';
  const searchQuery = serverQuery(searchCriteria);

  useEffect(() => {
    refreshLibrarySearch();
  }, [searchQuery, currentFolderPath, activeAlbumId, libraryViewMode, isViewLoading, imageList, imageRatings]);

  useEffect(() => () => scheduleLibrarySearch.cancel(), []);

  useEffect(() => {
    if (needsExif) void loadSortValues(imageList.map((image) => image.path));
  }, [needsExif, imageList]);

  const displayList = useMemo(() => {
    return computeGroupedLibrary(
      {
        imageList,
        imageRatings,
        searchCriteria,
        searchMatches,
        pathFilter,
        currentFolderPath,
        activeAlbumId,
        sortCriteria,
        exifSortValues,
      },
      { appSettings: viewSettings },
      { includeBadges: false },
    ).displayList;
  }, [
    imageList,
    sortCriteria,
    imageRatings,
    searchCriteria,
    searchMatches,
    pathFilter,
    currentFolderPath,
    activeAlbumId,
    reviewGroups,
    viewSettings,
    exifSortValues,
  ]);

  const groups = useMemo(
    () => (groupingMode !== 'off' ? buildImageGroups(imageList, groupingMode, groupEditedFiles) : null),
    [imageList, groupingMode, groupEditedFiles],
  );
  const badges = groups?.badges ?? null;
  const total = useMemo(() => {
    const list = groups ? groups.displayList : imageList;
    if (!reviewKind) return list.length;
    return shownGroups(reviewGroups, list).reduce((sum, { images }) => sum + images.length, 0);
  }, [groups, imageList, reviewKind, reviewGroups]);

  return useMemo(() => ({ displayList, badges, total }), [displayList, badges, total]);
}
