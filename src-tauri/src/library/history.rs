use crate::library::sidecars::{parse_virtual_path, resolve_for_editor, virtual_copy};
use crate::metadata::history::{self, Snapshot};
use crate::metadata::sidecar::{ImageMetadata, SIDECAR_VERSION, load_sidecar, update_sidecar};
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::AppHandle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    id: String,
    at: i64,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    keys: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotEntry {
    id: String,
    name: String,
    at: i64,
}

fn stored(path: &str) -> ImageMetadata {
    load_sidecar(&parse_virtual_path(path).1)
}

fn steps(path: &str) -> (Value, history::Log) {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let current = load_sidecar(&sidecar_path).adjustments;
    let log = history::steps(&source_path, &sidecar_path, &current);
    (current, log)
}

fn state_after(path: &str, id: &str) -> Option<Value> {
    let (current, log) = steps(path);
    history::state_after(&current, &log.steps, &log.blobs, id)
}

#[tauri::command]
pub async fn history_list(path: String) -> Result<Vec<HistoryEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        steps(&path)
            .1
            .steps
            .into_iter()
            .map(|step| HistoryEntry {
                keys: step.changes.into_keys().collect(),
                id: step.id,
                at: step.at,
                kind: step.kind,
                label: step.label,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn history_state(path: String, id: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, _) = parse_virtual_path(&path);
        let mut adjustments = state_after(&path, &id)
            .ok_or_else(|| format!("No history step {} for {}", id, path))?;
        resolve_for_editor(&mut adjustments, &source_path);
        Ok(adjustments)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn history_clear(path: String) {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let current = load_sidecar(&sidecar_path).adjustments;
    history::clear(&source_path, &sidecar_path, &current);
}

#[tauri::command]
pub async fn snapshot_list(path: String) -> Result<Vec<SnapshotEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        stored(&path)
            .snapshots
            .into_iter()
            .map(|snapshot| SnapshotEntry {
                id: snapshot.id,
                name: snapshot.name,
                at: snapshot.at,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

fn add_snapshot(
    path: &str,
    name: String,
    adjustments: Option<Value>,
) -> Result<SnapshotEntry, String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let mut created = None;
    update_sidecar(&sidecar_path, &source_path, |metadata| {
        let mut adjustments = adjustments.unwrap_or_else(|| metadata.adjustments.clone());
        history::stash(&mut adjustments, &mut metadata.blobs);
        let at = history::now_ms();
        let id = history::unique_id("s", at, |id| {
            metadata.snapshots.iter().any(|snapshot| snapshot.id == id)
        });
        metadata.snapshots.push(Snapshot {
            id: id.clone(),
            version: SIDECAR_VERSION,
            name: name.clone(),
            at,
            adjustments,
            extra: Map::new(),
        });
        created = Some(SnapshotEntry {
            id,
            name: name.clone(),
            at,
        });
    })
    .map_err(|e| e.to_string())?;
    created.ok_or_else(|| format!("Could not create a snapshot for {}", path))
}

#[tauri::command]
pub fn snapshot_create(
    path: String,
    name: String,
    adjustments: Option<Value>,
) -> Result<SnapshotEntry, String> {
    add_snapshot(&path, name, adjustments)
}

#[tauri::command]
pub fn snapshot_from_step(
    path: String,
    step_id: String,
    name: String,
) -> Result<SnapshotEntry, String> {
    let adjustments = state_after(&path, &step_id)
        .ok_or_else(|| format!("No history step {} for {}", step_id, path))?;
    add_snapshot(&path, name, Some(adjustments))
}

fn edit_snapshot(
    path: &str,
    id: &str,
    edit: impl FnOnce(&mut ImageMetadata, usize),
) -> Result<(), String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let mut found = false;
    update_sidecar(&sidecar_path, &source_path, |metadata| {
        if let Some(at) = metadata.snapshots.iter().position(|s| s.id == id) {
            found = true;
            edit(metadata, at);
        }
    })
    .map_err(|e| e.to_string())?;
    if found {
        Ok(())
    } else {
        Err(format!("No snapshot {} for {}", id, path))
    }
}

#[tauri::command]
pub fn snapshot_rename(path: String, id: String, name: String) -> Result<(), String> {
    edit_snapshot(&path, &id, |metadata, at| {
        metadata.snapshots[at].name = name
    })
}

#[tauri::command]
pub fn snapshot_update(path: String, id: String) -> Result<(), String> {
    edit_snapshot(&path, &id, |metadata, at| {
        let mut adjustments = metadata.adjustments.clone();
        history::stash(&mut adjustments, &mut metadata.blobs);
        let snapshot = &mut metadata.snapshots[at];
        snapshot.adjustments = adjustments;
        snapshot.version = SIDECAR_VERSION;
        snapshot.at = history::now_ms();
    })
}

#[tauri::command]
pub fn snapshot_delete(path: String, id: String) -> Result<(), String> {
    edit_snapshot(&path, &id, |metadata, at| {
        metadata.snapshots.remove(at);
    })
}

fn snapshot_adjustments(path: &str, id: &str) -> Result<Value, String> {
    history::snapshot_adjustments(&stored(path), id)
        .ok_or_else(|| format!("No snapshot {} for {}", id, path))
}

#[tauri::command]
pub async fn snapshot_state(path: String, id: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, _) = parse_virtual_path(&path);
        let mut adjustments = snapshot_adjustments(&path, &id)?;
        resolve_for_editor(&mut adjustments, &source_path);
        Ok(adjustments)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn snapshot_to_virtual_copy(
    path: String,
    id: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let adjustments = snapshot_adjustments(&path, &id)?;
    virtual_copy(&path, Some(adjustments), target_album_id, &app_handle)
}
