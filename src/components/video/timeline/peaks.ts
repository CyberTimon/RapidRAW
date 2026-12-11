import type { WavePeaks } from './media';

const PEAK_MAX = 255;

const peakBetween = ({ rate, pool, levels }: WavePeaks, start: number, end: number) => {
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
