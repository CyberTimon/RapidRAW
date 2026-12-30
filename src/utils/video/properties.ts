import type { ParseKeys } from 'i18next';
import {
  Animated,
  AudioItem,
  BlendMode,
  CameraPath,
  ClipItem,
  FitMode,
  Interpolation,
  MediaInfo,
  Motion,
  Ticks,
  TimelineItem,
  TrackMatte,
  Transform,
  Transition,
  VideoProject,
  VisualItem,
} from '../../types/video';
import { isSameValue } from '../editHistory';
import { animated, scaleKeys } from './animation';
import {
  applyTransition,
  groupLeaders,
  refitKenBurns,
  setClipReverse,
  setCrossfade,
  setItemFade,
  setSpeedCurve,
  speedOf,
  transitionClips,
  updateItem,
} from './edit';
import { MOTIONS } from './effectRegistry';
import { DEFAULT_SOLID_COLOR, identityTransform, locateItem, mediaOf, sourceLength, titleStyleOf } from './model';
import { applyCamera, keepSpan } from './montage';
import { EQ_KEYS, Sound, SoundKey, soundValue } from './sound';

type MediaInfos = Record<string, MediaInfo>;

export interface ItemProperty<V extends object = object> {
  id: string;
  label: ParseKeys;
  read(item: TimelineItem): V | null;
  defaults(item: TimelineItem): V | null;
  write(project: VideoProject, id: string, value: V): VideoProject;
  accepts?(project: VideoProject, item: TimelineItem, media: MediaInfos): boolean;
  isSet?(value: V): boolean;
  kept?: Array<string>;
  syncsLinked?: boolean;
}

const fieldsProperty = <V extends object>(
  id: string,
  label: ParseKeys,
  defaults: (item: TimelineItem) => V | null,
  rules: Pick<ItemProperty<V>, 'accepts' | 'isSet' | 'kept'> = {},
): ItemProperty<V> => {
  const pick = (item: TimelineItem, source: object) =>
    Object.fromEntries(
      Object.keys(defaults(item) ?? {})
        .filter((key) => key in source)
        .map((key) => [key, source[key as keyof typeof source]]),
    );
  return {
    id,
    label,
    defaults,
    read: (item) => defaults(item) && ({ ...defaults(item), ...pick(item, item) } as V),
    write: (project, itemId, value) =>
      updateItem<TimelineItem>(project, itemId, (item) => ({ ...item, ...pick(item, value) }) as TimelineItem),
    ...rules,
  };
};

const mediaRefOf = (project: VideoProject, item: TimelineItem) =>
  'media' in item ? mediaOf(project, item.media) : null;

const isStill = (project: VideoProject, item: TimelineItem, media: MediaInfos) => {
  const ref = mediaRefOf(project, item);
  return ref?.kind === 'image' || (!!ref && !!media[ref.path]?.isStill);
};

const isMoving = (project: VideoProject, item: TimelineItem, media: MediaInfos) =>
  item.type === 'audio' || (item.type === 'clip' && !item.freeze && !isStill(project, item, media));

const isAudible = (project: VideoProject, item: TimelineItem, media: MediaInfos) =>
  item.type === 'audio' || (isMoving(project, item, media) && !!media[mediaRefOf(project, item)?.path ?? '']?.hasAudio);

const isSounding = (item: TimelineItem): item is ClipItem | AudioItem => item.type === 'clip' || item.type === 'audio';

const isDialed = (keys: Array<SoundKey>) => (sound: Sound) =>
  keys.some((key) => !isSameValue(soundValue(sound, key), animated(0)));

const OWN_TRANSFORM = ['x', 'y', 'scale', 'rotation', 'opacity', 'radius', 'flipH', 'flipV'] as const;

interface Placement {
  transform: Pick<Transform, (typeof OWN_TRANSFORM)[number]>;
  duration: Ticks;
  blend: BlendMode;
  trackMatte: TrackMatte | null;
  fit?: FitMode;
  motionBlur?: { shutter: number } | null;
}

const ownTransform = (transform: Transform) =>
  Object.fromEntries(OWN_TRANSFORM.map((key) => [key, transform[key]])) as Placement['transform'];

export const TRANSFORM_PROPERTY: ItemProperty<Placement> = {
  id: 'transform',
  label: 'video.inspector.transform',
  read: (item) =>
    'transform' in item
      ? {
          transform: ownTransform(item.transform),
          duration: item.duration,
          blend: item.blend,
          trackMatte: item.trackMatte ?? null,
          ...(item.type === 'clip' ? { fit: item.fit } : { motionBlur: item.motionBlur ?? null }),
        }
      : null,
  defaults: (item) => ({
    transform: ownTransform(identityTransform()),
    duration: item.duration,
    blend: 'normal',
    trackMatte: null,
    fit: 'fit',
    motionBlur: null,
  }),
  write: (project, id, value) =>
    updateItem<TimelineItem>(project, id, (item) => {
      if (!('transform' in item)) return item;
      const placed = {
        ...item,
        transform: { ...item.transform, ...value.transform },
        blend: value.blend,
        trackMatte: value.trackMatte,
        ...(item.type === 'clip' ? { fit: value.fit ?? item.fit } : { motionBlur: value.motionBlur ?? null }),
      } as TimelineItem;
      return refitKenBurns({ ...placed, duration: value.duration }, placed);
    }),
};

