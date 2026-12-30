use image::DynamicImage;
use std::borrow::Cow;
use std::collections::HashMap;

use crate::adjustments::negative_conversion;
use crate::app::state::AppState;
use crate::decode::as_shot::AsShot;
use crate::decode::camera_match::CameraMatch;
use crate::render::geometry::{Crop, IntoCowImage, apply_coarse_rotation, apply_flip, crop_rect};
use crate::render::options::RenderOptions;
use serde_json::{Value, json};
use std::sync::OnceLock;

const EFFECT_MAP_KEYS: [&str; 4] = [
    "lensBlurDepthMap",
    "fogDepthMap",
    "motionBlurDepthMap",
    "relightNormalMap",
];
const CACHED_PREFIX: &str = "__cached__:";

pub fn hydrate_sub_masks(
    sub_masks: &mut Vec<serde_json::Value>,
    cache: &mut HashMap<String, serde_json::Value>,
) {
    for sub_mask in sub_masks {
        let id = sub_mask
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        if id.is_empty() {
            continue;
        }

        let scale_id = format!("maskScale:{id}");
        if let Some(params) = sub_mask
            .get_mut("parameters")
            .and_then(|p| p.as_object_mut())
        {
            let keys_to_check = ["mask_data_base64", "maskDataBase64"];
            for key in keys_to_check {
                if params.contains_key(key) {
                    let val = params.get(key).unwrap();
                    if !val.is_null() {
                        cache.insert(id.clone(), val.clone());
                        match params.get("maskScale") {
                            Some(scale) => cache.insert(scale_id.clone(), scale.clone()),
                            None => cache.remove(&scale_id),
                        };
                    } else {
                        if let Some(cached_data) = cache.get(&id) {
                            params.insert(key.to_string(), cached_data.clone());
                            match cache.get(&scale_id) {
                                Some(scale) => params.insert("maskScale".into(), scale.clone()),
                                None => params.remove("maskScale"),
                            };
                        }
                    }
                }
            }
        }
    }
}

pub fn hydrate_adjustments(state: &tauri::State<AppState>, adjustments: &mut serde_json::Value) {
    let mut cache = state.patch_cache.lock().unwrap();

    if let Some(patches) = adjustments
        .get_mut("aiPatches")
        .and_then(|v| v.as_array_mut())
    {
        for patch in patches {
            let id = patch
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();

            if !id.is_empty() {
                let data = &patch["patchData"];
                let is_cached = data
                    .as_str()
                    .is_some_and(|data| data.starts_with(CACHED_PREFIX));

                if is_cached {
                    patch["patchData"] = cache.get(&id).cloned().unwrap_or(Value::Null);
                } else if !data.is_null() {
                    cache.insert(id, data.clone());
                }
            }

            if let Some(sub_masks) = patch.get_mut("subMasks").and_then(|v| v.as_array_mut()) {
                hydrate_sub_masks(sub_masks, &mut cache);
            }
        }
    }

    if let Some(masks) = adjustments.get_mut("masks").and_then(|v| v.as_array_mut()) {
        for mask_container in masks {
            if let Some(sub_masks) = mask_container
                .get_mut("subMasks")
                .and_then(|v| v.as_array_mut())
            {
                hydrate_sub_masks(sub_masks, &mut cache);
            }
        }
    }

    let effect_map_ids = adjustments
        .as_object_mut()
        .and_then(|obj| obj.remove("effectMapIds"));

    for key in EFFECT_MAP_KEYS {
        let cached_id = adjustments
            .get(key)
            .and_then(|v| v.as_str())
            .and_then(|v| v.strip_prefix(CACHED_PREFIX))
            .map(str::to_owned);

        if let Some(id) = cached_id {
            adjustments[key] = cache
                .get(&format!("effectMap:{}", id))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
        } else if let Some(id) = effect_map_ids
            .as_ref()
            .and_then(|ids| ids.get(key))
            .and_then(|v| v.as_u64())
            && let Some(value) = adjustments.get(key).filter(|v| v.is_string())
        {
            cache.insert(format!("effectMap:{}", id), value.clone());
        }
    }
}

