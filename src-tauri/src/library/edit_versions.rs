//! Several edits of one photo, kept in the photo's own sidecar instead of in virtual copies.
//!
//! The live version is always `ImageMetadata::adjustments`, so rendering, export, thumbnails
//! and copy & paste keep working on whichever version is selected. The others wait in
//! `ImageMetadata::edit_versions`.

use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::library::sidecars::{parse_virtual_path, refresh_thumbnail};
use crate::metadata::sidecar::{EditVersions, ImageMetadata, load_sidecar, update_sidecar};
use crate::metadata::xmp::sync_metadata_to_xmp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use tauri::AppHandle;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EditVersionAction {
    /// A new version that starts from an unedited photo framed like the selected one.
    Create,
    /// A new version that starts as a copy of the selected one.
    Duplicate,
    Select {
        index: usize,
    },
    Delete {
        index: usize,
    },
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EditVersionsView {
    pub active: usize,
    /// Every version in order, the selected one included.
    pub versions: Vec<Value>,
    /// The name of each version; empty for the numbered default.
    pub names: Vec<String>,
}

/// Longest name kept, in characters.
const MAX_NAME_CHARS: usize = 64;

/// What the Crop & Transform panel sets; a new version starts with the selected one's values.
const FRAME_KEYS: &[&str] = &[
    "crop",
    "aspectRatio",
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
    "guidedPerspective",
    "lensCorrectionMode",
    "lensMaker",
    "lensModel",
    "lensDistortionAmount",
    "lensVignetteAmount",
    "lensTcaAmount",
    "lensDistortionEnabled",
    "lensTcaEnabled",
    "lensVignetteEnabled",
];

/// `blank` with the framing of `current`. A version with no framing to carry stays null, so
/// it keeps following the develop defaults like any unedited photo.
fn framed_like(current: &Value, blank: Value) -> Value {
    let frame: serde_json::Map<String, Value> = FRAME_KEYS
        .iter()
        .filter_map(|&key| {
            let value = current.get(key).filter(|value| !value.is_null())?;
            Some((key.to_string(), value.clone()))
        })
        .collect();
    if frame.is_empty() {
        return Value::Null;
    }
    let mut version = match blank {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    version.extend(frame);
    Value::Object(version)
}

/// All versions as one list, with the live edit put back in its slot.
fn all_versions(metadata: &ImageMetadata) -> EditVersions {
    let mut versions = metadata.edit_versions.clone().unwrap_or_default();
    if versions.slots.is_empty() {
        versions.slots.push(Value::Null);
    }
    versions.active = versions.active.min(versions.slots.len() - 1);
    versions.slots[versions.active] = metadata.adjustments.clone();
    versions.names.resize(versions.slots.len(), String::new());
    versions
}

fn store_versions(metadata: &mut ImageMetadata, mut versions: EditVersions) {
    metadata.adjustments = std::mem::take(&mut versions.slots[versions.active]);
    if versions.names.iter().all(String::is_empty) {
        versions.names.clear();
    }
    let worth_keeping = versions.slots.len() > 1 || !versions.names.is_empty();
    metadata.edit_versions = worth_keeping.then_some(versions);
}

/// `blank` is what an unedited version of the photo holds, before its framing is added.
pub fn apply_action(
    metadata: &mut ImageMetadata,
    action: EditVersionAction,
    blank: Value,
) -> Result<(), String> {
    let mut versions = all_versions(metadata);
    let count = versions.slots.len();
    match action {
        EditVersionAction::Create => {
            let fresh = framed_like(&versions.slots[versions.active], blank);
            versions.slots.push(fresh);
            versions.names.push(String::new());
            versions.active = count;
        }
        EditVersionAction::Duplicate => {
            let copy = versions.slots[versions.active].clone();
            versions.active += 1;
            versions.slots.insert(versions.active, copy);
            versions.names.insert(versions.active, String::new());
        }
        EditVersionAction::Select { index } => {
            if index >= count {
                return Err(format!("There is no version {}", index + 1));
            }
            versions.active = index;
        }
        EditVersionAction::Delete { index } => {
            if index >= count {
                return Err(format!("There is no version {}", index + 1));
            }
            if count == 1 {
                return Err("The only version of a photo cannot be deleted".to_string());
            }
            versions.slots.remove(index);
            versions.names.remove(index);
            if index < versions.active || versions.active == versions.slots.len() {
                versions.active -= 1;
            }
        }
    }
    store_versions(metadata, versions);
    Ok(())
}

/// Names version `index`; a blank name goes back to the numbered default.
pub fn rename_version(
    metadata: &mut ImageMetadata,
    index: usize,
    name: &str,
) -> Result<(), String> {
    let mut versions = all_versions(metadata);
    let Some(slot) = versions.names.get_mut(index) else {
        return Err(format!("There is no version {}", index + 1));
    };
    *slot = name.trim().chars().take(MAX_NAME_CHARS).collect();
    store_versions(metadata, versions);
    Ok(())
}

fn view_of(metadata: &ImageMetadata, source_path: &Path) -> EditVersionsView {
    let versions = all_versions(metadata);
    EditVersionsView {
        active: versions.active,
        names: versions.names,
        versions: versions
            .slots
            .into_iter()
            .map(|mut adjustments| {
                crate::adjustments::develop_defaults::resolve_in_place(
                    &mut adjustments,
                    source_path,
                );
                adjustments
            })
            .collect(),
    }
}

#[tauri::command]
pub async fn get_edit_versions(path: String) -> Result<EditVersionsView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, sidecar_path) = parse_virtual_path(&path);
        view_of(&load_sidecar(&sidecar_path), &source_path)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

/// `adjustments` is the editor's latest state of the selected version; it is saved
/// before switching, so a pending auto-save is not needed.
#[tauri::command]
pub fn change_edit_version(
    path: String,
    action: EditVersionAction,
    adjustments: Value,
    app_handle: AppHandle,
    state: tauri::State<AppState>,
) -> Result<EditVersionsView, String> {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let source_id = crate::ai::jobs::source_id(&source_path);
    let mut outcome = Ok(());

    let metadata = update_sidecar(&sidecar_path, &source_path, |metadata| {
        crate::metadata::sidecar::fill_missing_exif(metadata, &source_path);
        let mut live = adjustments;
        if let Some(source_id) = &source_id {
            crate::ai::jobs::reconcile_ai_results(
                &mut live,
                &metadata.adjustments,
                source_id,
                true,
            );
        }
        let mut changed = metadata.clone();
        changed.adjustments = live;
        let blank = crate::render::adjustment_utils::default_adjustments(&source_path);
        outcome = apply_action(&mut changed, action, blank);
        if outcome.is_ok() {
            *metadata = changed;
        }
    })
    .map_err(|e| e.to_string())?;
    outcome?;

    if let Ok(settings) = load_settings(app_handle.clone())
        && settings.enable_xmp_sync.unwrap_or(false)
    {
        let create_if_missing = settings.create_xmp_if_missing.unwrap_or(false);
        sync_metadata_to_xmp(&source_path, &sidecar_path, &metadata, create_if_missing);
    }

    if crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path) {
        crate::ai::jobs::enqueue(&app_handle, std::slice::from_ref(&path), true);
    }
    refresh_thumbnail(&path, &app_handle, &state);

    Ok(view_of(&metadata, &source_path))
}