interface Timing {
  speed: Animated;
  duration: Ticks;
  interpolation?: Interpolation;
  reverse: boolean;
}

export const TIMING_PROPERTY: ItemProperty<Timing> = {
  id: 'timing',
  label: 'video.inspector.timing',
  read: (item) =>
    isSounding(item)
      ? {
          speed: speedOf(item),
          duration: item.duration,
          interpolation: item.type === 'clip' ? item.interpolation : undefined,
          reverse: !!item.reverse,
        }
      : null,
  defaults: (item) => ({ speed: animated(1), duration: item.duration, reverse: false }),
  write: (project, id, { speed, duration, interpolation, reverse }) => {
    const item = locateItem(project, id)?.item;
    if (!item || !isSounding(item)) return project;
    const fitted = scaleKeys(speed, item.duration / Math.max(1, duration));
    const retimed = setSpeedCurve(project, id, fitted, sourceLength(item, project.settings.fps));
    if (item.type !== 'clip') return retimed;
    const interpolated = updateItem<ClipItem>(retimed, id, { interpolation });
    return mediaRefOf(project, item)?.kind === 'video' ? setClipReverse(interpolated, id, reverse) : interpolated;
  },
  accepts: isMoving,
  syncsLinked: true,
};

interface ItemAnimation {
  fadeIn: Ticks;
  fadeOut: Ticks;
  animIn: Motion | null;
  animOut: Motion | null;
}

const withFades = (project: VideoProject, id: string, { fadeIn, fadeOut }: { fadeIn: Ticks; fadeOut: Ticks }) =>
  setItemFade(setItemFade(project, id, 'fadeIn', fadeIn), id, 'fadeOut', fadeOut);

export const ANIMATION_PROPERTY: ItemProperty<ItemAnimation> = {
  id: 'animation',
  label: 'video.inspector.animation',
  read: (item) =>
    'transform' in item
      ? { fadeIn: item.fadeIn, fadeOut: item.fadeOut, animIn: item.animIn ?? null, animOut: item.animOut ?? null }
      : null,
  defaults: () => ({ fadeIn: 0, fadeOut: 0, animIn: null, animOut: null }),
  write: (project, id, value) => {
    const isTitle = locateItem(project, id)?.item.type === 'title';
    const allowed = (motion: Motion | null) => (motion && (isTitle || MOTIONS.includes(motion.kind)) ? motion : null);
    const moved = updateItem<VisualItem>(project, id, {
      animIn: allowed(value.animIn),
      animOut: allowed(value.animOut),
    });
    return withFades(moved, id, value);
  },
};

interface Fade {
  fadeIn: Ticks;
  fadeOut: Ticks;
  crossfade: Ticks;
}

export const FADE_PROPERTY: ItemProperty<Fade> = {
  id: 'fade',
  label: 'video.inspector.fade',
  read: (item) =>
    item.type === 'audio' || item.type === 'adjustment'
      ? {
          fadeIn: item.fadeIn,
          fadeOut: item.fadeOut,
          crossfade: item.type === 'audio' ? (item.crossfade ?? 0) : 0,
        }
      : null,
  defaults: () => ({ fadeIn: 0, fadeOut: 0, crossfade: 0 }),
  write: (project, id, value) => {
    const faded = withFades(project, id, value);
    return locateItem(project, id)?.item.type === 'audio' ? setCrossfade(faded, id, value.crossfade) : faded;
  },
};

export const TRANSITION_PROPERTY: ItemProperty<{ transition: Transition | null }> = {
  id: 'transition',
  label: 'video.inspector.transition',
  read: (item) => (item.type === 'clip' ? { transition: item.transitionIn } : null),
  defaults: () => ({ transition: null }),
  write: (project, id, { transition }) => applyTransition(project, id, transition),
  accepts: (project, item) => transitionClips(project, [item.id]).length > 0,
};

const CAMERA_PROPERTY: ItemProperty<{ camera: CameraPath | null }> = {
  id: 'kenBurns',
  label: 'video.montage.kenBurns',
  read: (item) => (item.type === 'clip' ? { camera: item.camera ?? null } : null),
  defaults: () => ({ camera: null }),
  write: (project, id, { camera }) => applyCamera(project, [id], (existing) => keepSpan(camera, existing)),
  accepts: isStill,
};

const STABILIZE_PROPERTY = fieldsProperty(
  'stabilize',
  'video.motion.stabilize',
  (item) => (item.type === 'clip' ? { stabilize: null } : null),
  {
    accepts: (project, item, media) => isMoving(project, item, media) && mediaRefOf(project, item)?.kind === 'video',
  },
);

