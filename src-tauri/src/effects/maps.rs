use crate::render::cache_utils::GEOMETRY_KEYS;
use crate::render::gpu::compute::MapKey;
use crate::retouch::live::LiveRetouch;

use crate::render::adjustment_utils::is_effect_enabled;
use crate::render::geometry::{
    GeometryParams, get_geometry_params_from_json, is_geometry_identity, warp_image_geometry,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, Luma, Rgb, Rgb32FImage, Rgba, RgbaImage};
use rayon::prelude::*;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const SOURCE_SPACE_MAP_PREFIX: &str = "data:image/png;space=source;base64,";
const MAP_REFERENCE_PREFIX: &str = "rrmap:";
const FRAME_MAP_PREFIX: &str = "rrframe:";

const MAP_CACHE_CAPACITY: usize = 4;
const FRAME_MAP_STREAMS: usize = 16;

type MapCache<T> = Mutex<Vec<(u64, Arc<T>)>>;

static LUMA_MAP_CACHE: MapCache<GrayImage> = Mutex::new(Vec::new());
static RGBA_MAP_CACHE: MapCache<RgbaImage> = Mutex::new(Vec::new());
static FOLLOWED_LUMA_CACHE: MapCache<GrayImage> = Mutex::new(Vec::new());
static FOLLOWED_RGBA_CACHE: MapCache<RgbaImage> = Mutex::new(Vec::new());
static MAP_CACHE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static MAP_DISK_CACHE_LIMIT_BYTES: AtomicU64 = AtomicU64::new(u64::MAX);
static FRAME_MAPS: Mutex<Vec<(String, Arc<DynamicImage>)>> = Mutex::new(Vec::new());

enum EffectMapOwner {
    Global {
        tool: &'static str,
        enabled_key: &'static str,
    },
    MotionBlurMasks,
}

pub struct EffectMapUse {
    pub map_key: &'static str,
    owner: EffectMapOwner,
}

impl EffectMapUse {
    const fn global(tool: &'static str, enabled_key: &'static str, map_key: &'static str) -> Self {
        Self {
            map_key,
            owner: EffectMapOwner::Global { tool, enabled_key },
        }
    }

    pub fn is_requested(&self, adjustments: &serde_json::Value) -> bool {
        match self.owner {
            EffectMapOwner::Global { enabled_key, .. } => {
                adjustments[enabled_key].as_bool().unwrap_or(false)
            }
            EffectMapOwner::MotionBlurMasks => {
                crate::effects::motion_blur::requests_depth_map(adjustments)
            }
        }
    }

    fn disable(&self, adjustments: &mut serde_json::Value) {
        let off = |adjustments: &mut serde_json::Value, key: &str| {
            if let Some(object) = adjustments.as_object_mut() {
                object.insert(key.to_string(), serde_json::Value::Bool(false));
            }
        };
        match self.owner {
            EffectMapOwner::Global { enabled_key, .. } => off(adjustments, enabled_key),
            EffectMapOwner::MotionBlurMasks => {
                off(adjustments, "motionBlurDepthEnabled");
                let masks = adjustments
                    .get_mut("masks")
                    .and_then(|masks| masks.as_array_mut());
                for mask in masks.into_iter().flatten() {
                    if let Some(adjustments) = mask.get_mut("adjustments") {
                        off(adjustments, "motionBlurDepthEnabled");
                    }
                }
            }
        }
    }

    pub fn is_enabled(&self, adjustments: &serde_json::Value) -> bool {
        match self.owner {
            EffectMapOwner::Global { tool, enabled_key } => {
                is_effect_enabled(adjustments, tool, enabled_key)
            }
            EffectMapOwner::MotionBlurMasks => {
                crate::effects::motion_blur::needs_depth_map(adjustments)
            }
        }
    }
}

const DEPTH_MAP_USES: &[EffectMapUse] = &[
    EffectMapUse::global("lensBlur", "lensBlurEnabled", "lensBlurDepthMap"),
    EffectMapUse::global("fog", "fogEnabled", "fogDepthMap"),
    EffectMapUse {
        map_key: "motionBlurDepthMap",
        owner: EffectMapOwner::MotionBlurMasks,
    },
];
const NORMAL_MAP_USES: &[EffectMapUse] = &[EffectMapUse::global(
    "relight",
    "relightEnabled",
    "relightNormalMap",
)];

