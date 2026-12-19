struct Params {
    grid: Grid,
    camera: vec4<f32>,
    offset: vec2<f32>,
    frame: vec2<u32>,
    scene: vec2<u32>,
    tear: f32,
    block: u32,
}

@group(0) @binding(7) var<uniform> params: Params;

const REACH: f32 = 0.75;
const SOLID: f32 = 0.99;
const SMOOTH: f32 = 0.125;

fn project(p: vec2<f32>, r: f32) -> vec3<f32> {
    let den = 1.0 - params.camera.x * r;
    if (den <= 1e-3) {
        return vec3<f32>(0.0);
    }
    return vec3<f32>((p - params.camera.yz * r) * params.camera.w / den + params.offset, 1.0);
}

fn unproject(t: vec2<f32>, r: f32) -> vec2<f32> {
    return (t - params.offset) / params.camera.w * (1.0 - params.camera.x * r) + params.camera.yz * r;
}

fn centered(p: vec2<f32>) -> vec2<f32> {
    return p + 0.5 - vec2<f32>(params.frame) * 0.5;
}

fn uncentered(c: vec2<f32>) -> vec2<f32> {
    return c - 0.5 + vec2<f32>(params.frame) * 0.5;
}

fn scene_position(p: vec2<f32>) -> vec2<f32> {
    return (p + 0.5) * vec2<f32>(params.scene) / vec2<f32>(params.frame) - 0.5;
}

fn scene_tap(p: vec2<f32>) -> Tap {
    return tap_from(scene_position(p), params.scene);
}

fn frame_colour(p: vec2<f32>) -> vec4<f32> {
    return tap_sample(t0, tap_from(p, params.frame));
}

fn corner(tap: Tap, k: i32) -> vec2<i32> {
    return vec2<i32>(select(tap.p00.x, tap.p11.x, (k & 1) == 1), select(tap.p00.y, tap.p11.y, k > 1));
}

fn share(tap: Tap, k: i32) -> f32 {
    return select(1.0 - tap.w.x, tap.w.x, (k & 1) == 1) * select(1.0 - tap.w.y, tap.w.y, k > 1);
}

fn layer_depth(p: vec2<f32>, r: f32, front: bool, bridged: bool) -> f32 {
    let tap = scene_tap(p);
    var sum = 0.0;
    var total = 0.0;
    for (var k = 0; k < 4; k++) {
        let cell = textureLoad(t1, corner(tap, k), 0);
        let depth = select(cell.y, cell.x, front);
        if ((bridged || abs(depth - r) <= params.tear * SMOOTH) && (!front || cell.z + cell.w > 0.0)) {
            let weight = share(tap, k) + 1e-4;
            sum += weight * depth;
            total += weight;
        }
    }
    return select(r, sum / max(total, 1e-6), total > 0.0);
}

fn own_cell(p: vec2<f32>) -> vec4<f32> {
    let tap = scene_tap(p);
    return textureLoad(t1, corner(tap, select(0, 1, tap.w.x > 0.5) + select(0, 2, tap.w.y > 0.5)), 0);
}

fn own_level(p: vec2<f32>, front: bool) -> f32 {
    let cell = own_cell(p);
    return select(cell.y, cell.x, front);
}

fn hidden_colour(p: vec2<f32>) -> vec4<f32> {
    let at = scene_position(p);
    let size = (params.scene + params.block - 1u) / params.block;
    let tap = tap_from((at + 0.5) / f32(params.block) - 0.5, size);
    let smoothed = Tap(tap.p00, tap.p11, smoothstep(vec2<f32>(0.0), vec2<f32>(1.0), tap.w));
    let scale = vec2<f32>(params.frame) / vec2<f32>(params.scene);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var k = 0; k < 4; k++) {
        let copy = textureLoad(t2, corner(tap, k), 0);
        let weight = share(smoothed, k) * copy.z;
        if (weight > 0.0) {
            sum += weight * frame_colour(p + copy.xy * scale);
            total += weight;
        }
    }
    return select(frame_colour(p), sum / max(total, 1e-6), total > 1e-4);
}

fn base_colour(p: vec2<f32>, r: f32) -> vec4<f32> {
    let here = frame_colour(p);
    let tap = scene_tap(p);
    var hidden = 0.0;
    var total = 0.0;
    for (var k = 0; k < 4; k++) {
        let cell = textureLoad(t1, corner(tap, k), 0);
        if (abs(cell.y - r) <= params.tear) {
            hidden += share(tap, k) * cell.w;
            total += share(tap, k);
        }
    }
    if (hidden <= 0.0) { return here; }
    return mix(here, hidden_colour(p), hidden / total);
}