const OPACITY_PROPERTY = fieldsProperty('opacity', 'video.inspector.opacity', (item) =>
  item.type === 'adjustment' ? { opacity: animated(1) } : null,
);

export const TITLE_PROPERTY = fieldsProperty(
  'title',
  'video.inspector.text',
  (item) =>
    item.type === 'title'
      ? {
          ...titleStyleOf(),
          textCase: undefined,
          outline: undefined,
          outlineColor: undefined,
          shadow: undefined,
          backdropOpacity: undefined,
          letterSpacing: undefined,
          lineHeight: undefined,
        }
      : null,
  { isSet: () => true },
);

export const SOLID_PROPERTY = fieldsProperty(
  'solid',
  'video.inspector.solid',
  (item) => (item.type === 'solid' ? { color: DEFAULT_SOLID_COLOR } : null),
  { isSet: () => true },
);

export const AUDIO_PROPERTY = fieldsProperty(
  'audio',
  'video.inspector.audio',
  (item) =>
    isSounding(item)
      ? {
          volume: animated(1),
          muted: false,
          channel: undefined,
          mono: undefined,
          ...(item.type === 'audio' ? { duck: null, duckFade: undefined } : {}),
        }
      : null,
  { accepts: isAudible, kept: ['muted'] },
);

export const EQUALIZER_PROPERTY = fieldsProperty(
  'equalizer',
  'video.audio.equalizer',
  (item): Sound | null => (isSounding(item) ? { eq: null, lowCut: undefined, highCut: undefined } : null),
  { accepts: isAudible, isSet: isDialed(EQ_KEYS) },
);

export const ENHANCE_PROPERTY = fieldsProperty(
  'enhance',
  'video.audio.enhance',
  (item): Sound | null => (isSounding(item) ? { compress: undefined, denoise: undefined } : null),
  { accepts: isAudible, isSet: isDialed(['compress', 'denoise']) },
);

export const SEPARATION_PROPERTY = fieldsProperty(
  'separation',
  'video.audio.separation',
  (item): Sound | null => (isSounding(item) ? { separation: null } : null),
  {
    accepts: (project, item, media) =>
      isAudible(project, item, media) && ['video', 'audio'].includes(mediaRefOf(project, item)?.kind ?? ''),
  },
);

const ITEM_PROPERTIES: Array<ItemProperty> = [
  TIMING_PROPERTY,
  TITLE_PROPERTY,
  SOLID_PROPERTY,
  OPACITY_PROPERTY,
  TRANSFORM_PROPERTY,
  CAMERA_PROPERTY,
  STABILIZE_PROPERTY,
  ANIMATION_PROPERTY,
  FADE_PROPERTY,
  TRANSITION_PROPERTY,
  AUDIO_PROPERTY,
  EQUALIZER_PROPERTY,
  ENHANCE_PROPERTY,
  SEPARATION_PROPERTY,
];

export interface PropertyPaste {
  id: string;
  label: ParseKeys;
  apply(project: VideoProject): VideoProject;
  settle?(): void;
}

const sharedValue = (property: ItemProperty, source: TimelineItem) => {
  const value = property.read(source);
  const defaults = property.defaults(source);
  if (!value || !defaults) return null;
  const shared = Object.fromEntries(Object.entries(value).filter(([key]) => !property.kept?.includes(key)));
  const isSet = property.isSet
    ? property.isSet(shared)
    : Object.entries(shared).some(
        ([key, entry]) => !isSameValue(entry ?? null, (defaults as Record<string, unknown>)[key] ?? null),
      );
  return isSet ? shared : null;
};

export const propertyPastesFor = (
  project: VideoProject,
  sources: Array<TimelineItem>,
  ids: Array<string>,
  media: MediaInfos,
): Array<PropertyPaste> =>
  ITEM_PROPERTIES.flatMap((property) => {
    const values = sources.flatMap((source) => {
      const value = sharedValue(property, source);
      return value ? [{ type: source.type, value }] : [];
    });
    if (values.length === 0) return [];
    const accepted = ids
      .flatMap((id) => locateItem(project, id)?.item ?? [])
      .filter((item) => property.read(item) && (property.accepts?.(project, item, media) ?? true))
      .sort((a, b) => Number(a.type === 'audio') - Number(b.type === 'audio'));
    const leaders = new Set(
      property.syncsLinked
        ? groupLeaders(
            project,
            accepted.map((item) => item.id),
          )
        : accepted.map((item) => item.id),
    );
    const targets = accepted
      .filter((item) => leaders.has(item.id))
      .map((item) => ({ id: item.id, value: (values.find(({ type }) => type === item.type) ?? values[0]).value }));
    return targets.length === 0
      ? []
      : [
          {
            id: property.id,
            label: property.label,
            apply: (current: VideoProject) =>
              targets.reduce((next, { id, value }) => property.write(next, id, value), current),
          },
        ];
  });
