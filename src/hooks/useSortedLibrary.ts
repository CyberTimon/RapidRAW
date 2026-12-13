import { useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import debounce from 'lodash.debounce';
import { SearchCriteria, SearchMatches, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { systemViewId } from '../store/useNavigatorStore';
import { Invokes } from '../types/invokes';
import { FlagStatus, ImageFlag, SortDirection, ImageFile, RatingOperator } from '../types/library';
import { AppSettings, GroupingMode, LibraryViewMode } from '../types/settings';
import { buildImageGroups, GroupBadgeInfo, GroupId } from '../utils/imageGrouping';
import { compilePills } from '../utils/libraryFilter';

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

const parseShutter = (val: string | undefined): number => {
  if (!val) return 0;
  const cleanVal = val.replace(/s/i, '').trim();
  const parts = cleanVal.split('/');
  if (parts.length === 2) {
    const num = parseFloat(parts[0]);
    const den = parseFloat(parts[1]);
    return den !== 0 ? num / den : 0;
  }
  const numVal = parseFloat(cleanVal);
  return isNaN(numVal) ? 0 : numVal;
};

const parseAperture = (val: string | undefined): number => {
  if (!val) return 0;
  const match = val.match(/(\d+(\.\d+)?)/);
  const numVal = match ? parseFloat(match[0]) : 0;
  return isNaN(numVal) ? 0 : numVal;
};

const parseFocalLength = (val: string | undefined): number => {
  if (!val) return 0;
  const match = val.match(/(\d+(\.\d+)?)/);
  if (!match) return 0;
  const numVal = parseFloat(match[0]);
  return isNaN(numVal) ? 0 : numVal;
};

const nameCollator = new Intl.Collator(undefined, { numeric: true });

const normalizeExifDate = (val: string | undefined): string =>
  val ? val.trim().replace(/^(\d{4})[:-](\d{2})[:-](\d{2})[T ]?/, '$1-$2-$3 ') : '';

const EXIF_SORT_KEYS = new Set(['date_taken', 'iso', 'shutter_speed', 'aperture', 'focal_length']);
const NO_EXIF: Record<string, Record<string, string>> = {};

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
  const exifByPath: Record<string, Record<string, string>> = libraryState.exifByPath ?? NO_EXIF;
  const { appSettings } = settingsState;
  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const list = filterLibrary(libraryState, appSettings);

  const getRatingSortValue = (image: ImageFile) =>
    image.flag === ImageFlag.Reject ? -1 : imageRatings[image.path] || 0;

  const { key, order } = sortCriteria;

  const getNumericSortValue = (image: ImageFile): number => {
    const exif = exifByPath[image.path];
    switch (key) {
      case 'iso':
        return parseInt(exif?.PhotographicSensitivity || exif?.ISOSpeedRatings || '0', 10) || 0;
      case 'shutter_speed':
        return parseShutter(exif?.ExposureTime);
      case 'aperture':
        return parseAperture(exif?.FNumber);
      case 'focal_length':
        return parseFocalLength(exif?.FocalLength);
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
    names.set(image, image.path.split(/[\\/]/).pop() || image.path);
    values.set(image, getNumericSortValue(image));
    if (key === 'date_taken') dates.set(image, normalizeExifDate(exifByPath[image.path]?.DateTimeOriginal));
  }
  const compareNames = (a: ImageFile, b: ImageFile) => {
    const nameA = names.get(a)!;
    const nameB = names.get(b)!;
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

  const badges =
    groupingMode !== 'off' && options.includeBadges
      ? buildImageGroups(imageList, groupingMode, appSettings?.groupEditedFiles ?? true).badges
      : null;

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
  const isViewLoading = useLibraryStore((state) => state.isViewLoading);
  const needsExif = useLibraryStore((state) => EXIF_SORT_KEYS.has(state.sortCriteria.key));
  const exifByPath = useLibraryStore((state) => (needsExif ? state.exifByPath : NO_EXIF));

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
        exifByPath,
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
    viewSettings,
    exifByPath,
  ]);

  const groups = useMemo(
    () => (groupingMode !== 'off' ? buildImageGroups(imageList, groupingMode, groupEditedFiles) : null),
    [imageList, groupingMode, groupEditedFiles],
  );
  const badges = groups?.badges ?? null;
  const total = groups ? groups.displayList.length : imageList.length;

  return useMemo(() => ({ displayList, badges, total }), [displayList, badges, total]);
}