pub fn uses_maps(adjustments: &serde_json::Value) -> bool {
    DEPTH_MAP_USES
        .iter()
        .chain(NORMAL_MAP_USES)
        .any(|effect| effect.is_enabled(adjustments))
}

pub fn without_mapped_effects(adjustments: &mut serde_json::Value) {
    for effect in DEPTH_MAP_USES.iter().chain(NORMAL_MAP_USES) {
        effect.disable(adjustments);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectMapKind {
    Depth,
    Normal,
}

impl EffectMapKind {
    pub const ALL: [EffectMapKind; 2] = [EffectMapKind::Depth, EffectMapKind::Normal];

    pub fn model_tag(self) -> &'static str {
        match self {
            EffectMapKind::Depth => "depth-anything-v2",
            EffectMapKind::Normal => "normal-v2",
        }
    }

    pub fn uses(self) -> &'static [EffectMapUse] {
        match self {
            EffectMapKind::Depth => DEPTH_MAP_USES,
            EffectMapKind::Normal => NORMAL_MAP_USES,
        }
    }
}

pub fn initialize_cache_dir(cache_dir: PathBuf) {
    let dir = cache_dir.join("ai_maps");
    let _ = fs::create_dir_all(&dir);
    *MAP_CACHE_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

pub fn set_disk_cache_limit_gb(limit_gb: u32) {
    let limit = u64::from(limit_gb.max(1)) * 1024 * 1024 * 1024;
    let dir = MAP_CACHE_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if MAP_DISK_CACHE_LIMIT_BYTES.swap(limit, Ordering::Relaxed) > limit
        && let Some(dir) = dir
    {
        std::thread::spawn(move || evict_map_disk_cache(&dir, None));
    }
}

fn map_file_name(kind: EffectMapKind, source_id: &str) -> String {
    format!("{}-{}.png", kind.model_tag(), source_id)
}

fn map_file_path(file_name: &str) -> Option<PathBuf> {
    if Path::new(file_name).file_name() != Some(std::ffi::OsStr::new(file_name)) {
        return None;
    }
    MAP_CACHE_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|dir| dir.join(file_name))
}

pub fn store_source_map(
    kind: EffectMapKind,
    source_id: &str,
    map: &DynamicImage,
) -> Result<String, String> {
    let file_name = map_file_name(kind, source_id);
    let path = map_file_path(&file_name).ok_or("AI map cache directory is not initialized")?;

    let mut buf = std::io::Cursor::new(Vec::new());
    map.write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    crate::library::file_ops::write_file_atomic(&path, buf.get_ref()).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        evict_map_disk_cache(dir, Some(&path));
    }

    Ok(format!("{}{}", MAP_REFERENCE_PREFIX, file_name))
}

pub fn is_map_reference(value: &serde_json::Value) -> bool {
    value
        .as_str()
        .is_some_and(|map| map.starts_with(MAP_REFERENCE_PREFIX))
}

pub fn is_map_valid_for(value: &serde_json::Value, kind: EffectMapKind, source_id: &str) -> bool {
    match value.as_str() {
        Some(map) if map.starts_with(MAP_REFERENCE_PREFIX) => {
            let file_name = map_file_name(kind, source_id);
            map[MAP_REFERENCE_PREFIX.len()..] == file_name
                && map_file_path(&file_name).is_some_and(|path| path.exists())
        }
        Some(map) if map.starts_with(SOURCE_SPACE_MAP_PREFIX) => kind == EffectMapKind::Depth,
        Some(map) => !map.is_empty(),
        None => false,
    }
}

fn evict_map_disk_cache(dir: &Path, keep: Option<&Path>) {
    crate::app::storage::evict_oldest(
        dir,
        "png",
        MAP_DISK_CACHE_LIMIT_BYTES.load(Ordering::Relaxed),
        |path| Some(path) == keep,
    );
}

pub fn clear_disk_cache() -> Result<(), String> {
    let dir = MAP_CACHE_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(read_dir) = dir.and_then(|dir| fs::read_dir(dir).ok()) else {
        return Ok(());
    };
    for path in read_dir.filter_map(|e| e.ok()).map(|e| e.path()) {
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove {}: {}", path.display(), e))?;
        }
    }
    Ok(())
}

