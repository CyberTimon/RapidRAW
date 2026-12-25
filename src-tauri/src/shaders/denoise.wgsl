struct Params {
    grid: Grid,
    tune: vec4<f32>,
    amount: vec4<f32>,
    level: vec4<u32>,
    masks: array<vec4<f32>, 16>,
}

@group(0) @binding(7) var<uniform> params: Params;

const SRGB: u32 = 1u;
const MASKED: u32 = 2u;
const RESID: u32 = 4u;
const SHIFT: u32 = 8u;
const PLANE: u32 = 16u;
const PILOT: u32 = 0u;
const WIENER: u32 = 1u;
const SINGLE: u32 = 2u;
const TX: i32 = 16;
const BAND: i32 = 64;
const GROUP: i32 = 4;
const HIST: u32 = 1024u;
const FLOOR_BINS: u32 = 20u;
const FLOOR_SUBS: u32 = 32u;
const MIN_NOISE: f32 = 0.02;
const ST: i32 = 16;
const SIN: i32 = 22;
const SH: i32 = 8;
const SPLANE: i32 = 308;
const SMALL_MIX: f32 = 0.4;
const FLAT_GATE: f32 = 8.0;
const DCT4 = mat4x4<f32>(
    vec4<f32>(0.5, 0.65328148, 0.5, 0.27059805),
    vec4<f32>(0.5, 0.27059805, -0.5, -0.65328148),
    vec4<f32>(0.5, -0.27059805, -0.5, 0.65328148),
    vec4<f32>(0.5, -0.65328148, 0.5, -0.27059805),
);

const C1: f32 = 0.49039264;
const C2: f32 = 0.46193977;
const C3: f32 = 0.41573481;
const C4: f32 = 0.35355339;
const C5: f32 = 0.27778512;
const C6: f32 = 0.19134172;
const C7: f32 = 0.09754516;

var<workgroup> blk: array<f32, 1152>;
var<workgroup> pblk: array<f32, 1152>;
var<workgroup> fin: array<f32, 576>;
var<workgroup> sums: array<f32, 128>;
var<workgroup> tile: array<vec4<f32>, 361>;
var<workgroup> hbuf: array<vec4<f32>, 152>;
var<workgroup> rin: array<vec2<f32>, 128>;
var<workgroup> rab: array<vec3<f32>, 128>;
var<workgroup> stile: array<f32, 616>;
var<workgroup> sblk: array<f32, 1785>;

struct Oct {
    lo: vec4<f32>,
    hi: vec4<f32>,
}

const ODD1 = vec4<f32>(C1, C3, C5, C7);
const ODD3 = vec4<f32>(C3, -C7, -C1, -C5);
const ODD5 = vec4<f32>(C5, -C1, C7, C3);
const ODD7 = vec4<f32>(C7, -C5, C3, -C1);

fn fdct(v: Oct) -> Oct {
    let s = v.lo + v.hi.wzyx;
    let d = v.lo - v.hi.wzyx;
    let e0 = s.x + s.w;
    let e1 = s.y + s.z;
    let e2 = s.x - s.w;
    let e3 = s.y - s.z;
    return Oct(
        vec4<f32>(C4 * (e0 + e1), dot(d, ODD1), C2 * e2 + C6 * e3, dot(d, ODD3)),
        vec4<f32>(C4 * (e0 - e1), dot(d, ODD5), C6 * e2 - C2 * e3, dot(d, ODD7)),
    );
}

fn idct(v: Oct) -> Oct {
    let p = C4 * (v.lo.x + v.hi.x);
    let q = C4 * (v.lo.x - v.hi.x);
    let r = C2 * v.lo.z + C6 * v.hi.z;
    let u = C6 * v.lo.z - C2 * v.hi.z;
    let e = vec4<f32>(p + r, q + u, q - u, p - r);
    let d = vec4<f32>(v.lo.y, v.lo.w, v.hi.y, v.hi.w);
    let o = vec4<f32>(dot(d, ODD1), dot(d, ODD3), dot(d, ODD5), dot(d, ODD7));
    return Oct(e + o, (e - o).wzyx);
}

fn get_row(t: i32, r: i32) -> Oct {
    let i = (t * 8 + r) * 9;
    return Oct(
        vec4<f32>(blk[i], blk[i + 1], blk[i + 2], blk[i + 3]),
        vec4<f32>(blk[i + 4], blk[i + 5], blk[i + 6], blk[i + 7]),
    );
}

fn set_row(t: i32, r: i32, v: Oct) {
    let i = (t * 8 + r) * 9;
    blk[i] = v.lo.x;
    blk[i + 1] = v.lo.y;
    blk[i + 2] = v.lo.z;
    blk[i + 3] = v.lo.w;
    blk[i + 4] = v.hi.x;
    blk[i + 5] = v.hi.y;
    blk[i + 6] = v.hi.z;
    blk[i + 7] = v.hi.w;
}

fn set_row_p(t: i32, r: i32, v: Oct) {
    let i = (t * 8 + r) * 9;
    pblk[i] = v.lo.x;
    pblk[i + 1] = v.lo.y;
    pblk[i + 2] = v.lo.z;
    pblk[i + 3] = v.lo.w;
    pblk[i + 4] = v.hi.x;
    pblk[i + 5] = v.hi.y;
    pblk[i + 6] = v.hi.z;
    pblk[i + 7] = v.hi.w;
}

fn get_col(t: i32, c: i32) -> Oct {
    let i = t * 72 + c;
    return Oct(
        vec4<f32>(blk[i], blk[i + 9], blk[i + 18], blk[i + 27]),
        vec4<f32>(blk[i + 36], blk[i + 45], blk[i + 54], blk[i + 63]),
    );
}

fn get_col_p(t: i32, c: i32) -> Oct {
    let i = t * 72 + c;
    return Oct(
        vec4<f32>(pblk[i], pblk[i + 9], pblk[i + 18], pblk[i + 27]),
        vec4<f32>(pblk[i + 36], pblk[i + 45], pblk[i + 54], pblk[i + 63]),
    );
}

fn set_col(t: i32, c: i32, v: Oct) {
    let i = t * 72 + c;
    blk[i] = v.lo.x;
    blk[i + 9] = v.lo.y;
    blk[i + 18] = v.lo.z;
    blk[i + 27] = v.lo.w;
    blk[i + 36] = v.hi.x;
    blk[i + 45] = v.hi.y;
    blk[i + 54] = v.hi.z;
    blk[i + 63] = v.hi.w;
}

fn texel(pilot: bool, x: i32, y: i32, w: i32) -> f32 {
    let p = vec2<i32>(mirror(x, w), y);
    if (pilot) { return textureLoad(t2, p, 0).r; }
    return textureLoad(t0, p, 0)[params.grid.channel];
}

fn texel_row(pilot: bool, x: i32, y: i32, size: vec2<i32>) -> Oct {
    let sy = mirror(y, size.y);
    return Oct(
        vec4<f32>(texel(pilot, x, sy, size.x), texel(pilot, x + 1, sy, size.x), texel(pilot, x + 2, sy, size.x), texel(pilot, x + 3, sy, size.x)),
        vec4<f32>(texel(pilot, x + 4, sy, size.x), texel(pilot, x + 5, sy, size.x), texel(pilot, x + 6, sy, size.x), texel(pilot, x + 7, sy, size.x)),
    );
}

