struct GfParams {
    radius: u32,
    is_raw: u32,
    eps: f32,
    footage: u32,
}

@group(0) @binding(0) var src_a: texture_2d<f32>;
@group(0) @binding(1) var src_b: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba32float, write>;
@group(0) @binding(3) var<uniform> params: GfParams;

const GF_LUMA_FLOOR: f32 = 1.0e-4;
const TB_KEY_LO: f32 = -13.0;
@compute @workgroup_size(8, 8, 1)
fn gf_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_dims = textureDimensions(dst);
    if (id.x >= dst_dims.x || id.y >= dst_dims.y) { return; }

    let src_dims = textureDimensions(src_a);
    let ratio = vec2<f32>(src_dims) / vec2<f32>(dst_dims);
    let taps = vec2<i32>(clamp(ceil(ratio), vec2<f32>(1.0), vec2<f32>(8.0)));
    let origin = vec2<f32>(id.xy) * ratio;
    let max_idx = vec2<i32>(src_dims) - vec2<i32>(1);

    var sum = vec4<f32>(0.0);
    for (var j = 0; j < taps.y; j = j + 1) {
        for (var i = 0; i < taps.x; i = i + 1) {
            let pos = origin + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(taps) * ratio;
            let coord = clamp(vec2<i32>(pos), vec2<i32>(0), max_idx);
            var lin = clamp(textureLoad(src_a, coord, 0).rgb, vec3<f32>(0.0), vec3<f32>(65504.0));
            if (params.is_raw == 0u) {
                lin = srgb_to_linear(lin);
            }
            let l = log2(max(dot(lin, LUMA_COEFF), GF_LUMA_FLOOR));
            sum += vec4<f32>(l, l * l, 0.0, 0.0);
        }
    }
    textureStore(dst, id.xy, sum / f32(taps.x * taps.y));
}

@compute @workgroup_size(8, 8, 1)
fn gf_box_down(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_dims = textureDimensions(dst);
    if (id.x >= dst_dims.x || id.y >= dst_dims.y) { return; }

    let src_dims = textureDimensions(src_a);
    let ratio = vec2<f32>(src_dims) / vec2<f32>(dst_dims);
    let taps = vec2<i32>(clamp(ceil(ratio), vec2<f32>(1.0), vec2<f32>(8.0)));
    let origin = vec2<f32>(id.xy) * ratio;
    let max_idx = vec2<i32>(src_dims) - vec2<i32>(1);

    var sum = vec4<f32>(0.0);
    for (var j = 0; j < taps.y; j = j + 1) {
        for (var i = 0; i < taps.x; i = i + 1) {
            let pos = origin + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(taps) * ratio;
            let coord = clamp(vec2<i32>(pos), vec2<i32>(0), max_idx);
            sum += textureLoad(src_a, coord, 0);
        }
    }
    textureStore(dst, id.xy, sum / f32(taps.x * taps.y));
}

fn gf_blur(id: vec2<u32>, dir: vec2<i32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let radius = i32(params.radius);
    let sigma = max(f32(radius) * 0.5, 0.5);
    let max_idx = dims - vec2<i32>(1);

    var total = vec4<f32>(0.0);
    var weight_sum = 0.0;
    for (var o = -radius; o <= radius; o = o + 1) {
        let c = clamp(p + dir * o, vec2<i32>(0), max_idx);
        let x = f32(o);
        let w = exp(-(x * x) / (2.0 * sigma * sigma));
        total += textureLoad(src_a, c, 0) * w;
        weight_sum += w;
    }
    textureStore(dst, id, total / weight_sum);
}

@compute @workgroup_size(8, 8, 1)
fn gf_blur_h(@builtin(global_invocation_id) id: vec3<u32>) {
    gf_blur(id.xy, vec2<i32>(1, 0));
}

@compute @workgroup_size(8, 8, 1)
fn gf_blur_v(@builtin(global_invocation_id) id: vec3<u32>) {
    gf_blur(id.xy, vec2<i32>(0, 1));
}

@compute @workgroup_size(8, 8, 1)
fn gf_coeffs(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let m = textureLoad(src_a, vec2<i32>(id.xy), 0);
    let variance = max(vec2<f32>(m.y, m.w) - vec2<f32>(m.x, m.z) * vec2<f32>(m.x, m.z), vec2<f32>(0.0));
    let a = variance / (variance + params.eps);
    let b = vec2<f32>(m.x, m.z) * (1.0 - a);
    textureStore(dst, id.xy, vec4<f32>(a.x, b.x, a.y, b.y));
}

