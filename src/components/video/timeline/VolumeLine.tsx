import { useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { Animated, AudioItem, ClipItem, Ticks } from '../../../types/video';
import { getVideo, selectItems, useProjectFps } from '../../../store/useVideoStore';
import { editAudio } from '../../../store/videoPlayback';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { formatKeyCode } from '../../../utils/keyboardUtils';
import { isAnimated, removeKeyAt, toggleKeyAt, valueAt } from '../../../utils/video/animation';
import { VOLUME_SLIDER, dbToGain, formatGain, gainToDb } from '../../../utils/video/sound';
import { frameTicks, snapTicks } from '../../../utils/video/time';
import { editItem } from '../inspector/InspectorControls';
import { usePointerDrag } from './gestures';

type Audible = ClipItem | AudioItem;

interface Drag {
  base: Animated;
  keys: Array<number> | null;
  time: Ticks;
  top: number;
  from: number;
  steps: number;
}

const CURVE_STEPS = 16;
const HIT_WIDTH = 9;
const READOUT_ROOM = 16;
const TAPER = 2;
const DB_RANGE = VOLUME_SLIDER.max - VOLUME_SLIDER.min;

const unitOf = (gain: number) => 1 - ((gainToDb(gain) - VOLUME_SLIDER.min) / DB_RANGE) ** TAPER;
const dbAt = (unit: number) => VOLUME_SLIDER.min + DB_RANGE * (1 - Math.min(1, Math.max(0, unit))) ** (1 / TAPER);

const shifted = (gain: number, db: number) =>
  dbToGain(Math.min(VOLUME_SLIDER.max, Math.max(VOLUME_SLIDER.min, gainToDb(gain) + db)));

const raised = (volume: Animated, keys: Array<number> | null, db: number): Animated =>
  keys === null
    ? { ...volume, value: shifted(volume.value, db) }
    : {
        ...volume,
        keys: volume.keys!.map((key, index) =>
          keys.includes(index) ? { ...key, value: shifted(key.value, db) } : key,
        ),
      };

const segmentAt = (volume: Animated, time: Ticks) => {
  const keys = volume.keys!;
  const next = keys.findIndex((key) => key.time > time);
  if (next < 0) return [keys.length - 1];
  return next === 0 ? [0] : [next - 1, next];
};

const curveTimes = (volume: Animated, duration: Ticks) => {
  const keys = volume.keys ?? [];
  const inner = keys.flatMap((key, index) => {
    const next = keys[index + 1];
    if (!next) return [key.time];
    const span = next.time - key.time;
    return [...Array.from({ length: CURVE_STEPS }, (_, step) => key.time + (span * step) / CURVE_STEPS), next.time - 1];
  });
  return [...new Set([0, duration, ...inner])].filter((time) => time >= 0 && time <= duration).sort((a, b) => a - b);
};

export default function VolumeLine({
  item,
  width,
  top,
  height,
  locked,
}: {
  item: Audible;
  width: number;
  top: number;
  height: number;
  locked: boolean;
}) {
  const { t } = useTranslation();
  const osPlatform = useSettingsStore((state) => state.osPlatform);
  const fps = useProjectFps();
  const svg = useRef<SVGSVGElement>(null);
  const drag = useRef<Drag | null>(null);
  const [preview, setPreview] = useState<{ volume: Animated; time: Ticks } | null>(null);
  const volume = preview?.volume ?? item.volume;
  const { duration } = item;
  const xOf = (time: Ticks) => (time / Math.max(1, duration)) * width;
  const yOf = (gain: number) => unitOf(gain) * height;
  const line = curveTimes(volume, duration)
    .map((time) => `${xOf(time).toFixed(1)},${yOf(valueAt(volume, time)).toFixed(1)}`)
    .join(' ');
  const level = preview ? valueAt(volume, preview.time) : 0;
  const alt = formatKeyCode('alt', osPlatform);

  const setVolume = (update: (volume: Animated) => Animated) =>
    editItem<Audible>(item.id, null, (latest) => ({ ...latest, volume: update(latest.volume) }), editAudio);

  const startDrag = usePointerDrag({
    move: (event) => {
      const current = drag.current;
      if (!current) return;
      const steps = Math.round((dbAt((event.clientY - current.top) / height) - current.from) / VOLUME_SLIDER.step);
      if (steps === current.steps) return;
      current.steps = steps;
      setPreview({ volume: raised(current.base, current.keys, steps * VOLUME_SLIDER.step), time: current.time });
    },
    end: () => {
      const current = drag.current;
      drag.current = null;
      setPreview(null);
      if (current?.steps) setVolume(() => raised(current.base, current.keys, current.steps * VOLUME_SLIDER.step));
    },
    cancel: () => {
      drag.current = null;
      setPreview(null);
    },
  });

  const begin = (event: ReactPointerEvent<SVGElement>, key: number | null) => {
    if (event.altKey && event.shiftKey) return;
    event.stopPropagation();
    if (event.button !== 0 || !svg.current) return;
    const bounds = svg.current.getBoundingClientRect();
    const along = Math.min(1, Math.max(0, (event.clientX - bounds.left) / Math.max(1, bounds.width)));
    const time = key === null ? Math.round(along * duration) : item.volume.keys![key].time;
    const tolerance = frameTicks(fps) / 2;
    if (event.altKey) {
      setVolume((latest) =>
        key === null ? toggleKeyAt(latest, snapTicks(time, fps), tolerance) : removeKeyAt(latest, time, tolerance),
      );
      return;
    }
    if (!getVideo().selection.includes(item.id)) selectItems([item.id], false);
    startDrag(event);
    drag.current = {
      base: item.volume,
      keys: key !== null ? [key] : isAnimated(item.volume) ? segmentAt(item.volume, time) : null,
      time,
      top: bounds.top,
      from: dbAt((event.clientY - bounds.top) / height),
      steps: 0,
    };
    setPreview({ volume: item.volume, time });
  };

  if (width <= 0 || height <= 0) return null;
  return (
    <>
      <div
        className="absolute left-0 z-20 pointer-events-none"
        style={{ top, width, height }}
        data-tooltip={preview || locked ? undefined : t('video.timeline.volumeHint', { alt })}
      >
        <svg ref={svg} className="overflow-visible" width={width} height={height}>
          <polyline
            points={line}
            className="fill-none stroke-white/80 [filter:drop-shadow(0_0_1px_rgb(0_0_0/0.8))]"
            strokeWidth={1}
          />
          {!locked && (
            <polyline
              points={line}
              className="fill-none stroke-transparent cursor-ns-resize"
              strokeWidth={HIT_WIDTH}
              pointerEvents="stroke"
              onPointerDown={(event) => begin(event, null)}
              onDoubleClick={(event) => event.stopPropagation()}
            />
          )}
          {(volume.keys ?? []).map((key, index) =>
            key.time < 0 || key.time > duration ? null : (
              <circle
                key={key.time}
                cx={xOf(key.time)}
                cy={yOf(key.value)}
                r={3}
                className="fill-white stroke-accent cursor-ns-resize"
                strokeWidth={1.5}
                pointerEvents={locked ? 'none' : 'all'}
                onPointerDown={(event) => begin(event, index)}
                onDoubleClick={(event) => event.stopPropagation()}
              />
            ),
          )}
        </svg>
      </div>
      {preview && (
        <span
          className={clsx(
            'absolute z-30 -translate-x-1/2 px-1.5 py-0.5 rounded-sm bg-surface text-[10px] text-text-primary tabular-nums whitespace-nowrap shadow-md pointer-events-none',
            top + yOf(level) > READOUT_ROOM ? '-translate-y-[calc(100%+4px)]' : 'translate-y-1',
          )}
          style={{ left: xOf(preview.time), top: top + yOf(level) }}
        >
          {formatGain(level)}
        </span>
      )}
    </>
  );
}
