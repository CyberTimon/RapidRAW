use std::borrow::Cow;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::adjustments::lens_correction::{LENS_NO_ZOOM_OUT_KEY, corrects_distortion};
use crate::ai::jobs::SUBJECT_BOX_KEYS;
use crate::app::state::{AppState, LoadedImage};
use crate::render::geometry::{
    GeometryParams, WarpModel, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::source::{Affine, Frame, apply, inverse, then};

const ANCHOR: &str = "anchor";
const SOURCE_WARP: &str = "sourceWarp";
const MIRRORED: &str = "mirrored";
const FRAME_KEYS: [&str; 4] = [
    "rotation",
    "flipHorizontal",
    "flipVertical",
    "orientationSteps",
];
const NUMBERS: [(&str, f64); 10] = [
    ("rotation", 0.0),
    ("transformDistortion", 0.0),
    ("transformVertical", 0.0),
    ("transformHorizontal", 0.0),
    ("transformRotate", 0.0),
    ("transformAspect", 0.0),
    ("transformScale", 100.0),
    ("transformXOffset", 0.0),
    ("transformYOffset", 0.0),
    ("lensDistortionAmount", 100.0),
];
const FLAGS: [(&str, bool); 3] = [
    ("flipHorizontal", false),
    ("flipVertical", false),
    ("lensDistortionEnabled", true),
];
const NAMES: [&str; 2] = ["lensMaker", "lensModel"];
const BITMAPS: [&str; 7] = [
    "ai-subject",
    "ai-foreground",
    "ai-sky",
    "ai-text",
    "ai-face",
    "ai-depth",
    "quick-eraser",
];
const SAMPLED: [&str; 3] = ["color", "luminance", "match-brush"];
const STEP: f64 = 2.0;

pub fn snapshot(source: &Value) -> Value {
    frozen(source, false)
}

fn authored(anchor: &Value) -> Value {
    frozen(anchor, true)
}

fn frozen(source: &Value, no_zoom_out: bool) -> Value {
    let mut out = Map::new();
    for (key, default) in NUMBERS {
        out.insert(key.into(), json!(source[key].as_f64().unwrap_or(default)));
    }
    for (key, default) in FLAGS {
        out.insert(key.into(), json!(source[key].as_bool().unwrap_or(default)));
    }
    let auto = source["lensCorrectionMode"].as_str() == Some("auto");
    out.insert(
        "lensCorrectionMode".into(),
        json!(if auto { "auto" } else { "manual" }),
    );
    for key in NAMES {
        let name = source[key]
            .as_str()
            .filter(|name| !auto && !name.is_empty());
        out.insert(key.into(), name.map_or(Value::Null, |name| json!(name)));
    }
    let steps = source["orientationSteps"].as_f64().unwrap_or(0.0) as u64 % 4;
    out.insert("orientationSteps".into(), json!(steps));
    let guided = source
        .get("guidedPerspective")
        .filter(|guided| guided["enabled"].as_bool() == Some(true));
    out.insert(
        "guidedPerspective".into(),
        guided.map_or(
            Value::Null,
            |guided| json!({ "enabled": true, "lines": guided["lines"].clone() }),
        ),
    );
    let mut out = Value::Object(out);
    if corrects_distortion(&out) {
        let fixed = source[LENS_NO_ZOOM_OUT_KEY].as_bool();
        out[LENS_NO_ZOOM_OUT_KEY] = json!(fixed.unwrap_or(no_zoom_out));
    }
    out
}

fn warp_part(snapshot: &Value) -> Value {
    let mut warp = snapshot.clone();
    if let Some(map) = warp.as_object_mut() {
        FRAME_KEYS.iter().for_each(|key| {
            map.remove(*key);
        });
    }
    warp
}

fn uses_frame_keys(kind: &str) -> bool {
    BITMAPS.contains(&kind) || SAMPLED.contains(&kind)
}

fn authoring(kind: &str, params: &Map<String, Value>, own: &Value) -> Value {
    let mut from = params
        .get(ANCHOR)
        .filter(|anchor| anchor.is_object())
        .map_or_else(|| own.clone(), authored);
    if uses_frame_keys(kind) && FRAME_KEYS.iter().any(|key| params.contains_key(*key)) {
        let frame: Map<String, Value> = FRAME_KEYS
            .iter()
            .filter_map(|key| Some((key.to_string(), params.get(*key)?.clone())))
            .collect();
        let frame = snapshot(&Value::Object(frame));
        for key in FRAME_KEYS {
            from[key] = frame[key].clone();
        }
    }
    from
}

struct Geometry {
    frame: Affine,
    unframe: Affine,
    size: (u32, u32),
    warp: Option<WarpModel>,
    params: Option<GeometryParams>,
    warp_key: Value,
}

impl Geometry {
    fn new(snapshot: &Value, path: &str, dims: (u32, u32)) -> Self {
        let oriented = Frame::from_adjustments(snapshot);
        let frame = oriented.to_working(dims);
        let params = get_geometry_params_from_json(path, snapshot);
        let params = (!is_geometry_identity(&params)).then_some(params);
        Self {
            unframe: inverse(&frame),
            frame,
            size: oriented.oriented_size(dims),
            warp: params
                .as_ref()
                .map(|params| WarpModel::new(params, dims.0, dims.1)),
            params,
            warp_key: warp_part(snapshot),
        }
    }
}

struct Reanchor<'a> {
    from: &'a Geometry,
    to: &'a Geometry,
}

