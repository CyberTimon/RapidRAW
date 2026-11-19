use crate::adjustments::lens_correction::{has_lens_selection, same_lens_selection};
use crate::decode::as_shot::AsShot;
use crate::decode::formats::is_video_file;
use crate::library::{file_ops, sidecars};
use crate::metadata::exif_cache::save_exif_to_rrcache;
use crate::metadata::exif_processing::{
    read_exif_data_from_bytes, read_rrexif_sidecar, truncate_large_exif,
};
use crate::render::adjustment_utils::{
    differs_from_default, is_default_adjustments, is_effect_enabled, is_tool_active, is_unedited,
};

const LENS_CORRECTION_KEYS: &[&str] = &[
    "lensDistortionEnabled",
    "lensTcaEnabled",
    "lensVignetteEnabled",
    "lensDistortionAmount",
    "lensTcaAmount",
    "lensVignetteAmount",
];
use crate::render::geometry::{Crop, is_geometry_identity, user_geometry_params};
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImageFlag {
    Pick,
    Reject,
}

fn deserialize_image_flag<'de, D>(deserializer: D) -> Result<Option<ImageFlag>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or(None))
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct ImageMetadata {
    pub version: u32,
    pub rating: u8,
    #[serde(
        default,
        deserialize_with = "deserialize_image_flag",
        skip_serializing_if = "Option::is_none"
    )]
    pub flag: Option<ImageFlag>,
    pub adjustments: Value,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exif: Option<std::collections::HashMap<String, String>>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl Default for ImageMetadata {
    fn default() -> Self {
        ImageMetadata {
            version: 1,
            rating: 0,
            flag: None,
            adjustments: Value::Null,
            tags: None,
            exif: None,
            extra: serde_json::Map::new(),
        }
    }
}

pub fn is_image_edited(
    adj: &serde_json::Value,
    source_path: &Path,
    is_raw: bool,
    tonemapper_override: Option<u32>,
) -> bool {
    if is_unedited(adj) || adj.as_object().is_none() {
        return false;
    }

    let develop_defaults = crate::adjustments::develop_defaults::overlay(source_path);
    if !develop_defaults.is_empty() && is_default_adjustments(adj, source_path) {
        return false;
    }

    if let Some(patches) = adj.get("aiPatches").and_then(|v| v.as_array())
        && !patches.is_empty()
    {
        return true;
    }
    if let Some(masks) = adj.get("masks").and_then(|v| v.as_array())
        && !masks.is_empty()
    {
        return true;
    }
    if [
        ("noiseReduction", "aiDenoiseEnabled"),
        ("superResolution", "aiUpscaleEnabled"),
        ("shakeReduction", "shakeReductionEnabled"),
        ("negativeConversion", "negativeConversionEnabled"),
        ("lensBlur", "lensBlurEnabled"),
        ("relight", "relightEnabled"),
        ("fog", "fogEnabled"),
    ]
    .iter()
    .any(|(tool, enabled_key)| is_effect_enabled(adj, tool, enabled_key))
    {
        return true;
    }
    if is_tool_active(adj, "motionBlur") && adj["motionBlurAmount"].as_f64().unwrap_or(0.0) > 0.0 {
        return true;
    }
    if is_tool_active(adj, "pixelate") && adj["pixelateAmount"].as_f64().unwrap_or(0.0) > 0.0 {
        return true;
    }

    if let Some(crop_val) = adj.get("crop")
        && !crop_val.is_null()
        && let Ok(crop) = serde_json::from_value::<Crop>(crop_val.clone())
        && (crop.x.abs() > 0.1 || crop.y.abs() > 0.1)
    {
        return true;
    }

    if adj
        .get("orientationSteps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        != 0
    {
        return true;
    }
    if adj
        .get("rotation")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .abs()
        > 0.001
    {
        return true;
    }
    if adj
        .get("flipHorizontal")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    if adj
        .get("flipVertical")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }

    let develop_defaults_json = Value::Object((*develop_defaults).clone());
    let lens_differs = !same_lens_selection(adj, &develop_defaults_json)
        || LENS_CORRECTION_KEYS
            .iter()
            .any(|key| differs_from_default(adj, key, source_path));
    if ((has_lens_selection(adj) || has_lens_selection(&develop_defaults_json)) && lens_differs)
        || !is_geometry_identity(&user_geometry_params(adj))
    {
        return true;
    }

    let reference = AsShot::reference();
    let render = RenderOptions {
        tonemapper_override,
        non_raw_tonemapper_override: tonemapper_override,
        ..RenderOptions::default()
    };
    let current_adj = get_all_adjustments_from_json(adj, is_raw, reference, render);
    let default_adj =
        get_all_adjustments_from_json(&develop_defaults_json, is_raw, reference, render);

    bytemuck::bytes_of(&current_adj) != bytemuck::bytes_of(&default_adj)
}

