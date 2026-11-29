import { useMemo } from 'react';
import { create } from 'zustand';
import { FlagStatus, RatingOperator, SortDirection } from '../../../types/library';
import { MediaKind, MediaPoolTileSize, MediaPoolView, VideoProject } from '../../../types/video';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { currentProjectPath, getVideo, useCurrentProjectPath, useVideoStore } from '../../../store/useVideoStore';
import { showPanel } from '../../../store/useUIStore';
import { Panel } from '../../../types/ui';
import { binOfMedia, findBin } from '../../../utils/video/bins';
import { locateItem } from '../../../utils/video/model';

export interface PoolFilters {
  show: 'all' | 'unused';
  kind: MediaKind | 'all';
  rating: number;
  ratingOperator: RatingOperator;
  flag: FlagStatus;
  colors: Array<string>;
}

export interface PoolSelection {
  ids: Array<string>;
  anchor: string | null;
}

export interface PoolDraft {
  parent: string | null;
  media: Array<string>;
}

interface PoolViewState {
  filters: PoolFilters;
  locations: Record<string, string>;
  collapsed: Record<string, true>;
  selection: PoolSelection | null;
  reveal: string | null;
  draft: PoolDraft | null;
  renaming: string | null;
}

export const DEFAULT_POOL_VIEW: MediaPoolView = {
  sort: 'imported',
  order: SortDirection.Ascending,
  group: 'none',
  size: 'medium',
};

export const DEFAULT_POOL_FILTERS: PoolFilters = {
  show: 'all',
  kind: 'all',
  rating: 0,
  ratingOperator: 'gte',
  flag: FlagStatus.All,
  colors: [],
};

export const TILE_WIDTHS: Record<MediaPoolTileSize, number> = { small: 72, medium: 96, large: 144 };

export const isPoolFiltered = (filters: PoolFilters) =>
  filters.show !== 'all' ||
  filters.kind !== 'all' ||
  filters.rating !== 0 ||
  filters.flag !== FlagStatus.All ||
  filters.colors.length > 0;

export const usePoolView = create<PoolViewState>(() => ({
  filters: DEFAULT_POOL_FILTERS,
  locations: {},
  collapsed: {},
  selection: null,
  reveal: null,
  draft: null,
  renaming: null,
}));

useVideoStore.subscribe(({ project }, prev) => {
  if (project?.id !== prev.project?.id) {
    usePoolView.setState({ selection: null, reveal: null });
    return;
  }
  const { selection } = usePoolView.getState();
  if (!project || !selection || project.media === prev.project?.media) return;
  const present = new Set(project.media.map((media) => media.id));
  const ids = selection.ids.filter((id) => present.has(id));
  if (ids.length !== selection.ids.length) setPoolSelection({ ...selection, ids });
});

export const setPoolFilters = (patch: Partial<PoolFilters>) =>
  usePoolView.setState((state) => ({ filters: { ...state.filters, ...patch } }));

export const resetPoolFilters = () =>
  usePoolView.setState((state) => ({
    filters: { ...DEFAULT_POOL_FILTERS, ratingOperator: state.filters.ratingOperator },
  }));

export const usePoolSettings = () => {
  const stored = useSettingsStore((state) => state.appSettings?.videoMediaPool);
  return useMemo<MediaPoolView>(() => ({ ...DEFAULT_POOL_VIEW, ...stored }), [stored]);
};

export const updatePoolSettings = (patch: Partial<MediaPoolView>) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  void handleSettingsChange({ ...appSettings, videoMediaPool: { ...appSettings.videoMediaPool, ...patch } });
};

export const useCurrentBin = () => {
  const path = useCurrentProjectPath();
  const stored = usePoolView((state) => (path ? (state.locations[path] ?? null) : null));
  return useVideoStore((state) => (findBin(state.project, stored) ? stored : null));
};

export const currentPoolBin = () => {
  const path = currentProjectPath();
  const stored = path ? usePoolView.getState().locations[path] : null;
  return stored && findBin(getVideo().project, stored) ? stored : null;
};

