import type { TFunction } from 'i18next';
import { Track, TimelineItem, VideoProject } from '../../types/video';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { describeHistoryChange, isSameValue } from '../editHistory';
import { allItems, itemEnd } from './model';
import { rootProject } from './nesting';

type ItemChange = 'move' | 'trim' | 'speed' | 'transition' | 'edit';
type ItemAction = ItemChange | 'add' | 'delete';

const FIELD_CHANGES: Partial<Record<string, ItemChange>> = {
  start: 'move',
  gap: 'move',
  duration: 'trim',
  sourceIn: 'trim',
  speed: 'speed',
  speedRamp: 'speed',
  transitionIn: 'transition',
};

const LOOK_FIELD = 'look';

const changesOf = (before: TimelineItem, after: TimelineItem) =>
  new Set(
    [...new Set([...Object.keys(before), ...Object.keys(after)])]
      .filter(
        (key) =>
          key !== LOOK_FIELD &&
          !(key === 'transform' && before.duration !== after.duration) &&
          !isSameValue(before[key as keyof TimelineItem], after[key as keyof TimelineItem]),
      )
      .map((key) => FIELD_CHANGES[key] ?? 'edit'),
  );

const itemsLabel = (action: ItemAction, items: Array<TimelineItem>, t: TFunction) => {
  const shown = items.filter(
    (item) =>
      item.type !== 'audio' || !item.link || !items.some((other) => other.type !== 'audio' && other.link === item.link),
  );
  return t(`video.history.${action}`, { count: shown.length, type: t(`video.inspector.types.${shown[0].type}`) });
};

const itemLabel = (before: VideoProject, after: VideoProject, t: TFunction) => {
  const previous = new Map(allItems(before).map((item) => [item.id, item]));
  const next = allItems(after);
  const nextIds = new Set(next.map((item) => item.id));
  const added = next.filter((item) => !previous.has(item.id));
  const removed = [...previous.values()].filter((item) => !nextIds.has(item.id));
  const changed = next.flatMap((item) => {
    const old = previous.get(item.id);
    const changes = old && old !== item ? changesOf(old, item) : null;
    return changes?.size ? [{ item, changes }] : [];
  });
  if (added.length > 0 && removed.length > 0) return t('video.history.timeline');
  if (removed.length > 0) {
    const isJoin = removed.every((item) =>
      changed.some(({ item: kept }) => kept.type === item.type && itemEnd(kept) === itemEnd(item)),
    );
    return isJoin ? t('video.history.join') : itemsLabel('delete', removed, t);
  }
  if (added.length > 0) {
    const isSplit = added.every((item) =>
      changed.some(({ item: cut }) => cut.type === item.type && itemEnd(cut) === item.start),
    );
    return isSplit ? t('video.history.split') : itemsLabel('add', added, t);
  }
  if (changed.length === 0) return null;
  const edited = changed.filter(({ changes }) => [...changes].some((change) => change !== 'move'));
  if (edited.length === 0)
    return itemsLabel(
      'move',
      changed.map(({ item }) => item),
      t,
    );
  const kinds = new Set(edited.flatMap(({ changes }) => [...changes].filter((change) => change !== 'move')));
  return itemsLabel(
    kinds.size === 1 ? [...kinds][0] : 'edit',
    edited.map(({ item }) => item),
    t,
  );
};

const lookLabel = (before: VideoProject, after: VideoProject) => {
  const id = Object.keys(after.looks).find((key) => after.looks[key] !== before.looks[key]);
  return id ? describeHistoryChange(before.looks[id] ?? INITIAL_ADJUSTMENTS, after.looks[id]) : null;
};

const countLabel = (before: number, after: number, t: TFunction, kind: 'marker' | 'media') =>
  t(`video.history.${kind}.${after > before ? 'add' : after < before ? 'delete' : 'edit'}`);

const rangeLabel = (before: VideoProject, after: VideoProject, t: TFunction) => {
  if (!after.range) return t('video.timeline.clearRange');
  return after.range.start !== before.range?.start ? t('video.timeline.setIn') : t('video.timeline.setOut');
};

const trackStates = (project: VideoProject) =>
  JSON.stringify(
    ([...project.videoTracks, ...project.audioTracks] as Array<Track<TimelineItem>>).map(
      ({ items: _items, height: _height, ...state }) => state,
    ),
  );

const depth = (project: VideoProject) => project.open?.length ?? 0;

const sequenceCount = (project: VideoProject) => Object.keys(project.sequences ?? {}).length;

const binsLabel = (before: VideoProject, after: VideoProject, t: TFunction) => {
  const was = before.bins ?? [];
  const now = after.bins ?? [];
  if (now.length !== was.length)
    return t(now.length > was.length ? 'video.mediaPool.history.newBin' : 'video.mediaPool.history.deleteBin');
  const names = new Map(was.map((bin) => [bin.id, bin.name]));
  return t(
    now.some((bin) => names.get(bin.id) !== bin.name)
      ? 'video.mediaPool.history.renameBin'
      : 'video.mediaPool.history.moveBin',
  );
};

const movesBins = (before: VideoProject, after: VideoProject) =>
  after.media.length === before.media.length &&
  after.media.some((media, index) => (media.bin ?? null) !== (before.media[index]?.bin ?? null));