const SIDECAR_LOCK_STRIPES: usize = 64;

static SIDECAR_LOCKS: [Mutex<()>; SIDECAR_LOCK_STRIPES] =
    [const { Mutex::new(()) }; SIDECAR_LOCK_STRIPES];

fn sidecar_lock_stripe(sidecar_path: &Path) -> &'static Mutex<()> {
    let mut hasher = DefaultHasher::new();
    sidecar_path.hash(&mut hasher);
    &SIDECAR_LOCKS[hasher.finish() as usize % SIDECAR_LOCK_STRIPES]
}

pub fn lock_sidecar(sidecar_path: &Path) -> MutexGuard<'static, ()> {
    sidecar_lock_stripe(sidecar_path)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub fn parse_sidecar(content: &str) -> Option<ImageMetadata> {
    let mut meta: ImageMetadata = serde_json::from_str(content).ok()?;
    remove_legacy_rating(&mut meta);
    Some(meta)
}

fn remove_legacy_rating(meta: &mut ImageMetadata) -> bool {
    let Some(adjustments) = meta.adjustments.as_object_mut() else {
        return false;
    };
    if adjustments.remove("rating").is_none() {
        return false;
    }
    if adjustments.is_empty() {
        meta.adjustments = Value::Null;
    }
    true
}

fn heal_bloated_exif(meta: &mut ImageMetadata) -> bool {
    let mut healed = false;
    if let Some(ref mut exif_map) = meta.exif {
        for val in exif_map.values_mut() {
            if val.len() > 500 {
                *val = truncate_large_exif(val);
                healed = true;
            }
        }
    }
    healed
}

fn quarantine_sidecar(sidecar_path: &Path, error: &serde_json::Error) {
    let mut quarantined = sidecar_path.as_os_str().to_os_string();
    quarantined.push(format!(".corrupt-{}", Utc::now().format("%Y%m%d%H%M%S")));
    match fs::rename(sidecar_path, &quarantined) {
        Ok(()) => log::error!(
            "Unreadable sidecar {} ({}), moved to {}",
            sidecar_path.display(),
            error,
            Path::new(&quarantined).display()
        ),
        Err(e) => log::error!(
            "Unreadable sidecar {} ({}), could not move it aside: {}",
            sidecar_path.display(),
            error,
            e
        ),
    }
}

fn read_sidecar(sidecar_path: &Path) -> std::io::Result<(ImageMetadata, bool)> {
    let content = match fs::read_to_string(sidecar_path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((ImageMetadata::default(), false));
        }
        Err(e) => return Err(e),
    };

    match serde_json::from_str::<ImageMetadata>(&content) {
        Ok(mut meta) => {
            let healed = heal_bloated_exif(&mut meta) | remove_legacy_rating(&mut meta);
            Ok((meta, healed))
        }
        Err(e) => {
            quarantine_sidecar(sidecar_path, &e);
            Ok((ImageMetadata::default(), false))
        }
    }
}

fn write_sidecar_json(sidecar_path: &Path, metadata: &ImageMetadata) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(metadata).map_err(std::io::Error::other)?;
    file_ops::write_file_atomic(sidecar_path, json.as_bytes())
}

pub fn load_sidecar(sidecar_path: &Path) -> ImageMetadata {
    let (meta, healed) = read_sidecar(sidecar_path).unwrap_or_else(|e| {
        log::warn!("Failed to read sidecar {}: {}", sidecar_path.display(), e);
        (ImageMetadata::default(), false)
    });

    if healed
        && let Ok(_guard) = sidecar_lock_stripe(sidecar_path).try_lock()
        && let Ok((current, true)) = read_sidecar(sidecar_path)
        && write_sidecar_json(sidecar_path, &current).is_ok()
    {
        log::info!("Auto-healed sidecar for: {}", sidecar_path.display());
    }

    meta
}