/// Only the name changes, so the photo's edit, thumbnail and AI results stay as they are.
#[tauri::command]
pub fn rename_edit_version(
    path: String,
    index: usize,
    name: String,
) -> Result<EditVersionsView, String> {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let mut outcome = Ok(());
    let metadata = update_sidecar(&sidecar_path, &source_path, |metadata| {
        outcome = rename_version(metadata, index, &name);
    })
    .map_err(|e| e.to_string())?;
    outcome?;
    Ok(view_of(&metadata, &source_path))
}

const COMPARE_IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp"];
const MAX_COMPARE_IMAGE_BYTES: u64 = 200 * 1024 * 1024;

/// The bytes of another picture to show as "before" while comparing. Only formats the
/// webview decodes itself are accepted, so no decoding happens here.
#[tauri::command]
pub async fn read_compare_image(path: String) -> Result<tauri::ipc::Response, String> {
    let path = std::path::PathBuf::from(path);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !COMPARE_IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        return Err(format!("Unsupported image type: .{}", extension));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        if size > MAX_COMPARE_IMAGE_BYTES {
            return Err("The image is too large to compare".to_string());
        }
        std::fs::read(&path)
            .map(tauri::ipc::Response::new)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn photo(adjustments: Value) -> ImageMetadata {
        ImageMetadata {
            adjustments,
            ..Default::default()
        }
    }

    fn slots(metadata: &ImageMetadata) -> (usize, Vec<Value>) {
        let versions = all_versions(metadata);
        (versions.active, versions.slots)
    }

    #[test]
    fn a_new_version_starts_unedited_and_keeps_the_first() {
        let mut meta = photo(json!({ "exposure": 1.0 }));
        apply_action(&mut meta, EditVersionAction::Create, Value::Null).unwrap();
        assert_eq!(meta.adjustments, Value::Null);
        assert_eq!(
            slots(&meta),
            (1, vec![json!({ "exposure": 1.0 }), Value::Null])
        );
    }

    #[test]
    fn a_new_version_keeps_the_framing_only() {
        let mut meta = photo(json!({
            "exposure": 1.0,
            "crop": { "x": 10, "y": 20, "width": 300, "height": 200 },
            "rotation": 2.5,
            "flipHorizontal": true,
            "guidedPerspective": null,
        }));
        let blank = json!({ "baselineExposure": true, "rotation": 0 });
        apply_action(&mut meta, EditVersionAction::Create, blank).unwrap();
        assert_eq!(
            meta.adjustments,
            json!({
                "baselineExposure": true,
                "crop": { "x": 10, "y": 20, "width": 300, "height": 200 },
                "rotation": 2.5,
                "flipHorizontal": true,
            })
        );
        assert_eq!(slots(&meta).1[0]["exposure"], json!(1.0));
    }

    #[test]
    fn selecting_swaps_the_live_edit() {
        let mut meta = photo(json!({ "exposure": 1.0 }));
        apply_action(&mut meta, EditVersionAction::Create, Value::Null).unwrap();
        meta.adjustments = json!({ "contrast": 20 });
        apply_action(
            &mut meta,
            EditVersionAction::Select { index: 0 },
            Value::Null,
        )
        .unwrap();
        assert_eq!(meta.adjustments, json!({ "exposure": 1.0 }));
        let stored = meta.edit_versions.as_ref().unwrap();
        assert_eq!(stored.active, 0);
        assert_eq!(stored.slots, vec![Value::Null, json!({ "contrast": 20 })]);
    }

    #[test]
    fn duplicate_goes_right_after_the_selected_version() {
        let mut meta = photo(json!({ "exposure": 1.0 }));
        apply_action(&mut meta, EditVersionAction::Create, Value::Null).unwrap();
        apply_action(
            &mut meta,
            EditVersionAction::Select { index: 0 },
            Value::Null,
        )
        .unwrap();
        apply_action(&mut meta, EditVersionAction::Duplicate, Value::Null).unwrap();
        assert_eq!(
            slots(&meta),
            (
                1,
                vec![
                    json!({ "exposure": 1.0 }),
                    json!({ "exposure": 1.0 }),
                    Value::Null
                ]
            )
        );
    }

    #[test]
    fn deleting_keeps_the_selection_on_the_same_edit() {
        let mut meta = photo(json!({ "a": 1 }));
        apply_action(&mut meta, EditVersionAction::Duplicate, Value::Null).unwrap();
        meta.adjustments = json!({ "b": 2 });
        apply_action(&mut meta, EditVersionAction::Duplicate, Value::Null).unwrap();
        meta.adjustments = json!({ "c": 3 });

        apply_action(
            &mut meta,
            EditVersionAction::Delete { index: 0 },
            Value::Null,
        )
        .unwrap();
        assert_eq!(meta.adjustments, json!({ "c": 3 }));
        assert_eq!(slots(&meta).0, 1);

        apply_action(
            &mut meta,
            EditVersionAction::Delete { index: 1 },
            Value::Null,
        )
        .unwrap();
        assert_eq!(meta.adjustments, json!({ "b": 2 }));
        assert!(meta.edit_versions.is_none());
    }

    #[test]
    fn the_last_version_cannot_be_deleted() {
        let mut meta = photo(json!({ "a": 1 }));
        assert!(
            apply_action(
                &mut meta,
                EditVersionAction::Delete { index: 0 },
                Value::Null
            )
            .is_err()
        );
        assert!(
            apply_action(
                &mut meta,
                EditVersionAction::Select { index: 3 },
                Value::Null
            )
            .is_err()
        );
        assert_eq!(meta.adjustments, json!({ "a": 1 }));
    }

    #[test]
    fn names_follow_their_versions() {
        let mut meta = photo(json!({ "a": 1 }));
        rename_version(&mut meta, 0, "  Warm  ").unwrap();
        assert_eq!(meta.edit_versions.as_ref().unwrap().names, vec!["Warm"]);

        apply_action(&mut meta, EditVersionAction::Create, Value::Null).unwrap();
        rename_version(&mut meta, 1, "Black & white").unwrap();
        apply_action(
            &mut meta,
            EditVersionAction::Select { index: 0 },
            Value::Null,
        )
        .unwrap();
        apply_action(&mut meta, EditVersionAction::Duplicate, Value::Null).unwrap();
        assert_eq!(all_versions(&meta).names, vec!["Warm", "", "Black & white"]);

        apply_action(
            &mut meta,
            EditVersionAction::Delete { index: 0 },
            Value::Null,
        )
        .unwrap();
        assert_eq!(all_versions(&meta).names, vec!["", "Black & white"]);
        assert!(rename_version(&mut meta, 5, "x").is_err());

        rename_version(&mut meta, 1, " ").unwrap();
        apply_action(
            &mut meta,
            EditVersionAction::Delete { index: 1 },
            Value::Null,
        )
        .unwrap();
        assert!(meta.edit_versions.is_none());
    }

    #[test]
    fn versions_survive_a_round_trip_through_the_sidecar() {
        let mut meta = photo(json!({ "a": 1 }));
        apply_action(&mut meta, EditVersionAction::Create, Value::Null).unwrap();
        let json = serde_json::to_string(&meta).unwrap();
        assert!(json.contains("\"editVersions\""));
        let read: ImageMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(read.edit_versions, meta.edit_versions);
        let plain = serde_json::to_string(&photo(json!({ "a": 1 }))).unwrap();
        assert!(!plain.contains("editVersions"));
    }
}