pub fn apply_orientation_and_flip<'a, I: IntoCowImage<'a>>(
    image: I,
    adjustments: &serde_json::Value,
) -> Cow<'a, DynamicImage> {
    let orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    let flip_horizontal = adjustments["flipHorizontal"].as_bool().unwrap_or(false);
    let flip_vertical = adjustments["flipVertical"].as_bool().unwrap_or(false);

    let coarse_rotated_image = apply_coarse_rotation(image.into_cow(), orientation_steps);
    apply_flip(coarse_rotated_image, flip_horizontal, flip_vertical)
}

pub fn transformed_dimensions(
    width: u32,
    height: u32,
    adjustments: &serde_json::Value,
) -> (u32, u32) {
    let orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    let (w, h) = if matches!(orientation_steps, 1 | 3) {
        (height, width)
    } else {
        (width, height)
    };

    serde_json::from_value::<Crop>(adjustments["crop"].clone())
        .ok()
        .and_then(|crop| crop_rect(&crop, (w, h)))
        .map_or((w, h), |(_, _, width, height)| (width, height))
}

const BASELINE_EXPOSURE_KEY: &str = "baselineExposure";
pub const CAMERA_MATCH_KEY: &str = "cameraMatch";

pub fn mark_baseline_exposure(adjustments: &mut Value) {
    if let Some(object) = adjustments.as_object_mut() {
        object.insert(BASELINE_EXPOSURE_KEY.to_string(), Value::Bool(true));
    }
}

pub fn default_adjustments(path: &std::path::Path) -> Value {
    let mut adjustments = json!({});
    mark_baseline_exposure(&mut adjustments);
    crate::adjustments::develop_defaults::apply_overlay(&mut adjustments, path);
    adjustments
}

pub fn differs_from_default(adjustments: &Value, key: &str, path: &std::path::Path) -> bool {
    let factory = default_adjustment_values().and_then(|factory| factory.get(key));
    let overlay = crate::adjustments::develop_defaults::overlay(path);
    let stored = adjustments.get(key).filter(|v| !v.is_null()).or(factory);
    let default = overlay.get(key).or(factory);
    match (stored, default) {
        (Some(stored), Some(default)) => !json_values_equal(stored, default),
        (stored, default) => stored != default,
    }
}

pub fn factory_adjustments() -> Option<&'static serde_json::Map<String, Value>> {
    default_adjustment_values()
}

pub fn neutral_adjustments() -> Value {
    let mut adjustments = default_adjustment_values()
        .cloned()
        .map_or_else(|| json!({}), Value::Object);
    mark_baseline_exposure(&mut adjustments);
    adjustments
}

pub fn is_unedited(adjustments: &Value) -> bool {
    match adjustments {
        Value::Null => true,
        Value::Object(map) => {
            map.len() == 1 && map.get(BASELINE_EXPOSURE_KEY).and_then(Value::as_bool) == Some(true)
        }
        _ => false,
    }
}

fn default_adjustment_values() -> Option<&'static serde_json::Map<String, Value>> {
    static DEFAULTS: OnceLock<Option<serde_json::Map<String, Value>>> = OnceLock::new();
    DEFAULTS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../../../src/utils/defaultAdjustments.json"))
                .map_err(|e| log::error!("Failed to parse defaultAdjustments.json: {}", e))
                .ok()
        })
        .as_ref()
}

fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_values_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| json_values_equal(x, y)))
        }
        _ => a == b,
    }
}

fn is_null_or_all_true(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.values().all(|v| v.as_bool() == Some(true)),
        _ => false,
    }
}

