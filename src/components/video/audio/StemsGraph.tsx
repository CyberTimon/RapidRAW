import { useCallback, useLayoutEffect, useRef, type PointerEvent as ReactPointerEvent } from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { AudioItem, ClipItem, MediaInfo, Ticks } from '../../../types/video';
import { setPlayhead, useProjectFps } from '../../../store/useVideoStore';
import { holdSeekResume } from '../../../store/videoPlayback';
import { valueAt } from '../../../utils/video/animation';
import { STEMS } from '../../../utils/video/sound';
import { frameTicks } from '../../../utils/video/time';
import { GraphPlayhead } from '../inspector/CurveEditor';
import { useStemPeaks } from '../timeline/media';
import { peakBetween, peaksDuration, sourceSecondsAt, sourceSegments } from '../timeline/peaks';
import { canvasColor, useCanvasSize, useThemeChange } from './outputMeter';

const LANE_HEIGHT = 20;
const LANE_GAP = 2;
const WAVE_FILL = 0.9;
const SOURCE_ALPHA = 0.25;

export default function StemsGraph({
  item,
  path,
  info,
}: {
  item: ClipItem | AudioItem;
  path: string;
  info?: MediaInfo;
}) {
  const { t } = useTranslation();
  const fps = useProjectFps();
  const stems = useStemPeaks(item, path, info);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const scrubbing = useRef(false);
  const separation = item.separation;
  const levels = separation && stems?.length === separation.levels.length ? separation.levels : null;
  const names = separation ? STEMS[separation.model] : [];

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return;
    const { width, height } = canvas;
    context.clearRect(0, 0, width, height);
    if (!stems || !levels) return;
    const gap = LANE_GAP * (window.devicePixelRatio || 1);
    const lane = (height - gap * (stems.length - 1)) / stems.length;
    const loudest = Math.max(...stems.map((peaks) => peakBetween(peaks, 0, peaksDuration(peaks))));
    const scale = loudest > 0 ? 1 / loudest : 1;
    const secondsAt = sourceSecondsAt(sourceSegments(item, width, fps));
    const edges = Array.from({ length: width + 1 }, (_, column) => secondsAt(column));
    const sourceColor = canvasColor(canvas, SOURCE_ALPHA);
    const heardColor = canvasColor(canvas);
    stems.forEach((peaks, index) => {
      const middle = index * (lane + gap) + lane / 2;
      const source = new Path2D();
      const heard = new Path2D();
      for (let column = 0; column < width; column++) {
        const [start, end] = [edges[column], edges[column + 1]];
        const peak = peakBetween(peaks, Math.min(start, end), Math.max(start, end)) * scale;
        if (peak <= 0) continue;
        const gain = valueAt(levels[index], Math.round(((column + 0.5) / width) * item.duration));
        const full = (Math.min(1, peak) * lane * WAVE_FILL) / 2;
        const shown = (Math.min(1, peak * Math.sqrt(gain)) * lane * WAVE_FILL) / 2;
        source.rect(column, middle - full, 1, full * 2);
        if (shown > 0) heard.rect(column, middle - shown, 1, shown * 2);
      }
      context.fillStyle = sourceColor;
      context.fill(source);
      context.fillStyle = heardColor;
      context.fill(heard);
    });
  }, [stems, levels, item, fps]);

  useLayoutEffect(draw, [draw]);
  useCanvasSize(canvasRef, draw);
  useThemeChange(draw);

  const fractionOf = useCallback(
    (playhead: Ticks) => {
      const local = playhead - item.start;
      return local >= 0 && local < item.duration ? local / item.duration : null;
    },
    [item.start, item.duration],
  );

  const seek = (event: ReactPointerEvent<HTMLDivElement>) => {
    const bounds = event.currentTarget.getBoundingClientRect();
    const fraction = Math.min(1, Math.max(0, (event.clientX - bounds.left) / Math.max(1, bounds.width)));
    setPlayhead(item.start + Math.min(Math.round(fraction * item.duration), item.duration - frameTicks(fps)));
  };

  const release = () => {
    if (!scrubbing.current) return;
    scrubbing.current = false;
    holdSeekResume(false);
  };

  return (
    <div className={clsx('flex mb-3 py-1 rounded-md bg-bg-primary', { 'opacity-50': item.muted })}>
      <div className="flex flex-col shrink-0 max-w-20" style={{ gap: LANE_GAP }}>
        {names.map(({ id }) => (
          <div
            key={id}
            className="flex items-center pl-2 pr-1.5 text-[10px] text-text-secondary"
            style={{ height: LANE_HEIGHT }}
          >
            <span className="truncate">{t(`video.audio.stems.${id}`)}</span>
          </div>
        ))}
      </div>
      <div
        className="relative flex-1 mr-1 touch-none select-none"
        style={{ height: names.length * (LANE_HEIGHT + LANE_GAP) - LANE_GAP }}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          scrubbing.current = true;
          holdSeekResume(true);
          seek(event);
        }}
        onPointerMove={(event) => {
          if (scrubbing.current) seek(event);
        }}
        onPointerUp={release}
        onPointerCancel={release}
      >
        <canvas ref={canvasRef} className="absolute inset-0 w-full h-full text-accent" />
        <GraphPlayhead fractionOf={fractionOf} style={{ top: 0, bottom: 0 }} />
      </div>
    </div>
  );
}
