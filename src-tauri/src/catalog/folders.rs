use crate::catalog::index::{self, roots, scanner, watcher};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

static RELOAD: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRoot {
    id: String,
    name: String,
    path: String,
    state: &'static str,
    photo_count: u64,
    scanning: bool,
}

pub fn start() {
    reload_roots(false);
    std::thread::spawn(reload);
}

pub fn reload() {
    reload_roots(true);
}

fn reload_roots(probe_network: bool) {
    let _reload = RELOAD.lock().unwrap_or_else(PoisonError::into_inner);
    let before = roots::library_roots();
    let library = roots::reload(probe_network);
    watcher::update_roots(&library);
    let arrived: Vec<_> = library
        .iter()
        .filter(|root| {
            !before
                .iter()
                .any(|old| old.id == root.id && old.mount == root.mount && old.is_online())
        })
        .cloned()
        .collect();
    let changed: Vec<_> = library
        .iter()
        .filter(|root| {
            !before
                .iter()
                .any(|old| old.id == root.id && old.mount == root.mount && old.state == root.state)
        })
        .cloned()
        .collect();
    scanner::schedule_roots(&arrived);
    watcher::announce_listed(&changed);
    crate::catalog::changed("roots");
    crate::catalog::changed("counts");
}

fn photo_counts() -> HashMap<String, u64> {
    index::get()
        .and_then(|index| {
            index::barrier();
            index
                .read(|conn| {
                    conn.prepare(
                        "SELECT root_id, coalesce(sum(photo_count), 0) FROM dirs GROUP BY root_id",
                    )?
                    .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?
                    .collect()
                })
                .ok()
        })
        .unwrap_or_default()
}

fn list() -> Vec<LibraryRoot> {
    let counts = photo_counts();
    let scanning = scanner::scanning_roots();
    roots::library_roots()
        .iter()
        .map(|root| LibraryRoot {
            id: root.id.clone(),
            name: root.name.clone(),
            path: root.mount.to_string_lossy().into_owned(),
            state: root.state.as_str(),
            photo_count: counts.get(&root.id).copied().unwrap_or(0),
            scanning: scanning.contains(&root.id),
        })
        .collect()
}

#[tauri::command]
pub async fn library_roots() -> Result<Vec<LibraryRoot>, String> {
    tauri::async_runtime::spawn_blocking(list)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn library_rescan(path: String) {
    scanner::schedule_tree(Path::new(&path));
}