pub fn is_default_adjustments(adjustments: &Value, path: &std::path::Path) -> bool {
    let map = match adjustments {
        Value::Null => return true,
        Value::Object(map) => map,
        _ => return false,
    };
    let Some(factory) = default_adjustment_values() else {
        return false;
    };
    let overlay = crate::adjustments::develop_defaults::overlay(path);

    if map.get(BASELINE_EXPOSURE_KEY).and_then(Value::as_bool) != Some(true) {
        return false;
    }

    let overlay_satisfied = overlay.iter().all(|(key, value)| {
        map.contains_key(key)
            || factory
                .get(key)
                .is_some_and(|factory| json_values_equal(value, factory))
    });

    overlay_satisfied
        && map.iter().all(|(key, value)| match key.as_str() {
            BASELINE_EXPOSURE_KEY => true,
            "activeTools" => is_null_or_all_true(value),
            _ => overlay
                .get(key)
                .or_else(|| factory.get(key))
                .is_some_and(|default| json_values_equal(value, default)),
        })
}

fn uses_baseline_exposure(adjustments: &Value) -> bool {
    adjustments.is_null()
        || adjustments
            .get(BASELINE_EXPOSURE_KEY)
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

#[derive(Clone, Copy)]
pub struct BaseLook {
    pub agx: bool,
    pub exposure: f32,
    pub camera_match: Option<CameraMatch>,
}

pub fn base_look(
    adjustments: &Value,
    is_raw: bool,
    as_shot: AsShot,
    render: RenderOptions,
) -> BaseLook {
    let agx = render
        .tonemapper_override
        .map_or_else(|| adjustments["toneMapper"] == "agx", |mode| mode == 1);
    let camera_match = as_shot.camera_match.filter(|_| {
        negative_conversion::effective_is_raw(is_raw, adjustments)
            && adjustments[CAMERA_MATCH_KEY] == true
    });
    let exposure = match &camera_match {
        Some(camera_match) => camera_match.color(agx).exposure,
        None if uses_baseline_exposure(adjustments) => {
            as_shot.exposure.compensation(render.baseline)
        }
        None => 0.0,
    };
    BaseLook {
        agx,
        exposure,
        camera_match,
    }
}

fn is_section_visible(adjustments: &serde_json::Value, section: &str) -> bool {
    adjustments
        .get("sectionVisibility")
        .and_then(|v| v.get(section))
        .and_then(|s| s.as_bool())
        .unwrap_or(true)
}

const LEGACY_SECTION_TOOLS: &[(&str, &[&str])] = &[
    ("basic", &["basic"]),
    ("curves", &["curves"]),
    (
        "color",
        &[
            "whiteBalance",
            "colorPresence",
            "hue",
            "colorGrading",
            "colorMixer",
            "colorCalibration",
        ],
    ),
    (
        "details",
        &[
            "sharpening",
            "presence",
            "noiseReduction",
            "superResolution",
            "shakeReduction",
            "chromaticAberration",
            "negativeConversion",
        ],
    ),
    (
        "effects",
        &[
            "creative",
            "motionBlur",
            "pixelate",
            "lensBlur",
            "relight",
            "fog",
            "lut",
            "vignette",
            "grain",
        ],
    ),
];

pub fn is_tool_active(adjustments: &serde_json::Value, tool: &str) -> bool {
    match adjustments.get("activeTools") {
        Some(active_tools) => active_tools
            .get(tool)
            .and_then(|active| active.as_bool())
            .unwrap_or(true),
        None => LEGACY_SECTION_TOOLS
            .iter()
            .find(|(_, tools)| tools.contains(&tool))
            .is_none_or(|(section, _)| is_section_visible(adjustments, section)),
    }
}

pub fn active_tools(adjustments: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    match adjustments
        .get("activeTools")
        .and_then(|tools| tools.as_object())
    {
        Some(active_tools) => active_tools.clone(),
        None => LEGACY_SECTION_TOOLS
            .iter()
            .flat_map(|(_, tools)| tools.iter())
            .map(|tool| (tool.to_string(), json!(is_tool_active(adjustments, tool))))
            .collect(),
    }
}

pub fn is_effect_enabled(adjustments: &serde_json::Value, tool: &str, enabled_key: &str) -> bool {
    adjustments[enabled_key].as_bool().unwrap_or(false) && is_tool_active(adjustments, tool)
}
