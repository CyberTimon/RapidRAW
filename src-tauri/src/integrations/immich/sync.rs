use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::client::{Failure, ImmichClient, MetadataEntry, is_asset_id};
use super::{Session, current_session, registry};
use crate::decode::formats::{is_supported_image_file, is_video_file};

const EDITS_KEY: &str = "rapidraw";
const STATE_FILE: &str = ".immich-sync.json";
const SEND_DELAY: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);
const MAX_PROBE_DELAY: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SyncState {
    local_modified_ms: Option<u64>,
    local_hash: Option<String>,
    remote_updated_at: Option<String>,
    shared_by_others: bool,
}

#[derive(Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub offline: bool,
    pub pending: usize,
    pub failed: Vec<FailedPhoto>,
}

#[derive(Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FailedPhoto {
    path: PathBuf,
    file_name: String,
    reason: String,
}

struct Queued {
    asset_id: String,
    due: Option<Instant>,
    attempts: u32,
    changes: u64,
    error: Option<String>,
}

impl Queued {
    fn new(asset_id: String, due: Instant) -> Self {
        Self {
            asset_id,
            due: Some(due),
            attempts: 0,
            changes: 0,
            error: None,
        }
    }

    fn retry_at(&mut self, due: Instant) {
        self.due = Some(due);
        self.attempts = 0;
        self.error = None;
    }
}

static STATUS: LazyLock<Mutex<SyncStatus>> = LazyLock::new(Default::default);
static QUEUE: LazyLock<Mutex<HashMap<PathBuf, Queued>>> = LazyLock::new(Default::default);
static SENDING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Default::default);
static WAKE: Notify = Notify::const_new();
static SCAN: AtomicBool = AtomicBool::new(false);
static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn status() -> SyncStatus {
    STATUS.lock().unwrap().clone()
}

pub fn mark_offline(app_handle: &AppHandle) {
    report(app_handle, true);
    WAKE.notify_one();
}

fn report(app_handle: &AppHandle, offline: bool) {
    let status = {
        let queue = QUEUE.lock().unwrap();
        let mut failed: Vec<FailedPhoto> = queue
            .iter()
            .filter_map(|(source, queued)| {
                Some(FailedPhoto {
                    path: source.clone(),
                    file_name: source.file_name()?.to_string_lossy().into_owned(),
                    reason: queued.error.clone()?,
                })
            })
            .collect();
        failed.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        let pending = queue
            .values()
            .filter(|queued| offline || queued.attempts > 0 || queued.error.is_some())
            .count();
        SyncStatus {
            offline,
            pending,
            failed,
        }
    };
    let changed = {
        let mut current = STATUS.lock().unwrap();
        let changed = *current != status;
        current.clone_from(&status);
        changed
    };
    if changed {
        let _ = app_handle.emit("immich-sync", status);
    }
}

pub fn queue(source: &Path) {
    let due = Instant::now() + SEND_DELAY;
    {
        let mut queue = QUEUE.lock().unwrap();
        if let Some(entry) = registry::get(source) {
            queue
                .entry(source.to_path_buf())
                .or_insert_with(|| Queued::new(entry.asset_id, due));
        }
        if let Some(queued) = queue.get_mut(source) {
            queued.retry_at(due);
            queued.changes += 1;
        } else if current_session().is_some_and(|s| source.starts_with(&s.cache_dir)) {
            SCAN.store(true, Ordering::SeqCst);
        } else {
            return;
        }
    }
    WAKE.notify_one();
}

pub fn reset() {
    QUEUE.lock().unwrap().clear();
    SCAN.store(true, Ordering::SeqCst);
    if let Some(app_handle) = APP.get() {
        report(app_handle, false);
    }
    WAKE.notify_one();
}

fn backoff(attempts: u32, max: Duration) -> Duration {
    (RETRY_DELAY * 2u32.saturating_pow(attempts)).min(max)
}

fn sidecar_of(source: &Path) -> PathBuf {
    crate::metadata::sidecar::get_primary_sidecar_path(source)
}

fn state_file(source: &Path) -> PathBuf {
    source.with_file_name(STATE_FILE)
}

