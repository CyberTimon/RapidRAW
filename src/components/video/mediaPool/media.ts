import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../../../types/invokes';
import { ImmichMediaRef, immichMediaRefs } from '../../../utils/immichApi';
import { SupportedTypes } from '../../../types/library';
import { MediaKind, MediaRef, TimeRange, TimelineItem, VideoProject } from '../../../types/video';
import { useSettingsStore } from '../../../store/useSettingsStore';
import {
  editProject,
  ensureMedia,
  folderOf,
  getVideo,
  joinPath,
  openProjectMedia,
  selectItems,
  useVideoStore,
} from '../../../store/useVideoStore';
import { patchMedia, setMediaRangeEdge } from '../../../utils/video/edit';
import { allItems, allTimelines, fileName } from '../../../utils/video/model';
import { secondsToTicks, snapTicks } from '../../../utils/video/time';
import { leavePool } from './poolView';

const KIND_TYPES: Record<MediaKind, Array<keyof SupportedTypes>> = {
  video: ['video'],
  image: ['nonRaw', 'raw'],
  audio: ['audio'],
  sequence: [],
};

export const mediaName = (media: MediaRef) => media.name ?? fileName(media.path);

export const matchesQuery = (media: MediaRef, query: string, keywords?: Array<Array<string>> | null) =>
  !query ||
  mediaName(media).toLowerCase().includes(query) ||
  !!keywords?.some((path) => path.some((segment) => segment.toLowerCase().includes(query)));

export const timelineUses = (project: VideoProject, ids: Array<string>) => {
  const wanted = new Set(ids);
  return allItems(project)
    .filter((item) => 'media' in item && wanted.has(item.media))
    .sort((a, b) => a.start - b.start);
};

export const revealInTimeline = (ids: Array<string>) => {
  const { project, playhead, selection } = getVideo();
  if (!project) return;
  const uses = timelineUses(project, ids);
  const current = uses.findLastIndex((item) => selection.includes(item.id));
  const ahead = uses.findIndex((item) => item.start >= playhead);
  const from = current >= 0 ? current + 1 : Math.max(ahead, 0);
  const next = [...uses.slice(from), ...uses.slice(0, from)].find((item) => !selection.includes(item.id)) ?? uses[0];
  if (!next) return;
  leavePool();
  selectItems([next.id]);
};

const usedMedia = new WeakMap<VideoProject, ReadonlySet<string>>();

export const usedMediaIds = (project: VideoProject): ReadonlySet<string> => {
  let used = usedMedia.get(project);
  if (!used) {
    used = new Set(
      allTimelines(project).flatMap((timeline) =>
        allItems(timeline).flatMap((item) => ('media' in item ? [item.media] : [])),
      ),
    );
    usedMedia.set(project, used);
  }
  return used;
};

const removeMedia = (project: VideoProject, id: string): VideoProject => ({
  ...project,
  media: project.media.filter((media) => media.id !== id),
  sequences: Object.fromEntries(Object.entries(project.sequences ?? {}).filter(([key]) => key !== id)),
});

export const unusedMedia = (project: VideoProject, ids: Array<string>) => {
  const used = usedMediaIds(project);
  return ids.filter((id) => !used.has(id) && project.media.some((media) => media.id === id));
};

export const removeUnusedMedia = (ids: Array<string>) => {
  const project = getVideo().project;
  const removable = project ? unusedMedia(project, ids) : [];
  if (removable.length > 0) editProject((next) => removable.reduce(removeMedia, next));
};

const relinkMedia = (project: VideoProject, id: string, path: string, immich?: ImmichMediaRef): VideoProject => {
  const existing = project.media.find((media) => media.path === path && media.id !== id);
  if (!existing) return patchMedia(project, id, { path, immich });
  const remap = <T extends TimelineItem>(item: T): T =>
    'media' in item && item.media === id ? { ...item, media: existing.id } : item;
  return {
    ...removeMedia(project, id),
    videoTracks: project.videoTracks.map((track) => ({ ...track, items: track.items.map(remap) })),
    audioTracks: project.audioTracks.map((track) => ({ ...track, items: track.items.map(remap) })),
  };
};

const pathParts = (path: string) => path.split(/[\\/]/);

const movedRoots = (from: string, to: string) => {
  const old = pathParts(from);
  const moved = pathParts(to);
  let shared = 1;
  while (shared < Math.min(old.length, moved.length) - 1 && old.at(-1 - shared) === moved.at(-1 - shared)) shared += 1;
  return [old.slice(0, -shared), moved.slice(0, -shared)] as const;
};