const SH_RANGE: f32 = 0.09;
const SH_LEVEL_FLOOR: f32 = 1.0e-3;
const SH_REF_SHORT: f32 = 1080.0;
const SH_FINE_SIGMA: f32 = 0.5;
const SH_WIDE_SIGMA: f32 = 1.75;

@compute @workgroup_size(8, 8, 1)
fn sh_level(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_dims = textureDimensions(dst);
    if (id.x >= dst_dims.x || id.y >= dst_dims.y) { return; }

    let src_dims = textureDimensions(src_a);
    let ratio = vec2<f32>(src_dims) / vec2<f32>(dst_dims);
    let start = vec2<f32>(id.xy) * ratio;
    let end = vec2<f32>(id.xy + 1u) * ratio;
    let lo = vec2<u32>(floor(start));
    let hi = min(vec2<u32>(ceil(end)), src_dims);
    var sum = 0.0;
    var total = 0.0;
    for (var y = lo.y; y < hi.y; y++) {
        let wy = max(min(end.y, f32(y + 1u)) - max(start.y, f32(y)), 0.0);
        for (var x = lo.x; x < hi.x; x++) {
            let w = max(min(end.x, f32(x + 1u)) - max(start.x, f32(x)), 0.0) * wy;
            var lin = textureLoad(src_a, vec2<u32>(x, y), 0).rgb;
            if (params.is_raw == 0u) {
                lin = srgb_to_linear(lin);
            }
            sum += dot(lin, LUMA_COEFF) * w;
            total += w;
        }
    }
    textureStore(dst, id.xy, vec4<f32>(sqrt(max(sum / max(total, 1.0e-6), 0.0)), 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn sh_band(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let max_idx = dims - vec2<i32>(1);
    let level_scale = min(f32(min(dims.x, dims.y)) / SH_REF_SHORT, 1.0);
    let sigma_b = max(SH_WIDE_SIGMA * level_scale, SH_FINE_SIGMA);
    let k_a = 0.5 / (SH_FINE_SIGMA * SH_FINE_SIGMA);
    let k_b = 0.5 / (sigma_b * sigma_b);
    let c = textureLoad(src_a, p, 0).x;
    var mid_a = 0.0;
    var mid_b = 0.0;
    var wma = 0.0;
    var wmb = 0.0;
    for (var dy = -5; dy <= 5; dy++) {
        for (var dx = -5; dx <= 5; dx++) {
            let d = textureLoad(src_a, clamp(p + vec2<i32>(dx, dy), vec2<i32>(0), max_idx), 0).x - c;
            let x = d / SH_RANGE;
            let f = d * exp(-0.5 * x * x);
            let r2 = f32(dx * dx + dy * dy);
            let w_a = exp(-r2 * k_a);
            let w_b = exp(-r2 * k_b);
            mid_a += w_a * f;
            mid_b += w_b * f;
            wma += w_a;
            wmb += w_b;
        }
    }
    let coeffs = textureLoad(src_b, p, 0);
    let band = (mid_a / wma - mid_b / wmb) / max(c, SH_LEVEL_FLOOR);
    textureStore(dst, id.xy, vec4<f32>(coeffs.xy, band, c));
}

const TB_UP_SIGMA: f32 = 0.25;
const TB_TEXTURE_KNEE: f32 = 0.06;
const TB_OWN_SIGMA: f32 = 0.4;
const TB_OWN_LO: f32 = 0.35;
const TB_OWN_HI: f32 = 0.65;
const TB_WIDE_EPS: f32 = 0.1;
const TB_TONE_EPS: f32 = 0.3;
const TB_CLIP_BAND: f32 = 0.1;
const TB_CLIP_FLAT: f32 = 0.02;
const TB_CLIP_LO: f32 = 0.0005;
const TB_CLIP_HI: f32 = 0.0015;
const TB_FOOTAGE_WHITE: f32 = 24.0;
const TB_FOOTAGE_KEY: f32 = -2.4739;
const TB_CLIP_HEADROOM: f32 = 8.0;
const TB_CLIP_NEAR_LO: f32 = 0.25;
const TB_CLIP_NEAR_HI: f32 = 1.0;

fn tb_texture(activity: f32) -> f32 {
    return activity / (activity + TB_TEXTURE_KNEE);
}

fn tb_upsample(p: vec2<i32>, level: f32, level_channel: i32) -> vec4<f32> {
    let low = vec2<i32>(textureDimensions(src_a));
    let pos = (vec2<f32>(p) + 0.5) * vec2<f32>(low) / vec2<f32>(textureDimensions(dst)) - 0.5;
    let centre = vec2<i32>(round(pos));
    var total = vec4<f32>(0.0);
    var weight_sum = 0.0;
    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let q = centre + vec2<i32>(i, j);
            let tent = max(1.0 - abs(vec2<f32>(q) - pos) / 1.5, vec2<f32>(0.0));
            let v = textureLoad(src_a, clamp(q, vec2<i32>(0), low - vec2<i32>(1)), 0);
            let d = (v[level_channel] - level) / TB_UP_SIGMA;
            let w = tent.x * tent.y / (1.0 + d * d) + 1.0e-7;
            total += v * w;
            weight_sum += w;
        }
    }
    return total / weight_sum;
}

const TILE_HALO: i32 = 4;
const TILE_SIDE: i32 = 8 + 2 * TILE_HALO;

var<workgroup> tile_a: array<f32, 256>;
var<workgroup> tile_b: array<f32, 256>;

fn fill_tile(group: vec2<u32>, local: u32, dims: vec2<i32>) {
    let origin = vec2<i32>(group) * 8 - vec2<i32>(TILE_HALO);
    for (var t = i32(local); t < TILE_SIDE * TILE_SIDE; t = t + 64) {
        let q = clamp(origin + vec2<i32>(t % TILE_SIDE, t / TILE_SIDE), vec2<i32>(0), dims - vec2<i32>(1));
        tile_a[t] = textureLoad(src_a, q, 0).x;
        tile_b[t] = textureLoad(src_b, q, 0).x;
    }
}

fn tile_index(local: vec2<u32>, offset: vec2<i32>) -> i32 {
    let at = vec2<i32>(local) + vec2<i32>(TILE_HALO) + offset;
    return at.y * TILE_SIDE + at.x;
}

@compute @workgroup_size(8, 8, 1)
fn tb_bilateral(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    let dims = vec2<i32>(textureDimensions(dst));
    let radius = i32(params.radius);
    let tiled = radius <= TILE_HALO;
    if (tiled) {
        fill_tile(group.xy, local, dims);
    }
    workgroupBarrier();
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let sigma = max(f32(radius) * 0.5, 0.5);
    let own = textureLoad(src_a, p, 0).xy;
    let centre = textureLoad(src_b, p, 0).x;
    var total = 0.0;
    var weight_sum = 0.0;
    for (var j = -radius; j <= radius; j = j + 1) {
        for (var i = -radius; i <= radius; i = i + 1) {
            var a: f32;
            var b: f32;
            if (tiled) {
                let k = tile_index(lid.xy, vec2<i32>(i, j));
                a = tile_a[k];
                b = tile_b[k];
            } else {
                let c = clamp(p + vec2<i32>(i, j), vec2<i32>(0), dims - vec2<i32>(1));
                a = textureLoad(src_a, c, 0).x;
                b = textureLoad(src_b, c, 0).x;
            }
            let d = (b - centre) / params.eps;
            let w = exp(-f32(i * i + j * j) / (2.0 * sigma * sigma) - 0.5 * d * d);
            total += a * w;
            weight_sum += w;
        }
    }
    textureStore(dst, id.xy, vec4<f32>(total / weight_sum, 0.0, own));
}

@compute @workgroup_size(8, 8, 1)
fn tb_refine(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let l = textureLoad(src_b, p, 0).x;
    let radius = i32(params.radius);
    var total = 0.0;
    var similar = 0.0;
    for (var j = -radius; j <= radius; j = j + 1) {
        for (var i = -radius; i <= radius; i = i + 1) {
            let v = textureLoad(src_b, clamp(p + vec2<i32>(i, j), vec2<i32>(0), dims - vec2<i32>(1)), 0).x;
            let d = (v - l) / TB_OWN_SIGMA;
            let w = exp(-0.5 * d * d);
            total += v * w;
            similar += w;
        }
    }
    let side = f32(2 * radius + 1);
    let share = similar / (side * side);
    let level = mix(tb_upsample(p, l, 0).x, total / similar, smoothstep(TB_OWN_LO, TB_OWN_HI, share));
    textureStore(dst, id.xy, vec4<f32>(level, level * level, abs(l - level), l));
}

@compute @workgroup_size(8, 8, 1)
fn tb_decimate(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_dims = textureDimensions(dst);
    if (id.x >= dst_dims.x || id.y >= dst_dims.y) { return; }

    let src_dims = textureDimensions(src_a);
    let ratio = vec2<f32>(src_dims) / vec2<f32>(dst_dims);
    let taps = vec2<i32>(clamp(ceil(ratio), vec2<f32>(1.0), vec2<f32>(8.0)));
    let origin = vec2<f32>(id.xy) * ratio;
    let max_idx = vec2<i32>(src_dims) - vec2<i32>(1);

    let centre = clamp(vec2<i32>(origin + 0.5 * ratio), vec2<i32>(0), max_idx);
    let level = textureLoad(src_a, centre, 0).x;
    var activity = 0.0;
    var weight_sum = 0.0;
    var highest = -1.0e9;
    for (var j = 0; j < taps.y; j = j + 1) {
        for (var i = 0; i < taps.x; i = i + 1) {
            let pos = origin + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(taps) * ratio;
            let v = textureLoad(src_a, clamp(vec2<i32>(pos), vec2<i32>(0), max_idx), 0).xz;
            let d = (v.x - level) / TB_UP_SIGMA;
            let w = 1.0 / (1.0 + d * d);
            activity += v.y * w;
            weight_sum += w;
            highest = max(highest, v.x);
        }
    }
    textureStore(dst, id.xy, vec4<f32>(level, tb_texture(activity / weight_sum), highest, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn tb_fit(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let m = textureLoad(src_a, vec2<i32>(id.xy), 0).xy;
    let variance = max(m.y - m.x * m.x, 0.0);
    let a = variance / vec2<f32>(variance + TB_WIDE_EPS, variance + TB_TONE_EPS);
    textureStore(dst, id.xy, vec4<f32>(a.x, m.x * (1.0 - a.x), a.y, m.x * (1.0 - a.y)));
}

@compute @workgroup_size(8, 8, 1)
fn tb_merge(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let p = vec2<i32>(id.xy);
    textureStore(dst, id.xy, vec4<f32>(textureLoad(src_a, p, 0).xy, textureLoad(src_b, p, 0).xy));
}

@compute @workgroup_size(8, 8, 1)
fn tb_pack(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let refined = textureLoad(src_b, p, 0);
    let level = refined.x;
    let low = vec2<i32>(textureDimensions(src_a));
    let pos = (vec2<f32>(p) + 0.5) * vec2<f32>(low) / vec2<f32>(dims) - 0.5;
    let f = pos - floor(pos);
    let c0 = clamp(vec2<i32>(floor(pos)), vec2<i32>(0), low - vec2<i32>(1));
    let c1 = min(c0 + vec2<i32>(1), low - vec2<i32>(1));
    let fit = mix(
        mix(textureLoad(src_a, c0, 0).xy, textureLoad(src_a, vec2<i32>(c1.x, c0.y), 0).xy, f.x),
        mix(textureLoad(src_a, vec2<i32>(c0.x, c1.y), 0).xy, textureLoad(src_a, c1, 0).xy, f.x),
        f.y
    );
    let texture = tb_upsample(p, level, 2).w;
    textureStore(dst, id.xy, vec4<f32>(level, level - (fit.x * level + fit.y), texture, refined.w - level));
}

@compute @workgroup_size(8, 8, 1)
fn tb_tone(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let base = textureLoad(src_b, p, 0);
    let low = vec2<i32>(textureDimensions(src_a));
    let pos = (vec2<f32>(p) + 0.5) * vec2<f32>(low) / vec2<f32>(dims) - 0.5;
    let f = pos - floor(pos);
    let c0 = clamp(vec2<i32>(floor(pos)), vec2<i32>(0), low - vec2<i32>(1));
    let c1 = min(c0 + vec2<i32>(1), low - vec2<i32>(1));
    let fit = mix(
        mix(textureLoad(src_a, c0, 0).zw, textureLoad(src_a, vec2<i32>(c1.x, c0.y), 0).zw, f.x),
        mix(textureLoad(src_a, vec2<i32>(c0.x, c1.y), 0).zw, textureLoad(src_a, c1, 0).zw, f.x),
        f.y
    );
    let broad_guide = bitcast<f32>(pack2x16float(base.yw));
    textureStore(dst, id.xy, vec4<f32>(base.x, broad_guide, base.z, base.x - (fit.x * base.x + fit.y)));
}

var<workgroup> tb_hist: array<atomic<u32>, 72>;
var<workgroup> tb_peaks: array<f32, 256>;
var<workgroup> tb_clipped: atomic<u32>;

@compute @workgroup_size(256, 1, 1)
fn tb_peak(@builtin(local_invocation_index) li: u32) {
    if (li < 72u) {
        atomicStore(&tb_hist[li], 0u);
    }
    if (li == 0u) {
        atomicStore(&tb_clipped, 0u);
    }
    workgroupBarrier();

    let dims = textureDimensions(src_a);
    let count = dims.x * dims.y;
    var own_peak = -1.0e9;
    for (var i = li; i < count; i = i + 256u) {
        let cell = textureLoad(src_a, vec2<u32>(i % dims.x, i / dims.x), 0);
        own_peak = max(own_peak, cell.z);
        if (cell.x > TB_KEY_LO) {
            atomicAdd(&tb_hist[clamp(i32((cell.x - TB_KEY_LO) * 4.0), 0, 71)], 1u);
        }
    }
    tb_peaks[li] = own_peak;
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride = stride >> 1u) {
        if (li < stride) {
            tb_peaks[li] = max(tb_peaks[li], tb_peaks[li + stride]);
        }
        workgroupBarrier();
    }

    let peak = tb_peaks[0];
    var own_clipped = 0u;
    for (var i = li; i < count; i = i + 256u) {
        let cell = textureLoad(src_a, vec2<u32>(i % dims.x, i / dims.x), 0).yz;
        if (peak - cell.y < TB_CLIP_BAND && cell.x < TB_CLIP_FLAT) {
            own_clipped += 1u;
        }
    }
    atomicAdd(&tb_clipped, own_clipped);
    workgroupBarrier();
    if (li != 0u) { return; }

    var counted = 0.0;
    for (var i = 0; i < 72; i = i + 1) {
        counted += f32(atomicLoad(&tb_hist[i]));
    }
    var key = TB_KEY_LO;
    var below = 0.0;
    for (var i = 0; i < 72; i = i + 1) {
        let bin = f32(atomicLoad(&tb_hist[i]));
        if (counted > 0.0 && below + bin >= 0.5 * counted) {
            key = TB_KEY_LO + (f32(i) + (0.5 * counted - below) / max(bin, 1.0)) * 0.25;
            break;
        }
        below += bin;
    }
    let clipped = f32(atomicLoad(&tb_clipped));
    var confidence = smoothstep(TB_CLIP_LO, TB_CLIP_HI, clipped / f32(count));
    var white = peak + (1.0 - confidence) * TB_CLIP_HEADROOM;
    if (params.footage != 0u) {
        confidence = 0.0;
        white = TB_FOOTAGE_WHITE;
        key = TB_FOOTAGE_KEY;
    }
    textureStore(dst, vec2<u32>(2u, 0u), vec4<f32>(white, confidence, peak, key));
}

@compute @workgroup_size(8, 8, 1)
fn tb_clip(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let white = textureLoad(src_b, vec2<i32>(2, 0), 0);
    let cell = textureLoad(src_a, vec2<i32>(id.xy), 0).yz;
    let clipped = (1.0 - smoothstep(TB_CLIP_NEAR_LO, TB_CLIP_NEAR_HI, white.z - cell.y)) * white.y;
    textureStore(dst, id.xy, vec4<f32>(clipped));
}

@compute @workgroup_size(8, 8, 1)
fn tb_stamp(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let p = vec2<i32>(id.xy);
    let base = textureLoad(src_a, p, 0);
    var lowest = base.x;
    var highest = base.x;
    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let v = textureLoad(src_a, clamp(p + vec2<i32>(i, j), vec2<i32>(0), vec2<i32>(dims) - vec2<i32>(1)), 0).x;
            lowest = min(lowest, v);
            highest = max(highest, v);
        }
    }
    let low = vec2<i32>(textureDimensions(src_b));
    let pos = (vec2<f32>(id.xy) + 0.5) * vec2<f32>(low) / vec2<f32>(dims) - 0.5;
    let f = pos - floor(pos);
    let c0 = clamp(vec2<i32>(floor(pos)), vec2<i32>(0), low - vec2<i32>(1));
    let c1 = min(c0 + vec2<i32>(1), low - vec2<i32>(1));
    let clipped = mix(
        mix(textureLoad(src_b, c0, 0).x, textureLoad(src_b, vec2<i32>(c1.x, c0.y), 0).x, f.x),
        mix(textureLoad(src_b, vec2<i32>(c0.x, c1.y), 0).x, textureLoad(src_b, c1, 0).x, f.x),
        f.y
    );
    let texture_range = bitcast<f32>(pack2x16float(vec2<f32>(base.z, highest - lowest)));
    textureStore(dst, id.xy, vec4<f32>(base.xy, texture_range, bitcast<f32>(pack2x16float(vec2<f32>(base.w, clipped)))));
}

const HZ_BINS: u32 = 256u;
const HZ_BINS_PER_STOP: f32 = 8.0;
const HZ_LOG_FLOOR: f32 = -16.0;
const HZ_TOP_SHARE: f32 = 0.003;
const HZ_GUIDE_GAMMA: f32 = 0.4545;
const HZ_GUIDE_MAX: f32 = 1.5;

var<workgroup> hz_hist: array<atomic<u32>, 256>;
var<workgroup> hz_sum: array<vec4<f32>, 256>;
var<workgroup> hz_mean: array<vec4<f32>, 256>;
var<workgroup> hz_threshold: u32;

fn hz_bin(rgb: vec3<f32>) -> u32 {
    let srgb = WORKING_TO_SRGB * rgb;
    let d = log2(max(min(srgb.r, min(srgb.g, srgb.b)), 1.0e-8));
    return u32(clamp((d - HZ_LOG_FLOOR) * HZ_BINS_PER_STOP, 0.0, f32(HZ_BINS - 1u)));
}

fn hz_guide(rgb: vec3<f32>, air_luma: f32) -> f32 {
    let l = max(dot(max(rgb, vec3<f32>(0.0)), LUMA_COEFF), 0.0) / air_luma;
    return min(pow(l, HZ_GUIDE_GAMMA), HZ_GUIDE_MAX);
}

fn hz_dark(rgb: vec3<f32>, air: vec3<f32>) -> f32 {
    let n = max(WORKING_TO_SRGB * rgb, vec3<f32>(0.0)) / air;
    return clamp(min(n.r, min(n.g, n.b)), 0.0, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn hz_downsample(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst_dims = textureDimensions(dst);
    if (id.x >= dst_dims.x || id.y >= dst_dims.y) { return; }

    let src_dims = textureDimensions(src_a);
    let ratio = vec2<f32>(src_dims) / vec2<f32>(dst_dims);
    let taps = vec2<i32>(clamp(ceil(ratio), vec2<f32>(1.0), vec2<f32>(8.0)));
    let origin = vec2<f32>(id.xy) * ratio;
    let max_idx = vec2<i32>(src_dims) - vec2<i32>(1);

    var sum = vec3<f32>(0.0);
    for (var j = 0; j < taps.y; j = j + 1) {
        for (var i = 0; i < taps.x; i = i + 1) {
            let pos = origin + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(taps) * ratio;
            let coord = clamp(vec2<i32>(pos), vec2<i32>(0), max_idx);
            var lin = clamp(textureLoad(src_a, coord, 0).rgb, vec3<f32>(0.0), vec3<f32>(65504.0));
            if (params.is_raw == 0u) {
                lin = srgb_to_linear(lin);
            }
            sum += lin;
        }
    }
    textureStore(dst, id.xy, vec4<f32>(sum / f32(taps.x * taps.y), 0.0));
}

@compute @workgroup_size(256, 1, 1)
fn hz_airlight(@builtin(local_invocation_index) li: u32) {
    atomicStore(&hz_hist[li], 0u);
    workgroupBarrier();

    let dims = textureDimensions(src_a);
    let count = dims.x * dims.y;
    var mean = vec4<f32>(0.0);
    for (var i = li; i < count; i = i + 256u) {
        let rgb = max(textureLoad(src_a, vec2<u32>(i % dims.x, i / dims.x), 0).rgb, vec3<f32>(0.0));
        atomicAdd(&hz_hist[hz_bin(rgb)], 1u);
        mean += vec4<f32>(rgb, dot(rgb, LUMA_COEFF));
    }
    hz_mean[li] = mean;
    workgroupBarrier();

    if (li == 0u) {
        let wanted = max(u32(f32(count) * HZ_TOP_SHARE), 1u);
        var seen = 0u;
        var bin = i32(HZ_BINS) - 1;
        loop {
            seen += atomicLoad(&hz_hist[bin]);
            if (seen >= wanted || bin == 0) { break; }
            bin = bin - 1;
        }
        hz_threshold = u32(bin);
    }
    workgroupBarrier();

    let threshold = hz_threshold;
    var acc = vec4<f32>(0.0);
    for (var i = li; i < count; i = i + 256u) {
        let rgb = max(textureLoad(src_a, vec2<u32>(i % dims.x, i / dims.x), 0).rgb, vec3<f32>(0.0));
        if (hz_bin(rgb) >= threshold) {
            acc += vec4<f32>(rgb, 1.0);
        }
    }
    hz_sum[li] = acc;
    workgroupBarrier();

    for (var stride = 128u; stride > 0u; stride = stride >> 1u) {
        if (li < stride) {
            hz_sum[li] += hz_sum[li + stride];
            hz_mean[li] += hz_mean[li + stride];
        }
        workgroupBarrier();
    }

    if (li == 0u) {
        let air_luma = max(dot(hz_sum[0].rgb / max(hz_sum[0].w, 1.0), LUMA_COEFF), 1.0e-6);
        let air_out = vec4<f32>(vec3<f32>(air_luma), air_luma);
        let scene = hz_mean[0] / f32(max(count, 1u));
        textureStore(dst, vec2<u32>(0u, 0u), air_out);
        textureStore(dst, vec2<u32>(1u, 0u), vec4<f32>(max(scene.rgb, vec3<f32>(0.0)), max(scene.w, 1.0e-6)));
    }
}

@compute @workgroup_size(8, 8, 1)
fn hz_min_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id.xy);
    if (p.x >= dims.x || p.y >= dims.y) { return; }

    let air = textureLoad(src_b, vec2<i32>(0, 0), 0);
    let radius = i32(params.radius);
    var lowest = 1.0;
    for (var o = -radius; o <= radius; o = o + 1) {
        let c = vec2<i32>(clamp(p.x + o, 0, dims.x - 1), p.y);
        lowest = min(lowest, hz_dark(textureLoad(src_a, c, 0).rgb, air.rgb));
    }
    let guide = hz_guide(textureLoad(src_a, p, 0).rgb, air.w);
    textureStore(dst, id.xy, vec4<f32>(lowest, guide, 0.0, 0.0));
}

fn hz_morph(id: vec2<u32>, dir: vec2<i32>, dilate: bool) -> vec2<f32> {
    let dims = vec2<i32>(textureDimensions(dst));
    let p = vec2<i32>(id);
    let radius = i32(params.radius);
    var value = select(1.0, 0.0, dilate);
    for (var o = -radius; o <= radius; o = o + 1) {
        let c = clamp(p + dir * o, vec2<i32>(0), dims - vec2<i32>(1));
        let v = textureLoad(src_a, c, 0).x;
        value = select(min(value, v), max(value, v), dilate);
    }
    return vec2<f32>(value, textureLoad(src_a, p, 0).y);
}

@compute @workgroup_size(8, 8, 1)
fn hz_min_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    textureStore(dst, id.xy, vec4<f32>(hz_morph(id.xy, vec2<i32>(0, 1), false), 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn hz_max_h(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    textureStore(dst, id.xy, vec4<f32>(hz_morph(id.xy, vec2<i32>(1, 0), true), 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn hz_max_v(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let m = hz_morph(id.xy, vec2<i32>(0, 1), true);
    let g = m.y;
    textureStore(dst, id.xy, vec4<f32>(g, g * g, m.x, g * m.x));
}

@compute @workgroup_size(8, 8, 1)
fn hz_coeffs(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(dst);
    if (id.x >= dims.x || id.y >= dims.y) { return; }

    let m = textureLoad(src_a, vec2<i32>(id.xy), 0);
    let variance = max(m.y - m.x * m.x, 0.0);
    let covariance = m.w - m.x * m.z;
    let a = covariance / (variance + params.eps);
    let b = m.z - a * m.x;
    textureStore(dst, id.xy, vec4<f32>(a, b, 0.0, 0.0));
}
