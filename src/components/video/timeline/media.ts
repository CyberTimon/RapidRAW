import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../../types/invokes';
import type { MediaInfo, SeparationModel, TimelineItem } from '../../../types/video';
import { getVideo, useVideoStore } from '../../../store/useVideoStore';
import { useVideoMotion } from '../../../store/videoMotion';
import { ensureTitleRasters } from '../../../store/videoView';
import { isSequencePath, sequenceIdOf } from '../../../utils/video/nesting';
import { STEMS, pickedChannel } from '../../../utils/video/sound';
import { sequenceProject, withRevision } from '../../../utils/video/revisions';

const MEDIA_TILES = 64;
const SEQUENCE_TILES = 24;
const SPRITE_HEIGHT = 96;
const PEAK_POOL = 4;
const MAX_IDLE_IMAGES = 12;
const TRIM_DELAY_MS = 1000;
const LINGERING_LOADS = 2;

export interface Filmstrip {
  tiles: Array<ImageBitmap>;
  aspect: number;
}

export interface WavePeaks {
  rate: number;
  pool: number;
  levels: Array<Uint8Array>;
}

interface MediaImages {
  sprite: Filmstrip;
  waveform: WavePeaks;
  stems: Array<WavePeaks>;
}

type MediaImageKind = keyof MediaImages;

interface CachedImage<K extends MediaImageKind> {
  value: Promise<MediaImages[K] | null>;
  ready?: MediaImages[K] | null;
  users: number;
  ticket: number;
  deflicker: boolean;
  graded: boolean;
  channel?: number;
  separation?: SeparationModel;
}

type Caches = { [K in MediaImageKind]: Map<string, CachedImage<K>> };

const caches: Caches = { sprite: new Map(), waveform: new Map(), stems: new Map() };

let tickets = 0;

const pooledPeaks = (rate: number, peaks: Uint8Array): WavePeaks => {
  const levels = [peaks];
  for (let level = peaks; level.length > 1; level = levels[levels.length - 1]) {
    const pooled = new Uint8Array(Math.ceil(level.length / PEAK_POOL));
    for (let index = 0; index < level.length; index++) {
      const target = Math.floor(index / PEAK_POOL);
      if (level[index] > pooled[target]) pooled[target] = level[index];
    }
    levels.push(pooled);
  }
  return { rate, pool: PEAK_POOL, levels };
};

const wavePeaks = (buffer: ArrayBuffer, tracks = 1) => {
  const rate = new DataView(buffer).getUint32(0, true);
  const length = (buffer.byteLength - 4) / tracks;
  return Array.from({ length: tracks }, (_, track) =>
    pooledPeaks(rate, new Uint8Array(buffer, 4 + track * length, length)),
  );
};

const sequenceStrip = async (path: string): Promise<ArrayBuffer> => {
  const { project, useProxies } = getVideo();
  const id = sequenceIdOf(path);
  if (!project || !id) throw new Error(`Unknown sequence ${path}`);
  const nested = sequenceProject(project, id);
  const { width, height } = nested.settings;
  const titleKeys = await ensureTitleRasters(nested, SPRITE_HEIGHT);
  return withRevision(nested, (revision) =>
    invoke<ArrayBuffer>(Invokes.VideoSequenceFilmstrip, {
      request: {
        revision,
        count: SEQUENCE_TILES,
        view: {
          targetResolution: Math.round((SPRITE_HEIGHT * Math.max(width, height)) / Math.max(1, height)),
          contentPath: path,
          titleKeys,
          useProxies,
          lookOverrides: {},
        },
      },
    }),
  );
};

const sliceSprite = async (bytes: ArrayBuffer, count: number): Promise<Filmstrip> => {
  const sprite = await createImageBitmap(new Blob([bytes]));
  const edge = (index: number) => Math.round((index * sprite.width) / count);
  try {
    const tiles = await Promise.all(
      Array.from({ length: count }, (_, index) =>
        createImageBitmap(sprite, edge(index), 0, Math.max(1, edge(index + 1) - edge(index)), sprite.height),
      ),
    );
    return { tiles, aspect: sprite.width / count / Math.max(1, sprite.height) };
  } finally {
    sprite.close();
  }
};

const loaders: {
  [K in MediaImageKind]: (
    path: string,
    ticket: number,
    deflicker: boolean,
    graded: boolean,
    channel?: number,
    separation?: SeparationModel,
  ) => Promise<MediaImages[K]>;
} = {
  sprite: async (path, ticket, deflicker, graded) =>
    isSequencePath(path)
      ? sliceSprite(await sequenceStrip(path), SEQUENCE_TILES)
      : sliceSprite(
          await invoke<ArrayBuffer>(Invokes.VideoFilmstrip, {
            path,
            count: MEDIA_TILES,
            height: SPRITE_HEIGHT,
            deflicker,
            graded,
            ticket,
          }),
          MEDIA_TILES,
        ),
  waveform: async (path, ticket, _deflicker, _graded, channel) =>
    wavePeaks(await invoke<ArrayBuffer>(Invokes.VideoWaveform, { path, channel, ticket }))[0],
  stems: async (path, ticket, _deflicker, _graded, channel, separation) =>
    separation
      ? wavePeaks(
          await invoke<ArrayBuffer>(Invokes.VideoWaveform, { path, channel, separation, ticket }),
          STEMS[separation].length,
        )
      : [],
};