fn table_at(base: u32, k: i32) -> f32 {
    return data[base + u32(k) / 4u][k % 4];
}

fn table_col(base: u32, r: i32) -> Oct {
    return Oct(
        vec4<f32>(table_at(base, r), table_at(base, 8 + r), table_at(base, 16 + r), table_at(base, 24 + r)),
        vec4<f32>(table_at(base, 32 + r), table_at(base, 40 + r), table_at(base, 48 + r), table_at(base, 56 + r)),
    );
}

fn mirror(i: i32, n: i32) -> i32 {
    let j = abs(i);
    return clamp(select(j, 2 * (n - 1) - j, j > n - 1), 0, n - 1);
}

fn linear_at(p: vec2<i32>) -> vec4<f32> {
    let c = textureLoad(t0, p, 0);
    if ((params.grid.flags & SRGB) != 0u) {
        return vec4<f32>(srgb_to_linear(c.rgb), c.a);
    }
    return c;
}

fn hist_key(v: f32) -> u32 {
    return u32(clamp(floor(log2(max(v, 1e-30)) * 16.0) + 768.0, 0.0, 1023.0));
}

fn amount_at(p: vec2<i32>) -> f32 {
    let chroma = params.grid.channel > 0u;
    if ((params.grid.flags & MASKED) == 0u) {
        return select(params.amount.x, params.amount.y, chroma);
    }
    let a = textureLoad(t1, clamp(p, vec2<i32>(0), vec2<i32>(params.grid.dst) - 1), 0);
    return select(a.x, a.y, chroma);
}

fn noise_at(p: vec2<i32>) -> f32 {
    return max(textureLoad(t0, clamp(p, vec2<i32>(0), vec2<i32>(params.grid.dst) - 1), 0).w, MIN_NOISE);
}

fn source_noise(a: f32) -> f32 {
    return select(1.0, max(a - 1.0, MIN_NOISE), a > 1.0);
}

fn gain_of(a: f32) -> f32 {
    let k = 1.0 + 3.0 * max(a - 0.5, 0.0);
    return k * k;
}

fn blend_of(a: f32) -> f32 {
    return clamp(2.0 * a * exp2(params.tune.y), 0.0, 1.0);
}

fn sweep(i: i32, group: vec2<u32>, mode: u32, stride: i32) {
    let wiener = mode == WIENER;
    let single = mode == SINGLE;
    let size = vec2<i32>(params.grid.dst);
    let shift = (params.grid.flags & SHIFT) != 0u;
    let ph = select(0, 1, shift);
    let t = i / 8;
    let r = i % 8;
    let ow = stride * TX - 6;
    let ring = select(GROUP, 3, stride == 3);
    let x0 = ow * i32(group.x) - 7 + ph;
    let ox0 = x0 + 6;
    let oy0 = BAND * i32(group.y);
    let oy1 = min(oy0 + BAND, size.y);
    let j0 = (oy0 - ph + stride - 1) / stride;
    let j1 = (oy1 + 6 - ph) / stride;
    let y0 = stride * j0 - 7 + ph;
    let xb = x0 + stride * t;
    let live = xb < size.x;
    let thr = table_col(params.level.x, r);
    let sig = table_col(params.level.x + 16u, r);
    let dc = select(vec4<f32>(0.0), vec4<f32>(1.0, 0.0, 0.0, 0.0), r == 0);
    let zero = Oct(vec4<f32>(0.0), vec4<f32>(0.0));
    var hz = zero;
    var hp = zero;

    var acc = zero;
    var wsum = 0.0;
    var gain = Oct(vec4<f32>(1.0), vec4<f32>(1.0));
    for (var j = j0; j <= j1; j = j + 1) {
        let yb = stride * j - 7 + ph;
        let q = (r - yb) & 7;
        let amount = amount_at(vec2<i32>(xb + 4, yb + 4));
        let k2 = gain_of(amount) * noise_at(vec2<i32>(xb + 4, yb + 4));
        if (live && (j == j0 || q >= 8 - stride)) {
            hz = fdct(texel_row(false, xb, yb + q, size));
            if (wiener) { hp = fdct(texel_row(true, xb, yb + q, size)); }
        }
        if (live) {
            set_row(t, q, hz);
            if (wiener) { set_row_p(t, q, hp); }
        }
        workgroupBarrier();
        if (live) {
            let c = fdct(get_col(t, r));
            if (wiener) {
                let p = fdct(get_col_p(t, r));
                let p2 = Oct(p.lo * p.lo, p.hi * p.hi);
                gain = Oct(
                    max(p2.lo / max(p2.lo + k2 * sig.lo, vec4<f32>(1e-30)), dc),
                    p2.hi / max(p2.hi + k2 * sig.hi, vec4<f32>(1e-30)),
                );
                sums[i] = dot(gain.lo, gain.lo) + dot(gain.hi, gain.hi);
            } else {
                let c2 = Oct(c.lo * c.lo, c.hi * c.hi);
                gain = Oct(
                    select(vec4<f32>(0.0), vec4<f32>(1.0), c2.lo > k2 * thr.lo),
                    select(vec4<f32>(0.0), vec4<f32>(1.0), c2.hi > k2 * thr.hi),
                );
                if (single) {
                    gain = Oct(
                        gain.lo * c2.lo / max(c2.lo + k2 * sig.lo, vec4<f32>(1e-30)),
                        gain.hi * c2.hi / max(c2.hi + k2 * sig.hi, vec4<f32>(1e-30)),
                    );
                }
                gain.lo = max(gain.lo, dc);
                sums[i] = dot(gain.lo, gain.lo) + dot(gain.hi, gain.hi);
            }
            var keep = gain;
            if (mode != PILOT) {
                let a = blend_of(amount);
                keep = Oct(1.0 - a + a * gain.lo, 1.0 - a + a * gain.hi);
            }
            set_col(t, r, idct(Oct(c.lo * keep.lo, c.hi * keep.hi)));
        }
        workgroupBarrier();
        if (live) {
            let u = idct(get_row(t, q));
            let b = t * 8;
            let w = 1.0 / (sums[b] + sums[b + 1] + sums[b + 2] + sums[b + 3] + sums[b + 4] + sums[b + 5] + sums[b + 6] + sums[b + 7]);
            acc = Oct(acc.lo + w * u.lo, acc.hi + w * u.hi);
            wsum += w;
            if (q < stride) {
                let f = ((((j - j0) * stride + q) % ring) * TX + t) * 9;
                fin[f] = acc.lo.x;
                fin[f + 1] = acc.lo.y;
                fin[f + 2] = acc.lo.z;
                fin[f + 3] = acc.lo.w;
                fin[f + 4] = acc.hi.x;
                fin[f + 5] = acc.hi.y;
                fin[f + 6] = acc.hi.z;
                fin[f + 7] = acc.hi.w;
                fin[f + 8] = wsum;
                acc = zero;
                wsum = 0.0;
            }
        }
        workgroupBarrier();
        let last = (j - j0) * stride + stride - 1;
        if (last % ring == ring - 1 || j == j1) {
            let first = last - last % ring;
            for (var n = i; n < (last - first + 1) * ow; n = n + TX * 8) {
                let rel = first + n / ow;
                let y = y0 + rel;
                let x = ox0 + n % ow;
                if (y >= oy0 && y < oy1 && x >= 0 && x < size.x) {
                    let row = (rel % ring) * TX;
                    let d = x - x0;
                    let lo = (d - 8 + stride) / stride;
                    var num = 0.0;
                    var den = 0.0;
                    for (var m = 0; m <= d / stride - lo; m = m + 1) {
                        let f = (row + lo + m) * 9;
                        num += fin[f + d - stride * (lo + m)];
                        den += fin[f + 8];
                    }
                    var v = num / den;
                    if (shift) { v = 0.5 * (v + textureLoad(t3, vec2<i32>(x, y), 0).r); }
                    textureStore(out_r32, vec2<i32>(x, y), vec4<f32>(v, 0.0, 0.0, 0.0));
                }
            }
        }
    }
}

