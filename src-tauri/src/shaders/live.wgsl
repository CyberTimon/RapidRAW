struct Params {
    grid: Grid,
    origin: vec2<i32>,
    offset: vec2<f32>,
    frame: vec2<u32>,
    coarsest: u32,
    linear: u32,
    to_mask: array<vec4<f32>, 2>,
    to_field: array<vec4<f32>, 2>,
    turn: vec4<f32>,
    tone: vec4<f32>,
}

@group(0) @binding(7) var<uniform> params: Params;

const TOE: f32 = 0.0078125;

fn spot(id: vec3<u32>) -> vec2<i32> {
    return vec2<i32>(id.xy) + params.origin;
}

fn frame_at(p: vec2<i32>) -> vec4<f32> {
    return textureLoad(t0, clamp(p, vec2<i32>(0), vec2<i32>(params.frame) - 1), 0);
}

fn source_at(p: vec2<i32>) -> vec4<f32> {
    return tap_sample(t0, tap_from(vec2<f32>(p) + params.offset, params.frame));
}

fn mask_texel(mask: texture_2d<f32>, p: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(mask));
    if (any(p < vec2<i32>(0)) || any(p >= size)) { return 0.0; }
    return textureLoad(mask, p, 0).r;
}

fn brush_alpha(mask: texture_2d<f32>, p: vec2<i32>) -> f32 {
    let w = vec2<f32>(p);
    let row0 = params.to_mask[0];
    let row1 = params.to_mask[1];
    let c = vec2<f32>(dot(row0.xy, w) + row0.z, dot(row1.xy, w) + row1.z);
    let base = floor(c);
    let t = c - base;
    let q = vec2<i32>(base);
    let top = mix(mask_texel(mask, q), mask_texel(mask, q + vec2<i32>(1, 0)), t.x);
    let bottom = mix(mask_texel(mask, q + vec2<i32>(0, 1)), mask_texel(mask, q + vec2<i32>(1, 1)), t.x);
    return mix(top, bottom, t.y);
}

fn alpha_at(p: vec2<i32>) -> f32 {
    return brush_alpha(t1, p);
}

fn toe_log(c: vec3<f32>) -> vec3<f32> {
    return log2(max(c, vec3<f32>(0.0)) + TOE);
}

fn encode(c: vec3<f32>) -> vec3<f32> {
    if (params.linear == 0u) { return c; }
    return sign(c) * linear_to_srgb_extended(abs(c));
}

fn decode(c: vec3<f32>) -> vec3<f32> {
    if (params.linear == 0u) { return c; }
    return sign(c) * srgb_to_linear(abs(c));
}

@compute @workgroup_size(8, 8, 1)
fn lv_copy(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    textureStore(out_f16, id.xy, textureLoad(t0, id.xy, 0));
}

@compute @workgroup_size(8, 8, 1)
fn lv_clone(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let dest = frame_at(p);
    let source = source_at(p);
    textureStore(out_f16, id.xy, vec4<f32>(mix(dest.rgb, source.rgb, alpha_at(p)), dest.a));
}

@compute @workgroup_size(8, 8, 1)
fn lv_seed(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let known = select(0.0, 1.0, alpha_at(p) <= 0.0);
    let ratio = toe_log(frame_at(p).rgb) - toe_log(source_at(p).rgb);
    textureStore(out_f32, id.xy, vec4<f32>(ratio * known, known));
}

@compute @workgroup_size(8, 8, 1)
fn lv_push(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let base = vec2<i32>(id.xy) * 2;
    let fine = vec2<i32>(params.grid.src);
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < 2; j = j + 1) {
        for (var i = 0; i < 2; i = i + 1) {
            let q = base + vec2<i32>(i, j);
            if (q.x < fine.x && q.y < fine.y) {
                sum = sum + textureLoad(t0, q, 0);
            }
        }
    }
    textureStore(out_f32, id.xy, sum);
}