export const openBin = (id: string | null) => {
  const path = currentProjectPath();
  if (!path) return;
  usePoolView.setState((state) => {
    const { [path]: _previous, ...rest } = state.locations;
    return { locations: id ? { ...rest, [path]: id } : rest, draft: null, renaming: null, selection: null };
  });
};

export const expandGroup = (key: string) =>
  usePoolView.setState((state) => {
    if (!state.collapsed[key]) return state;
    const { [key]: _expanded, ...rest } = state.collapsed;
    return { collapsed: rest };
  });

export const toggleGroup = (key: string) =>
  usePoolView.setState((state) => {
    const { [key]: wasCollapsed, ...rest } = state.collapsed;
    return { collapsed: wasCollapsed ? rest : { ...rest, [key]: true } };
  });

export const setPoolSelection = (selection: PoolSelection | null) =>
  usePoolView.setState({ selection: selection && selection.ids.length > 0 ? selection : null });

export const selectedPoolMedia = () => usePoolView.getState().selection?.ids ?? [];

let visibleMedia: Array<string> = [];

export const setVisiblePoolMedia = (ids: Array<string>) => {
  visibleMedia = ids;
};

export const visiblePoolMedia = () => visibleMedia;

export const selectAllPoolMedia = () => {
  const selected = new Set(selectedPoolMedia());
  const all = visibleMedia.length > 0 && visibleMedia.every((id) => selected.has(id));
  setPoolSelection(all ? null : { ids: visibleMedia, anchor: visibleMedia[0] ?? null });
};

const focusedElement = () => (document.activeElement instanceof HTMLElement ? document.activeElement : null);

let poolActive = false;

const trackPoolFocus = ({ target }: Event) => {
  if (!(target instanceof Element) || target.closest('[role="menu"]')) return;
  poolActive = target.closest('[data-media-pool]') !== null;
};

document.addEventListener('pointerdown', trackPoolFocus, true);
document.addEventListener('focusin', trackPoolFocus, true);

export const isPoolFocused = () => poolActive;

export const focusedPoolMedia = () => {
  const id = focusedElement()?.closest<HTMLElement>('[data-media-id]')?.dataset.mediaId;
  return id && getVideo().project?.media.some((media) => media.id === id) ? id : null;
};

export const leavePool = () => {
  if (!poolActive) return;
  poolActive = false;
  if (focusedElement()?.closest('[data-media-pool]')) focusedElement()?.blur();
};

export const escapePoolSelection = () => {
  if (!isPoolFocused() || !usePoolView.getState().selection) return false;
  setPoolSelection(null);
  return true;
};

export const revealMedia = (id: string) => {
  const project = getVideo().project;
  const media = project?.media.find((entry) => entry.id === id);
  if (!project || !media) return;
  showPanel(Panel.MediaPool);
  openBin(binOfMedia(project, media));
  poolActive = true;
  usePoolView.setState({ selection: { ids: [id], anchor: id }, reveal: id });
};

export const endReveal = () => usePoolView.setState({ reveal: null });

export const startNewBin = (parent: string | null, media: Array<string> = []) =>
  usePoolView.setState({ draft: { parent, media }, renaming: null });

export const endNewBin = () => usePoolView.setState({ draft: null });

export const setRenamingBin = (renaming: string | null) => usePoolView.setState({ renaming, draft: null });

let selectedMediaCache: { project: VideoProject | null; selection: Array<string>; ids: Array<string> } = {
  project: null,
  selection: [],
  ids: [],
};

const selectedMediaIds = (project: VideoProject | null, selection: Array<string>) => {
  if (project !== selectedMediaCache.project || selection !== selectedMediaCache.selection) {
    const ids = project
      ? selection.flatMap((id) => {
          const item = locateItem(project, id)?.item;
          return item && 'media' in item ? [item.media] : [];
        })
      : [];
    selectedMediaCache = { project, selection, ids };
  }
  return selectedMediaCache.ids;
};

export const selectedMediaPaths = (): Array<string> => {
  const { project, selection } = getVideo();
  if (!project) return [];
  const ids = new Set(isPoolFocused() ? selectedPoolMedia() : selectedMediaIds(project, selection));
  return project.media.filter((media) => ids.has(media.id) && media.kind !== 'sequence').map((media) => media.path);
};
