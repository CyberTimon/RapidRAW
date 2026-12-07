import { Coord } from './adjustments';

const INVERSION_STEPS = 16;
const INVERSION_TOLERANCE = 1e-7;
const DERIVATIVE_STEP = 1e-4;
const MAX_STEP = 0.1;

export interface WarpGrid {
  nodes: number;
  warp: Float32Array;
  unwarp: Float32Array;
}

export const parseWarpGrid = (buffer: ArrayBuffer): WarpGrid | null => {
  if (buffer.byteLength < 4) return null;
  const nodes = new DataView(buffer).getUint32(0, true);
  const count = nodes * nodes * 2;
  if (nodes < 2 || buffer.byteLength < 4 + count * 8) return null;
  return {
    nodes,
    warp: new Float32Array(buffer, 4, count),
    unwarp: new Float32Array(buffer, 4 + count * 4, count),
  };
};

const sample = (table: Float32Array, nodes: number, uv: Coord): Coord => {
  const last = nodes - 1;
  const gx = uv.x * last;
  const gy = uv.y * last;
  const x0 = Math.min(Math.max(Math.floor(gx), 0), last - 1);
  const y0 = Math.min(Math.max(Math.floor(gy), 0), last - 1);
  const tx = gx - x0;
  const ty = gy - y0;
  const lerp = (c: number) => {
    const at = (x: number, y: number) => table[(y * nodes + x) * 2 + c];
    const top = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * tx;
    const bottom = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * tx;
    return top + (bottom - top) * ty;
  };
  return { x: lerp(0), y: lerp(1) };
};

const invert = (grid: WarpGrid, raw: Coord, start: Coord): Coord => {
  const shown = { ...start };
  for (let step = 0; step < INVERSION_STEPS; step++) {
    const at = sample(grid.unwarp, grid.nodes, shown);
    const ex = at.x - raw.x;
    const ey = at.y - raw.y;
    if (Math.hypot(ex, ey) < INVERSION_TOLERANCE) break;
    const right = sample(grid.unwarp, grid.nodes, { x: shown.x + DERIVATIVE_STEP, y: shown.y });
    const down = sample(grid.unwarp, grid.nodes, { x: shown.x, y: shown.y + DERIVATIVE_STEP });
    const a = (right.x - at.x) / DERIVATIVE_STEP;
    const b = (down.x - at.x) / DERIVATIVE_STEP;
    const c = (right.y - at.y) / DERIVATIVE_STEP;
    const d = (down.y - at.y) / DERIVATIVE_STEP;
    const det = a * d - b * c;
    if (Math.abs(det) < 1e-12) break;
    const sx = (d * ex - b * ey) / det;
    const sy = (a * ey - c * ex) / det;
    const damp = Math.min(1, MAX_STEP / Math.hypot(sx, sy));
    shown.x -= sx * damp;
    shown.y -= sy * damp;
  }
  return shown;
};

export const unwarpUv = (grid: WarpGrid | null, uv: Coord): Coord => (grid ? sample(grid.unwarp, grid.nodes, uv) : uv);

const inside = (uv: Coord) => uv.x >= 0 && uv.x <= 1 && uv.y >= 0 && uv.y <= 1;

export const warpUv = (grid: WarpGrid | null, raw: Coord): Coord => {
  if (!grid) return raw;
  const guess = sample(grid.warp, grid.nodes, raw);
  const start = inside(raw) && Number.isFinite(guess.x) && Number.isFinite(guess.y) ? guess : raw;
  return invert(grid, raw, start);
};
