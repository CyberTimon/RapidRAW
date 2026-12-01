import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
  type PointerEvent,
} from 'react';
import { List, useListCallbackRef } from 'react-window';
import { useDndMonitor, useDroppable } from '@dnd-kit/core';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import {
  BetweenHorizontalStart,
  FileEdit,
  Folder,
  FolderInput,
  FolderOpen,
  FolderPlus,
  FolderRoot,
  FolderSearch,
  FlagOff,
  FlagTriangleLeft,
  FlagTriangleRight,
  Gauge,
  Import,
  LocateFixed,
  Plus,
  Replace,
  Trash2,
} from 'lucide-react';
import Button from '../../ui/Button';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { Option, OPTION_SEPARATOR } from '../../../types/ui';
import { MediaRef, VideoProject } from '../../../types/video';
import { benefitsFromProxy, createProxies } from '../../../store/videoJobs';
import { useProxyStateMap, useProxyStates } from '../../../store/videoProxies';
import {
  addMediaToProject,
  editProject,
  getVideo,
  isMediaCandidate,
  useVideoStore,
} from '../../../store/useVideoStore';
import { editMediaAtPlayhead } from '../../../store/videoEditing';
import {
  BinScope,
  binOfMedia,
  binPath,
  binsOf,
  createBin,
  deleteBin,
  findBin,
  moveMediaToBin,
  renameBin,
  uniqueBinName,
} from '../../../utils/video/bins';
import { useFileDropTarget } from '../FileDropTarget';
import { draggedPaths } from '../timeline/drop';
import { EmptyState } from './MediaTile';
import {
  clearMediaRange,
  locateMedia,
  markMediaRange,
  mediaName,
  removeUnusedMedia,
  revealInTimeline,
  revealPath,
  timelineUses,
  unusedMedia,
  usedMediaIds,
  useMissingMedia,
} from './media';
import PoolPath from './PoolPath';
import { BIN_TARGET, dropOnBin, dropOnPool, isPoolMediaDrag } from './poolDrag';
import { buildPoolContent, groupOf } from './poolEntries';
import { flagMedia, labelMedia, rateMedia, usePoolMetadata } from './poolMetadata';
import { colorLabelMenu, flagMenu, ratingMenu } from '../../../utils/metadataMenus';
import {
  GAP_X,
  GAP_Y,
  NAME_HEIGHT,
  PoolGridRow,
  PoolRow,
  PoolRowContext,
  ROW_PADDING_LEFT,
  ROW_PADDING_RIGHT,
  SCROLLBAR_WIDTH,
  layoutRows,
  poolRowKey,
  rowHeightOf,
} from './PoolRows';
import {
  TILE_WIDTHS,
  currentPoolBin,
  endNewBin,
  endReveal,
  expandGroup,
  isPoolFiltered,
  leavePool,
  openBin,
  resetPoolFilters,
  setPoolSelection,
  setRenamingBin,
  setVisiblePoolMedia,
  startNewBin,
  toggleGroup,
  useCurrentBin,
  usePoolSettings,
  usePoolView,
  selectedMediaPaths,
  visiblePoolMedia,
} from './poolView';

interface ProjectMediaProps {
  query: string;
  onImport(): void;
}

const NO_MEDIA: Array<MediaRef> = [];
const NO_IDS: Array<string> = [];
const PATH_SEPARATOR = ' › ';
const LIST_STYLE = { height: '100%', scrollbarGutter: 'stable' } as const;
const SCROLL_RETRIES = 4;
const POOL_ITEM = '[data-media-id], button, input, [role="button"]';

const rowIndexOf = (rows: Array<PoolRow>, mediaId: string) =>
  rows.findIndex(
    (row) => row.type === 'tiles' && row.tiles.some((tile) => tile.type === 'media' && tile.media.id === mediaId),
  );

const mediaById = (id: string) => getVideo().project?.media.find((media) => media.id === id) ?? null;

const NO_USE: ReadonlySet<string> = new Set();
let usedCache = NO_USE;

