import {
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
  type ReactNode,
} from 'react';
import clsx from 'clsx';
import { MediaKind, Ticks } from '../../../types/video';
import { mediaRangeWithin } from '../../../utils/video/edit';
import { getVideo, useVideoStore } from '../../../store/useVideoStore';
import { sequenceIdOf, sequenceRevision } from '../../../utils/video/nesting';
import { secondsToTicks } from '../../../utils/video/time';
import { useMediaImage, type WavePeaks } from '../timeline/media';
import { paintPeaks, peaksDuration } from '../timeline/peaks';
import { endSkim, skimTo, useProjectMedia } from './media';

const OUTSIDE_DWELL_MS = 200;

export type SkimFit = 'cover' | 'contain';

type Painter = MutableRefObject<((fraction: number) => void) | null>;

interface SkimFramesProps {
  path: string;
  kind: MediaKind;
  fit: SkimFit;
  fraction: MutableRefObject<number>;
  painter: Painter;
  revision?: string;
  graded?: boolean;
}

function SkimWaveform({ peaks }: { peaks: WavePeaks }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const paint = () => {
      const ratio = window.devicePixelRatio || 1;
      const width = Math.max(1, Math.round(canvas.clientWidth * ratio));
      const height = Math.max(1, Math.round(canvas.clientHeight * ratio));
      const seconds = peaksDuration(peaks);
      paintPeaks(canvas, peaks, width, height, (column) => (column / width) * seconds);
    };
    paint();
    const observer = new ResizeObserver(paint);
    observer.observe(canvas);
    return () => observer.disconnect();
  }, [peaks]);
  return (
    <div className="absolute inset-0 bg-surface">
      <canvas ref={ref} className="absolute inset-x-0 inset-y-2 w-full h-[calc(100%-1rem)] text-text-secondary" />
    </div>
  );
}

function SkimFrames({ path, kind, fit, fraction, painter, revision, graded }: SkimFramesProps) {
  const sequence = useMemo(() => {
    const id = sequenceIdOf(path);
    const project = getVideo().project;
    return id && project ? sequenceRevision(project, id) : '';
  }, [path]);
  const strip = useMediaImage('sprite', path, kind !== 'audio', {
    revision: revision ?? sequence,
    linger: true,
    graded,
  });
  const waveform = useMediaImage('waveform', path, kind === 'audio', { linger: true });
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!strip || !canvas || !context) return;
    let shown = -1;
    painter.current = (value) => {
      const tile = Math.min(strip.tiles.length - 1, Math.floor(value * strip.tiles.length));
      const bitmap = strip.tiles[tile];
      const ratio = window.devicePixelRatio || 1;
      const width = Math.max(1, Math.round(canvas.clientWidth * ratio));
      const height = Math.max(1, Math.round(canvas.clientHeight * ratio));
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
        shown = -1;
      }
      if (tile === shown || !bitmap?.width) return;
      shown = tile;
      const scale = (fit === 'cover' ? Math.max : Math.min)(width / bitmap.width, height / bitmap.height);
      const drawnWidth = bitmap.width * scale;
      const drawnHeight = bitmap.height * scale;
      context.imageSmoothingQuality = 'high';
      context.clearRect(0, 0, width, height);
      context.drawImage(bitmap, (width - drawnWidth) / 2, (height - drawnHeight) / 2, drawnWidth, drawnHeight);
    };
    painter.current(fraction.current);
    return () => {
      painter.current = null;
    };
  }, [strip, fit, fraction, painter]);

  if (kind === 'audio') return waveform ? <SkimWaveform peaks={waveform} /> : null;
  return (
    <canvas
      ref={canvasRef}
      className={clsx('absolute inset-0 w-full h-full', fit === 'contain' && 'bg-surface', !strip && 'invisible')}
    />
  );
}

type Phase = 'idle' | 'skim' | 'load';