export const describeProjectChange = (before: VideoProject, after: VideoProject, t: TFunction): string => {
  if (depth(after) !== depth(before)) return t('video.history.timeline');
  if (sequenceCount(after) !== sequenceCount(before))
    return t(sequenceCount(after) > sequenceCount(before) ? 'video.history.nest' : 'video.history.unnest');
  return (
    itemLabel(before, after, t) ??
    (after.looks !== before.looks ? lookLabel(before, after) : null) ??
    (after.captions !== before.captions ? t('video.history.captions') : null) ??
    (after.markers !== before.markers ? countLabel(before.markers.length, after.markers.length, t, 'marker') : null) ??
    (after.range !== before.range ? rangeLabel(before, after, t) : null) ??
    (after.bins !== before.bins ? binsLabel(before, after, t) : null) ??
    (after.media !== before.media && movesBins(before, after) ? t('video.mediaPool.history.moveToBin') : null) ??
    (after.media !== before.media ? countLabel(before.media.length, after.media.length, t, 'media') : null) ??
    (after.settings !== before.settings ? t('video.history.settings') : null) ??
    (trackStates(after) !== trackStates(before) ? t('video.history.tracks') : null) ??
    t('video.history.project')
  );
};

type PathSegment = string | [string] | [] | Record<string, never>;

export type ProjectChanges = Array<[Array<PathSegment>, unknown, unknown]>;

const ABSENT = { $absent: true };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const isAbsent = (value: unknown) => isRecord(value) && value.$absent === true && Object.keys(value).length === 1;

const idsOf = (value: unknown) => {
  if (!Array.isArray(value)) return null;
  const ids = value.map((entry) => (isRecord(entry) && typeof entry.id === 'string' ? entry.id : null));
  return ids.every((id) => id !== null) && new Set(ids).size === ids.length ? (ids as Array<string>) : null;
};

const collectChanges = (before: unknown, after: unknown, path: Array<PathSegment>, changes: ProjectChanges) => {
  if (before === after) return;
  const beforeIds = idsOf(before);
  const afterIds = idsOf(after);
  if (beforeIds && afterIds) {
    const entries = before as Array<{ id: string }>;
    const previous = new Map(entries.map((entry) => [entry.id, entry]));
    (after as Array<{ id: string }>).forEach((entry) =>
      collectChanges(previous.get(entry.id), entry, [...path, [entry.id]], changes),
    );
    const kept = new Set(afterIds);
    entries
      .filter((entry) => !kept.has(entry.id))
      .forEach((entry) => collectChanges(entry, undefined, [...path, [entry.id]], changes));
    if (beforeIds.join('\n') !== afterIds.join('\n')) changes.push([[...path, []], beforeIds, afterIds]);
    return;
  }
  if (isRecord(before) && isRecord(after)) {
    const beforeKeys = Object.keys(before);
    const afterKeys = Object.keys(after);
    new Set([...beforeKeys, ...afterKeys]).forEach((key) =>
      collectChanges(before[key], after[key], [...path, key], changes),
    );
    if (beforeKeys.join('\n') !== afterKeys.join('\n')) changes.push([[...path, {}], beforeKeys, afterKeys]);
    return;
  }
  changes.push([path, before === undefined ? ABSENT : before, after === undefined ? ABSENT : after]);
};

export const projectChanges = (before: VideoProject, after: VideoProject) => {
  const changes: ProjectChanges = [];
  collectChanges(rootProject(before), rootProject(after), [], changes);
  return changes;
};

const isOrder = (path: Array<PathSegment>) => {
  const last = path.at(-1);
  return isRecord(last) || (Array.isArray(last) && last.length === 0);
};

const setAt = (node: unknown, path: Array<PathSegment>, value: unknown): unknown => {
  if (path.length === 0) return isAbsent(value) ? undefined : value;
  const [segment, ...rest] = path;
  if (isRecord(segment)) {
    if (!isRecord(node)) return node;
    const keys = (value as Array<string>).filter((key) => key in node);
    const listed = new Set(keys);
    return Object.fromEntries(
      [...keys, ...Object.keys(node).filter((key) => !listed.has(key))].map((key) => [key, node[key]]),
    );
  }
  if (typeof segment === 'string') {
    if (!isRecord(node)) return node;
    const child = setAt(node[segment], rest, value);
    if (child === node[segment]) return node;
    if (child !== undefined) return { ...node, [segment]: child };
    const { [segment]: _removed, ...others } = node;
    return others;
  }
  if (!Array.isArray(node)) return node;
  if (segment.length === 0) {
    const ids = value as Array<string>;
    const byId = new Map(node.map((entry) => [entry?.id, entry]));
    const listed = new Set(ids);
    return [
      ...ids.flatMap((id) => (byId.has(id) ? [byId.get(id)] : [])),
      ...node.filter((entry) => !listed.has(entry?.id)),
    ];
  }
  const index = node.findIndex((entry) => isRecord(entry) && entry.id === segment[0]);
  if (index < 0 && rest.length > 0) return node;
  const child = setAt(index < 0 ? undefined : node[index], rest, value);
  if (child === undefined) return index < 0 ? node : node.filter((_, at) => at !== index);
  return index < 0 ? [...node, child] : node.map((entry, at) => (at === index ? child : entry));
};

export const applyProjectChanges = (project: VideoProject, changes: ProjectChanges, side: 0 | 1) =>
  [...changes]
    .sort(([a], [b]) => Number(isOrder(a)) - Number(isOrder(b)))
    .reduce<unknown>((state, change) => setAt(state, change[0], change[side + 1]), project) as VideoProject;