@compute @workgroup_size(8, 8, 1)
fn lv_pull(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let pushed = textureLoad(t0, id.xy, 0);
    if (pushed.a > 0.0) {
        textureStore(out_f32, id.xy, vec4<f32>(pushed.rgb / pushed.a, 1.0));
        return;
    }
    var coarse = vec3<f32>(0.0);
    if (params.coarsest == 0u) {
        let at = (vec2<f32>(id.xy) + 0.5) * 0.5 - 0.5;
        coarse = tap_sample(t1, tap_from(at, params.grid.src)).rgb;
    }
    textureStore(out_f32, id.xy, vec4<f32>(coarse, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn lv_relax(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let center = textureLoad(t0, id.xy, 0);
    if (center.a > 0.0) {
        textureStore(out_f32, id.xy, center);
        return;
    }
    let p = vec2<i32>(id.xy);
    let size = vec2<i32>(params.grid.dst);
    var sum = vec3<f32>(0.0);
    var count = 0.0;
    for (var n = 0; n < 4; n = n + 1) {
        let step = select(vec2<i32>(0, 1 - 2 * (n & 1)), vec2<i32>(1 - 2 * (n & 1), 0), n < 2);
        let q = p + step;
        if (all(q >= vec2<i32>(0)) && all(q < size)) {
            sum = sum + textureLoad(t0, q, 0).rgb;
            count = count + 1.0;
        }
    }
    textureStore(out_f32, id.xy, vec4<f32>(sum / max(count, 1.0), 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn lv_heal(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let dest = frame_at(p);
    let ratio = textureLoad(t2, id.xy, 0).rgb;
    let healed = exp2(toe_log(source_at(p).rgb) + ratio) - TOE;
    textureStore(out_f16, id.xy, vec4<f32>(mix(dest.rgb, healed, alpha_at(p)), dest.a));
}

fn gauss_weight(k: i32) -> f32 {
    let sigma = max(params.tone.z, 1e-3);
    return exp(-f32(k * k) / (2.0 * sigma * sigma));
}

fn gauss_reach() -> i32 {
    return i32(ceil(3.0 * max(params.tone.z, 1e-3)));
}

@compute @workgroup_size(8, 8, 1)
fn lv_gauss_h(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let reach = gauss_reach();
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var k = -reach; k <= reach; k++) {
        let w = gauss_weight(k);
        sum += w * encode(frame_at(p + vec2<i32>(k, 0)).rgb);
        total += w;
    }
    textureStore(out_f32, id.xy, vec4<f32>(sum / total, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn lv_gauss_v(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = vec2<i32>(id.xy);
    let last = vec2<i32>(params.grid.dst) - vec2<i32>(1);
    let reach = gauss_reach();
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var k = -reach; k <= reach; k++) {
        let w = gauss_weight(k);
        sum += w * textureLoad(t0, clamp(p + vec2<i32>(0, k), vec2<i32>(0), last), 0).rgb;
        total += w;
    }
    textureStore(out_f32, id.xy, vec4<f32>(sum / total, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn lv_retouch(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let dest = frame_at(p);
    let alpha = alpha_at(p);
    if (alpha <= 0.0) {
        textureStore(out_f16, id.xy, dest);
        return;
    }
    let s = encode(dest.rgb);
    let low = textureLoad(t2, id.xy, 0).rgb;
    let smoothed = vec3<f32>(
        guided(textureLoad(t3, id.xy, 0), low.r),
        guided(textureLoad(t4, id.xy, 0), low.g),
        guided(textureLoad(t5, id.xy, 0), low.b),
    );
    let retouched = s + (smoothed + (s - low) * params.tone.x - s) * params.tone.y;
    textureStore(out_f16, id.xy, vec4<f32>(mix(dest.rgb, decode(retouched), alpha), dest.a));
}

fn field_texel(q: vec2<i32>) -> vec2<f32> {
    let size = vec2<i32>(textureDimensions(t1));
    if (any(q < vec2<i32>(0)) || any(q >= size)) { return vec2<f32>(0.0); }
    return textureLoad(t1, q, 0).xy;
}

fn field_at(g: vec2<f32>) -> vec2<f32> {
    let base = floor(g);
    let t = g - base;
    let q = vec2<i32>(base);
    let top = mix(field_texel(q), field_texel(q + vec2<i32>(1, 0)), t.x);
    let bottom = mix(field_texel(q + vec2<i32>(0, 1)), field_texel(q + vec2<i32>(1, 1)), t.x);
    return mix(top, bottom, t.y);
}

fn cubic_weights(t: f32) -> vec4<f32> {
    let t2 = t * t;
    let t3 = t2 * t;
    return 0.5 * vec4<f32>(
        -t3 + 2.0 * t2 - t,
        3.0 * t3 - 5.0 * t2 + 2.0,
        -3.0 * t3 + 4.0 * t2 + t,
        t3 - t2,
    );
}

fn cubic_at(f: vec2<f32>) -> vec4<f32> {
    let base = floor(f);
    let wx = cubic_weights(f.x - base.x);
    let wy = cubic_weights(f.y - base.y);
    let origin = vec2<i32>(base) - vec2<i32>(1);
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        var row = vec4<f32>(0.0);
        for (var i = 0; i < 4; i++) {
            row += wx[i] * frame_at(origin + vec2<i32>(i, j));
        }
        sum += wy[j] * row;
    }
    return sum;
}

@compute @workgroup_size(8, 8, 1)
fn lv_liquify(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let dest = frame_at(p);
    let w = vec2<f32>(p);
    let g = vec2<f32>(
        dot(params.to_field[0].xy, w) + params.to_field[0].z,
        dot(params.to_field[1].xy, w) + params.to_field[1].z,
    );
    let d = field_at(g);
    if (dot(d, d) <= 1e-6) {
        textureStore(out_f16, id.xy, dest);
        return;
    }
    let shift = vec2<f32>(dot(params.turn.xy, d), dot(params.turn.zw, d));
    textureStore(out_f16, id.xy, vec4<f32>(cubic_at(w + shift).rgb, dest.a));
}

fn fill_texel(p: vec2<i32>) -> vec2<f32> {
    let w = vec2<f32>(p);
    let g = vec2<f32>(
        dot(params.to_field[0].xy, w) + params.to_field[0].z,
        dot(params.to_field[1].xy, w) + params.to_field[1].z,
    );
    return tap_sample(t2, tap_from(g, textureDimensions(t2))).xy;
}

fn inside_fill(t: vec2<f32>) -> bool {
    return all(t >= vec2<f32>(-0.5)) && all(t <= params.tone.zw - 0.5);
}

fn fill_at(id: vec3<u32>, t: vec2<f32>) -> vec4<f32> {
    if (params.tone.y > 0.5) { return textureLoad(t1, id.xy, 0); }
    return tap_sample(t1, tap_from(t, textureDimensions(t1)));
}

fn fill_color(texel: vec4<f32>) -> vec3<f32> {
    if (params.tone.x > 0.5) {
        return decode(texel.rgb);
    }
    let linear = SRGB_TO_WORKING * srgb_to_linear(texel.rgb);
    if (params.linear == 1u) { return linear; }
    return sign(linear) * linear_to_srgb_extended(abs(linear));
}

fn turned_tap(p: vec2<f32>) -> Tap {
    return tap_from(p * params.turn.xy + params.turn.zw, textureDimensions(t3));
}

fn seam_photo(p: vec2<i32>) -> vec3<f32> {
    let tap = turned_tap(vec2<f32>(p));
    let retouched = tap_sample(t3, tap).rgb;
    if (any(retouched != tap_sample(t5, tap).rgb)) { return retouched; }
    return frame_at(p).rgb;
}

fn fill_alpha(p: vec2<i32>, texel: vec4<f32>) -> f32 {
    return texel.a * brush_alpha(t4, p);
}

@compute @workgroup_size(8, 8, 1)
fn lv_fill_seed(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let t = fill_texel(p);
    var known = 0.0;
    var ratio = vec3<f32>(0.0);
    if (inside_fill(t)) {
        let texel = fill_at(id, t);
        if (fill_alpha(p, texel) <= 0.0) {
            known = 1.0;
            ratio = toe_log(seam_photo(p)) - toe_log(fill_color(texel));
        }
    }
    textureStore(out_f32, id.xy, vec4<f32>(ratio, known));
}

@compute @workgroup_size(8, 8, 1)
fn lv_fill(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let p = spot(id);
    let dest = frame_at(p);
    let t = fill_texel(p);
    if (!inside_fill(t)) {
        textureStore(out_f16, id.xy, dest);
        return;
    }
    let texel = fill_at(id, t);
    let ratio = tap_sample(t3, turned_tap(vec2<f32>(id.xy))).rgb;
    let filled = exp2(toe_log(fill_color(texel)) + ratio) - TOE;
    textureStore(out_f16, id.xy, vec4<f32>(mix(dest.rgb, filled, fill_alpha(p, texel)), dest.a));
}
