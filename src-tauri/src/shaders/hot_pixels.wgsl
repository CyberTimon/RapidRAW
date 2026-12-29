struct Params {
    stride: u32,
    base: u32,
    x0: u32,
    x1: u32,
    y0: u32,
    y1: u32,
    px: u32,
    py: u32,
    floor: f32,
    clip: f32,
    capacity: u32,
    words: u32,
    queued: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

const REACH: i32 = 2;
const ISOLATION: f32 = 21.0 / 24.0;
const CONTRAST: f32 = 0.25;
const SPILL: f32 = 0.25;
const MOST: u32 = 24u;

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> raw: array<u32>;
@group(0) @binding(2) var<storage, read> sites: array<u32>;
@group(0) @binding(3) var<storage, read_write> found: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> candidates: array<atomic<u32>>;

fn sample(i: i32) -> f32 {
    let word = raw[u32(i) >> 1u];
    return f32((word >> ((u32(i) & 1u) * 16u)) & 0xffffu);
}

fn site_of(x: u32, y: u32) -> u32 {
    return ((y % P.py) * P.px + x % P.px) * P.words;
}

fn count(s: u32) -> u32 {
    return sites[s];
}

fn black(s: u32) -> f32 {
    return bitcast<f32>(sites[s + 1u]);
}

fn neighbour(i: i32, s: u32, k: u32) -> f32 {
    return sample(i + bitcast<i32>(sites[s + 2u + 2u * k])) - bitcast<f32>(sites[s + 3u + 2u * k]);
}

fn median(i: i32, s: u32, center: f32, centered: bool) -> f32 {
    var v: array<f32, 25>;
    let neighbours = min(count(s), MOST);
    for (var k = 0u; k < neighbours; k++) {
        v[k] = neighbour(i, s, k);
    }
    var n = neighbours;
    if (centered) {
        v[n] = center;
        n += 1u;
    }
    for (var a = 1u; a < n; a++) {
        let key = v[a];
        var b = a;
        while (b > 0u && v[b - 1u] > key) {
            v[b] = v[b - 1u];
            b -= 1u;
        }
        v[b] = key;
    }
    let half = n / 2u;
    if (n % 2u == 0u) {
        return (v[half - 1u] + v[half]) * 0.5;
    }
    return v[half];
}

@compute @workgroup_size(16, 16)
fn screen(@builtin(global_invocation_id) id: vec3<u32>) {
    let x = P.x0 + id.x;
    let y = P.y0 + id.y;
    if (x >= P.x1 || y >= P.y1) {
        return;
    }
    let s = site_of(x, y);
    let i = i32((y - P.base) * P.stride + x);
    let v = sample(i) - black(s);
    let sign = select(-1.0, 1.0, v > neighbour(i, s, 0u));
    let neighbours = min(count(s), MOST);
    var lo = 3.40282347e38;
    var hi = -3.40282347e38;
    for (var k = 0u; k < neighbours; k++) {
        let q = neighbour(i, s, k);
        if (!(sign * (v - q) > max(P.floor, q * CONTRAST))) {
            return;
        }
        lo = min(lo, q);
        hi = max(hi, q);
    }
    let spread = max(P.floor, hi - lo);
    let hot = v - hi > max(spread, hi * CONTRAST);
    let dead = lo - v > max(spread, lo * CONTRAST);
    if (!hot && !dead) {
        return;
    }
    let slot = atomicAdd(&candidates[0], 1u);
    if (slot < P.queued) {
        atomicStore(&candidates[1u + slot], y * P.stride + x);
    }
}

@compute @workgroup_size(64, 1)
fn confirm(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= min(atomicLoad(&candidates[0]), P.queued)) {
        return;
    }
    let at = atomicLoad(&candidates[1u + id.x]);
    let x = at % P.stride;
    let y = at / P.stride;
    let s = site_of(x, y);
    let i = i32((y - P.base) * P.stride + x);
    let v = sample(i) - black(s);
    let deviation = v - median(i, s, v, true);
    var surround = 0.0;
    var spill = 0.0;
    for (var dy = -REACH; dy <= REACH; dy++) {
        for (var dx = -REACH; dx <= REACH; dx++) {
            if (dx != 0 || dy != 0) {
                let ni = i + dy * i32(P.stride) + dx;
                let ns = site_of(u32(i32(x) + dx), u32(i32(y) + dy));
                let value = sample(ni) - black(ns);
                let d = value - median(ni, ns, value, true);
                surround += abs(d);
                if (abs(dx) <= 1 && abs(dy) <= 1) {
                    if (deviation > 0.0 && value >= P.clip) {
                        return;
                    }
                    spill += d;
                }
            }
        }
    }
    let direction = select(-1.0, 1.0, deviation >= 0.0);
    if (abs(deviation) <= ISOLATION * surround || spill * direction > SPILL * abs(deviation)) {
        return;
    }

    let replacement = median(i, s, 0.0, false) + black(s);
    let slot = atomicAdd(&found[0], 1u);
    if (slot < P.capacity) {
        atomicStore(&found[1u + 2u * slot], y * P.stride + x);
        atomicStore(&found[2u + 2u * slot], u32(clamp(floor(replacement + 0.5), 0.0, 65535.0)));
    }
}