pub fn fill_missing_exif(meta: &mut ImageMetadata, source_path: &Path) {
    if let Some(stored) = &meta.exif {
        // The file was changed after the sidecar was written, take over the new EXIF.
        if crate::metadata::exif_processing::sidecar_exif_is_stale(source_path)
            && let Some(fresh) =
                crate::metadata::exif_processing::refresh_stale_exif(source_path, stored)
        {
            meta.exif = Some(fresh);
        }
        return;
    }

    let exif = read_rrexif_sidecar(source_path).or_else(|| {
        let source_path_str = source_path.to_string_lossy();
        let extracted = if let Ok(mmap) = file_ops::read_file_mapped(source_path) {
            read_exif_data_from_bytes(&source_path_str, &mmap)
        } else {
            read_exif_data_from_bytes(&source_path_str, &fs::read(source_path).ok()?)
        };
        (!extracted.is_empty()).then_some(extracted)
    });

    meta.exif = exif;
}

pub static SIDECAR_LAYOUT_LOCK: Mutex<()> = Mutex::new(());

fn write_sidecar(
    sidecar_path: &Path,
    source_path: &Path,
    metadata: &ImageMetadata,
) -> std::io::Result<()> {
    if is_default_sidecar(sidecar_path, source_path, metadata) {
        let _layout = SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !has_virtual_copy_sidecars(source_path) {
            return match fs::remove_file(sidecar_path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
    }

    write_sidecar_json(sidecar_path, metadata)
}

pub fn update_sidecar(
    sidecar_path: &Path,
    source_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<ImageMetadata> {
    if crate::decode::formats::is_video_project_file(source_path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "video projects have no sidecar",
        ));
    }
    let _guard = lock_sidecar(sidecar_path);
    let (mut metadata, _) = read_sidecar(sidecar_path)?;
    let previous_adjustments = metadata.adjustments.clone();
    update(&mut metadata);
    if metadata.adjustments != previous_adjustments
        && !metadata.adjustments.is_null()
        && is_default_adjustments(&metadata.adjustments, source_path)
    {
        metadata.adjustments = Value::Null;
    }
    if crate::integrations::immich::is_placeholder(source_path)
        && let Some(parent) = sidecar_path.parent()
    {
        fs::create_dir_all(parent)?;
    }
    write_sidecar(sidecar_path, source_path, &metadata)?;
    Ok(metadata)
}

fn has_virtual_copy_sidecars(source_path: &Path) -> bool {
    let (Some(parent), Some(file_name)) = (source_path.parent(), source_path.file_name()) else {
        return true;
    };
    let file_name = file_name.to_string_lossy();

    let Ok(entries) = fs::read_dir(parent) else {
        return true;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        matches!(
            sidecars::parse_sidecar_name(&name),
            Some((source, Some(_))) if source == file_name
        )
    })
}

fn is_default_sidecar(sidecar_path: &Path, source_path: &Path, metadata: &ImageMetadata) -> bool {
    if sidecar_path != get_primary_sidecar_path(source_path) {
        return false;
    }
    if metadata.rating != 0
        || metadata.flag.is_some()
        || metadata.tags.as_ref().is_some_and(|tags| !tags.is_empty())
        || !metadata.extra.is_empty()
        || !is_default_adjustments(&metadata.adjustments, source_path)
    {
        return false;
    }

    let Some(sidecar_exif) = &metadata.exif else {
        return true;
    };

    if file_ops::is_cloud_placeholder(source_path) {
        return false;
    }
    let source_path_str = source_path.to_string_lossy();
    let file_exif = if let Ok(mmap) = file_ops::read_file_mapped(source_path) {
        read_exif_data_from_bytes(&source_path_str, &mmap)
    } else if let Ok(bytes) = fs::read(source_path) {
        read_exif_data_from_bytes(&source_path_str, &bytes)
    } else {
        return false;
    };

    !file_exif.is_empty() && &file_exif == sidecar_exif
}

pub fn get_primary_sidecar_path(image_path: &Path) -> PathBuf {
    let mut filename = image_path.file_name().unwrap_or_default().to_os_string();
    filename.push(".rrdata");
    image_path.with_file_name(filename)
}