impl Reanchor<'_> {
    fn point(&self, p: (f64, f64)) -> (f64, f64) {
        let working = self.warped(apply(&self.from.frame, p));
        apply(&self.to.unframe, working)
    }

    fn warped(&self, working: (f64, f64)) -> (f64, f64) {
        let moved = match self.from.warp_key == self.to.warp_key {
            true => Some(working),
            false => self
                .from
                .warp
                .as_ref()
                .map_or(Some(working), |model| model.raw_point(working.0, working.1))
                .and_then(|raw| {
                    self.to
                        .warp
                        .as_ref()
                        .map_or(Some(raw), |model| model.warped_point(raw.0, raw.1))
                }),
        };
        moved.unwrap_or(working)
    }

    fn local(&self, p: (f64, f64)) -> Affine {
        let difference = |(dx, dy): (f64, f64)| {
            let ahead = self.point((p.0 + dx, p.1 + dy));
            let behind = self.point((p.0 - dx, p.1 - dy));
            (
                (ahead.0 - behind.0) / (2.0 * STEP),
                (ahead.1 - behind.1) / (2.0 * STEP),
            )
        };
        let (column_x, column_y) = (difference((STEP, 0.0)), difference((0.0, STEP)));
        let at = self.point(p);
        [
            [
                column_x.0,
                column_y.0,
                at.0 - column_x.0 * p.0 - column_y.0 * p.1,
            ],
            [
                column_x.1,
                column_y.1,
                at.1 - column_x.1 * p.0 - column_y.1 * p.1,
            ],
        ]
    }

    fn scale(&self, p: (f64, f64)) -> f64 {
        let map = self.local(p);
        (map[0][0] * map[1][1] - map[0][1] * map[1][0]).abs().sqrt()
    }

    fn mirrors(&self) -> bool {
        let map = then(&self.from.frame, &self.to.unframe);
        map[0][0] * map[1][1] - map[0][1] * map[1][0] < 0.0
    }
}