const findMovedMedia = async (located: MediaRef, to: string) => {
  const { project, offline } = getVideo();
  const media = project?.media ?? [];
  const missing = media.filter((entry) => entry.id !== located.id && !entry.immich && offline[entry.path]);
  if (missing.length === 0) return [];
  const [oldRoot, newRoot] = movedRoots(located.path, to);
  const separator = to.includes('\\') ? '\\' : '/';
  const candidates = missing.map((entry) => {
    const parts = pathParts(entry.path);
    return parts.length > oldRoot.length && oldRoot.every((part, index) => parts[index] === part)
      ? { id: entry.id, path: [...newRoot, ...parts.slice(oldRoot.length)].join(separator), layout: true }
      : { id: entry.id, path: joinPath(folderOf(to), parts[parts.length - 1]), layout: false };
  });
  const existing = new Set(
    await invoke<Array<string>>(Invokes.VideoExistingFiles, { paths: candidates.map(({ path }) => path) }),
  );
  const taken = new Set([to, ...media.map((entry) => entry.path)]);
  const claims = new Map<string, number>();
  candidates.forEach(({ path }) => claims.set(path, (claims.get(path) ?? 0) + 1));
  return candidates.filter(
    ({ path, layout }) => existing.has(path) && !taken.has(path) && (layout || claims.get(path) === 1),
  );
};

export const locateMedia = async (media: MediaRef) => {
  const types = useSettingsStore.getState().supportedTypes;
  const extensions = KIND_TYPES[media.kind].flatMap((key) => types?.[key] ?? []);
  const selected = await open({
    multiple: false,
    filters:
      extensions.length > 0
        ? [
            {
              name: i18n.t('video.mediaPool.mediaFiles'),
              extensions: [...extensions, ...extensions.map((extension) => extension.toUpperCase())],
            },
          ]
        : undefined,
  });
  if (typeof selected !== 'string') return;
  const known = await ensureMedia([selected], true);
  if (!known[selected] || selected === media.path) return;
  const moved = await findMovedMedia(media, selected);
  const found = await ensureMedia(moved.map(({ path }) => path));
  const links = [{ id: media.id, path: selected }, ...moved.filter(({ path }) => found[path])];
  const immich = await immichMediaRefs(links.map(({ path }) => path)).catch(() => []);
  editProject((project) =>
    links.reduce((next, { id, path }, index) => relinkMedia(next, id, path, immich[index] ?? undefined), project),
  );
};

export const revealPath = (path: string) =>
  invoke(Invokes.ShowInFinder, { path }).catch((err) =>
    toast.error(i18n.t('contextMenus.toasts.couldNotShowExplorer', { err })),
  );

const mediaIndexes = new WeakMap<Array<MediaRef>, Map<string, MediaRef>>();

const projectMediaAt = (media: Array<MediaRef> | undefined, path: string) => {
  if (!media) return undefined;
  let index = mediaIndexes.get(media);
  if (!index) {
    index = new Map(media.map((entry) => [entry.path, entry]));
    mediaIndexes.set(media, index);
  }
  return index.get(path);
};

export const useProjectMedia = (path: string) =>
  useVideoStore((state) => projectMediaAt(openProjectMedia(state), path));

export const markMediaRange = (media: MediaRef, edge: keyof TimeRange, fraction: number) => {
  const project = getVideo().project;
  const duration = media.kind === 'image' ? 0 : secondsToTicks(getVideo().media[media.path]?.duration ?? 0);
  if (!project || duration <= 0) return;
  const time = Math.min(duration, snapTicks(fraction * duration, project.settings.fps));
  editProject((current) => setMediaRangeEdge(current, media.id, edge, time, duration), undefined, false);
};

export const clearMediaRange = (media: MediaRef) => {
  if (media.range) editProject((current) => patchMedia(current, media.id, { range: undefined }), undefined, false);
};

let skimmed: { path: string; fraction: number } | null = null;

export const skimTo = (path: string, fraction: number) => {
  skimmed = { path, fraction };
};

export const endSkim = (path: string) => {
  if (skimmed?.path === path) skimmed = null;
};

const skimmedMedia = () => {
  const media = skimmed ? projectMediaAt(openProjectMedia(getVideo()), skimmed.path) : undefined;
  return media && skimmed && media.kind !== 'image' ? { media, fraction: skimmed.fraction } : null;
};

export const markSkimmedMedia = (edge: keyof TimeRange) => {
  const target = skimmedMedia();
  if (target) markMediaRange(target.media, edge, target.fraction);
  return target !== null;
};

export const clearSkimmedRange = () => {
  const target = skimmedMedia();
  if (target) clearMediaRange(target.media);
  return target !== null;
};

const probed = new Set<string>();

export const useMissingMedia = (paths: Array<string>) => {
  const media = useVideoStore((state) => state.media);
  const offline = useVideoStore((state) => state.offline);
  const [pending, setPending] = useState<ReadonlySet<string>>(() => new Set());
  const key = paths.join('\n');

  useEffect(() => {
    const known = getVideo().media;
    const todo = key.split('\n').filter((path) => path && !known[path] && !probed.has(path));
    if (todo.length === 0) return;
    todo.forEach((path) => probed.add(path));
    setPending((prev) => new Set([...prev, ...todo]));
    void ensureMedia(todo).finally(() =>
      setPending((prev) => new Set([...prev].filter((path) => !todo.includes(path)))),
    );
  }, [key]);

  return useCallback(
    (path: string) => !media[path] && (probed.has(path) || !!offline[path]) && !pending.has(path),
    [media, offline, pending],
  );
};
