use crate::decode::baseline_exposure::RawExposure;
use crate::decode::camera_match::CameraMatch;
use crate::decode::formats::is_raw_file;
use crate::decode::white_balance::WhiteBalance;

use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

type Fingerprint = Option<(u64, Option<SystemTime>)>;

const MAX_CACHED_PATHS: usize = 4096;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AsShot {
    pub white_balance: WhiteBalance,
    pub exposure: RawExposure,
    pub source_peak: f32,
    #[serde(default)]
    pub camera_match: Option<CameraMatch>,
}

impl AsShot {
    pub fn reference() -> Self {
        Self {
            white_balance: WhiteBalance::reference(),
            exposure: RawExposure::default(),
            source_peak: 1.0,
            camera_match: None,
        }
    }
}

fn as_shot_cache() -> &'static Mutex<HashMap<String, (Fingerprint, AsShot)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Fingerprint, AsShot)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn as_shot(path: &str) -> AsShot {
    cached_or_read(path, |source_path| {
        let mmap = read_file_mapped(Path::new(source_path)).ok()?;
        read_from_bytes(source_path, &mmap)
    })
}

pub fn as_shot_from_bytes(path: &str, file_bytes: &[u8]) -> AsShot {
    cached_or_read(path, |source_path| read_from_bytes(source_path, file_bytes))
}

fn read_from_bytes(source_path: &str, file_bytes: &[u8]) -> Option<AsShot> {
    if is_raw_file(source_path) {
        return Some(AsShot {
            camera_match: crate::decode::raw_processing::read_camera_match(file_bytes),
            ..crate::decode::raw_processing::read_as_shot(file_bytes)?
        });
    }
    if crate::decode::formats::is_video_file(source_path) {
        let source_peak = crate::video::ffmpeg::probe(Path::new(source_path))
            .map_or(1.0, |info| info.source_peak());
        return Some(AsShot {
            source_peak,
            ..AsShot::reference()
        });
    }
    Some(AsShot {
        source_peak: crate::decode::hdr_source::source_peak(file_bytes),
        ..AsShot::reference()
    })
}

fn fingerprint(source_path: &str) -> Fingerprint {
    std::fs::metadata(source_path)
        .ok()
        .map(|metadata| (metadata.len(), metadata.modified().ok()))
}

pub fn record_source_peak(path: &str, peak: f32) {
    update(path, |cached| AsShot {
        source_peak: peak,
        ..cached.unwrap_or_else(AsShot::reference)
    });
}

pub fn remember(path: &str, as_shot: AsShot) {
    update(path, |cached| cached.unwrap_or(as_shot));
}

pub fn has_camera_match(path: &str) -> bool {
    cached(path).is_some_and(|as_shot| as_shot.camera_match.is_some())
}

pub fn record_camera_match(path: &str, file_bytes: &[u8], camera_match: Option<CameraMatch>) {
    let as_shot = cached(path)
        .or_else(|| crate::decode::raw_processing::read_as_shot(file_bytes))
        .unwrap_or_else(AsShot::reference);
    update(path, |cached| AsShot {
        camera_match: camera_match.or(cached.and_then(|cached| cached.camera_match)),
        ..as_shot
    });
}

fn cached(path: &str) -> Option<AsShot> {
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy();
    let fingerprint = fingerprint(&source_path);
    as_shot_cache()
        .lock()
        .unwrap()
        .get(source_path.as_ref())
        .filter(|(cached_fingerprint, _)| *cached_fingerprint == fingerprint)
        .map(|(_, as_shot)| *as_shot)
}

fn update(path: &str, change: impl FnOnce(Option<AsShot>) -> AsShot) {
    let (source_path, _) = parse_virtual_path(path);
    let source_path = source_path.to_string_lossy().to_string();
    let fingerprint = fingerprint(&source_path);
    let mut cache = as_shot_cache().lock().unwrap();
    let cached = cache
        .get(&source_path)
        .filter(|(cached_fingerprint, _)| *cached_fingerprint == fingerprint)
        .map(|(_, as_shot)| *as_shot);
    insert_bounded(&mut cache, source_path, (fingerprint, change(cached)));
}

fn insert_bounded(
    cache: &mut HashMap<String, (Fingerprint, AsShot)>,
    path: String,
    entry: (Fingerprint, AsShot),
) {
    if cache.len() >= MAX_CACHED_PATHS && !cache.contains_key(&path) {
        cache.clear();
    }
    cache.insert(path, entry);
}

fn cached_or_read(path: &str, read: impl FnOnce(&str) -> Option<AsShot>) -> AsShot {
    if let Some(cached) = cached(path) {
        return cached;
    }
    let (source_path, _) = parse_virtual_path(path);
    let as_shot = read(&source_path.to_string_lossy()).unwrap_or_else(AsShot::reference);
    update(path, |_| as_shot);
    as_shot
}