fn number(params: &Map<String, Value>, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn move_point(
    params: &mut Map<String, Value>,
    (kx, ky): (&str, &str),
    map: impl Fn((f64, f64)) -> (f64, f64),
) {
    if let (Some(x), Some(y)) = (number(params, kx), number(params, ky)) {
        let (x, y) = map((x, y));
        params.insert(kx.into(), json!(x));
        params.insert(ky.into(), json!(y));
    }
}

fn scale_value(params: &mut Map<String, Value>, key: &str, factor: f64) {
    if let Some(value) = number(params, key) {
        params.insert(key.into(), json!(value * factor));
    }
}

fn move_lines(params: &mut Map<String, Value>, map: &Reanchor) {
    let Some(lines) = params.get_mut("lines").and_then(Value::as_array_mut) else {
        return;
    };
    for line in lines.iter_mut().filter_map(Value::as_object_mut) {
        let Some(points) = line.get_mut("points").and_then(Value::as_array_mut) else {
            continue;
        };
        let (mut sum, mut count) = ((0.0, 0.0), 0.0);
        for point in points.iter_mut().filter_map(Value::as_object_mut) {
            if let (Some(x), Some(y)) = (number(point, "x"), number(point, "y")) {
                (sum, count) = ((sum.0 + x, sum.1 + y), count + 1.0);
                let (x, y) = map.point((x, y));
                point.insert("x".into(), json!(x));
                point.insert("y".into(), json!(y));
            }
        }
        if count > 0.0 {
            scale_value(line, "brushSize", map.scale((sum.0 / count, sum.1 / count)));
        }
    }
}

fn move_shape(params: &mut Map<String, Value>, (kx, ky): (&str, &str), map: &Reanchor) {
    let (Some(cx), Some(cy)) = (number(params, "centerX"), number(params, "centerY")) else {
        return;
    };
    let (sin, cos) = number(params, "rotation")
        .unwrap_or(0.0)
        .to_radians()
        .sin_cos();
    let (sx, sy) = (
        number(params, kx).unwrap_or(0.0),
        number(params, ky).unwrap_or(0.0),
    );
    let span = |(dx, dy): (f64, f64)| {
        let (ahead, behind) = (map.point((cx + dx, cy + dy)), map.point((cx - dx, cy - dy)));
        (
            ((ahead.0 - behind.0) / 2.0, (ahead.1 - behind.1) / 2.0),
            ((ahead.0 + behind.0) / 2.0, (ahead.1 + behind.1) / 2.0),
        )
    };
    let (along, middle_x) = span((cos * sx, sin * sx));
    let (across, middle_y) = span((-sin * sy, cos * sy));
    let center = (
        (middle_x.0 + middle_y.0) / 2.0,
        (middle_x.1 + middle_y.1) / 2.0,
    );
    params.insert("centerX".into(), json!(center.0));
    params.insert("centerY".into(), json!(center.1));
    params.insert(kx.into(), json!(along.0.hypot(along.1)));
    params.insert(ky.into(), json!(across.0.hypot(across.1)));
    params.insert(
        "rotation".into(),
        json!(along.1.atan2(along.0).to_degrees()),
    );
    let local = map.local((cx, cy));
    move_plane(params, &local);
}

fn move_plane(params: &mut Map<String, Value>, local: &Affine) {
    let Some(plane) = params
        .get("inversePlane")
        .and_then(Value::as_array)
        .filter(|plane| plane.len() == 9)
        .map(|plane| {
            plane
                .iter()
                .map(|v| v.as_f64().unwrap_or(0.0))
                .collect::<Vec<_>>()
        })
    else {
        return;
    };
    let lift = |map: &Affine| {
        [
            [map[0][0], map[0][1], map[0][2]],
            [map[1][0], map[1][1], map[1][2]],
            [0.0, 0.0, 1.0],
        ]
    };
    let product = |a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]| -> [[f64; 3]; 3] {
        std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
    };
    let matrix: [[f64; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| plane[r * 3 + c]));
    let moved = product(&product(&lift(local), &matrix), &lift(&inverse(local)));
    params.insert(
        "inversePlane".into(),
        json!(moved.iter().flatten().copied().collect::<Vec<_>>()),
    );
}

fn move_linear(params: &mut Map<String, Value>, map: &Reanchor) {
    let ends = ["startX", "startY", "endX", "endY"].map(|key| number(params, key));
    let [Some(sx), Some(sy), Some(ex), Some(ey)] = ends else {
        return;
    };
    let middle = ((sx + ex) / 2.0, (sy + ey) / 2.0);
    let factor = map.scale(middle);
    let (start, end) = (map.point((sx, sy)), map.point((ex, ey)));
    let (start, end) = if map.mirrors() {
        (end, start)
    } else {
        (start, end)
    };
    params.insert("startX".into(), json!(start.0));
    params.insert("startY".into(), json!(start.1));
    params.insert("endX".into(), json!(end.0));
    params.insert("endY".into(), json!(end.1));
    scale_value(params, "range", factor);
}