pub fn is_source_space_map(data_url: &str) -> bool {
    data_url.starts_with(SOURCE_SPACE_MAP_PREFIX)
        || data_url.starts_with(MAP_REFERENCE_PREFIX)
        || data_url.starts_with(FRAME_MAP_PREFIX)
}

pub fn frame_map(stream: u64, version: u64, map: DynamicImage) -> String {
    let reference = format!("{}{:016x}:{:016x}", FRAME_MAP_PREFIX, stream, version);
    let mut maps = FRAME_MAPS.lock().unwrap_or_else(|e| e.into_inner());
    maps.retain(|(existing, _)| frame_stream(existing) != frame_stream(&reference));
    if maps.len() >= FRAME_MAP_STREAMS {
        maps.remove(0);
    }
    maps.push((reference.clone(), Arc::new(map)));
    reference
}

fn frame_stream(data_url: &str) -> Option<&str> {
    data_url
        .strip_prefix(FRAME_MAP_PREFIX)?
        .split_once(':')
        .map(|(stream, _)| stream)
}

pub fn effect_map_key(data_url: &str, adjustments: &serde_json::Value) -> MapKey {
    let key = |identity: &str| {
        let mut hasher = DefaultHasher::new();
        identity.hash(&mut hasher);
        if is_source_space_map(data_url) {
            for key in GEOMETRY_KEYS {
                if let Some(val) = adjustments.get(key) {
                    key.hash(&mut hasher);
                    val.to_string().hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    };
    let version = key(data_url);
    MapKey {
        slot: frame_stream(data_url).map_or(version, key),
        version,
    }
}

fn followed<P: image::Pixel<Subpixel = u8>>(
    cache: &MapCache<image::ImageBuffer<P, Vec<u8>>>,
    map: Arc<image::ImageBuffer<P, Vec<u8>>>,
    key: MapKey,
    follow: Option<&LiveRetouch>,
) -> (Arc<image::ImageBuffer<P, Vec<u8>>>, MapKey) {
    let Some(follow) = follow else {
        return (map, key);
    };
    let mut hasher = DefaultHasher::new();
    (key.version, follow.key()).hash(&mut hasher);
    let version = hasher.finish();
    let moved = MapKey {
        slot: match key.slot == key.version {
            true => version,
            false => key.slot,
        },
        version,
    };
    let followed = cached_map(cache, moved, || {
        let mut copy = (*map).clone();
        let size = copy.dimensions();
        follow.follow(&mut copy, P::CHANNEL_COUNT as usize, size);
        Some(copy)
    });
    (followed.unwrap_or(map), moved)
}

pub fn followed_luma_map(
    map: Arc<GrayImage>,
    key: MapKey,
    follow: Option<&LiveRetouch>,
) -> (Arc<GrayImage>, MapKey) {
    followed(&FOLLOWED_LUMA_CACHE, map, key, follow)
}

pub fn followed_rgba_map(
    map: Arc<RgbaImage>,
    key: MapKey,
    follow: Option<&LiveRetouch>,
) -> (Arc<RgbaImage>, MapKey) {
    followed(&FOLLOWED_RGBA_CACHE, map, key, follow)
}

pub fn resolve_luma_map(
    data_url: &str,
    adjustments: &serde_json::Value,
    geometry: Option<&GeometryParams>,
) -> Option<Arc<GrayImage>> {
    cached_map(
        &LUMA_MAP_CACHE,
        effect_map_key(data_url, adjustments),
        || {
            let map = decode_data_url(data_url)?;
            Some(if is_source_space_map(data_url) {
                warp_effect_map(&map, geometry).into_luma8()
            } else {
                map.into_luma8()
            })
        },
    )
}

pub fn resolve_rgba_map(
    data_url: &str,
    adjustments: &serde_json::Value,
    geometry: Option<&GeometryParams>,
) -> Option<Arc<RgbaImage>> {
    cached_map(
        &RGBA_MAP_CACHE,
        effect_map_key(data_url, adjustments),
        || {
            let map = decode_data_url(data_url)?.into_rgba8();
            if !is_source_space_map(data_url) {
                return Some(map);
            }

            let alpha = GrayImage::from_fn(map.width(), map.height(), |x, y| {
                Luma([map.get_pixel(x, y)[3]])
            });
            let warped_rgb = warp_effect_map(&DynamicImage::ImageRgba8(map), geometry).into_rgb8();
            let warped_alpha =
                warp_effect_map(&DynamicImage::ImageLuma8(alpha), geometry).into_luma8();

            let (width, height) = warped_rgb.dimensions();
            let rotations = local_warp_rotations(width, height, geometry);

            Some(RgbaImage::from_fn(width, height, |x, y| {
                let [r, g, b] = warped_rgb.get_pixel(x, y).0;
                let (r, g) = match &rotations {
                    Some(rotations) => rotate_normal(r, g, rotations[(y * width + x) as usize]),
                    None => (r, g),
                };
                Rgba([r, g, b, warped_alpha.get_pixel(x, y)[0]])
            }))
        },
    )
}

pub fn build_depth_preview(
    image: &DynamicImage,
    is_raw: bool,
    path: &str,
    adjustments: &serde_json::Value,
    map_key: Option<&str>,
    map_data: Option<&str>,
    max_size: u32,
) -> Option<Vec<u8>> {
    let data_url = match map_data {
        Some(data) => data,
        None => adjustments[map_key?].as_str()?,
    };
    if data_url.is_empty() {
        return None;
    }
    let geometry = get_geometry_params_from_json(path, adjustments);
    let geometry = (!is_geometry_identity(&geometry)).then_some(geometry);
    let with_normals = map_key == Some("relightNormalMap");

    let fit = |(mw, mh): (u32, u32)| {
        let scale = (max_size as f32 / mw.max(mh) as f32).min(1.0);
        (
            ((mw as f32 * scale).round() as u32).max(2),
            ((mh as f32 * scale).round() as u32).max(2),
        )
    };
    let (map, (w, h)) = if map_data.is_some() {
        let decoded = decode_data_url(data_url)?;
        let depth = if is_source_space_map(data_url) {
            warp_effect_map(&decoded, geometry.as_ref())
        } else {
            decoded
        }
        .into_luma8();
        let (w, h) = fit(depth.dimensions());
        (
            DynamicImage::ImageLuma8(image::imageops::thumbnail(&depth, w, h)),
            (w, h),
        )
    } else if with_normals {
        let normals = resolve_rgba_map(data_url, adjustments, geometry.as_ref())?;
        let (w, h) = fit(normals.dimensions());
        let resized = image::imageops::resize(&*normals, w, h, FilterType::Triangle);
        (DynamicImage::ImageRgba8(resized), (w, h))
    } else {
        let depth = resolve_luma_map(data_url, adjustments, geometry.as_ref())?;
        let (w, h) = fit(depth.dimensions());
        let resized = image::imageops::resize(&*depth, w, h, FilterType::Triangle);
        (DynamicImage::ImageLuma8(resized), (w, h))
    };

    let sampled = image.resize_exact(w * 2, h * 2, FilterType::Nearest);
    let converted =
        crate::masks::generation::build_converted_source_image(&sampled, is_raw, adjustments);
    let mut color = warp_effect_map(&converted, geometry.as_ref())
        .resize_exact(w, h, FilterType::Triangle)
        .into_rgb8();
    let mut map = map;
    if let Some(follow) = crate::retouch::live::following_image(
        adjustments,
        path,
        image::GenericImageView::dimensions(image),
        (w, h),
    ) {
        follow.follow(&mut color, 3, (w, h));
        match &mut map {
            DynamicImage::ImageRgba8(normals) => follow.follow(normals, 4, (w, h)),
            DynamicImage::ImageLuma8(depth) => follow.follow(depth, 1, (w, h)),
            _ => {}
        }
    }

    let pixels = (w * h) as usize;
    let mut out = Vec::with_capacity(12 + pixels * if with_normals { 8 } else { 4 });
    for value in [w, h, with_normals as u32] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    match &map {
        DynamicImage::ImageRgba8(normals) => {
            for (c, n) in color.pixels().zip(normals.pixels()) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255 - n[3]]);
            }
            for n in normals.pixels() {
                out.extend_from_slice(&[n[0], n[1], n[2], 255]);
            }
        }
        _ => {
            let depth = map.to_luma8();
            for (c, d) in color.pixels().zip(depth.pixels()) {
                out.extend_from_slice(&[c[0], c[1], c[2], d[0]]);
            }
        }
    }
    Some(out)
}

