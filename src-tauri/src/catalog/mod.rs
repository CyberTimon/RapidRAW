pub mod background;
pub mod duplicates;
pub mod export_keywords;
pub mod facets;
pub mod fingerprint;
pub mod folders;
pub mod importers;
pub mod index;
pub mod iptc;
pub mod jobs;
pub mod keywords;
pub mod lrbridge;
pub mod query;
pub mod suggest;

use std::path::PathBuf;
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter, Manager};

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn library_dir(app_handle: &AppHandle) -> Option<PathBuf> {
    app_handle
        .path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("library"))
}

pub fn app() -> Option<&'static AppHandle> {
    APP.get()
}

pub fn data_dir() -> Option<PathBuf> {
    app().and_then(library_dir)
}

pub fn changed(what: &str) {
    if let Some(app) = app() {
        let _ = app.emit("library-changed", serde_json::json!({ "what": what }));
    }
}

pub fn init(app_handle: &AppHandle) {
    let _ = APP.set(app_handle.clone());
    let Some(dir) = library_dir(app_handle) else {
        return;
    };
    index::init(&dir);
}

pub fn start() {
    index::set_edit_context(&index::current_settings());
    index::start();
    folders::reload();
    importers::start();
    lrbridge::start();
}
