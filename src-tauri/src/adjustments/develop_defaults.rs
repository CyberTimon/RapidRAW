use crate::adjustments::lens_correction::LENS_NO_ZOOM_OUT_KEY;
use crate::app::settings::load_settings;
use crate::decode::formats::is_raw_file;
use crate::library::presets::{PresetItem, load_presets};
use crate::render::adjustment_utils::CAMERA_MATCH_KEY;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use tauri::{AppHandle, Emitter};

pub const DEVELOP_DEFAULTS_CHANGED_EVENT: &str = "develop-defaults-changed";

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraDefaults {
    pub make: String,
    pub model: String,
    pub preset_id: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DevelopDefaultsSettings {
    pub preset_id: Option<String>,
    pub camera_match: bool,
    pub auto_lens_correction: bool,
    pub apply_to_non_raw: bool,
    pub cameras: Vec<CameraDefaults>,
}

impl Default for DevelopDefaultsSettings {
    fn default() -> Self {
        Self {
            preset_id: None,
            camera_match: true,
            auto_lens_correction: false,
            apply_to_non_raw: false,
            cameras: Vec::new(),
        }
    }
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Camera {
    pub make: String,
    pub model: String,
}

impl Camera {
    fn key(make: &str, model: &str) -> CameraKey {
        let normalize = |value: &str| {
            value
                .trim()
                .trim_matches('"')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        (normalize(make), normalize(model))
    }
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DefaultsSource {
    Factory,
    AllCameras,
    Camera,
}

const NON_DEFAULTABLE_KEYS: &[&str] = &[
    "masks",
    "aiPatches",
    "crop",
    "aspectRatio",
    "guidedPerspective",
    "rotation",
    "orientationSteps",
    "flipHorizontal",
    "flipVertical",
    "transformDistortion",
    "transformVertical",
    "transformHorizontal",
    "transformRotate",
    "transformAspect",
    "transformScale",
    "transformXOffset",
    "transformYOffset",
    "lensBlurDepthMap",
    "fogDepthMap",
    "motionBlurDepthMap",
    "relightNormalMap",
    "aiDenoiseEnabled",
    "aiUpscaleEnabled",
    "shakeReductionEnabled",
    "lensBlurEnabled",
    "fogEnabled",
    "relightEnabled",
    "motionBlurDepthEnabled",
];

pub const TONE_MAPPER_KEY: &str = "toneMapper";

type Overlay = Arc<Map<String, Value>>;
type CameraKey = (String, String);

#[derive(Debug, PartialEq)]
struct Rule {
    raw: Overlay,
    other: Overlay,
}

impl Rule {
    fn new(overlay: Map<String, Value>, camera_match: bool) -> Self {
        let mut raw = Map::new();
        if camera_match {
            raw.insert(CAMERA_MATCH_KEY.to_string(), json!(true));
        }
        raw.extend(overlay.clone());
        Self {
            raw: Arc::new(raw),
            other: Arc::new(overlay),
        }
    }

    fn overlay(&self, is_raw: bool) -> Option<Overlay> {
        let overlay = if is_raw { &self.raw } else { &self.other };
        (!overlay.is_empty()).then(|| overlay.clone())
    }
}

#[derive(Debug, PartialEq)]
struct DevelopDefaults {
    all_cameras: Rule,
    cameras: Vec<(CameraKey, Rule)>,
    apply_to_non_raw: bool,
}

impl DevelopDefaults {
    fn is_empty(&self) -> bool {
        self.all_cameras.raw.is_empty() && self.cameras.is_empty()
    }

    fn pick(
        &self,
        is_raw: bool,
        camera: impl FnOnce() -> Option<Camera>,
    ) -> (Option<Overlay>, DefaultsSource) {
        if !(is_raw || self.apply_to_non_raw) {
            return (None, DefaultsSource::Factory);
        }
        if !self.cameras.is_empty()
            && let Some(camera) = camera()
        {
            let key = Camera::key(&camera.make, &camera.model);
            if let Some((_, rule)) = self.cameras.iter().find(|(camera, _)| *camera == key) {
                return (rule.overlay(is_raw), DefaultsSource::Camera);
            }
        }
        let source = if self.all_cameras.other.is_empty() {
            DefaultsSource::Factory
        } else {
            DefaultsSource::AllCameras
        };
        (self.all_cameras.overlay(is_raw), source)
    }
}

static CURRENT: RwLock<Option<Arc<DevelopDefaults>>> = RwLock::new(None);

fn current() -> Option<Arc<DevelopDefaults>> {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

const MAX_CACHED_CAMERAS: usize = 65_536;

type FileStamp = Option<(u64, std::time::SystemTime)>;

fn file_stamp(path: &Path) -> FileStamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

type CameraCache = HashMap<PathBuf, (FileStamp, Option<Camera>)>;

fn camera_cache() -> &'static Mutex<CameraCache> {
    static CACHE: OnceLock<Mutex<CameraCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_camera(path: &Path) -> Option<Camera> {
    let exif = crate::metadata::exif_processing::read_rrexif_sidecar(path).or_else(|| {
        let bytes = crate::library::file_ops::read_file_mapped(path).ok()?;
        Some(crate::metadata::exif_processing::read_exif_data_from_bytes(
            &path.to_string_lossy(),
            &bytes,
        ))
    })?;
    let text = |key: &str| {
        exif.get(key)
            .map(|value| value.trim().trim_matches('"').trim().to_string())
            .filter(|value| !value.is_empty())
    };
    Some(Camera {
        make: text("Make")?,
        model: text("Model")?,
    })
}

pub fn camera_of(path: &Path) -> Option<Camera> {
    let stamp = file_stamp(path);
    if let Some((cached_stamp, camera)) = camera_cache().lock().unwrap().get(path)
        && *cached_stamp == stamp
    {
        return camera.clone();
    }
    let camera = read_camera(path);
    let mut cache = camera_cache().lock().unwrap();
    if cache.len() >= MAX_CACHED_CAMERAS {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (stamp, camera.clone()));
    camera
}

pub fn auto_lens_correction_adjustments() -> [(&'static str, Value); 5] {
    [
        ("lensCorrectionMode", json!("auto")),
        ("lensDistortionEnabled", json!(true)),
        ("lensTcaEnabled", json!(true)),
        ("lensVignetteEnabled", json!(true)),
        (LENS_NO_ZOOM_OUT_KEY, json!(false)),
    ]
}

fn find_preset_adjustments<'a>(presets: &'a [PresetItem], id: &str) -> Option<&'a Value> {
    presets.iter().find_map(|item| match item {
        PresetItem::Preset(preset) => (preset.id == id).then_some(&preset.adjustments),
        PresetItem::Folder(folder) => folder
            .children
            .iter()
            .find(|preset| preset.id == id)
            .map(|preset| &preset.adjustments),
    })
}

fn fill_from_factory(value: &mut Value, factory: &Value) {
    if let (Some(value), Some(factory)) = (value.as_object_mut(), factory.as_object()) {
        for (key, factory_value) in factory {
            match value.get_mut(key) {
                Some(existing) => fill_from_factory(existing, factory_value),
                None => {
                    value.insert(key.clone(), factory_value.clone());
                }
            }
        }
    }
}

fn build_overlay(
    preset_id: Option<&str>,
    auto_lens_correction: bool,
    presets: &[PresetItem],
) -> Map<String, Value> {
    let mut overlay = Map::new();

    if let Some(id) = preset_id {
        match find_preset_adjustments(presets, id).and_then(Value::as_object) {
            Some(adjustments) => {
                let factory = crate::render::adjustment_utils::factory_adjustments();
                for (key, value) in adjustments {
                    if !NON_DEFAULTABLE_KEYS.contains(&key.as_str()) {
                        let mut value = value.clone();
                        if let Some(factory) = factory.and_then(|factory| factory.get(key)) {
                            fill_from_factory(&mut value, factory);
                        }
                        overlay.insert(key.clone(), value);
                    }
                }
            }
            None => log::warn!("Default preset {} not found, using factory defaults", id),
        }
    }

    if auto_lens_correction {
        for (key, value) in auto_lens_correction_adjustments() {
            overlay.insert(key.to_string(), value);
        }
    }

    overlay
}

fn build(settings: &DevelopDefaultsSettings, presets: &[PresetItem]) -> DevelopDefaults {
    DevelopDefaults {
        all_cameras: Rule::new(
            build_overlay(
                settings.preset_id.as_deref(),
                settings.auto_lens_correction,
                presets,
            ),
            settings.camera_match,
        ),
        cameras: settings
            .cameras
            .iter()
            .map(|rule| {
                let preset_id = match rule.preset_id.as_deref() {
                    Some("") => None,
                    Some(id) if find_preset_adjustments(presets, id).is_some() => Some(id),
                    _ => settings.preset_id.as_deref(),
                };
                (
                    Camera::key(&rule.make, &rule.model),
                    Rule::new(
                        build_overlay(preset_id, settings.auto_lens_correction, presets),
                        settings.camera_match,
                    ),
                )
            })
            .collect(),
        apply_to_non_raw: settings.apply_to_non_raw,
    }
}

fn lookup(path: &Path) -> (Option<Overlay>, DefaultsSource) {
    match current() {
        Some(defaults) if !defaults.is_empty() => {
            defaults.pick(is_raw_file(path), || camera_of(path))
        }
        _ => (None, DefaultsSource::Factory),
    }
}

pub fn overlay(path: &Path) -> Arc<Map<String, Value>> {
    lookup(path).0.unwrap_or_default()
}

pub fn is_customized(path: &Path) -> bool {
    lookup(path).0.is_some()
}

pub fn keeps_embedded_preview(path: &Path) -> bool {
    let lens_correction = auto_lens_correction_adjustments();
    overlay(path).keys().all(|key| {
        key == TONE_MAPPER_KEY
            || key == CAMERA_MATCH_KEY
            || lens_correction.iter().any(|(lens_key, _)| lens_key == key)
    })
}

pub fn only_matches_camera(path: &Path) -> bool {
    let overlay = overlay(path);
    overlay.len() == 1 && overlay.contains_key(CAMERA_MATCH_KEY)
}

pub fn apply_overlay(base: &mut Value, path: &Path) {
    if let (Some(base), Some(overlay)) = (base.as_object_mut(), lookup(path).0) {
        for (key, value) in overlay.iter() {
            base.insert(key.clone(), value.clone());
        }
    }
}

pub fn resolve<'a>(adjustments: &'a Value, path: &Path) -> Cow<'a, Value> {
    if crate::render::adjustment_utils::is_unedited(adjustments) && is_customized(path) {
        Cow::Owned(crate::render::adjustment_utils::default_adjustments(path))
    } else {
        Cow::Borrowed(adjustments)
    }
}

pub fn resolve_in_place(adjustments: &mut Value, path: &Path) {
    if crate::render::adjustment_utils::is_unedited(adjustments) && is_customized(path) {
        *adjustments = crate::render::adjustment_utils::default_adjustments(path);
    }
}

pub fn refresh(app_handle: &AppHandle) {
    let settings = load_settings(app_handle.clone())
        .map(|settings| settings.develop_defaults)
        .unwrap_or_default();
    let uses_presets = settings.preset_id.is_some()
        || settings.cameras.iter().any(|rule| rule.preset_id.is_some());
    let presets = if uses_presets {
        load_presets(app_handle.clone()).unwrap_or_else(|e| {
            log::warn!("Failed to load presets for develop defaults: {}", e);
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let next = build(&settings, &presets);

    let changed = {
        let mut current = CURRENT.write().unwrap_or_else(|e| e.into_inner());
        let changed = match current.as_deref() {
            Some(previous) => previous != &next,
            None => !next.is_empty(),
        };
        *current = Some(Arc::new(next));
        changed
    };

    if changed {
        let _ = app_handle.emit(DEVELOP_DEFAULTS_CHANGED_EVENT, ());
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageDefaults {
    adjustments: Value,
    camera: Option<Camera>,
    source: DefaultsSource,
}

#[tauri::command]
pub async fn get_default_adjustments(path: String) -> Result<ImageDefaults, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, _) = crate::library::sidecars::parse_virtual_path(&path);
        ImageDefaults {
            adjustments: crate::render::adjustment_utils::default_adjustments(&source_path),
            camera: camera_of(&source_path),
            source: lookup(&source_path).1,
        }
    })
    .await
    .map_err(|e| e.to_string())
}