const stableUsedMedia = ({ project }: { project: VideoProject | null }) => {
  const next = project ? usedMediaIds(project) : NO_USE;
  if (next !== usedCache && (next.size !== usedCache.size || [...next].some((id) => !usedCache.has(id))))
    usedCache = next;
  return usedCache;
};

const binLabel = (project: BinScope, id: string) =>
  binPath(project, id)
    .map((bin) => bin.name)
    .join(PATH_SEPARATOR);

const editBins = (update: (project: VideoProject) => VideoProject) => editProject(update, undefined, false);

export default function ProjectMedia({ query, onImport }: ProjectMediaProps) {
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const media = useVideoStore((state) => state.project?.media ?? NO_MEDIA);
  const bins = useVideoStore((state) => state.project?.bins);
  const used = useVideoStore(stableUsedMedia);
  const library = useMemo(() => ({ media, bins }), [media, bins]);
  const info = useVideoStore((state) => state.media);
  const selectedIds = usePoolView((state) => state.selection?.ids ?? NO_IDS);
  const anchor = usePoolView((state) => state.selection?.anchor ?? null);
  const reveal = usePoolView((state) => state.reveal);
  const filters = usePoolView((state) => state.filters);
  const collapsed = usePoolView((state) => state.collapsed);
  const draft = usePoolView((state) => state.draft);
  const renaming = usePoolView((state) => state.renaming);
  const view = usePoolSettings();
  const location = useCurrentBin();
  const { files, captured } = usePoolMetadata(media, view.sort === 'date');
  const paths = useMemo(() => media.map((entry) => entry.path), [media]);
  const isMissing = useMissingMedia(paths);
  const isMissingRef = useRef(isMissing);
  isMissingRef.current = isMissing;
  const proxies = useProxyStateMap();
  const frameRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [listHandle, setListHandle] = useListCallbackRef();
  const { setNodeRef, isOver, active } = useDroppable({
    id: 'video-media-pool',
    data: { type: 'video-media-pool' },
  });
  const isFileTarget = useFileDropTarget((state) => state.target === 'pool');
  const dragged =
    isOver && active?.data.current?.type === 'library-image' && !isPoolMediaDrag(active) ? active.data.current : null;
  const isDropTarget = isFileTarget || (!!dragged && draggedPaths(dragged.path, dragged.paths).some(isMediaCandidate));
  const searching = query.length > 0;

  const selected = useMemo(() => new Set(selectedIds), [selectedIds]);

  const content = useMemo(
    () =>
      buildPoolContent({
        project: library,
        location,
        query,
        filters,
        view,
        used,
        files,
        captured,
        info,
        collapsed,
        hasDraft: !!draft && !searching,
      }),
    [library, location, query, filters, view, used, files, captured, info, collapsed, draft, searching],
  );

  const visibleMedia = useMemo(
    () => content.blocks.flatMap((block) => block.tiles.flatMap((tile) => (tile.type === 'media' ? [tile.media] : []))),
    [content],
  );
  useEffect(() => {
    setVisiblePoolMedia(visibleMedia.map((entry) => entry.id));
    return () => setVisiblePoolMedia(NO_IDS);
  }, [visibleMedia]);

  useEffect(() => leavePool, []);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;

  const dragPaths = useMemo(() => {
    const chosen = visibleMedia.filter((entry) => selected.has(entry.id)).map((entry) => entry.path);
    return chosen.length > 1 ? chosen : undefined;
  }, [visibleMedia, selected]);

  const tooltips = useMemo(() => {
    if (!searching || binsOf(library).length === 0) return null;
    return new Map(
      visibleMedia.flatMap((entry) => {
        const bin = binOfMedia(library, entry);
        return bin ? [[entry.id, `${binLabel(library, bin)}${PATH_SEPARATOR}${mediaName(entry)}`] as const] : [];
      }),
    );
  }, [searching, library, visibleMedia]);

  const draftName = useMemo(
    () => (draft ? uniqueBinName(library, draft.parent, t('video.mediaPool.newBin')) : ''),
    [draft, library, t],
  );

  useLayoutEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const observer = new ResizeObserver(([entry]) => setWidth(Math.round(entry.contentRect.width)));
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);

  const tileWidthMin = TILE_WIDTHS[view.size];
  const innerWidth = Math.max(0, width - SCROLLBAR_WIDTH - ROW_PADDING_LEFT - ROW_PADDING_RIGHT);
  const columns = Math.max(1, Math.floor((innerWidth + GAP_X) / (tileWidthMin + GAP_X)));
  const tileWidth = (innerWidth - GAP_X * (columns - 1)) / columns;
  const tileRowHeight = Math.ceil((tileWidth * 9) / 16 + NAME_HEIGHT + GAP_Y);

  const rows = useMemo(() => layoutRows(content.blocks, columns), [content, columns]);
  const rowHeight = useCallback((index: number) => rowHeightOf(rows[index], tileRowHeight), [rows, tileRowHeight]);

  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  const pendingScroll = useRef<{ id: string; tries: number } | null>(null);

  const focusTile = useCallback((id: string) => {
    const tile = frameRef.current?.querySelector<HTMLElement>(`[data-media-id="${CSS.escape(id)}"]`);
    if (!tile) return false;
    tile.focus();
    pendingScroll.current = null;
    return true;
  }, []);

  useEffect(() => {
    if (!reveal || searching) return;
    const index = rowIndexOf(rows, reveal);
    if (index < 0) {
      const entry = mediaById(reveal);
      if (!entry) return;
      if (isPoolFiltered(filters)) resetPoolFilters();
      else if (view.group !== 'none') expandGroup(groupOf(view, entry).key);
      return;
    }
    if (!listHandle) return;
    endReveal();
    pendingScroll.current = { id: reveal, tries: 0 };
    listHandle.scrollToRow({ index, align: 'auto' });
    requestAnimationFrame(() => focusTile(reveal));
  }, [reveal, rows, listHandle, searching, filters, view, focusTile]);

  const handleRowsRendered = useCallback(
    ({ startIndex, stopIndex }: { startIndex: number; stopIndex: number }) => {
      const pending = pendingScroll.current;
      if (!pending || !listHandle) return;
      const index = rowIndexOf(rowsRef.current, pending.id);
      if (index >= startIndex && index <= stopIndex && focusTile(pending.id)) return;
      if (index < 0 || pending.tries >= SCROLL_RETRIES) {
        pendingScroll.current = null;
        return;
      }
      pending.tries += 1;
      listHandle.scrollToRow({ index, align: 'auto' });
    },
    [listHandle, focusTile],
  );

  useEffect(() => {
    if (draft && listHandle) listHandle.scrollToRow({ index: 0 });
  }, [draft, listHandle]);

  useDndMonitor({
    onDragEnd: ({ active: source, over }) => {
      const target = over?.data.current;
      if (target?.type === BIN_TARGET) dropOnBin(source, target.bin);
      else if (target?.type === 'video-media-pool') dropOnPool(source, currentPoolBin());
    },
  });

  const targetsOf = useCallback((id: string) => {
    const chosen = selectedRef.current;
    if (chosen.size < 2 || !chosen.has(id)) return [id];
    const visible = visiblePoolMedia().filter((entry) => chosen.has(entry));
    return visible.length > 1 ? visible : [id];
  }, []);

  const handleSelect = useCallback((id: string, event: MouseEvent) => {
    if (event.detail > 1) return;
    const pool = usePoolView.getState().selection;
    const chosen = pool?.ids ?? NO_IDS;
    const additive = event.metaKey || event.ctrlKey;
    if (event.shiftKey) {
      const anchor = pool?.anchor ?? chosen[0] ?? null;
      const order = visiblePoolMedia();
      const from = anchor ? order.indexOf(anchor) : -1;
      const to = order.indexOf(id);
      if (from >= 0 && to >= 0) {
        const range = order.slice(Math.min(from, to), Math.max(from, to) + 1);
        setPoolSelection({ ids: additive ? [...new Set([...chosen, ...range])] : range, anchor });
        return;
      }
    }
    if (additive) {
      const ids = chosen.includes(id) ? chosen.filter((entry) => entry !== id) : [...chosen, id];
      setPoolSelection({ ids, anchor: id });
      return;
    }
    setPoolSelection({ ids: [id], anchor: id });
  }, []);

  const handleActivate = useCallback((_id: string, path: string) => {
    leavePool();
    void addMediaToProject([path], { time: getVideo().playhead });
  }, []);

  const handleLocate = useCallback((id: string) => {
    const entry = mediaById(id);
    if (entry) void locateMedia(entry);
  }, []);

  const handleAdd = useCallback((path: string) => {
    leavePool();
    void addMediaToProject([path]);
  }, []);

  const handleOpenBin = useCallback((id: string | null) => openBin(id), []);

  const handleBinName = useCallback(
    (id: string | null, name: string | null) => {
      if (id === null) {
        const pending = usePoolView.getState().draft;
        endNewBin();
        if (!pending || name === null) return;
        editBins((current) => {
          const parent = findBin(current, pending.parent) ? pending.parent : null;
          const [next, bin] = createBin(
            current,
            uniqueBinName(current, parent, name || t('video.mediaPool.newBin')),
            parent,
          );
          return pending.media.length > 0 ? moveMediaToBin(next, pending.media, bin.id) : next;
        });
        return;
      }
      setRenamingBin(null);
      if (name) editBins((current) => renameBin(current, id, name));
    },
    [t],
  );

  const moveToBinMenu = useCallback(
    (ids: Array<string>): Array<Option> => {
      const current = getVideo().project;
      if (!current) return [];
      const moving = current.media.filter((entry) => ids.includes(entry.id));
      const homes = new Set(moving.map((entry) => binOfMedia(current, entry)));
      const home = homes.size === 1 ? [...homes][0] : undefined;
      const move = (bin: string | null) => editBins((next) => moveMediaToBin(next, ids, bin));
      const bins = binsOf(current)
        .map((bin) => ({ id: bin.id, label: binLabel(current, bin.id) }))
        .sort((a, b) => a.label.localeCompare(b.label, undefined, { numeric: true }));
      return [
        { label: t('video.project.media'), icon: FolderRoot, disabled: home === null, onClick: () => move(null) },
        ...(bins.length > 0 ? [{ type: OPTION_SEPARATOR }] : []),
        ...bins.map((bin) => ({
          label: bin.label,
          icon: Folder,
          disabled: home === bin.id,
          onClick: () => move(bin.id),
        })),
        ...(searching
          ? []
          : [
              { type: OPTION_SEPARATOR },
              {
                label: t('video.mediaPool.newBin'),
                icon: FolderPlus,
                onClick: () => startNewBin(currentPoolBin(), ids),
              },
            ]),
      ];
    },
    [searching, t],
  );

  const handleMenu = useCallback(
    (event: MouseEvent, id: string, missing: boolean) => {
      event.preventDefault();
      event.stopPropagation();
      const current = getVideo().project;
      const entry = mediaById(id);
      if (!current || !entry) return;
      const targets = targetsOf(id).flatMap((target) => {
        const found = mediaById(target);
        return found ? [found] : [];
      });
      const present = targets.filter((target) => !isMissingRef.current(target.path));
      const rated = present.filter((target) => target.kind !== 'sequence').map((target) => target.path);
      const selectedPaths = new Set(selectedMediaPaths());
      const keysAct = rated.length === selectedPaths.size && rated.every((path) => selectedPaths.has(path));
      const ids = targets.map((target) => target.id);
      const proxyable = present.filter(
        (target) =>
          target.kind === 'video' &&
          benefitsFromProxy(getVideo().media[target.path]) &&
          (useProxyStates.getState().states[target.path]?.state ?? 'none') === 'none',
      );
      const offersProxies = targets.some(
        (target) => target.kind === 'video' && benefitsFromProxy(getVideo().media[target.path]),
      );
      const rect = event.currentTarget.getBoundingClientRect();
      const fraction = rect.width > 0 ? Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width)) : 0;
      showContextMenu(event.clientX, event.clientY, [
        ...(missing
          ? [
              { label: t('video.mediaPool.locate'), icon: FolderSearch, onClick: () => void locateMedia(entry) },
              { type: OPTION_SEPARATOR },
            ]
          : []),
        {
          label: t('video.mediaPool.revealInTimeline'),
          icon: LocateFixed,
          disabled: timelineUses(current, ids).length === 0,
          onClick: () => revealInTimeline(ids),
        },
        { type: OPTION_SEPARATOR },
        {
          label: t('video.mediaPool.addToTimeline'),
          icon: Plus,
          disabled: present.length === 0,
          onClick: () => void addMediaToProject(present.map((target) => target.path)),
        },
        {
          label: t('video.mediaPool.insertAtPlayhead'),
          icon: BetweenHorizontalStart,
          disabled: missing,
          onClick: () => void editMediaAtPlayhead(id, 'insert'),
          shortcut: 'video_insert',
        },
        {
          label: t('video.mediaPool.overwriteAtPlayhead'),
          icon: Replace,
          disabled: missing,
          onClick: () => void editMediaAtPlayhead(id, 'overwrite'),
          shortcut: 'video_overwrite',
        },
        ...(entry.kind !== 'image'
          ? [
              { type: OPTION_SEPARATOR },
              {
                icon: FlagTriangleRight,
                label: t('video.timeline.setIn'),
                disabled: missing,
                onClick: () => markMediaRange(entry, 'start', fraction),
                shortcut: 'video_set_in',
              },
              {
                icon: FlagTriangleLeft,
                label: t('video.timeline.setOut'),
                disabled: missing,
                onClick: () => markMediaRange(entry, 'end', fraction),
                shortcut: 'video_set_out',
              },
              {
                icon: FlagOff,
                label: t('video.timeline.clearRange'),
                disabled: !entry.range,
                onClick: () => clearMediaRange(entry),
                shortcut: 'video_clear_range',
              },
            ]
          : []),
        ...(rated.length > 0
          ? [
              { type: OPTION_SEPARATOR },
              ratingMenu(t, (rating) => rateMedia(rated, rating), keysAct),
              flagMenu(t, (flag) => flagMedia(rated, flag), keysAct),
              colorLabelMenu(t, (color) => void labelMedia(rated, color), false),
            ]
          : []),
        { type: OPTION_SEPARATOR },
        {
          label: t('video.mediaPool.moveToBin'),
          icon: FolderInput,
          submenu: moveToBinMenu(ids),
        },
        { type: OPTION_SEPARATOR },
        ...(offersProxies
          ? [
              {
                label: t('video.proxies.create'),
                icon: Gauge,
                disabled: proxyable.length === 0,
                onClick: () => void createProxies(proxyable.map((target) => target.path)),
              },
            ]
          : []),
        ...(entry.kind === 'sequence'
          ? []
          : [
              {
                label: t('contextMenus.thumbnail.showExplorer'),
                icon: Folder,
                disabled: missing,
                onClick: () => void revealPath(entry.path),
              },
            ]),
        {
          label: t('video.mediaPool.remove'),
          icon: Trash2,
          isDestructive: true,
          disabled: unusedMedia(current, ids).length === 0,
          onClick: () => removeUnusedMedia(ids),
          shortcut: 'video_delete',
        },
      ]);
    },
    [showContextMenu, t, targetsOf, moveToBinMenu],
  );

  const handleBinMenu = useCallback(
    (event: MouseEvent, id: string) => {
      event.preventDefault();
      event.stopPropagation();
      showContextMenu(event.clientX, event.clientY, [
        { label: t('video.mediaPool.openBin'), icon: FolderOpen, onClick: () => openBin(id) },
        { label: t('video.mediaPool.renameBin'), icon: FileEdit, onClick: () => setRenamingBin(id) },
        { type: OPTION_SEPARATOR },
        {
          label: t('video.mediaPool.deleteBin'),
          icon: Trash2,
          isDestructive: true,
          onClick: () => editBins((next) => deleteBin(next, id)),
        },
      ]);
    },
    [showContextMenu, t],
  );

  const handleAreaPointerDown = useCallback((event: PointerEvent) => {
    const target = event.target as HTMLElement;
    const { offsetX, offsetY } = event.nativeEvent;
    const onScrollbar = target.clientWidth > 0 && (offsetX > target.clientWidth || offsetY > target.clientHeight);
    if (event.button === 0 && !onScrollbar && !target.closest(POOL_ITEM)) setPoolSelection(null);
  }, []);

  const handleAreaMenu = useCallback(
    (event: MouseEvent) => {
      event.preventDefault();
      if (searching || !getVideo().project) return;
      showContextMenu(event.clientX, event.clientY, [
        { label: t('video.mediaPool.newBin'), icon: FolderPlus, onClick: () => startNewBin(currentPoolBin()) },
        { label: t('video.mediaPool.import'), icon: Import, onClick: onImport },
      ]);
    },
    [searching, showContextMenu, t, onImport],
  );

  const context = useMemo<PoolRowContext>(
    () => ({
      columns,
      selected,
      active: anchor,
      dragPaths,
      used,
      files,
      proxies,
      tooltips,
      renaming,
      draftName,
      isMissing,
      onSelect: handleSelect,
      onActivate: handleActivate,
      onLocate: handleLocate,
      onAdd: handleAdd,
      onMenu: handleMenu,
      onOpenBin: handleOpenBin,
      onBinMenu: handleBinMenu,
      onBinName: handleBinName,
      onRenameBin: setRenamingBin,
      onToggleGroup: toggleGroup,
    }),
    [
      columns,
      selected,
      anchor,
      dragPaths,
      used,
      files,
      proxies,
      tooltips,
      renaming,
      draftName,
      isMissing,
      handleSelect,
      handleActivate,
      handleLocate,
      handleAdd,
      handleMenu,
      handleOpenBin,
      handleBinMenu,
      handleBinName,
    ],
  );
  const rowProps = useMemo(() => ({ rows, context }), [rows, context]);

  const hasNothing = media.length === 0 && binsOf(library).length === 0 && !draft;
  const path = useMemo(() => (location ? binPath(library, location) : []), [library, location]);

  return (
    <div
      ref={setNodeRef}
      className={clsx(
        'grow min-h-0 flex flex-col rounded-md transition-shadow',
        isDropTarget && 'ring-2 ring-inset ring-accent',
      )}
      onPointerDown={handleAreaPointerDown}
      onContextMenu={handleAreaMenu}
      data-media-pool
    >
      {location && !searching && <PoolPath path={path} onOpen={handleOpenBin} />}
      <div ref={frameRef} className="grow min-h-0 relative">
        {hasNothing ? (
          <EmptyState message={t('video.mediaPool.emptyProject')}>
            <Button onClick={onImport}>{t('video.mediaPool.import')}</Button>
          </EmptyState>
        ) : content.blocks.length === 0 ? (
          <EmptyState
            message={content.isEmpty && !searching ? t('video.mediaPool.emptyBin') : t('video.mediaPool.noMatches')}
          />
        ) : (
          width > 0 && (
            <List
              key={`${location ?? 'root'}:${searching}`}
              listRef={setListHandle}
              onRowsRendered={handleRowsRendered}
              data-drop-clip
              rowCount={rows.length}
              rowHeight={rowHeight}
              rowComponent={PoolGridRow}
              rowProps={rowProps}
              rowKey={poolRowKey}
              overscanCount={2}
              className="custom-scrollbar"
              style={LIST_STYLE}
            />
          )
        )}
      </div>
    </div>
  );
}