fn move_pen(params: &mut Map<String, Value>, map: &Reanchor) {
    let Some(points) = params.get_mut("points").and_then(Value::as_array_mut) else {
        return;
    };
    for point in points.iter_mut().filter_map(Value::as_object_mut) {
        let (Some(x), Some(y)) = (number(point, "x"), number(point, "y")) else {
            continue;
        };
        let moved = map.point((x, y));
        for (kx, ky) in [("inX", "inY"), ("outX", "outY")] {
            let handle = (
                x + number(point, kx).unwrap_or(0.0),
                y + number(point, ky).unwrap_or(0.0),
            );
            let handle = map.point(handle);
            point.insert(kx.into(), json!(handle.0 - moved.0));
            point.insert(ky.into(), json!(handle.1 - moved.1));
        }
        point.insert("x".into(), json!(moved.0));
        point.insert("y".into(), json!(moved.1));
    }
}

fn move_box(params: &mut Map<String, Value>, map: &Reanchor) {
    let [Some(sx), Some(sy), Some(ex), Some(ey)] = SUBJECT_BOX_KEYS.map(|key| number(params, key))
    else {
        return;
    };
    let space = (
        number(params, "boxSpaceWidth").filter(|w| *w > 0.0),
        number(params, "boxSpaceHeight").filter(|h| *h > 0.0),
    );
    let units = match space {
        (Some(w), Some(h)) => (map.from.size.0 as f64 / w, map.from.size.1 as f64 / h),
        _ => (1.0, 1.0),
    };
    let moved = [(sx, sy), (ex, sy), (sx, ey), (ex, ey)]
        .map(|(x, y)| map.point((x * units.0, y * units.1)));
    let low = moved.iter().fold((f64::INFINITY, f64::INFINITY), |low, p| {
        (low.0.min(p.0), low.1.min(p.1))
    });
    let high = moved
        .iter()
        .fold((f64::NEG_INFINITY, f64::NEG_INFINITY), |high, p| {
            (high.0.max(p.0), high.1.max(p.1))
        });
    for (key, value) in SUBJECT_BOX_KEYS.iter().zip([low.0, low.1, high.0, high.1]) {
        params.insert(key.to_string(), json!(value));
    }
    if let (Some(_), Some(_)) = space {
        params.insert("boxSpaceWidth".into(), json!(map.to.size.0));
        params.insert("boxSpaceHeight".into(), json!(map.to.size.1));
    }
}

fn move_parameters(kind: &str, params: &mut Map<String, Value>, map: &Reanchor) {
    match kind {
        "brush" | "flow" | "retouch" | "match-brush" => move_lines(params, map),
        "clone" | "heal" => {
            move_lines(params, map);
            move_point(params, ("sourceX", "sourceY"), |p| map.point(p));
        }
        "liquify" => {
            move_lines(params, map);
            if map.mirrors() {
                let mirrored = params.get(MIRRORED).and_then(Value::as_bool) == Some(true);
                params.insert(MIRRORED.into(), json!(!mirrored));
            }
        }
        "radial" => move_shape(params, ("radiusX", "radiusY"), map),
        "rectangle" => move_shape(params, ("width", "height"), map),
        "linear" => move_linear(params, map),
        "pen" => move_pen(params, map),
        "color" | "luminance" if params.get("reference").is_some_and(|r| !r.is_null()) => {
            move_point(params, ("targetX", "targetY"), |p| map.point(p))
        }
        "color" | "luminance" => move_point(params, ("targetX", "targetY"), |p| map.warped(p)),
        _ => {}
    }
}

struct Resolver<'a> {
    path: &'a str,
    dims: (u32, u32),
    own: Value,
    target: Value,
    geometries: Vec<(Value, Arc<Geometry>)>,
}

impl<'a> Resolver<'a> {
    fn new(own: &Value, target: Option<&Value>, path: &'a str, dims: (u32, u32)) -> Self {
        let own = snapshot(own);
        Self {
            path,
            dims,
            target: target.map_or_else(|| own.clone(), snapshot),
            own,
            geometries: Vec::new(),
        }
    }

    fn geometry(&mut self, snapshot: &Value) -> Arc<Geometry> {
        if let Some((_, geometry)) = self.geometries.iter().find(|(key, _)| key == snapshot) {
            return Arc::clone(geometry);
        }
        let geometry = Arc::new(Geometry::new(snapshot, self.path, self.dims));
        self.geometries
            .push((snapshot.clone(), Arc::clone(&geometry)));
        geometry
    }

    fn light_authoring(&self, light: &Map<String, Value>) -> Value {
        light
            .get(ANCHOR)
            .filter(|anchor| anchor.is_object())
            .map_or_else(|| self.own.clone(), authored)
    }