interface SkimPreviewProps {
  path: string;
  kind: MediaKind;
  fit?: SkimFit;
  dwell?: number;
  revision?: string;
  graded?: boolean;
  className?: string;
  onSkim?(path: string, fraction: number): void;
  onEnd?(path: string): void;
  overlay?(active: boolean): ReactNode;
}

export const SkimPreview = memo(function SkimPreview({
  path,
  kind,
  fit = 'cover',
  dwell = OUTSIDE_DWELL_MS,
  revision,
  graded,
  className,
  onSkim,
  onEnd,
  overlay,
}: SkimPreviewProps) {
  const rootRef = useRef<HTMLDivElement>(null);
  const lineRef = useRef<HTMLDivElement>(null);
  const fraction = useRef(0);
  const painter: Painter = useRef(null);
  const [phase, setPhase] = useState<Phase>('idle');

  useEffect(() => {
    const host = rootRef.current?.parentElement;
    if (!host) return;
    let timer = 0;
    let active = false;
    const move = (event: PointerEvent) => {
      if (event.pointerType === 'touch' || event.buttons !== 0) return;
      const rect = host.getBoundingClientRect();
      const value = rect.width > 0 ? Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width)) : 0;
      fraction.current = value;
      onSkim?.(path, value);
      if (lineRef.current) lineRef.current.style.left = `${value * 100}%`;
      painter.current?.(value);
      if (active) return;
      active = true;
      if (dwell > 0) {
        setPhase('skim');
        timer = window.setTimeout(() => setPhase('load'), dwell);
      } else {
        setPhase('load');
      }
    };
    const leave = () => {
      window.clearTimeout(timer);
      active = false;
      onEnd?.(path);
      setPhase('idle');
    };
    host.addEventListener('pointermove', move);
    host.addEventListener('pointerleave', leave);
    return () => {
      host.removeEventListener('pointermove', move);
      host.removeEventListener('pointerleave', leave);
      leave();
    };
  }, [path, dwell, onSkim, onEnd]);

  return (
    <div ref={rootRef} className={clsx('absolute inset-0 pointer-events-none', className)}>
      {phase === 'load' && (
        <SkimFrames
          path={path}
          kind={kind}
          fit={fit}
          fraction={fraction}
          painter={painter}
          revision={revision}
          graded={graded}
        />
      )}
      {overlay?.(phase !== 'idle')}
      <div
        ref={lineRef}
        className={clsx(
          'absolute inset-y-0 w-px -translate-x-1/2 bg-accent shadow-[0_0_2px_rgba(0,0,0,0.8)]',
          phase === 'idle' && 'hidden',
        )}
      />
    </div>
  );
});

function MediaSkim({
  path,
  kind,
  fit = 'cover',
  thumbnail,
}: {
  path: string;
  kind: MediaKind;
  fit?: SkimFit;
  thumbnail?: string;
}) {
  const media = useProjectMedia(path);
  const total = useVideoStore((state) => secondsToTicks(state.media[path]?.duration ?? 0));
  const range = mediaRangeWithin(media?.range, total);
  const percent = (time: Ticks) => `${Math.min(100, Math.max(0, (time / total) * 100))}%`;

  return (
    <SkimPreview
      path={path}
      kind={kind}
      fit={fit}
      dwell={media ? 0 : OUTSIDE_DWELL_MS}
      revision={kind === 'video' ? thumbnail : undefined}
      graded={kind === 'video'}
      onSkim={skimTo}
      onEnd={endSkim}
      overlay={(active) =>
        range && (
          <>
            {active && (
              <>
                <div className="absolute inset-y-0 left-0 bg-black/50" style={{ width: percent(range.start) }} />
                <div className="absolute inset-y-0 right-0 bg-black/50" style={{ left: percent(range.end) }} />
              </>
            )}
            <div
              className="absolute bottom-0 h-[3px] bg-accent"
              style={{ left: percent(range.start), width: percent(range.end - range.start) }}
            />
          </>
        )
      }
    />
  );
}

export default memo(MediaSkim);
