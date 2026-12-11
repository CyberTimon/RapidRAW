import {
  useCallback,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { hasFineAdjustmentModifier } from '../../../utils/fineAdjustment';
import {
  BAND_HZ,
  EQ_KEYS,
  EqKey,
  MAX_EQ_DB,
  MAX_HZ,
  MAX_LOW_CUT_HZ,
  MIN_HIGH_CUT_HZ,
  MIN_HZ,
  SoundLevels,
  formatSoundLevel,
  frequencyToUnit,
  responseDb,
  soundFilters,
  unitToFrequency,
} from '../../../utils/video/sound';
import {
  OutputFrame,
  canvasColor,
  drawSpectrum,
  redrawOutput,
  useCanvasSize,
  useOutputDraw,
  useThemeChange,
} from './outputMeter';
import { GraphDrag, clamp, draggedPoint, graphPoint, nearestWithin } from '../inspector/CurveEditor';

const WIDTH = 280;
const HEIGHT = 132;
const GUTTER = 26;
const PAD = 6;
const AXIS = 12;
const PLOT_WIDTH = WIDTH - GUTTER - PAD;
const PLOT_HEIGHT = HEIGHT - PAD - AXIS;
const RANGE_DB = 15;
const SAMPLES = 160;
const HANDLE_RADIUS = 5;
const HIT_RADIUS = 11;
const DB_STEP = 0.5;
const FINE_DB_STEP = 0.1;
const LOW_CUT_OFF_HZ = MIN_HZ + 1;
const HIGH_CUT_OFF_HZ = 19500;
const HIGH_CUT_STEP_HZ = 50;
const KEY_SEMITONE = 2 ** (1 / 12);
const SPECTRUM_FLOOR_DB = -110;
const SPECTRUM_CEILING_DB = -25;
const DB_GRID = [12, 6, 0, -6, -12];
const FREQUENCY_GRID = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
const FREQUENCY_LABELS: Record<number, string> = { 100: '100', 1000: '1k', 10000: '10k' };

const x = (frequency: number) => GUTTER + frequencyToUnit(clamp(frequency, MIN_HZ, MAX_HZ)) * PLOT_WIDTH;
const y = (db: number) => PAD + (1 - (clamp(db, -RANGE_DB, RANGE_DB) + RANGE_DB) / (2 * RANGE_DB)) * PLOT_HEIGHT;
const frequencyAt = (px: number) => unitToFrequency((px - GUTTER) / PLOT_WIDTH);
const dbAt = (py: number) => (1 - (py - PAD) / PLOT_HEIGHT) * 2 * RANGE_DB - RANGE_DB;
const percent = (value: number, total: number) => `${(value / total) * 100}%`;

const isCut = (handle: EqKey): handle is 'lowCut' | 'highCut' => handle === 'lowCut' || handle === 'highCut';

const curveOf = (filters: ReturnType<typeof soundFilters>) =>
  Array.from({ length: SAMPLES + 1 }, (_, index) => {
    const frequency = unitToFrequency(index / SAMPLES);
    return `${x(frequency).toFixed(1)},${y(responseDb(filters, frequency)).toFixed(1)}`;
  });

const areaOf = (curve: Array<string>) => `M${GUTTER},${y(0)} L${curve.join(' L')} L${WIDTH - PAD},${y(0)} Z`;

const soloLevels = (levels: SoundLevels, handle: EqKey): SoundLevels =>
  EQ_KEYS.reduce((solo, key) => (key === handle ? solo : { ...solo, [key]: 0 }), levels);

const READOUTS: Array<EqKey> = [...EQ_KEYS.filter((handle) => !isCut(handle)), 'lowCut', 'highCut'];

const cutValue = (handle: 'lowCut' | 'highCut', frequency: number) =>
  handle === 'lowCut'
    ? frequency < LOW_CUT_OFF_HZ
      ? 0
      : Math.round(clamp(frequency, LOW_CUT_OFF_HZ, MAX_LOW_CUT_HZ))
    : frequency > HIGH_CUT_OFF_HZ
      ? 0
      : clamp(Math.round(frequency / HIGH_CUT_STEP_HZ) * HIGH_CUT_STEP_HZ, MIN_HIGH_CUT_HZ, HIGH_CUT_OFF_HZ);

const handleFrequency = (levels: SoundLevels, handle: EqKey) =>
  handle === 'lowCut'
    ? clamp(levels.lowCut || MIN_HZ, MIN_HZ, MAX_LOW_CUT_HZ)
    : handle === 'highCut'
      ? clamp(levels.highCut || MAX_HZ, MIN_HIGH_CUT_HZ, MAX_HZ)
      : BAND_HZ[handle];

interface Drag extends GraphDrag {
  handle: EqKey;
  sent: number;
}

export default function EqualizerGraph({
  levels,
  item,
  disabled,
  onChange,
}: {
  levels: SoundLevels;
  item: string;
  disabled: boolean;
  onChange(handle: EqKey, value: number, merge: boolean): void;
}) {
  const { t } = useTranslation();
  const svgRef = useRef<SVGSVGElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const color = useRef<string | null>(null);
  const drag = useRef<Drag | null>(null);
  const [active, setActive] = useState<EqKey | null>(null);
  const [hovered, setHovered] = useState<EqKey | null>(null);
  const filters = useMemo(() => soundFilters(levels), [levels]);
  const response = useCallback((frequency: number) => responseDb(filters, frequency), [filters]);
  const curve = useMemo(() => curveOf(filters), [filters]);
  const labels: Record<EqKey, string> = {
    lowCut: t('video.inspector.lowCut'),
    low: t('video.inspector.eq.low'),
    lowMid: t('video.inspector.eq.lowMid'),
    mid: t('video.inspector.eq.mid'),
    highMid: t('video.inspector.eq.highMid'),
    high: t('video.inspector.eq.high'),
    highCut: t('video.inspector.highCut'),
  };
  const display = (handle: EqKey) => {
    const value = levels[handle];
    return isCut(handle) && value <= 0 ? t('video.audio.off') : formatSoundLevel(handle, value);
  };
  const point = (handle: EqKey) => {
    const frequency = handleFrequency(levels, handle);
    return { x: x(frequency), y: y(isCut(handle) ? response(frequency) : levels[handle]) };
  };

  const draw = useCallback(({ spectrum, fresh }: OutputFrame) => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context || !fresh) return;
    context.clearRect(0, 0, canvas.width, canvas.height);
    if (!spectrum) return;
    color.current ??= canvasColor(canvas, 0.3);
    drawSpectrum(context, spectrum, canvas.width, canvas.height, SPECTRUM_FLOOR_DB, SPECTRUM_CEILING_DB, color.current);
  }, []);
  const redraw = useCallback(() => {
    color.current = null;
    redrawOutput(draw);
  }, [draw]);
  useOutputDraw(draw, item, canvasRef);
  useCanvasSize(canvasRef, redraw);
  useThemeChange(redraw);

  const send = (handle: EqKey, value: number, merge: boolean) => {
    if (value !== levels[handle]) onChange(handle, value, merge);
  };

  const local = (event: { clientX: number; clientY: number }) => graphPoint(svgRef.current!, event, WIDTH, HEIGHT);

  const hitAt = (px: number, py: number) =>
    nearestWithin(
      EQ_KEYS.map((handle) => ({ target: handle, distance: Math.hypot(point(handle).x - px, point(handle).y - py) })),
      HIT_RADIUS,
    );

  const valueAt = (handle: EqKey, px: number, py: number, fine: boolean) => {
    if (isCut(handle)) return cutValue(handle, frequencyAt(px));
    const step = fine ? FINE_DB_STEP : DB_STEP;
    return clamp(Math.round(dbAt(py) / step) * step, -MAX_EQ_DB, MAX_EQ_DB);
  };

  const handlePointerDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    if (disabled || event.button !== 0) return;
    const pointer = local(event);
    const handle = hitAt(pointer.x, pointer.y);
    if (!handle) return;
    event.preventDefault();
    svgRef.current?.querySelector<SVGCircleElement>(`[data-handle="${handle}"]`)?.focus();
    svgRef.current?.setPointerCapture(event.pointerId);
    drag.current = { handle, origin: pointer, anchor: point(handle), sent: levels[handle] };
    setActive(handle);
  };

  const handlePointerMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const pointer = local(event);
    const current = drag.current;
    if (!current) {
      if (!disabled) setHovered(hitAt(pointer.x, pointer.y));
      return;
    }
    const fine = hasFineAdjustmentModifier(event);
    const { x: px, y: py } = draggedPoint(current, pointer, fine);
    const value = valueAt(current.handle, px, py, fine);
    if (value === current.sent) return;
    current.sent = value;
    send(current.handle, value, true);
  };

  const handlePointerUp = () => {
    drag.current = null;
    setActive(null);
  };

  const handleDoubleClick = (event: ReactMouseEvent<SVGSVGElement>) => {
    const pointer = local(event);
    const handle = disabled ? null : hitAt(pointer.x, pointer.y);
    if (handle) send(handle, 0, false);
  };

  const handleKeyDown = (handle: EqKey) => (event: ReactKeyboardEvent<SVGCircleElement>) => {
    const value = levels[handle];
    const direction = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[event.key];
    if (event.key === 'Delete' || event.key === 'Backspace') {
      send(handle, 0, false);
    } else if (direction !== undefined && isCut(handle)) {
      const frequency = value > 0 ? value : handle === 'lowCut' ? LOW_CUT_OFF_HZ : HIGH_CUT_OFF_HZ;
      send(handle, cutValue(handle, frequency * KEY_SEMITONE ** direction), true);
    } else if (direction !== undefined) {
      const step = event.shiftKey ? FINE_DB_STEP : DB_STEP;
      send(
        handle,
        clamp(Math.round((value + direction * step) / FINE_DB_STEP) * FINE_DB_STEP, -MAX_EQ_DB, MAX_EQ_DB),
        true,
      );
    } else {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
  };

  const focus = active ?? hovered;
  const band = useMemo(
    () => (focus && levels[focus] !== 0 ? areaOf(curveOf(soundFilters(soloLevels(levels, focus)))) : null),
    [focus, levels],
  );

  return (
    <div className={clsx('mb-2', disabled && 'opacity-50')}>
      <div className="relative bg-bg-primary rounded-md p-1">
        <div className="relative">
          <canvas
            ref={canvasRef}
            className="absolute text-text-secondary pointer-events-none"
            style={{
              left: percent(GUTTER, WIDTH),
              top: percent(PAD, HEIGHT),
              width: percent(PLOT_WIDTH, WIDTH),
              height: percent(PLOT_HEIGHT, HEIGHT),
            }}
          />
          <svg
            ref={svgRef}
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            className={clsx(
              'relative block w-full h-auto touch-none select-none',
              disabled ? 'pointer-events-none' : focus ? 'cursor-grab' : 'cursor-default',
              active && 'cursor-grabbing',
            )}
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={handlePointerUp}
            onPointerCancel={handlePointerUp}
            onPointerLeave={() => setHovered(null)}
            onDoubleClick={handleDoubleClick}
            data-equalizer
          >
            <g className="text-text-secondary" pointerEvents="none">
              {DB_GRID.map((db) => (
                <g key={db}>
                  <line
                    x1={GUTTER}
                    x2={WIDTH - PAD}
                    y1={y(db)}
                    y2={y(db)}
                    stroke="currentColor"
                    strokeOpacity={db === 0 ? 0.4 : 0.12}
                    strokeWidth={db === 0 ? 0.75 : 0.5}
                  />
                  <text x={GUTTER - HANDLE_RADIUS - 3} y={y(db) + 3} textAnchor="end" fontSize={8} fill="currentColor">
                    {db > 0 ? `+${db}` : db < 0 ? `−${-db}` : '0'}
                  </text>
                </g>
              ))}
              {FREQUENCY_GRID.map((frequency) => (
                <g key={frequency}>
                  <line
                    x1={x(frequency)}
                    x2={x(frequency)}
                    y1={PAD}
                    y2={PAD + PLOT_HEIGHT}
                    stroke="currentColor"
                    strokeOpacity={FREQUENCY_LABELS[frequency] ? 0.18 : 0.08}
                    strokeWidth={0.5}
                  />
                  {FREQUENCY_LABELS[frequency] && (
                    <text x={x(frequency)} y={HEIGHT - 2} textAnchor="middle" fontSize={8} fill="currentColor">
                      {FREQUENCY_LABELS[frequency]}
                    </text>
                  )}
                </g>
              ))}
            </g>
            {band && (
              <path
                d={band}
                className="text-accent"
                fill="currentColor"
                fillOpacity={0.18}
                stroke="currentColor"
                strokeOpacity={0.45}
                strokeWidth={1}
                pointerEvents="none"
              />
            )}
            <path
              d={areaOf(curve)}
              className="text-accent"
              fill="currentColor"
              fillOpacity={0.12}
              pointerEvents="none"
            />
            <path
              d={`M${curve.join(' L')}`}
              fill="none"
              stroke="currentColor"
              className="text-accent"
              strokeWidth={2}
              strokeLinejoin="round"
              pointerEvents="none"
            />
            {EQ_KEYS.map((handle) => {
              const { x: cx, y: cy } = point(handle);
              const on = levels[handle] !== 0;
              const highlighted = focus === handle;
              return (
                <circle
                  key={handle}
                  data-handle={handle}
                  cx={cx}
                  cy={cy}
                  r={HANDLE_RADIUS}
                  tabIndex={disabled ? -1 : 0}
                  role="slider"
                  aria-label={labels[handle]}
                  aria-valuetext={display(handle)}
                  className={clsx('outline-none', highlighted ? 'text-white' : 'text-accent')}
                  fill={on || highlighted ? 'currentColor' : '#1e1e1e'}
                  stroke={on || highlighted ? '#1e1e1e' : 'currentColor'}
                  strokeWidth={1.5}
                  onFocus={() => setHovered(handle)}
                  onBlur={() => setHovered(null)}
                  onKeyDown={handleKeyDown(handle)}
                />
              );
            })}
            {focus && (
              <text
                x={clamp(point(focus).x, GUTTER + 30, WIDTH - PAD - 30)}
                y={point(focus).y > PAD + 22 ? point(focus).y - HANDLE_RADIUS - 5 : point(focus).y + HANDLE_RADIUS + 11}
                textAnchor="middle"
                fontSize={9}
                fill="currentColor"
                className="text-text-primary"
                pointerEvents="none"
              >
                {`${labels[focus]} ${display(focus)}`}
              </text>
            )}
          </svg>
        </div>
      </div>
      <div className="grid grid-cols-5 gap-1 mt-2">
        {READOUTS.map((handle) => (
          <div
            key={handle}
            className={clsx('min-w-0 flex flex-col items-center select-none', handle === 'highCut' && 'col-start-5')}
            onMouseEnter={() => setHovered(handle)}
            onMouseLeave={() => setHovered(null)}
            onDoubleClick={() => !disabled && send(handle, 0, false)}
          >
            <span
              className={clsx(
                'max-w-full text-[10px] truncate',
                focus === handle ? 'text-accent' : 'text-text-secondary',
              )}
            >
              {labels[handle]}
            </span>
            <span className="max-w-full text-xs tabular-nums text-text-primary truncate">{display(handle)}</span>
          </div>
        ))}
      </div>
    </div>
  );
}