@compute @workgroup_size(128, 1, 1)
fn dn_hard(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    sweep(i32(i), g.xy, PILOT, 2);
}

@compute @workgroup_size(128, 1, 1)
fn dn_wiener(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    sweep(i32(i), g.xy, WIENER, 2);
}

@compute @workgroup_size(128, 1, 1)
fn dn_hard3(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    sweep(i32(i), g.xy, PILOT, 3);
}

@compute @workgroup_size(128, 1, 1)
fn dn_wiener3(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    sweep(i32(i), g.xy, WIENER, 3);
}

@compute @workgroup_size(128, 1, 1)
fn dn_single(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    sweep(i32(i), g.xy, SINGLE, 2);
}

fn small_mat(o: i32) -> mat4x4<f32> {
    return mat4x4<f32>(
        vec4<f32>(stile[o], stile[o + 1], stile[o + 2], stile[o + 3]),
        vec4<f32>(stile[o + SIN], stile[o + SIN + 1], stile[o + SIN + 2], stile[o + SIN + 3]),
        vec4<f32>(stile[o + 2 * SIN], stile[o + 2 * SIN + 1], stile[o + 2 * SIN + 2], stile[o + 2 * SIN + 3]),
        vec4<f32>(stile[o + 3 * SIN], stile[o + 3 * SIN + 1], stile[o + 3 * SIN + 2], stile[o + 3 * SIN + 3]),
    );
}

fn small_table(base: u32) -> mat4x4<f32> {
    return mat4x4<f32>(data[base], data[base + 1u], data[base + 2u], data[base + 3u]);
}

fn wgain(p: vec4<f32>, s: vec4<f32>) -> vec4<f32> {
    let p2 = p * p;
    return p2 / max(p2 + s, vec4<f32>(1e-30));
}

fn hgain(c: vec4<f32>, t: vec4<f32>) -> vec4<f32> {
    return select(vec4<f32>(0.0), vec4<f32>(1.0), c * c > t);
}

fn small_block(i: i32, o: vec2<i32>, base: vec2<i32>, wiener: bool) {
    let ph = select(0, 1, i >= 60);
    let j = i - ph * 60;
    let n = 10 - ph;
    let bo = o - 3 + ph + 2 * vec2<i32>(j % n, j / n);
    let lo = bo - base;
    let dt = transpose(DCT4);
    let c = DCT4 * small_mat(lo.y * SIN + lo.x) * dt;
    let amount = amount_at(bo + 2);
    let k2 = gain_of(amount) * noise_at(bo + 2);
    var g: mat4x4<f32>;
    if (wiener) {
        let sig = small_table(params.level.x + 36u);
        let p = DCT4 * small_mat(SPLANE + lo.y * SIN + lo.x) * dt;
        g = mat4x4<f32>(wgain(p[0], k2 * sig[0]), wgain(p[1], k2 * sig[1]), wgain(p[2], k2 * sig[2]), wgain(p[3], k2 * sig[3]));
    } else {
        let thr = small_table(params.level.x + 32u);
        g = mat4x4<f32>(hgain(c[0], k2 * thr[0]), hgain(c[1], k2 * thr[1]), hgain(c[2], k2 * thr[2]), hgain(c[3], k2 * thr[3]));
    }
    g[0].x = 1.0;
    let w = 1.0 / (dot(g[0], g[0]) + dot(g[1], g[1]) + dot(g[2], g[2]) + dot(g[3], g[3]));
    let a = select(1.0, blend_of(amount), wiener);
    let kept = mat4x4<f32>(c[0] * (1.0 - a + a * g[0]), c[1] * (1.0 - a + a * g[1]), c[2] * (1.0 - a + a * g[2]), c[3] * (1.0 - a + a * g[3]));
    let u = dt * kept * DCT4;
    let s = i * 17;
    sblk[s] = w * u[0].x;
    sblk[s + 1] = w * u[0].y;
    sblk[s + 2] = w * u[0].z;
    sblk[s + 3] = w * u[0].w;
    sblk[s + 4] = w * u[1].x;
    sblk[s + 5] = w * u[1].y;
    sblk[s + 6] = w * u[1].z;
    sblk[s + 7] = w * u[1].w;
    sblk[s + 8] = w * u[2].x;
    sblk[s + 9] = w * u[2].y;
    sblk[s + 10] = w * u[2].z;
    sblk[s + 11] = w * u[2].w;
    sblk[s + 12] = w * u[3].x;
    sblk[s + 13] = w * u[3].y;
    sblk[s + 14] = w * u[3].z;
    sblk[s + 15] = w * u[3].w;
    sblk[s + 16] = w;
}

fn small(i: i32, group: vec2<u32>, wiener: bool) {
    let size = vec2<i32>(params.grid.dst);
    let o = vec2<i32>(group) * vec2<i32>(ST, SH);
    let base = o - 3;
    for (var k = i; k < SPLANE; k = k + 128) {
        let p = vec2<i32>(mirror(base.x + k % SIN, size.x), mirror(base.y + k / SIN, size.y));
        stile[k] = textureLoad(t0, p, 0)[params.grid.channel];
        if (wiener) { stile[SPLANE + k] = textureLoad(t2, p, 0).r; }
    }
    workgroupBarrier();
    if (i < 105) { small_block(i, o, base, wiener); }
    workgroupBarrier();
    let px = vec2<i32>(i % ST, i / ST);
    var num = 0.0;
    var den = 0.0;
    for (var ph = 0; ph < 2; ph = ph + 1) {
        let n = 10 - ph;
        let b0 = (px - ph + 1) / 2;
        for (var by = b0.y; by <= b0.y + 1; by = by + 1) {
            for (var bx = b0.x; bx <= b0.x + 1; bx = bx + 1) {
                let l = px + 3 - ph - 2 * vec2<i32>(bx, by);
                let s = (ph * 60 + by * n + bx) * 17;
                num += sblk[s + l.y * 4 + l.x];
                den += sblk[s + 16];
            }
        }
    }
    let p = o + px;
    if (p.x < size.x && p.y < size.y) {
        var v = num / den;
        if (wiener) { v = mix(textureLoad(t3, p, 0).r, v, SMALL_MIX); }
        textureStore(out_r32, p, vec4<f32>(v, 0.0, 0.0, 0.0));
    }
}