fn effect_map_geometry(geometry: Option<&GeometryParams>) -> Option<GeometryParams> {
    let mut params = geometry?.clone();
    params.lens_vignette_enabled = false;
    params.lens_tca_enabled = false;
    (!is_geometry_identity(&params)).then_some(params)
}

fn warp_effect_map(map: &DynamicImage, geometry: Option<&GeometryParams>) -> DynamicImage {
    match effect_map_geometry(geometry) {
        Some(params) => warp_image_geometry(map, params),
        None => map.clone(),
    }
}

fn local_warp_rotations(
    width: u32,
    height: u32,
    geometry: Option<&GeometryParams>,
) -> Option<Vec<(f32, f32)>> {
    let params = effect_map_geometry(geometry)?;

    let coords = Rgb32FImage::from_fn(width, height, |x, y| Rgb([x as f32, y as f32, 1.0]));
    let warped = warp_image_geometry(&DynamicImage::ImageRgb32F(coords), params).into_rgb32f();
    let (w, h) = (width as usize, height as usize);
    let src = warped.as_raw();
    let source_at = |x: usize, y: usize| {
        let i = (y * w + x) * 3;
        [src[i], src[i + 1], src[i + 2]]
    };

    Some(
        (0..w * h)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let (x0, x1) = (x.saturating_sub(1), (x + 1).min(w - 1));
                let (y0, y1) = (y.saturating_sub(1), (y + 1).min(h - 1));
                if x0 == x1 || y0 == y1 {
                    return (1.0, 0.0);
                }

                let (left, right) = (source_at(x0, y), source_at(x1, y));
                let (top, bottom) = (source_at(x, y0), source_at(x, y1));
                if [left, right, top, bottom].iter().any(|p| p[2] < 0.999) {
                    return (1.0, 0.0);
                }

                let (dx, dy) = ((x1 - x0) as f32, (y1 - y0) as f32);
                let k00 = (right[0] - left[0]) / dx;
                let k10 = (right[1] - left[1]) / dx;
                let k01 = (bottom[0] - top[0]) / dy;
                let k11 = (bottom[1] - top[1]) / dy;

                let (sin, cos) = (-(k10 - k01).atan2(k00 + k11)).sin_cos();
                (cos, sin)
            })
            .collect(),
    )
}