    fn light_stale(&self, light: &Value) -> bool {
        light
            .as_object()
            .is_some_and(|light| warp_part(&self.light_authoring(light)) != warp_part(&self.target))
    }

    fn resolve_light(&mut self, light: &mut Value) -> bool {
        if self.dims.0 == 0 || self.dims.1 == 0 || !self.light_stale(light) {
            return false;
        }
        let Some(light) = light.as_object_mut() else {
            return false;
        };
        let (Some(x), Some(y)) = (number(light, "x"), number(light, "y")) else {
            return false;
        };
        let from = self.geometry(&self.light_authoring(light));
        let target = self.target.clone();
        let to = self.geometry(&target);
        let size = (self.dims.0 as f64, self.dims.1 as f64);
        let (wx, wy) = Reanchor {
            from: &from,
            to: &to,
        }
        .warped((x * size.0, y * size.1));
        light.insert("x".into(), json!(wx / size.0));
        light.insert("y".into(), json!(wy / size.1));
        light.insert(ANCHOR.into(), target);
        true
    }

    fn any_stale(&self, adjustments: &Value) -> bool {
        sub_masks(adjustments).any(|sub_mask| self.stale(sub_mask))
            || adjustments["relightLights"]
                .as_array()
                .is_some_and(|lights| lights.iter().any(|light| self.light_stale(light)))
    }

    fn stale(&self, sub_mask: &Value) -> bool {
        let kind = sub_mask["type"].as_str().unwrap_or_default();
        sub_mask["parameters"]
            .as_object()
            .is_some_and(|params| authoring(kind, params, &self.own) != self.target)
    }

    fn resolve(&mut self, sub_mask: &mut Value) -> bool {
        if self.dims.0 == 0 || self.dims.1 == 0 || !self.stale(sub_mask) {
            return false;
        }
        let kind = sub_mask["type"].as_str().unwrap_or_default().to_string();
        let Some(params) = sub_mask
            .get_mut("parameters")
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        let from = self.geometry(&authoring(&kind, params, &self.own));
        let target = self.target.clone();
        let to = self.geometry(&target);
        let map = Reanchor {
            from: &from,
            to: &to,
        };
        match BITMAPS.contains(&kind.as_str()) {
            true => {
                if from.warp_key != to.warp_key {
                    params.insert(
                        SOURCE_WARP.into(),
                        json!({ "from": from.params, "to": to.params }),
                    );
                }
                move_box(params, &map);
            }
            false => move_parameters(&kind, params, &map),
        }
        if uses_frame_keys(&kind) {
            for key in FRAME_KEYS {
                params.insert(key.into(), target[key].clone());
            }
        }
        params.insert(ANCHOR.into(), target);
        true
    }
}

fn sub_masks(adjustments: &Value) -> impl Iterator<Item = &Value> {
    ["masks", "aiPatches"]
        .into_iter()
        .filter_map(|list| adjustments[list].as_array())
        .flatten()
        .filter_map(|container| container["subMasks"].as_array())
        .flatten()
}

fn sub_masks_mut(adjustments: &mut Value) -> impl Iterator<Item = &mut Value> {
    adjustments
        .as_object_mut()
        .into_iter()
        .flat_map(|map| map.iter_mut())
        .filter(|(key, _)| *key == "masks" || *key == "aiPatches")
        .filter_map(|(_, containers)| containers.as_array_mut())
        .flatten()
        .filter_map(|container| container.get_mut("subMasks").and_then(Value::as_array_mut))
        .flatten()
}

pub fn resolve_anchors(
    adjustments: &mut Value,
    target: Option<&Value>,
    path: &str,
    dims: (u32, u32),
) {
    if crate::decode::formats::is_video_file(path) {
        return;
    }
    let mut resolver = Resolver::new(adjustments, target, path, dims);
    if !resolver.any_stale(adjustments) {
        return;
    }
    for sub_mask in sub_masks_mut(adjustments) {
        resolver.resolve(sub_mask);
    }
    if let Some(lights) = adjustments
        .get_mut("relightLights")
        .and_then(Value::as_array_mut)
    {
        for light in lights {
            resolver.resolve_light(light);
        }
    }
}