const disposers: { [K in MediaImageKind]: (value: MediaImages[K]) => void } = {
  sprite: (strip) => strip.tiles.forEach((tile) => tile.close()),
  waveform: () => undefined,
  stems: () => undefined,
};

const fill = <K extends MediaImageKind>(entry: CachedImage<K>, kind: K, path: string) => {
  entry.ready = undefined;
  entry.ticket = isSequencePath(path) ? 0 : (tickets += 1);
  entry.value = loaders[kind](path, entry.ticket, entry.deflicker, entry.graded, entry.channel, entry.separation)
    .catch(() => null)
    .then((value) => (entry.ready = value));
};

export const retryMediaImages = (path: string) =>
  (Object.keys(caches) as Array<MediaImageKind>).forEach((kind) =>
    caches[kind].forEach((entry, key) => {
      if (entry.ready === null && key.startsWith(`${path}|`)) fill(entry as CachedImage<typeof kind>, kind, path);
    }),
  );

const acquire = <K extends MediaImageKind>(
  kind: K,
  path: string,
  key: string,
  deflicker: boolean,
  graded: boolean,
  channel?: number,
  separation?: SeparationModel,
) => {
  const cache = caches[kind] as Map<string, CachedImage<K>>;
  let entry = cache.get(key);
  if (!entry) {
    entry = { value: Promise.resolve(null), users: 0, ticket: 0, deflicker, graded, channel, separation };
    fill(entry, kind, path);
  }
  entry.users += 1;
  cache.delete(key);
  cache.set(key, entry);
  return entry.value;
};

let trimTimer = 0;

const trimIdle = () => {
  trimTimer = 0;
  (Object.keys(caches) as Array<MediaImageKind>).forEach(<K extends MediaImageKind>(kind: K) => {
    const cache = caches[kind] as Map<string, CachedImage<K>>;
    const idle = [...cache].filter(([, entry]) => entry.users <= 0);
    idle.slice(0, Math.max(0, idle.length - MAX_IDLE_IMAGES)).forEach(([key, entry]) => {
      cache.delete(key);
      void entry.value.then((value) => value && disposers[kind](value));
    });
  });
};

const release = <K extends MediaImageKind>(kind: K, key: string) => {
  const cache = caches[kind] as Map<string, CachedImage<K>>;
  const entry = cache.get(key);
  if (entry) entry.users -= 1;
  if (entry && entry.users <= 0 && entry.ready === undefined && entry.ticket) {
    cache.delete(key);
    void invoke(Invokes.VideoCancelStrip, { ticket: entry.ticket }).catch(() => undefined);
    void entry.value.then((value) => value && disposers[kind](value));
  }
  if (!trimTimer) trimTimer = window.setTimeout(trimIdle, TRIM_DELAY_MS);
};

const lingering: Array<() => void> = [];

const releaseWhenReady = (kind: MediaImageKind, key: string, loading: Promise<unknown>) => {
  const finish = () => {
    const at = lingering.indexOf(finish);
    if (at < 0) return;
    lingering.splice(at, 1);
    release(kind, key);
  };
  lingering.push(finish);
  void loading.then(finish);
  if (lingering.length > LINGERING_LOADS) lingering[0]();
};

interface MediaImageOptions {
  revision?: string;
  linger?: boolean;
  graded?: boolean;
  channel?: number;
  separation?: SeparationModel;
}

export function useMediaImage<K extends MediaImageKind>(
  kind: K,
  path: string,
  enabled: boolean,
  { revision = '', linger = false, graded = false, channel, separation }: MediaImageOptions = {},
): MediaImages[K] | null {
  const active = enabled && !(kind === 'waveform' && isSequencePath(path));
  const deflicker = useVideoStore(
    (state) =>
      kind === 'sprite' && !!state.project?.media.some((media) => media.path === path && media.timelapse?.deflicker),
  );
  const key = `${path}|${revision}${deflicker ? '|deflicker' : ''}${graded ? '|graded' : ''}${channel === undefined ? '' : `|${channel}`}${separation ? `|${separation}` : ''}`;
  const [image, setImage] = useState(() => ({
    path,
    value: ((caches[kind] as Map<string, CachedImage<K>>).get(key)?.ready ?? null) as MediaImages[K] | null,
  }));
  const shown = useRef<string | null>(null);

  useEffect(
    () => () => {
      if (shown.current) release(kind, shown.current);
      shown.current = null;
    },
    [kind],
  );

  useEffect(() => {
    if (!active) return;
    let alive = true;
    let pending = true;
    const loading = acquire(kind, path, key, deflicker, graded, channel, separation);
    void loading.then((value) => {
      if (!alive) return;
      pending = false;
      const previous = shown.current;
      shown.current = key;
      setImage({ path, value });
      if (previous) release(kind, previous);
    });
    return () => {
      alive = false;
      if (pending) {
        if (linger) releaseWhenReady(kind, key, loading);
        else release(kind, key);
      }
    };
  }, [kind, path, key, active, deflicker, graded, channel, separation, linger]);

  return active && image.path === path ? image.value : null;
}

export const useStemPeaks = (item: TimelineItem, path: string, info: MediaInfo | undefined) => {
  const model = item.type === 'clip' || item.type === 'audio' ? item.separation?.model : undefined;
  const ready = useVideoMotion((state) => !!model && state[model][path]?.state === 'ready');
  return useMediaImage('stems', path, ready && !!info?.hasAudio && (info?.duration ?? 0) > 0, {
    channel: pickedChannel(item, info),
    separation: ready ? model : undefined,
  });
};
