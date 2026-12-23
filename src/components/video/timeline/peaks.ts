import type { FrameRate, TimelineItem } from '../../../types/video';
import { isRamped, sourceOffsets } from '../../../utils/video/model';
import { ticksToSeconds } from '../../../utils/video/time';
import type { WavePeaks } from './media';

const PEAK_MAX = 255;
const RAMP_SEGMENT_PX = 16;
const MAX_RAMP_SEGMENTS = 64;

interface SourceEdge {
  left: number;
  source: number;
}

export interface SourceSegment {
  from: SourceEdge;
  to: SourceEdge;
}

export const sourceSegments = (item: TimelineItem, width: number, fps: FrameRate): Array<SourceSegment> => {
  if (!('sourceIn' in item)) return [];
  const count = isRamped(item) ? Math.min(MAX_RAMP_SEGMENTS, Math.max(1, Math.ceil(width / RAMP_SEGMENT_PX))) : 1;
  const locals = Array.from({ length: count + 1 }, (_, index) => Math.round((item.duration * index) / count));
  const edges = sourceOffsets(item, locals, fps).map((offset, index) => ({
    left: (width * index) / count,
    source: ticksToSeconds(item.sourceIn + offset),
  }));
  return edges.slice(1).map((edge, index) => ({ from: edges[index], to: edge }));
};

export const sourceSecondsAt = (segments: Array<SourceSegment>) => {
  let segment = 0;
  return (x: number) => {
    while (segment + 1 < segments.length && x >= segments[segment].to.left) segment += 1;
    const { from: start, to: end } = segments[segment];
    const along = end.left > start.left ? Math.min(1, Math.max(0, (x - start.left) / (end.left - start.left))) : 0;
    return start.source + (end.source - start.source) * along;
  };
};

export const peakBetween = ({ rate, pool, levels }: WavePeaks, start: number, end: number) => {
  const base = levels[0];
  const first = Math.max(0, Math.floor(start * rate));
  if (first >= base.length) return 0;
  const last = Math.min(base.length, Math.max(first + 1, Math.ceil(end * rate)));
  let level = 0;
  let scale = 1;
  while (level + 1 < levels.length && last - first >= scale * pool) {
    level += 1;
    scale *= pool;
  }
  const values = levels[level];
  const to = Math.min(values.length, Math.max(Math.floor(first / scale) + 1, Math.ceil(last / scale)));
  let peak = 0;
  for (let index = Math.floor(first / scale); index < to; index++) if (values[index] > peak) peak = values[index];
  return peak / PEAK_MAX;
};

export const peaksDuration = ({ rate, levels }: WavePeaks) => levels[0].length / rate;

export const paintPeaks = (
  canvas: HTMLCanvasElement,
  peaks: WavePeaks,
  width: number,
  height: number,
  secondsAt: (column: number) => number,
  levelAt: (column: number, start: number, end: number) => number = () => 1,
) => {
  const context = canvas.getContext('2d');
  if (!context) return;
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  context.clearRect(0, 0, width, height);
  context.fillStyle = getComputedStyle(canvas).color;
  const middle = height / 2;
  context.beginPath();
  let start = secondsAt(0);
  for (let column = 0; column < width; column++) {
    const end = secondsAt(column + 1);
    const [low, high] = [Math.min(start, end), Math.max(start, end)];
    const extent = Math.min(1, peakBetween(peaks, low, high) * levelAt(column, low, high)) * middle;
    if (extent > 0) context.rect(column, middle - extent, 1, extent * 2);
    start = end;
  }
  context.fill();
};

export const stemsLevel = (stems: Array<WavePeaks>, gains: Array<number>, start: number, end: number) => {
  let mixed = 0;
  let full = 0;
  stems.forEach((peaks, index) => {
    const peak = peakBetween(peaks, start, end) ** 2;
    mixed += (gains[index] * peak) ** 2;
    full += peak ** 2;
  });
  return full > 0 ? (mixed / full) ** 0.25 : 1;
};