fn still(loaded_image: &LoadedImage) -> Option<(&str, (u32, u32))> {
    (!loaded_image.footage && !crate::decode::formats::is_video_file(&loaded_image.path)).then(
        || {
            (
                loaded_image.lens_path(),
                image::GenericImageView::dimensions(&*loaded_image.image),
            )
        },
    )
}

pub fn resolve_loaded(adjustments: &mut Value, loaded_image: &LoadedImage, target: Option<&Value>) {
    if let Some((path, dims)) = still(loaded_image) {
        resolve_anchors(adjustments, target, path, dims);
    }
}

pub fn original_dims(base: &image::DynamicImage, base_scale: f32) -> (u32, u32) {
    let (width, height) = image::GenericImageView::dimensions(base);
    let scale = base_scale.max(f32::EPSILON);
    (
        (width as f32 / scale).round() as u32,
        (height as f32 / scale).round() as u32,
    )
}

pub fn resolve_loaded_container(
    container: &mut Value,
    adjustments: &Value,
    loaded_image: &LoadedImage,
) {
    let Some((path, dims)) = still(loaded_image) else {
        return;
    };
    let mut resolver = Resolver::new(adjustments, None, path, dims);
    if let Some(sub_masks) = container.get_mut("subMasks").and_then(Value::as_array_mut) {
        for sub_mask in sub_masks {
            resolver.resolve(sub_mask);
        }
    }
}

pub fn anchored<'a>(adjustments: &'a Value, path: &str, dims: (u32, u32)) -> Cow<'a, Value> {
    let resolver = Resolver::new(adjustments, None, path, dims);
    let stale = !crate::decode::formats::is_video_file(path) && resolver.any_stale(adjustments);
    match stale {
        true => {
            let mut owned = adjustments.clone();
            resolve_anchors(&mut owned, None, path, dims);
            Cow::Owned(owned)
        }
        false => Cow::Borrowed(adjustments),
    }
}

pub fn resolved(sub_mask: &Value, adjustments: &Value, path: &str, dims: (u32, u32)) -> Value {
    let mut sub_mask = sub_mask.clone();
    if !crate::decode::formats::is_video_file(path) {
        Resolver::new(adjustments, None, path, dims).resolve(&mut sub_mask);
    }
    sub_mask
}

fn with_resolver<T>(
    state: &AppState,
    adjustments: &Value,
    run: impl FnOnce(&mut Resolver) -> T,
) -> Result<Option<T>, String> {
    let loaded_image = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("No original image loaded")?;
    Ok(still(&loaded_image)
        .map(|(path, dims)| run(&mut Resolver::new(adjustments, None, path, dims))))
}

#[tauri::command]
pub fn reanchor_sub_masks(
    mut sub_masks: Vec<Value>,
    js_adjustments: Value,
    state: tauri::State<'_, AppState>,
) -> Result<Option<Vec<Value>>, String> {
    let changed = with_resolver(&state, &js_adjustments, |resolver| {
        sub_masks
            .iter_mut()
            .filter(|sub| !BITMAPS.contains(&sub["type"].as_str().unwrap_or_default()))
            .fold(false, |changed, sub_mask| {
                resolver.resolve(sub_mask) | changed
            })
    })?;
    Ok((changed == Some(true)).then_some(sub_masks))
}

#[tauri::command]
pub fn anchored_boxes(
    sub_masks: Vec<Value>,
    js_adjustments: Value,
    state: tauri::State<'_, AppState>,
) -> Result<Option<Vec<Option<[f64; 4]>>>, String> {
    with_resolver(&state, &js_adjustments, |resolver| {
        sub_masks
            .into_iter()
            .map(|mut sub_mask| {
                resolver.resolve(&mut sub_mask);
                let [sx, sy, ex, ey] =
                    SUBJECT_BOX_KEYS.map(|key| sub_mask["parameters"][key].as_f64());
                Some([sx?, sy?, ex?, ey?])
            })
            .collect()
    })
}

#[tauri::command]
pub fn reanchor_relight_lights(
    mut lights: Vec<Value>,
    js_adjustments: Value,
    state: tauri::State<'_, AppState>,
) -> Result<Option<Vec<Value>>, String> {
    let changed = with_resolver(&state, &js_adjustments, |resolver| {
        lights.iter_mut().fold(false, |changed, light| {
            resolver.resolve_light(light) | changed
        })
    })?;
    Ok((changed == Some(true)).then_some(lights))
}