pub fn load_primary_metadata(image_path: &Path) -> ImageMetadata {
    let primary = get_primary_sidecar_path(image_path);
    load_sidecar(&primary)
}

pub fn update_primary_metadata(
    image_path: &Path,
    create: bool,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<bool> {
    let primary = get_primary_sidecar_path(image_path);
    let _guard = lock_sidecar(&primary);
    if !create && !primary.exists() {
        return Ok(false);
    }
    let (mut metadata, _) = read_sidecar(&primary)?;
    update(&mut metadata);
    write_sidecar_json(&primary, &metadata)?;
    Ok(true)
}

pub fn read_exif_data(path: &str, file_bytes: &[u8]) -> HashMap<String, String> {
    let source_path = Path::new(path);

    if let Some(cached_exif) = read_rrexif_sidecar(source_path) {
        return cached_exif;
    }

    let exif_map = if is_video_file(path) {
        crate::video::ffmpeg::probe(source_path)
            .map(|info| info.as_exif())
            .unwrap_or_default()
    } else {
        read_exif_data_from_bytes(path, file_bytes)
    };
    if !exif_map.is_empty()
        && let Ok(false) = update_primary_metadata(source_path, false, |metadata| {
            metadata.exif = Some(exif_map.clone());
        })
    {
        save_exif_to_rrcache(source_path, exif_map.clone());
    }

    exif_map
}

pub fn persist_exif_if_missing(source_path: &Path, source_path_str: &str, file_bytes: &[u8]) {
    if read_rrexif_sidecar(source_path).is_some() {
        return;
    }

    let exif_map = read_exif_data_from_bytes(source_path_str, file_bytes);
    if exif_map.is_empty() {
        return;
    }

    if let Ok(false) = update_primary_metadata(source_path, false, |metadata| {
        metadata.exif.get_or_insert_with(|| exif_map.clone());
    }) {
        save_exif_to_rrcache(source_path, exif_map);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::exif_processing::{merge_refreshed_exif, sidecar_exif_is_stale};
    use std::time::{Duration, SystemTime};

    fn set_modified(path: &Path, time: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn refreshed_exif_keeps_user_edits_only() {
        let fresh = HashMap::from([
            ("LensModel".to_string(), "Manual 50mm".to_string()),
            ("Artist".to_string(), "Camera Owner".to_string()),
        ]);
        let stored = HashMap::from([
            ("Artist".to_string(), "Edited".to_string()),
            ("GPSLatitude".to_string(), "1 deg".to_string()),
        ]);
        let merged = merge_refreshed_exif(fresh, &stored);
        assert_eq!(merged["LensModel"], "Manual 50mm");
        assert_eq!(merged["Artist"], "Edited");
        assert!(!merged.contains_key("GPSLatitude"));
    }

    #[test]
    fn sidecar_exif_is_stale_only_when_the_image_is_newer() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("IMG_0001.jpg");
        let sidecar = get_primary_sidecar_path(&image);
        fs::write(&image, b"image").unwrap();
        assert!(!sidecar_exif_is_stale(&image));

        fs::write(&sidecar, b"{}").unwrap();
        let now = SystemTime::now();
        set_modified(&image, now - Duration::from_secs(60));
        set_modified(&sidecar, now);
        assert!(!sidecar_exif_is_stale(&image));

        set_modified(&image, now + Duration::from_secs(60));
        assert!(sidecar_exif_is_stale(&image));
    }

    #[test]
    fn stored_exif_is_kept_when_the_changed_image_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("IMG_0001.jpg");
        fs::write(&image, b"not an image").unwrap();
        let stored = HashMap::from([("Artist".to_string(), "Edited".to_string())]);
        let mut metadata = ImageMetadata {
            exif: Some(stored.clone()),
            ..Default::default()
        };
        set_modified(&image, SystemTime::now() + Duration::from_secs(60));
        let sidecar = get_primary_sidecar_path(&image);
        fs::write(&sidecar, b"{}").unwrap();
        set_modified(&sidecar, SystemTime::now());

        fill_missing_exif(&mut metadata, &image);
        assert_eq!(metadata.exif, Some(stored));
    }
}