@compute @workgroup_size(128, 1, 1)
fn dn_hard4(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    small(i32(i), g.xy, false);
}

@compute @workgroup_size(128, 1, 1)
fn dn_wiener4(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    small(i32(i), g.xy, true);
}

fn chroma_load(t: texture_2d<f32>, p: vec2<i32>, channel: u32) -> f32 {
    let v = textureLoad(t, p, 0);
    return select(v.r, v[channel], (params.grid.flags & PLANE) != 0u);
}

@compute @workgroup_size(128, 1, 1)
fn dn_guided(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) g: vec3<u32>) {
    let size = vec2<i32>(params.grid.dst);
    let channel = params.grid.channel;
    let t = i32(i);
    let x = i32(g.x) * 120 - 4 + t;
    let mx = mirror(x, size.x);
    let oy0 = BAND * i32(g.y);
    let oy1 = min(oy0 + BAND, size.y);
    let stats = t >= 2 && t < 126;
    let apply = t >= 4 && t < 124 && x < size.x;
    var s0 = vec4<f32>(0.0);
    var s1 = vec4<f32>(0.0);
    var s2 = vec4<f32>(0.0);
    var s3 = vec4<f32>(0.0);
    var a0 = vec3<f32>(0.0);
    var a1 = vec3<f32>(0.0);
    var a2 = vec3<f32>(0.0);
    var a3 = vec3<f32>(0.0);
    for (var y = oy0 - 4; y < oy1 + 4; y = y + 1) {
        let p = vec2<i32>(mx, mirror(y, size.y));
        rin[t] = vec2<f32>(textureLoad(t0, p, 0).r, chroma_load(t3, p, channel));
        workgroupBarrier();
        var h = vec4<f32>(0.0);
        if (stats) {
            for (var dx = -2; dx <= 2; dx = dx + 1) {
                let v = rin[t + dx];
                h += vec4<f32>(v, v.x * v);
            }
        }
        let m = (s0 + s1 + s2 + s3 + h) / 25.0;
        s0 = s1;
        s1 = s2;
        s2 = s3;
        s3 = h;
        let c = vec2<i32>(mx, mirror(y - 2, size.y));
        let e = params.tune.z * max(textureLoad(t2, c, 0).w, MIN_NOISE);
        let w = max(m.z - m.x * m.x, 0.0);
        let a = (m.w - m.x * m.y) / (w + e);
        rab[t] = vec3<f32>(a, m.y - a * m.x, 1.0 - params.tune.w * w / max(w + FLAT_GATE * e, 1e-30));
        workgroupBarrier();
        var k = vec3<f32>(0.0);
        if (apply) {
            for (var dx = -2; dx <= 2; dx = dx + 1) {
                k += rab[t + dx];
            }
        }
        let ab = (a0 + a1 + a2 + a3 + k) / 25.0;
        a0 = a1;
        a1 = a2;
        a2 = a3;
        a3 = k;
        let yo = y - 4;
        if (apply && yo >= oy0) {
            let q = vec2<i32>(x, yo);
            let v = chroma_load(t3, q, channel);
            let out = ab.x * textureLoad(t0, q, 0).r + ab.y;
            textureStore(out_r32, q, vec4<f32>(mix(v, out, blend_of(amount_at(q)) * ab.z), 0.0, 0.0, 0.0));
        }
    }
}

@compute @workgroup_size(8, 8, 1)
fn dn_stab(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let src = linear_at(vec2<i32>(id.xy));
    let c = src.rgb;
    let y = dot(c, LUMA_COEFF);
    let q = sqrt(max(y, 0.0) + params.tune.x);
    let d = (c - y) / (2.0 * q);
    textureStore(out_f16, id.xy, vec4<f32>(q, d.b, d.r, source_noise(src.a)));
}

fn planes_at(p: vec2<i32>) -> vec3<f32> {
    return vec3<f32>(textureLoad(t2, p, 0).r, textureLoad(t3, p, 0).r, textureLoad(t4, p, 0).r);
}

fn channel_mask() -> vec3<bool> {
    let m = params.level.y;
    return vec3<bool>((m & 1u) != 0u, (m & 2u) != 0u, (m & 4u) != 0u);
}

fn up_resid(p: vec2<i32>) -> vec3<f32> {
    if ((params.grid.flags & RESID) == 0u) { return vec3<f32>(0.0); }
    return tap_sample(t5, tap_from(vec2<f32>(p) * 0.5 - 0.25, params.grid.src)).xyz;
}

fn down_tile(l: vec2<u32>, g: vec2<u32>, planes: bool) -> vec4<f32> {
    let src = vec2<i32>(params.grid.src);
    let o = vec2<i32>(g) * 16 - 2;
    let i = i32(l.y * 8u + l.x);
    for (var k = i; k < 361; k = k + 64) {
        let p = vec2<i32>(mirror(o.x + k % 19, src.x), mirror(o.y + k / 19, src.y));
        if (planes) {
            tile[k] = vec4<f32>(planes_at(p), 0.0);
        } else {
            tile[k] = textureLoad(t0, p, 0);
        }
    }
    workgroupBarrier();
    for (var k = i; k < 152; k = k + 64) {
        let b = (k / 8) * 19 + (k % 8) * 2;
        hbuf[k] = tile[b] + 4.0 * (tile[b + 1] + tile[b + 3]) + 6.0 * tile[b + 2] + tile[b + 4];
    }
    workgroupBarrier();
    let b = i32(l.y) * 16 + i32(l.x);
    return (hbuf[b] + 4.0 * (hbuf[b + 8] + hbuf[b + 24]) + 6.0 * hbuf[b + 16] + hbuf[b + 32]) / 256.0;
}

@compute @workgroup_size(8, 8, 1)
fn dn_down(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_id) l: vec3<u32>, @builtin(workgroup_id) g: vec3<u32>) {
    let v = down_tile(l.xy, g.xy, false);
    if (outside(id)) { return; }
    textureStore(out_f32, id.xy, v);
}

