import { useCallback, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { CameraPath, Ticks } from '../../../types/video';
import { getVideo } from '../../../store/useVideoStore';
import { holdSeekResume } from '../../../store/videoPlayback';
import { cameraEase, cameraPoint } from '../../../utils/video/montage';
import {
  GraphPlayhead,
  clamp,
  draggedPoint,
  graphPoint,
  nearestWithin,
  subscribeShownFrame,
  type GraphDrag,
} from './CurveEditor';

type PadHandle = 'start' | 'end' | 'bend';

interface Drag extends GraphDrag {
  handle: PadHandle;
}

const WIDTH = 280;
const HEIGHT = 182;
const PAD = 8;
const FLOOR = 146;
const STRIP = { top: 154, bottom: 174 };
const POINT_RADIUS = 5;
const BEND_RADIUS = 3;
const HIT_RADIUS = 9;
const SAMPLES = 96;
const FRAME = { width: 80, height: 48 };
const FRAME_PUSH = 0.6;
const ARROW_AT = Math.round(SAMPLES * 0.75);
const SHORT_PATH = 8;
const STAY = 12;
const HANDLE_TIMES: Record<PadHandle, number> = { start: 0, bend: 0.5, end: 1 };

type Point = [number, number];

const CENTRE = { x: WIDTH / 2, y: (PAD + FLOOR) / 2 };
const REACH = { x: CENTRE.x - PAD - FRAME.width / 2, y: CENTRE.y - PAD - FRAME.height / 2 };

const toPad = ([x, y]: Point) => ({ x: CENTRE.x + x * REACH.x, y: CENTRE.y - y * REACH.y });

const fromPad = ({ x, y }: { x: number; y: number }): Point => [
  clamp((x - CENTRE.x) / REACH.x, -1, 1),
  clamp((CENTRE.y - y) / REACH.y, -1, 1),
];

const middleOf = (path: CameraPath): Point => [
  (path.start[0] + path.end[0]) / 2 + path.bend[0],
  (path.start[1] + path.end[1]) / 2 + path.bend[1],
];

const handlesOf = (path: CameraPath): Array<{ handle: PadHandle; point: Point }> => [
  ...(path.circle ? [] : [{ handle: 'bend' as const, point: middleOf(path) }]),
  { handle: 'start', point: path.start },
  { handle: 'end', point: path.end },
];

const moved = (path: CameraPath, handle: PadHandle, point: Point): CameraPath => {
  if (handle !== 'bend') return { ...path, [handle]: point };
  return {
    ...path,
    bend: [point[0] - (path.start[0] + path.end[0]) / 2, point[1] - (path.start[1] + path.end[1]) / 2],
  };
};

const viewAt = (path: CameraPath, u: number) => {
  const push = clamp(path.push, -1, 1);
  const depth = push >= 0 ? push * u : -push * (1 - u);
  return 1 / (Math.pow(1 + path.zoom, u) * (1 + FRAME_PUSH * depth));
};

const timeX = (time: number) => PAD + time * (WIDTH - 2 * PAD);

const pathOf = (points: Array<{ x: number; y: number }>) =>
  points.map(({ x, y }, index) => `${index === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`).join(' ');

export default function CameraPathPad({
  path,
  aspect,
  playhead,
  seek,
  onChange,
}: {
  path: CameraPath;
  aspect: number;
  playhead(playhead: Ticks): number | null;
  seek(time: number): void;
  onChange(path: CameraPath): void;
}) {
  const svgRef = useRef<SVGSVGElement>(null);
  const cameraRef = useRef<SVGGElement>(null);
  const viewRef = useRef<SVGRectElement>(null);
  const scrubbing = useRef<'path' | 'strip' | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const times = Array.from({ length: SAMPLES + 1 }, (_, index) => index / SAMPLES);
  const points = times.map((time) => toPad(cameraPoint(path, cameraEase(path, time))));
  const length = points.reduce(
    (sum, { x, y }, index) => (index ? sum + Math.hypot(x - points[index - 1].x, y - points[index - 1].y) : 0),
    0,
  );

  useLayoutEffect(() => {
    const widest = Math.max(viewAt(path, 0), viewAt(path, 1));
    const size = Math.min(FRAME.width, FRAME.height * aspect);
    const place = () => {
      const time = playhead(getVideo().playhead);
      if (!cameraRef.current || !viewRef.current) return;
      cameraRef.current.style.display = time === null ? 'none' : '';
      if (time === null) return;
      const u = cameraEase(path, time);
      const { x, y } = toPad(cameraPoint(path, u));
      const width = (size * viewAt(path, u)) / widest;
      cameraRef.current.setAttribute('transform', `translate(${x.toFixed(2)},${y.toFixed(2)})`);
      viewRef.current.setAttribute('x', (-width / 2).toFixed(2));
      viewRef.current.setAttribute('y', (-width / aspect / 2).toFixed(2));
      viewRef.current.setAttribute('width', width.toFixed(2));
      viewRef.current.setAttribute('height', (width / aspect).toFixed(2));
    };
    place();
    return subscribeShownFrame(place);
  }, [path, aspect, playhead]);

  const stripFraction = useCallback(
    (ticks: Ticks) => {
      const time = playhead(ticks);
      return time === null ? null : timeX(time) / WIDTH;
    },
    [playhead],
  );

  const local = (event: ReactPointerEvent) => graphPoint(svgRef.current!, event, WIDTH, HEIGHT);

  const handleAt = (x: number, y: number) =>
    nearestWithin(
      [...handlesOf(path)].reverse().map(({ handle, point }) => {
        const at = toPad(point);
        return { target: { handle, anchor: at }, distance: Math.hypot(at.x - x, at.y - y) };
      }),
      HIT_RADIUS,
    );

  const scrubTo = (x: number, y: number) => {
    if (scrubbing.current === 'strip') {
      seek(clamp((x - PAD) / (WIDTH - 2 * PAD), 0, 1));
      return;
    }
    const current = playhead(getVideo().playhead) ?? 0;
    const distances = points.map(
      (point, index) => Math.hypot(point.x - x, point.y - y) + STAY * Math.abs(times[index] - current),
    );
    seek(times[distances.indexOf(Math.min(...distances))]);
  };

  const handlePointerDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    if (event.button !== 0) return;
    const pointer = local(event);
    svgRef.current?.setPointerCapture(event.pointerId);
    const hit = handleAt(pointer.x, pointer.y);
    if (hit) {
      setDrag({ handle: hit.handle, origin: pointer, anchor: hit.anchor });
      seek(HANDLE_TIMES[hit.handle]);
      return;
    }
    scrubbing.current = pointer.y > FLOOR || length < SHORT_PATH ? 'strip' : 'path';
    holdSeekResume(true);
    scrubTo(pointer.x, pointer.y);
  };

  const handlePointerMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const pointer = local(event);
    if (scrubbing.current) scrubTo(pointer.x, pointer.y);
    else if (drag) onChange(moved(path, drag.handle, fromPad(draggedPoint(drag, pointer, event.shiftKey))));
    else event.currentTarget.style.cursor = handleAt(pointer.x, pointer.y) ? 'grab' : 'ew-resize';
  };

  const handlePointerUp = () => {
    if (scrubbing.current) holdSeekResume(false);
    scrubbing.current = null;
    setDrag(null);
  };

  const tip = points[ARROW_AT];
  const back = points[ARROW_AT - 2];
  const angle = (Math.atan2(tip.y - back.y, tip.x - back.x) * 180) / Math.PI;
  const middle = toPad(middleOf(path));
  const centre = toPad([(path.start[0] + path.end[0]) / 2, (path.start[1] + path.end[1]) / 2]);
  const progress = times.map((time) => ({
    x: timeX(time),
    y: STRIP.bottom - cameraEase(path, time) * (STRIP.bottom - STRIP.top),
  }));

  return (
    <div className="relative bg-bg-primary rounded-md p-1">
      <div className="relative">
        <svg
          ref={svgRef}
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          className="block w-full h-auto touch-none select-none"
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerUp}
        >
          <g className="text-text-secondary" stroke="currentColor" strokeWidth={0.5} pointerEvents="none">
            <rect
              x={PAD}
              y={PAD}
              width={WIDTH - 2 * PAD}
              height={FLOOR - PAD}
              rx={4}
              fill="none"
              strokeOpacity={0.15}
            />
            <path
              d={`M${CENTRE.x},${PAD} V${FLOOR} M${PAD},${CENTRE.y} H${WIDTH - PAD}`}
              strokeOpacity={0.3}
              strokeDasharray="3 3"
            />
            <path d={`M${PAD},${STRIP.bottom} H${WIDTH - PAD}`} strokeOpacity={0.15} />
            <path d={pathOf(progress)} fill="none" strokeOpacity={0.6} strokeWidth={1} />
            {!path.circle && <line x1={centre.x} y1={centre.y} x2={middle.x} y2={middle.y} strokeWidth={1} />}
          </g>
          <g className="text-accent" pointerEvents="none">
            <path
              d={pathOf(points)}
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              strokeLinejoin="round"
              strokeLinecap="round"
            />
            {length >= SHORT_PATH && (
              <path
                d="M3,0 L-4,-4 L-4,4 Z"
                transform={`translate(${tip.x.toFixed(1)},${tip.y.toFixed(1)}) rotate(${angle.toFixed(1)})`}
                fill="currentColor"
              />
            )}
          </g>
          {handlesOf(path).map(({ handle, point }) => {
            const { x, y } = toPad(point);
            const isActive = drag?.handle === handle;
            const isBend = handle === 'bend';
            return (
              <circle
                key={handle}
                cx={x}
                cy={y}
                r={isBend ? BEND_RADIUS : POINT_RADIUS}
                fill={isActive ? '#ffffff' : isBend ? '#1e1e1e' : 'currentColor'}
                stroke={isBend ? 'currentColor' : '#1e1e1e'}
                className={isBend ? (isActive ? 'text-white' : 'text-text-secondary') : 'text-accent'}
                strokeWidth={isBend ? 1.25 : 1.5}
                pointerEvents="none"
              />
            );
          })}
          <g ref={cameraRef} className="text-text-primary" pointerEvents="none">
            <rect ref={viewRef} rx={2} fill="none" stroke="currentColor" strokeOpacity={0.6} strokeWidth={1} />
            <circle r={2} fill="currentColor" stroke="#1e1e1e" strokeWidth={0.75} />
          </g>
        </svg>
        <GraphPlayhead
          fractionOf={stripFraction}
          style={{
            top: `${((STRIP.top - 4) / HEIGHT) * 100}%`,
            bottom: `${((HEIGHT - STRIP.bottom - 4) / HEIGHT) * 100}%`,
          }}
        />
      </div>
    </div>
  );
}