fn depth_key(r: f32, front: bool) -> u32 {
    return (bitcast<u32>(max(r, 0.0) + 1.0) & 0xfffffffeu) | select(0u, 1u, front);
}

fn slot(c: vec2<i32>, soft: bool) -> u32 {
    return (u32(c.y) * params.frame.x + u32(c.x)) * 2u + select(0u, 1u, soft);
}

fn refined(t: vec2<f32>, r: f32, front: bool) -> vec2<f32> {
    var depth = r;
    for (var i = 0; i < 3; i++) {
        depth = layer_depth(uncentered(unproject(t, depth)), depth, front, false);
    }
    return uncentered(unproject(t, depth));
}

@compute @workgroup_size(8, 8, 1)
fn vp_splat(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let front = id.x >= params.frame.x;
    let q = vec2<f32>(vec2<u32>(id.x - select(0u, params.frame.x, front), id.y));
    let own = own_cell(q);
    let solid = own.z >= SOLID;
    if (select(solid && own.w <= 0.0, own.z + own.w <= 0.0, front)) { return; }
    let soft = front && !solid;
    let r = layer_depth(q, select(own.y, own.x, front), front, false);
    let c = centered(q);
    let moved = project(c, r);
    if (moved.z == 0.0) { return; }
    let right = project(c + vec2<f32>(1.0, 0.0), layer_depth(q + vec2<f32>(1.0, 0.0), r, front, front));
    let down = project(c + vec2<f32>(0.0, 1.0), layer_depth(q + vec2<f32>(0.0, 1.0), r, front, front));
    let span = abs(right.xy - moved.xy) + abs(down.xy - moved.xy);
    let extent = REACH + clamp(0.5 * (span - 1.0), vec2<f32>(0.0), vec2<f32>(3.0));
    let at = uncentered(moved.xy);
    let lo = max(vec2<i32>(ceil(at - extent)), vec2<i32>(0));
    let hi = min(vec2<i32>(floor(at + extent)), vec2<i32>(params.frame) - 1);
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            atomicMax(&scratch[slot(vec2<i32>(x, y), soft)], depth_key(r, front));
        }
    }
}

fn solid_near(c: vec2<i32>) -> vec3<i32> {
    let key = atomicLoad(&scratch[slot(c, false)]);
    if (key != 0u) { return vec3<i32>(c, bitcast<i32>(key)); }
    let last = vec2<i32>(params.frame) - vec2<i32>(1);
    var found = vec3<i32>(c, 0);
    var far = 0xffffffffu;
    for (var ring = 1; ring <= 64; ring *= 2) {
        for (var k = 0; k < 8; k++) {
            let step = vec2<i32>(array<i32, 8>(-1, 0, 1, -1, 1, -1, 0, 1)[k], array<i32, 8>(-1, -1, -1, 0, 0, 1, 1, 1)[k]);
            let at = clamp(c + step * ring, vec2<i32>(0), last);
            let other = atomicLoad(&scratch[slot(at, false)]);
            if (other != 0u && other < far) {
                far = other;
                found = vec3<i32>(at, bitcast<i32>(other));
            }
        }
        if (far != 0xffffffffu) { break; }
    }
    return found;
}

@compute @workgroup_size(8, 8, 1)
fn vp_resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    if (outside(id)) { return; }
    let c = vec2<i32>(id.xy);
    let t = centered(vec2<f32>(id.xy));
    let near = solid_near(c);
    let key = bitcast<u32>(near.z);
    let depth = select(bitcast<f32>(key) - 1.0, 0.0, key == 0u);
    let front = (key & 1u) == 1u;
    var seen = refined(t, depth, front);
    if (any(near.xy != c) && abs(own_level(seen, front) - depth) > params.tear) {
        seen = refined(centered(vec2<f32>(near.xy)), depth, front);
    }
    var colour = vec4<f32>(0.0);
    if (front) {
        colour = frame_colour(seen);
    } else {
        colour = base_colour(seen, depth);
    }
    let soft_key = atomicLoad(&scratch[slot(c, true)]);
    let soft = bitcast<f32>(soft_key) - 1.0;
    if (soft_key != 0u && soft > depth + params.tear * SMOOTH) {
        let at = refined(t, soft, true);
        let through = 1.0 - tap_sample(t1, scene_tap(at)).z;
        let edge = frame_colour(at) - through * base_colour(at, own_cell(at).y);
        colour = max(edge + through * colour, vec4<f32>(0.0));
    }
    textureStore(out_f16, id.xy, colour);
}