@compute @workgroup_size(8, 8, 1)
fn dn_strength(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    var a = params.amount.xy;
    for (var i = 0u; i < u32(params.amount.z); i = i + 1u) {
        let m = params.masks[i / 2u];
        a += textureLoad(layers, id.xy, i32(i), 0).r * select(m.xy, m.zw, (i & 1u) == 1u);
    }
    textureStore(out_f16, id.xy, vec4<f32>(clamp(a, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn dn_resid(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_id) l: vec3<u32>, @builtin(workgroup_id) g: vec3<u32>) {
    let d = down_tile(l.xy, g.xy, true).xyz;
    if (outside(id)) { return; }
    let r = textureLoad(t0, id.xy, 0).xyz - d;
    textureStore(out_f32, id.xy, vec4<f32>(select(vec3<f32>(0.0), r, channel_mask()), 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn dn_fuse(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = vec2<i32>(id.xy);
    let o = planes_at(p) + up_resid(p);
    textureStore(out_f32, id.xy, vec4<f32>(select(vec3<f32>(0.0), o, channel_mask()), 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn dn_final(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = vec2<i32>(id.xy);
    let src = linear_at(p);
    let f = params.tune.x;
    let y0 = dot(src.rgb, LUMA_COEFF);
    let c0 = (src.rgb - y0) / (2.0 * sqrt(max(y0, 0.0) + f));
    let m = channel_mask();
    let o = planes_at(p) + up_resid(p);
    var y = y0;
    if (m.x) {
        var l = o.x;
        if ((params.grid.flags & REFINE) != 0u) {
            let h = i32(params.grid.dst.y) - 1;
            l += DA_BLUR.x * textureLoad(t1, p, 0).r
                + DA_BLUR.y * (textureLoad(t1, vec2<i32>(p.x, max(p.y - 1, 0)), 0).r + textureLoad(t1, vec2<i32>(p.x, min(p.y + 1, h)), 0).r)
                + DA_BLUR.z * (textureLoad(t1, vec2<i32>(p.x, max(p.y - 2, 0)), 0).r + textureLoad(t1, vec2<i32>(p.x, min(p.y + 2, h)), 0).r)
                + DA_BLUR.w * (textureLoad(t1, vec2<i32>(p.x, max(p.y - 3, 0)), 0).r + textureLoad(t1, vec2<i32>(p.x, min(p.y + 3, h)), 0).r);
        }
        let q = max(l, 0.0);
        y = max(q * q - f, 0.0);
    }
    var c = c0;
    if (m.y) {
        c = vec3<f32>(o.z, -(LUMA_COEFF.r * o.z + LUMA_COEFF.b * o.y) / LUMA_COEFF.g, o.y);
    }
    var rgb = y + c * (2.0 * sqrt(max(y, 0.0) + f));
    if ((params.grid.flags & SRGB) != 0u) {
        rgb = linear_to_srgb_extended(rgb);
    }
    textureStore(out_f16, id.xy, vec4<f32>(rgb, select(src.a, 1.0, src.a > 1.0)));
}

@compute @workgroup_size(8, 8, 1)
fn dn_opaque(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let src = textureLoad(t0, id.xy, 0);
    textureStore(out_f16, id.xy, vec4<f32>(src.rgb, select(src.a, 1.0, src.a > 1.0)));
}

fn hf_part(c: Oct, r: i32) -> f32 {
    let lo = select(vec4<f32>(0.0), vec4<f32>(1.0), vec4<i32>(0, 1, 2, 3) + r >= vec4<i32>(3));
    return dot(c.lo * c.lo, lo) + dot(c.hi, c.hi);
}

fn block_energy(t: i32) -> f32 {
    let b = t * 8;
    return (sums[b] + sums[b + 1] + sums[b + 2] + sums[b + 3] + sums[b + 4] + sums[b + 5] + sums[b + 6] + sums[b + 7]) / 58.0;
}

fn plane_row(o: vec2<i32>, ch: u32) -> Oct {
    return Oct(
        vec4<f32>(textureLoad(t0, o, 0)[ch], textureLoad(t0, o + vec2<i32>(1, 0), 0)[ch], textureLoad(t0, o + vec2<i32>(2, 0), 0)[ch], textureLoad(t0, o + vec2<i32>(3, 0), 0)[ch]),
        vec4<f32>(textureLoad(t0, o + vec2<i32>(4, 0), 0)[ch], textureLoad(t0, o + vec2<i32>(5, 0), 0)[ch], textureLoad(t0, o + vec2<i32>(6, 0), 0)[ch], textureLoad(t0, o + vec2<i32>(7, 0), 0)[ch]),
    );
}

fn luma_at(p: vec2<i32>) -> f32 {
    return dot(linear_at(p).rgb, LUMA_COEFF);
}

@compute @workgroup_size(128, 1, 1)
fn dn_floor(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) g: vec3<u32>) {
    let i = i32(li);
    let t = i / 8;
    let r = i % 8;
    let bx = i32(g.x) * TX + t;
    let live = bx < i32(params.grid.dst.x);
    let o = vec2<i32>(bx, i32(g.y)) * 8 + vec2<i32>(0, r);
    var row = Oct(vec4<f32>(0.0), vec4<f32>(0.0));
    if (live) {
        row = Oct(
            vec4<f32>(luma_at(o), luma_at(o + vec2<i32>(1, 0)), luma_at(o + vec2<i32>(2, 0)), luma_at(o + vec2<i32>(3, 0))),
            vec4<f32>(luma_at(o + vec2<i32>(4, 0)), luma_at(o + vec2<i32>(5, 0)), luma_at(o + vec2<i32>(6, 0)), luma_at(o + vec2<i32>(7, 0))),
        );
    }
    set_row(t, r, fdct(row));
    workgroupBarrier();
    let c = fdct(get_col(t, r));
    sums[i] = hf_part(c, r);
    if (r == 0) { fin[t] = c.lo.x; }
    workgroupBarrier();
    if (!live || r != 0) { return; }
    let m = fin[t] / 8.0;
    if (m <= 0.0) { return; }
    let pos = 5.0 * (log2(m) * 0.30103 + 4.0);
    if (pos < 0.0 || pos >= f32(FLOOR_BINS)) { return; }
    let bin = u32(pos);
    let noise = source_noise(linear_at(vec2<i32>(bx, i32(g.y)) * 8 + 4).a);
    atomicAdd(&scratch[bin * HIST + hist_key(block_energy(t) / noise)], 1u);
    let sub = min(u32((pos - f32(bin)) * f32(FLOOR_SUBS)), FLOOR_SUBS - 1u);
    atomicAdd(&scratch[FLOOR_BINS * HIST + bin * FLOOR_SUBS + sub], 1u);
}

fn block_pass(li: u32, g: vec3<u32>, coefs: bool) {
    let i = i32(li);
    let t = i / 8;
    let r = i % 8;
    let bx = i32(g.x) * TX + t;
    let live = bx < i32(params.grid.dst.x);
    let o = vec2<i32>(bx, i32(g.y)) * 8 + vec2<i32>(0, r);
    let scale = inverseSqrt(noise_at(vec2<i32>(bx, i32(g.y)) * 8 + 4));
    for (var ch = 0u; ch < 3u; ch = ch + 1u) {
        var row = Oct(vec4<f32>(0.0), vec4<f32>(0.0));
        if (live) {
            row = plane_row(o, ch);
            row = Oct(row.lo * scale, row.hi * scale);
        }
        set_row(t, r, fdct(row));
        workgroupBarrier();
        let c = fdct(get_col(t, r));
        sums[i] = hf_part(c, r);
        workgroupBarrier();
        if (live) {
            let key = hist_key(block_energy(t));
            if (!coefs) {
                if (r == 0) { atomicAdd(&scratch[params.level.x + ch * HIST + key], 1u); }
            } else if (key <= atomicLoad(&scratch[params.level.y + ch])) {
                let base = params.level.x + ch * 64u * HIST + u32(r) * HIST;
                atomicAdd(&scratch[base + hist_key(abs(c.lo.x))], 1u);
                atomicAdd(&scratch[base + 8u * HIST + hist_key(abs(c.lo.y))], 1u);
                atomicAdd(&scratch[base + 16u * HIST + hist_key(abs(c.lo.z))], 1u);
                atomicAdd(&scratch[base + 24u * HIST + hist_key(abs(c.lo.w))], 1u);
                atomicAdd(&scratch[base + 32u * HIST + hist_key(abs(c.hi.x))], 1u);
                atomicAdd(&scratch[base + 40u * HIST + hist_key(abs(c.hi.y))], 1u);
                atomicAdd(&scratch[base + 48u * HIST + hist_key(abs(c.hi.z))], 1u);
                atomicAdd(&scratch[base + 56u * HIST + hist_key(abs(c.hi.w))], 1u);
            }
        }
    }
}

@compute @workgroup_size(128, 1, 1)
fn dn_activity(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) g: vec3<u32>) {
    block_pass(li, g, false);
}

@compute @workgroup_size(128, 1, 1)
fn dn_coefs(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) g: vec3<u32>) {
    block_pass(li, g, true);
}

@compute @workgroup_size(8, 8, 1)
fn dn_select(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= 3u || id.y > 0u) { return; }
    let base = params.level.x + id.x * HIST;
    var seen = 0u;
    var bin = HIST - 1u;
    for (var k = 0u; k < HIST; k = k + 1u) {
        seen += atomicLoad(&scratch[base + k]);
        if (seen >= params.level.y) {
            bin = k;
            break;
        }
    }
    atomicStore(&scratch[params.level.z + id.x], bin);
}

const REFINE: u32 = 32u;
const DA_SPREAD: f32 = 196.0;
const DA_RANGE: f32 = 1.2;
const DA_SHRINK: f32 = 0.6;
const DA_SMALL: f32 = 10.0;
const DA_PICK = vec2<f32>(0.2, 0.08);
const DA_FALLBACK: f32 = 0.01;
const DA_FIX: f32 = 1048576.0;
const DA_LIST: u32 = 16u;
const DA_BLUR = vec4<f32>(0.39905028, 0.24203623, 0.05400558, 0.00443305);
const DA_ROW: u32 = 33u;
const DA_HALF: f32 = 0.70710678;
const DA_RUN: u32 = 8u;
const DA_ITEMS: u32 = 4u;
const DA_TAU: f32 = 0.19634954;
const DA_MEAN: f32 = 1.0;

var<workgroup> fre: array<f32, 1056>;
var<workgroup> fim: array<f32, 1056>;
var<workgroup> dpsd: array<f32, 289>;
var<workgroup> dcount: u32;

struct Quad {
    a: vec2<f32>,
    b: vec2<f32>,
    c: vec2<f32>,
    d: vec2<f32>,
}

struct Eight {
    lo: Quad,
    hi: Quad,
}

struct Sums {
    a: vec3<f32>,
    b: vec3<f32>,
}

fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

fn dft4(x0: vec2<f32>, x1: vec2<f32>, x2: vec2<f32>, x3: vec2<f32>) -> Quad {
    let a = x0 + x2;
    let b = x0 - x2;
    let c = x1 + x3;
    let d = vec2<f32>(x1.y - x3.y, x3.x - x1.x);
    return Quad(a + c, b + d, a - c, b - d);
}

fn dft8(x: Eight) -> Eight {
    let e = dft4(x.lo.a, x.lo.c, x.hi.a, x.hi.c);
    let o = dft4(x.lo.b, x.lo.d, x.hi.b, x.hi.d);
    let o1 = DA_HALF * vec2<f32>(o.b.x + o.b.y, o.b.y - o.b.x);
    let o2 = vec2<f32>(o.c.y, -o.c.x);
    let o3 = DA_HALF * vec2<f32>(o.d.y - o.d.x, -o.d.x - o.d.y);
    return Eight(Quad(e.a + o.a, e.b + o1, e.c + o2, e.d + o3), Quad(e.a - o.a, e.b - o1, e.c - o2, e.d - o3));
}

fn da_get(i: u32) -> vec2<f32> {
    return vec2<f32>(fre[i], fim[i]);
}

fn da_set(i: u32, v: vec2<f32>) {
    fre[i] = v.x;
    fim[i] = v.y;
}

fn da_load8(i: u32, s: u32) -> Eight {
    return Eight(
        Quad(da_get(i), da_get(i + s), da_get(i + 2u * s), da_get(i + 3u * s)),
        Quad(da_get(i + 4u * s), da_get(i + 5u * s), da_get(i + 6u * s), da_get(i + 7u * s)),
    );
}

fn da_put8(i: u32, s: u32, x: Eight) {
    da_set(i, x.lo.a);
    da_set(i + s, x.lo.b);
    da_set(i + 2u * s, x.lo.c);
    da_set(i + 3u * s, x.lo.d);
    da_set(i + 4u * s, x.hi.a);
    da_set(i + 5u * s, x.hi.b);
    da_set(i + 6u * s, x.hi.c);
    da_set(i + 7u * s, x.hi.d);
}

fn da_turn8(x: Eight, w: Eight) -> Eight {
    return Eight(
        Quad(x.lo.a, cmul(x.lo.b, w.lo.b), cmul(x.lo.c, w.lo.c), cmul(x.lo.d, w.lo.d)),
        Quad(cmul(x.hi.a, w.hi.a), cmul(x.hi.b, w.hi.b), cmul(x.hi.c, w.hi.c), cmul(x.hi.d, w.hi.d)),
    );
}

fn da_store4(i: u32, s: u32, x: Quad, w: Eight) {
    da_set(i, x.a);
    da_set(i + s, cmul(x.b, w.lo.b));
    da_set(i + 2u * s, cmul(x.c, w.lo.c));
    da_set(i + 3u * s, cmul(x.d, w.lo.d));
}

fn da_unit(a: f32) -> vec2<f32> {
    return vec2<f32>(cos(a), sin(a));
}

fn da_turn(n: u32) -> Eight {
    let a = -0.19634954 * f32(n);
    return Eight(
        Quad(vec2<f32>(1.0, 0.0), da_unit(a), da_unit(2.0 * a), da_unit(3.0 * a)),
        Quad(da_unit(4.0 * a), da_unit(5.0 * a), da_unit(6.0 * a), da_unit(7.0 * a)),
    );
}

fn da_re8(i: u32, s: u32) -> f32 {
    return ((fre[i] + fre[i + s]) + (fre[i + 2u * s] + fre[i + 3u * s])) + ((fre[i + 4u * s] + fre[i + 5u * s]) + (fre[i + 6u * s] + fre[i + 7u * s]));
}

fn da_im8(i: u32, s: u32) -> f32 {
    return ((fim[i] + fim[i + s]) + (fim[i + 2u * s] + fim[i + 3u * s])) + ((fim[i + 4u * s] + fim[i + 5u * s]) + (fim[i + 6u * s] + fim[i + 7u * s]));
}

fn da_sum(t: u32, a: vec3<f32>, b: vec3<f32>) -> Sums {
    let i = (t >> 5u) * DA_ROW + (t & 31u);
    fre[i] = a.x;
    fre[i + 8u * DA_ROW] = a.y;
    fre[i + 16u * DA_ROW] = a.z;
    fim[i] = b.x;
    fim[i + 8u * DA_ROW] = b.y;
    fim[i + 16u * DA_ROW] = b.z;
    workgroupBarrier();
    if (t < 192u) {
        let q = t >> 5u;
        let j = (q % 3u) * 8u * DA_ROW + (t & 31u);
        let out = (24u + q % 3u) * DA_ROW + (t & 31u);
        if (q < 3u) {
            fre[out] = da_re8(j, DA_ROW);
        } else {
            fim[out] = da_im8(j, DA_ROW);
        }
    }
    workgroupBarrier();
    if (t < 6u) {
        let j = (24u + t % 3u) * DA_ROW;
        var s = 0.0;
        if (t < 3u) {
            s = (da_re8(j, 1u) + da_re8(j + 8u, 1u)) + (da_re8(j + 16u, 1u) + da_re8(j + 24u, 1u));
        } else {
            s = (da_im8(j, 1u) + da_im8(j + 8u, 1u)) + (da_im8(j + 16u, 1u) + da_im8(j + 24u, 1u));
        }
        fre[t * DA_ROW + 32u] = s;
    }
    workgroupBarrier();
    return Sums(
        vec3<f32>(fre[32u], fre[DA_ROW + 32u], fre[2u * DA_ROW + 32u]),
        vec3<f32>(fre[3u * DA_ROW + 32u], fre[4u * DA_ROW + 32u], fre[5u * DA_ROW + 32u]),
    );
}

fn da_psd(u: u32, v: u32) -> f32 {
    let m = min(vec2<f32>(f32(u), f32(v)) * 0.5, vec2<f32>(7.0));
    let i = min(vec2<u32>(m), vec2<u32>(6u));
    let w = m - vec2<f32>(i);
    let base = params.level.x + 16u;
    var c: array<f32, 4>;
    for (var k = 0u; k < 4u; k = k + 1u) {
        let ky = i.x + (k >> 1u);
        let kx = i.y + (k & 1u);
        if (ky == 0u && kx == 0u) {
            c[k] = 0.5 * (table_at(base, 1) + table_at(base, 8));
        } else {
            c[k] = table_at(base, i32(ky * 8u + kx));
        }
    }
    return mix(mix(c[0], c[1], w.y), mix(c[2], c[3], w.y), w.x);
}

fn da_window(t: f32) -> f32 {
    return 0.5 - 0.5 * cos(DA_TAU * (t + 15.5));
}

fn da_window4(t: vec4<f32>) -> vec4<f32> {
    return 0.5 - 0.5 * cos(DA_TAU * (t + 15.5));
}

fn da_slot(f: u32) -> u32 {
    return 8u * (f & 3u) + (f >> 2u);
}

fn da_shrink(fy: u32, fx: u32, spread: f32, blend: f32) -> vec2<f32> {
    let my = (32u - fy) & 31u;
    let mx = (32u - fx) & 31u;
    let z = da_get(da_slot(fy) * DA_ROW + da_slot(fx));
    let zm = da_get(da_slot(my) * DA_ROW + da_slot(mx));
    let d = vec2<f32>(z.x - zm.x, z.y + zm.y);
    let psd = dpsd[min(fy, my) * 17u + min(fx, mx)];
    let gain = select(exp(-4.0 * DA_SHRINK * psd * spread / max(dot(d, d), 1e-30)), 1.0, fy == 0u && fx == 0u);
    return vec2<f32>(z.x, -z.y) * (1.0 - blend + blend * gain);
}

fn da_fetch(x: i32, y: i32, h: i32) -> vec2<f32> {
    let p = vec2<i32>(x, mirror(y, h));
    return vec2<f32>(textureLoad(t0, p, 0).r, textureLoad(t2, p, 0).r);
}

fn da_add(o: vec2<i32>, size: vec2<i32>, num: f32, den: f32) {
    if (den < 1e-4 || any(o < vec2<i32>(0)) || any(o >= size)) { return; }
    let a = params.level.z + 2u * u32(o.y * size.x + o.x);
    atomicAdd(&scratch[a], bitcast<u32>(i32(round(num * DA_FIX))));
    atomicAdd(&scratch[a + 1u], u32(round(den * DA_FIX)));
}

struct Spread {
    num: vec4<f32>,
    den: vec4<f32>,
}

fn da_patch(center: vec2<i32>, t: u32, w: Eight) -> Spread {
    let size = vec2<i32>(params.grid.dst);
    let line = t & 31u;
    let n = t >> 5u;
    let gc = textureLoad(t2, center, 0).r;
    let amount = amount_at(center);
    let k2 = gain_of(amount) * noise_at(center);
    let blend = blend_of(amount);
    let white = params.tune.z * k2;
    let oy = f32(i32(line) - 15);
    let ox = vec4<f32>(f32(n) - 15.0) + vec4<f32>(0.0, 8.0, 16.0, 24.0);
    let x0 = mirror(center.x + i32(line) - 15, size.x);
    let y0 = center.y + i32(n) - 15;
    let f0 = da_fetch(x0, y0, size.y);
    let f1 = da_fetch(x0, y0 + 8, size.y);
    let f2 = da_fetch(x0, y0 + 16, size.y);
    let f3 = da_fetch(x0, y0 + 24, size.y);
    var y = vec4<f32>(f0.x, f1.x, f2.x, f3.x);
    var g = vec4<f32>(f0.y, f1.y, f2.y, f3.y);
    let rd = oy * oy + ox * ox;
    let dr = g - gc;
    let kr = exp(-dr * dr / (DA_RANGE * 10.0 * white) - rd / (4.0 * DA_SPREAD));
    let e = g - gc;
    let r = da_sum(t, vec3<f32>(oy * oy * dot(kr, vec4<f32>(1.0)), oy * dot(kr, ox), dot(kr, ox * ox)), vec3<f32>(oy * dot(kr, e), dot(kr * ox, e), 0.0));
    let det = r.a.x * r.a.z - r.a.y * r.a.y;
    var plane = vec2<f32>(0.0);
    if (abs(det) > 1e-4) {
        plane = vec2<f32>(r.a.z * r.b.x - r.a.y * r.b.y, r.a.x * r.b.y - r.a.y * r.b.x) / det;
    }
    var pl = plane.x * oy + plane.y * ox;
    y -= pl;
    g -= pl;
    let dg = g - gc;
    let k = exp(-dg * dg / (DA_RANGE * white) - rd / (2.0 * DA_SPREAD));
    let q = da_sum(t, vec3<f32>(dot(k, vec4<f32>(1.0)), dot(k, y), dot(k, g)), vec3<f32>(dot(k, k), 0.0, 0.0));
    let wsum = q.a.x;
    let ym = q.a.y / wsum;
    let gm = q.a.z / wsum;
    let spread = q.b.x * k2;
    let dm = ym - gm;
    let vm = DA_MEAN * dpsd[0] * spread / (wsum * wsum);
    pl -= select(0.0, dm * vm / max(dm * dm + vm, 1e-30), wsum >= DA_SMALL);
    let zr = k * y + (1.0 - k) * ym;
    let zi = k * g + (1.0 - k) * gm;
    da_store4(line * DA_ROW + n, 8u, dft4(vec2<f32>(zr.x, zi.x), vec2<f32>(zr.y, zi.y), vec2<f32>(zr.z, zi.z), vec2<f32>(zr.w, zi.w)), w);
    workgroupBarrier();
    let half = t < 128u;
    if (half) {
        let i = line * DA_ROW + 8u * n;
        da_put8(i, 1u, dft8(da_load8(i, 1u)));
    }
    workgroupBarrier();
    let c = n * DA_ROW + line;
    da_store4(c, 8u * DA_ROW, dft4(da_get(c), da_get(c + 8u * DA_ROW), da_get(c + 16u * DA_ROW), da_get(c + 24u * DA_ROW)), w);
    workgroupBarrier();
    if (half) {
        let i = 8u * n * DA_ROW + line;
        da_put8(i, DA_ROW, dft8(da_load8(i, DA_ROW)));
    }
    workgroupBarrier();
    var z: Eight;
    if (half) {
        let fx = (line >> 3u) + 4u * (line & 7u);
        z = Eight(
            Quad(da_shrink(n, fx, spread, blend), da_shrink(n + 4u, fx, spread, blend), da_shrink(n + 8u, fx, spread, blend), da_shrink(n + 12u, fx, spread, blend)),
            Quad(da_shrink(n + 16u, fx, spread, blend), da_shrink(n + 20u, fx, spread, blend), da_shrink(n + 24u, fx, spread, blend), da_shrink(n + 28u, fx, spread, blend)),
        );
    }
    workgroupBarrier();
    if (half) {
        da_put8(8u * n * DA_ROW + line, DA_ROW, da_turn8(dft8(z), w));
    }
    workgroupBarrier();
    let v = dft4(da_get(c), da_get(c + 8u * DA_ROW), da_get(c + 16u * DA_ROW), da_get(c + 24u * DA_ROW));
    da_set(c, v.a);
    da_set(c + 8u * DA_ROW, v.b);
    da_set(c + 16u * DA_ROW, v.c);
    da_set(c + 24u * DA_ROW, v.d);
    workgroupBarrier();
    if (half) {
        let i = line * DA_ROW + 8u * n;
        da_put8(i, 1u, da_turn8(dft8(da_load8(i, 1u)), w));
    }
    workgroupBarrier();
    let i = line * DA_ROW + n;
    let o = dft4(da_get(i), da_get(i + 8u), da_get(i + 16u), da_get(i + 24u));
    var est = vec4<f32>(o.a.x, o.b.x, o.c.x, o.d.x) / 1024.0 - (1.0 - k) * ym + pl * k;
    if (wsum < DA_SMALL) { est = (g + pl) * k; }
    workgroupBarrier();
    let win = da_window(oy) * da_window4(ox);
    return Spread(est * k * win, k * k * win);
}

@compute @workgroup_size(256, 1, 1)
fn dn_da3d(@builtin(local_invocation_index) li: u32, @builtin(workgroup_id) g: vec3<u32>) {
    let stage = params.level.y;
    let size = vec2<i32>(params.grid.dst);
    let cells = (params.grid.dst + 15u) / 16u;
    let runs = (cells.y + DA_RUN - 1u) / DA_RUN;
    if (li == 0u) { dcount = select(atomicLoad(&scratch[stage]), cells.x * runs, stage == 0u); }
    let count = workgroupUniformLoad(&dcount);
    let start = (params.level.w + g.x) * DA_ITEMS;
    if (start >= count) { return; }
    for (var i = li; i < 289u; i = i + 256u) { dpsd[i] = da_psd(i % 17u, i / 17u); }
    workgroupBarrier();
    let w = da_turn(li >> 5u);
    let lane = vec2<i32>(i32(li & 31u), i32(li >> 5u)) - 15;
    for (var i = start; i < min(start + DA_ITEMS, count); i = i + 1u) {
        if (stage == 0u) {
            let x = i32(i / runs) * 16;
            let first = (i % runs) * DA_RUN;
            let last = min(first + DA_RUN, cells.y);
            var acc = Spread(vec4<f32>(0.0), vec4<f32>(0.0));
            for (var y = first; y < last; y = y + 1u) {
                let c = vec2<i32>(x, i32(y) * 16);
                let o = da_patch(c, li, w);
                acc = Spread(acc.num + o.num, acc.den + o.den);
                da_add(c + lane, size, acc.num.x, acc.den.x);
                da_add(c + lane + vec2<i32>(0, 8), size, acc.num.y, acc.den.y);
                acc = Spread(vec4<f32>(acc.num.zw, 0.0, 0.0), vec4<f32>(acc.den.zw, 0.0, 0.0));
            }
            let p = vec2<i32>(x, i32(last) * 16) + lane;
            da_add(p, size, acc.num.x, acc.den.x);
            da_add(p + vec2<i32>(0, 8), size, acc.num.y, acc.den.y);
        } else {
            let e = atomicLoad(&scratch[DA_LIST + i]);
            let c = vec2<i32>(i32(e & 0xffffu), i32(e >> 16u));
            let o = da_patch(c, li, w);
            let p = c + lane;
            da_add(p, size, o.num.x, o.den.x);
            da_add(p + vec2<i32>(0, 8), size, o.num.y, o.den.y);
            da_add(p + vec2<i32>(0, 16), size, o.num.z, o.den.z);
            da_add(p + vec2<i32>(0, 24), size, o.num.w, o.den.w);
        }
    }
}

@compute @workgroup_size(8, 8, 1)
fn dn_da3d_pick(@builtin(global_invocation_id) id: vec3<u32>) {
    let stage = params.level.y;
    let step = 16u >> stage;
    let c = id.xy * step;
    if (c.x >= params.grid.dst.x || c.y >= params.grid.dst.y) { return; }
    if (c.x % (2u * step) == 0u && c.y % (2u * step) == 0u) { return; }
    let a = params.level.z + 2u * (c.y * params.grid.dst.x + c.x);
    if (f32(atomicLoad(&scratch[a + 1u])) >= select(DA_PICK.y, DA_PICK.x, stage == 1u) * DA_FIX) { return; }
    let i = atomicAdd(&scratch[stage], 1u);
    atomicStore(&scratch[DA_LIST + i], (c.y << 16u) | c.x);
}

fn da_corr(x: i32, y: i32) -> f32 {
    let a = params.level.z + 2u * u32(y * i32(params.grid.dst.x) + x);
    let num = f32(bitcast<i32>(atomicLoad(&scratch[a]))) / DA_FIX;
    let den = f32(atomicLoad(&scratch[a + 1u])) / DA_FIX;
    return (num - den * textureLoad(t2, vec2<i32>(x, y), 0).r) / (den + DA_FALLBACK);
}

@compute @workgroup_size(8, 8, 1)
fn dn_refine(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = vec2<i32>(id.xy);
    let w = i32(params.grid.dst.x) - 1;
    let v = DA_BLUR.x * da_corr(p.x, p.y)
        + DA_BLUR.y * (da_corr(max(p.x - 1, 0), p.y) + da_corr(min(p.x + 1, w), p.y))
        + DA_BLUR.z * (da_corr(max(p.x - 2, 0), p.y) + da_corr(min(p.x + 2, w), p.y))
        + DA_BLUR.w * (da_corr(max(p.x - 3, 0), p.y) + da_corr(min(p.x + 3, w), p.y));
    textureStore(out_r32, id.xy, vec4<f32>(v, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn dn_guide0(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = vec2<i32>(id.xy);
    textureStore(out_r32, id.xy, vec4<f32>(textureLoad(t2, p, 0).r + up_resid(p).x, 0.0, 0.0, 0.0));
}
