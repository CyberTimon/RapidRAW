use super::SourceApp;
use super::apply::{self, ApplyOptions};
use crate::catalog::index::roots::rel_under;
use crate::catalog::index::rows::now_ms;
use crate::catalog::jobs::Job;
use crate::library::file_ops::write_file_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, UNIX_EPOCH};

const FILE_NAME: &str = "linked-catalogs.json";
const CHECK_EVERY: Duration = Duration::from_secs(60);
const FIRST_CHECK: Duration = Duration::from_secs(20);
const MAX_BACKOFF_MS: i64 = 6 * 60 * 60 * 1000;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LinkedCatalog {
    pub app: SourceApp,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_id: String,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub start_from_edits: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified: i64,
    #[serde(default)]
    pub synced_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<Attempt>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub size: u64,
    pub modified: i64,
    pub cancelled: bool,
    pub failures: u32,
    pub at: i64,
}

impl Attempt {
    fn holds(&self, stamp: (u64, i64), now: i64) -> bool {
        if (self.size, self.modified) != stamp {
            return false;
        }
        let backoff = (CHECK_EVERY.as_millis() as i64)
            .saturating_mul(1 << self.failures.min(16))
            .min(MAX_BACKOFF_MS);
        self.cancelled || now < self.at.saturating_add(backoff)
    }
}

struct State {
    list: Vec<LinkedCatalog>,
    roots: Vec<PathBuf>,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);

fn file() -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(FILE_NAME))
}

fn state_of(list: Vec<LinkedCatalog>) -> State {
    let roots = list
        .iter()
        .flat_map(|entry| entry.roots.iter().map(PathBuf::from))
        .collect();
    State { list, roots }
}

fn loaded<T>(read: impl FnOnce(&State) -> T) -> T {
    if let Some(state) = STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        return read(state);
    }
    let list: Vec<LinkedCatalog> = file()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
    read(state.get_or_insert_with(|| state_of(list)))
}

fn store(list: Vec<LinkedCatalog>) {
    if let Some(path) = file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(&list) {
            Ok(bytes) => {
                if let Err(e) = write_file_atomic(&path, &bytes) {
                    log::warn!("Could not save the linked catalogs: {}", e);
                }
            }
            Err(e) => log::warn!("Could not save the linked catalogs: {}", e),
        }
    }
    *STATE.write().unwrap_or_else(PoisonError::into_inner) = Some(state_of(list));
}

fn same_path(a: &str, b: &str) -> bool {
    let normalize = |text: &str| {
        let text = text.replace('\\', "/");
        if cfg!(any(windows, target_os = "macos")) {
            text.to_lowercase()
        } else {
            text
        }
    };
    normalize(a) == normalize(b)
}

pub fn list() -> Vec<LinkedCatalog> {
    loaded(|state| state.list.clone())
}

pub fn is_linked(path: &Path) -> bool {
    let path = path.to_string_lossy();
    loaded(|state| state.list.iter().any(|entry| same_path(&entry.path, &path)))
}

pub fn is_linked_photo(path: &Path) -> bool {
    loaded(|state| {
        state
            .roots
            .iter()
            .any(|root| rel_under(root, path).is_some())
    })
}

pub fn link(entry: LinkedCatalog) {
    let mut list = list();
    let (replaced, mut kept): (Vec<_>, Vec<_>) = list.drain(..).partition(|existing| {
        same_path(&existing.path, &entry.path)
            || (!entry.source_id.is_empty() && existing.source_id == entry.source_id)
    });
    for old in replaced
        .iter()
        .filter(|old| !same_path(&old.path, &entry.path))
    {
        crate::catalog::lrbridge::unlinked(Path::new(&old.path));
    }
    kept.push(entry);
    store(kept);
}

pub fn stored_source_id(catalog: &Path) -> Option<String> {
    let path = catalog.to_string_lossy();
    loaded(|state| {
        state
            .list
            .iter()
            .find(|entry| same_path(&entry.path, &path) && !entry.source_id.is_empty())
            .map(|entry| entry.source_id.clone())
    })
}

pub fn unlink(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let mut list = list();
    let before = list.len();
    list.retain(|existing| !same_path(&existing.path, &text));
    let removed = list.len() != before;
    if removed {
        store(list);
        crate::catalog::lrbridge::unlinked(path);
    }
    removed
}

pub fn attempted(path: &Path, stamp: Option<(u64, i64)>, cancelled: bool) {
    let Some((size, modified)) = stamp else {
        return;
    };
    let text = path.to_string_lossy();
    let mut list = list();
    let Some(entry) = list.iter_mut().find(|entry| same_path(&entry.path, &text)) else {
        return;
    };
    let failures = match entry.attempt {
        Some(previous) if (previous.size, previous.modified) == (size, modified) => {
            previous.failures.saturating_add(1)
        }
        _ => 1,
    };
    entry.attempt = Some(Attempt {
        size,
        modified,
        cancelled,
        failures,
        at: now_ms(),
    });
    store(list);
}

pub fn stamp(path: &Path) -> Option<(u64, i64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    Some((metadata.len(), modified))
}

pub fn check() {
    for entry in list() {
        let path = PathBuf::from(&entry.path);
        let Some((size, modified)) = stamp(&path) else {
            continue;
        };
        if (size, modified) == (entry.size, entry.modified)
            || entry
                .attempt
                .is_some_and(|attempt| attempt.holds((size, modified), now_ms()))
            || entry.app.is_locked(&path)
        {
            continue;
        }
        let job = Job::start("import", display_name(&path));
        sync(&entry, &path, &job);
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn sync(entry: &LinkedCatalog, path: &Path, job: &Job) {
    let options = ApplyOptions {
        start_from_edits: entry.start_from_edits,
        keep_synced: true,
    };
    match apply::import(entry.app, path, options, Some(job)) {
        Ok(report) => job.finish(serde_json::to_string(&report).ok().as_deref()),
        Err(e) => {
            log::warn!("Could not read the linked catalog {}: {}", entry.path, e);
            job.fail(&e);
        }
    }
}

pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("linked-catalogs".to_string())
        .spawn(|| {
            std::thread::sleep(FIRST_CHECK);
            loop {
                check();
                std::thread::sleep(CHECK_EVERY);
            }
        });
    if let Err(e) = spawned {
        log::error!("Failed to watch linked catalogs: {}", e);
    }
}

#[tauri::command]
pub fn linked_sync(path: String) -> Result<String, String> {
    let entry = list()
        .into_iter()
        .find(|entry| same_path(&entry.path, &path))
        .ok_or_else(|| format!("{} is not linked", path))?;
    let catalog = PathBuf::from(&entry.path);
    if !catalog.is_file() {
        return Err(format!("{} was not found", entry.path));
    }
    if entry.app.is_locked(&catalog) {
        return Err("catalogOpen".to_string());
    }
    let job = Job::start("import", display_name(&catalog));
    let id = job.id().to_string();
    std::thread::Builder::new()
        .name("linked-catalog-sync".to_string())
        .spawn(move || sync(&entry, &catalog, &job))
        .map_err(|e| e.to_string())?;
    Ok(id)
}

#[tauri::command]
pub fn unlink_catalog(path: String) -> bool {
    unlink(Path::new(&path))
}