fn rotate_normal(r: u8, g: u8, (cos, sin): (f32, f32)) -> (u8, u8) {
    let nx = r as f32 / 127.5 - 1.0;
    let ny = 1.0 - g as f32 / 127.5;
    let rotated_x = cos * nx - sin * ny;
    let rotated_y = sin * nx + cos * ny;
    let pack = |v: f32| ((v + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8;
    (pack(rotated_x), pack(-rotated_y))
}

fn decode_data_url(data_url: &str) -> Option<DynamicImage> {
    if data_url.starts_with(FRAME_MAP_PREFIX) {
        return FRAME_MAPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(reference, _)| reference == data_url)
            .map(|(_, map)| (**map).clone());
    }
    if let Some(file_name) = data_url.strip_prefix(MAP_REFERENCE_PREFIX) {
        let path = map_file_path(file_name)?;
        let map = image::open(&path).ok()?;
        crate::app::storage::mark_used(&path);
        return Some(map);
    }

    let b64_data = match data_url.find(',') {
        Some(idx) => &data_url[idx + 1..],
        None => data_url,
    };
    let decoded = BASE64.decode(b64_data).ok()?;
    image::load_from_memory(&decoded).ok()
}

fn cached_map<T>(
    cache: &MapCache<T>,
    map_key: MapKey,
    build: impl FnOnce() -> Option<T>,
) -> Option<Arc<T>> {
    if map_key.slot != map_key.version {
        return build().map(Arc::new);
    }
    let key = map_key.version;
    if let Some((_, map)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Some(Arc::clone(map));
    }

    let map = Arc::new(build()?);

    let mut cache_lock = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache_lock.len() >= MAP_CACHE_CAPACITY {
        cache_lock.remove(0);
    }
    cache_lock.push((key, Arc::clone(&map)));

    Some(map)
}