fn load_state(source: &Path) -> SyncState {
    fs::read_to_string(state_file(source))
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

fn save_state(source: &Path, state: &SyncState) {
    if let Ok(json) = serde_json::to_string(state) {
        let _ = fs::write(state_file(source), json);
    }
}

fn modified_ms(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

fn read_sidecar(source: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(sidecar_of(source)).ok()?).ok()
}

fn shared(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        map.remove("exif");
    }
    value
}

fn fingerprint(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

fn is_blank(value: &Value) -> bool {
    ["adjustments", "rating", "flag", "tags"].iter().all(|key| {
        value.get(key).is_none_or(|v| {
            v.is_null()
                || v.as_u64() == Some(0)
                || v.as_array().is_some_and(|a| a.is_empty())
                || v.as_object().is_some_and(|o| o.is_empty())
        })
    })
}

fn remember(
    source: &Path,
    modified: Option<u64>,
    local: &Value,
    remote_updated_at: Option<String>,
) {
    let mut state = load_state(source);
    state.local_modified_ms = modified;
    state.local_hash = Some(fingerprint(local));
    if remote_updated_at.is_some() {
        state.remote_updated_at = remote_updated_at;
    }
    save_state(source, &state);
}

fn local_changes(source: &Path, state: &SyncState) -> Option<Value> {
    let modified = modified_ms(&sidecar_of(source));
    if state.local_modified_ms == modified {
        return None;
    }
    let local = match modified {
        Some(_) => shared(read_sidecar(source)?),
        None => json!({}),
    };
    let unchanged = state.local_hash.as_deref() == Some(fingerprint(&local).as_str());
    let never_edited = state.local_hash.is_none() && is_blank(&local);
    if unchanged || never_edited {
        remember(source, modified, &local, None);
        return None;
    }
    Some(local)
}

fn write_sidecar(source: &Path, value: &Value) -> Result<(), String> {
    let mut value = value.clone();
    if let (Some(map), Some(exif)) = (
        value.as_object_mut(),
        read_sidecar(source).and_then(|old| old.get("exif").cloned()),
    ) {
        map.insert("exif".to_string(), exif);
    }
    let json = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::library::file_ops::write_file_atomic(&sidecar_of(source), json.as_bytes())
        .map_err(|e| e.to_string())
}

fn keep_as_virtual_copy(
    app_handle: &AppHandle,
    source: &Path,
    value: &Value,
) -> Result<(), String> {
    if is_video_file(source) {
        return Ok(());
    }
    let file_name = write_virtual_copy(source, value)?;
    let _ = app_handle.emit(
        "immich-edits-conflict",
        json!({ "path": source, "fileName": file_name }),
    );
    Ok(())
}

fn write_virtual_copy(source: &Path, value: &Value) -> Result<String, String> {
    let file_name = source
        .file_name()
        .ok_or("Invalid file name")?
        .to_string_lossy()
        .into_owned();
    let copy_id: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(6)
        .collect();
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    {
        let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::library::file_ops::write_file_atomic(
            &source.with_file_name(format!("{file_name}.{copy_id}.rrdata")),
            json.as_bytes(),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(file_name)
}

pub async fn pull(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<(), String> {
    let applied = {
        let lock = asset_lock(asset_id);
        let _sending = lock.lock().await;
        let Some(remote) = client.metadata(asset_id, EDITS_KEY).await? else {
            return Ok(());
        };
        apply_remote(app_handle, source, &remote)?.then_some(remote)
    };
    let Some(remote) = applied else {
        return Ok(());
    };
    let app = app_handle.clone();
    let path = source.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::app::settings::load_settings(app.clone()).unwrap_or_default();
        crate::library::thumbnails::regenerate_thumbnails(
            std::iter::once(path),
            &app,
            &settings,
            false,
        );
    });
    let _ = app_handle.emit(
        "immich-edits-fetched",
        json!({
            "path": source,
            "rating": remote.value.get("rating").and_then(Value::as_u64).unwrap_or(0),
        }),
    );
    Ok(())
}

fn apply_remote(
    app_handle: &AppHandle,
    source: &Path,
    remote: &MetadataEntry,
) -> Result<bool, String> {
    let _guard = crate::metadata::sidecar::lock_sidecar(&sidecar_of(source));
    let mut state = load_state(source);
    if state.remote_updated_at.as_deref() == Some(remote.updated_at.as_str()) {
        return Ok(false);
    }
    match local_changes(source, &state) {
        Some(local) if local != remote.value => {
            keep_as_virtual_copy(app_handle, source, &remote.value)?;
            state.remote_updated_at = Some(remote.updated_at.clone());
            save_state(source, &state);
            Ok(false)
        }
        _ => {
            if let Some(parent) = source.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            write_sidecar(source, &remote.value)?;
            remember(
                source,
                modified_ms(&sidecar_of(source)),
                &remote.value,
                Some(remote.updated_at.clone()),
            );
            Ok(true)
        }
    }
}

pub async fn adopt_upload(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    target: &Path,
    local_sidecar: &Path,
    duplicate: bool,
) -> Result<(), String> {
    let local = fs::read_to_string(local_sidecar)
        .ok()
        .and_then(|content| serde_json::from_str::<Value>(&content).ok())
        .map(shared);
    let remote = if duplicate {
        client.metadata(asset_id, EDITS_KEY).await?
    } else {
        None
    };
    match (local, remote) {
        (Some(local), Some(remote))
            if !is_blank(&remote.value) && remote.value != local && !is_video_file(target) =>
        {
            let file_name = write_virtual_copy(target, &local)?;
            let _ = app_handle.emit(
                "immich-upload-kept-copy",
                json!({ "path": target, "fileName": file_name }),
            );
            pull(app_handle, client, asset_id, target).await
        }
        (Some(_), _) => {
            fs::copy(local_sidecar, sidecar_of(target)).map_err(|e| e.to_string())?;
            queue(target);
            push(app_handle, client, asset_id, target).await?;
            Ok(())
        }
        (None, _) => pull(app_handle, client, asset_id, target).await,
    }
}

pub async fn push(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<bool, Failure> {
    let lock = asset_lock(asset_id);
    let _sending = lock.lock().await;
    let state = load_state(source);
    if state.shared_by_others {
        return Ok(false);
    }
    let modified = modified_ms(&sidecar_of(source));
    let Some(local) = local_changes(source, &state) else {
        return Ok(false);
    };

    if let Some(remote) = client.metadata(asset_id, EDITS_KEY).await?
        && state.remote_updated_at.as_deref() != Some(remote.updated_at.as_str())
    {
        if remote.value == local {
            remember(source, modified, &local, Some(remote.updated_at));
            return Ok(false);
        }
        keep_as_virtual_copy(app_handle, source, &remote.value)?;
        let mut state = load_state(source);
        state.remote_updated_at = Some(remote.updated_at);
        save_state(source, &state);
    }

    let updated_at = match client.set_metadata(asset_id, EDITS_KEY, &local).await {
        Ok(updated_at) => updated_at,
        Err(e) if client.owns(asset_id).await == Ok(false) => {
            log::info!("{} belongs to someone else: {e}", source.display());
            let mut state = load_state(source);
            state.shared_by_others = true;
            save_state(source, &state);
            let _ = app_handle.emit(
                "immich-edits-local",
                json!({
                    "path": source,
                    "fileName": source.file_name().map(|n| n.to_string_lossy()),
                }),
            );
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    remember(source, modified, &local, Some(updated_at));
    Ok(true)
}

fn asset_lock(asset_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    SENDING
        .lock()
        .unwrap()
        .entry(asset_id.to_string())
        .or_default()
        .clone()
}

fn unsent_edits(cache_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(folders) = fs::read_dir(cache_dir) else {
        return Vec::new();
    };
    folders
        .flatten()
        .filter_map(|folder| {
            let asset_id = folder.file_name().to_str()?.to_string();
            if !is_asset_id(&asset_id) {
                return None;
            }
            let source = cached_source(&folder.path())?;
            let state = load_state(&source);
            let changed = modified_ms(&sidecar_of(&source)) != state.local_modified_ms;
            (changed && !state.shared_by_others).then_some((asset_id, source))
        })
        .collect()
}

fn cached_source(folder: &Path) -> Option<PathBuf> {
    let files: Vec<PathBuf> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|file| file.path())
        .collect();
    let original = files
        .iter()
        .find(|path| is_supported_image_file(path) || is_video_file(path));
    original.cloned().or_else(|| {
        files.iter().find_map(|path| {
            let name = path.file_name()?.to_str()?;
            match crate::library::sidecars::parse_sidecar_name(name)? {
                (source, None) => Some(folder.join(source)),
                _ => None,
            }
        })
    })
}

async fn scan(session: &Session) {
    let cache_dir = session.cache_dir.clone();
    let unsent = tauri::async_runtime::spawn_blocking(move || unsent_edits(&cache_dir))
        .await
        .unwrap_or_default();
    let now = Instant::now();
    let mut queue = QUEUE.lock().unwrap();
    for (asset_id, source) in unsent {
        queue
            .entry(source)
            .or_insert_with(|| Queued::new(asset_id, now));
    }
}

async fn send(app_handle: &AppHandle, session: &Session, wanted: impl Fn(Instant) -> bool) {
    let batch: Vec<(PathBuf, String, u64)> = QUEUE
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, queued)| queued.due.is_some_and(&wanted))
        .map(|(source, queued)| (source.clone(), queued.asset_id.clone(), queued.changes))
        .collect();
    if status().offline && session.client.version_numbers().await.is_err() {
        return report(app_handle, true);
    }
    let mut offline = false;
    for (source, asset_id, changes) in batch {
        let result = push(app_handle, &session.client, &asset_id, &source).await;
        if let Err(failure) = &result {
            log::warn!("Could not send edits of {}: {failure}", source.display());
            if !failure.is_permanent() && session.client.version_numbers().await.is_err() {
                offline = true;
                break;
            }
        }
        let mut queue = QUEUE.lock().unwrap();
        let Some(queued) = queue.get_mut(&source) else {
            continue;
        };
        if queued.changes != changes {
            continue;
        }
        match result {
            Ok(_) => {
                queue.remove(&source);
            }
            Err(failure) if failure.is_permanent() => {
                queued.due = None;
                queued.error = Some(failure.into());
            }
            Err(_) => {
                queued.due = Some(Instant::now() + backoff(queued.attempts, MAX_RETRY_DELAY));
                queued.attempts += 1;
            }
        }
    }
    report(app_handle, offline);
}

pub async fn sync_now(app_handle: &AppHandle, session: &Session, retry_failed: bool) {
    if retry_failed {
        let now = Instant::now();
        for queued in QUEUE.lock().unwrap().values_mut() {
            queued.retry_at(now);
        }
    }
    scan(session).await;
    send(app_handle, session, |_| true).await;
    WAKE.notify_one();
}

pub async fn flush(app_handle: &AppHandle, session: &Session, limit: Duration) -> SyncStatus {
    let _ = tokio::time::timeout(limit, sync_now(app_handle, session, false)).await;
    WAKE.notify_one();
    SyncStatus {
        pending: QUEUE.lock().unwrap().len(),
        ..status()
    }
}

pub fn start(app_handle: &AppHandle) {
    if APP.set(app_handle.clone()).is_err() {
        return;
    }
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let mut probe: Option<(Instant, u32)> = None;
        loop {
            let offline = status().offline;
            probe = offline.then(|| probe.unwrap_or((Instant::now() + RETRY_DELAY, 0)));
            let wake_at = current_session().and_then(|_| match probe {
                Some((at, _)) => Some(at),
                None => QUEUE.lock().unwrap().values().filter_map(|q| q.due).min(),
            });
            match wake_at {
                Some(at) if !SCAN.load(Ordering::SeqCst) => {
                    tokio::select! {
                        () = tokio::time::sleep_until(at) => {}
                        () = WAKE.notified() => {}
                    }
                }
                _ => WAKE.notified().await,
            }
            let Some(session) = current_session() else {
                continue;
            };
            let scanning = SCAN.swap(false, Ordering::SeqCst);
            if scanning {
                scan(&session).await;
            }
            match probe {
                Some((at, attempts)) if at <= Instant::now() => {
                    send(&app_handle, &session, |_| true).await;
                    if status().offline {
                        let next = Instant::now() + backoff(attempts + 1, MAX_PROBE_DELAY);
                        probe = Some((next, attempts + 1));
                    } else {
                        SCAN.store(true, Ordering::SeqCst);
                        WAKE.notify_one();
                    }
                }
                Some(_) => report(&app_handle, status().offline),
                None => {
                    let now = Instant::now();
                    send(&app_handle, &session, |due| due <= now).await;
                }
            }
        }
    });
}
