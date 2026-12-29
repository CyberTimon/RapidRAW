use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

#[derive(Debug, Clone)]
pub struct RemoteImage {
    pub asset_id: String,
    pub listed_asset_id: String,
    pub album_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AssetDetails {
    pub modified: Option<String>,
    pub checksum: Option<String>,
    pub original_path: Option<String>,
}

static ENTRIES: LazyLock<RwLock<HashMap<PathBuf, RemoteImage>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

static DETAILS: LazyLock<RwLock<HashMap<String, AssetDetails>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub fn set_details(asset_id: &str, details: AssetDetails) {
    DETAILS
        .write()
        .unwrap()
        .insert(asset_id.to_string(), details);
}

pub fn details(asset_id: &str) -> Option<AssetDetails> {
    DETAILS.read().unwrap().get(asset_id).cloned()
}

pub fn insert(path: PathBuf, image: RemoteImage) {
    ENTRIES.write().unwrap().insert(path, image);
}

pub fn get(path: &Path) -> Option<RemoteImage> {
    ENTRIES.read().unwrap().get(path).cloned()
}

pub fn set_listed_asset(path: &Path, listed_asset_id: &str) {
    if let Some(entry) = ENTRIES.write().unwrap().get_mut(path) {
        entry.listed_asset_id = listed_asset_id.to_string();
    }
}

pub fn is_placeholder(path: &Path) -> bool {
    let known = ENTRIES
        .read()
        .map(|entries| entries.contains_key(path))
        .unwrap_or(false);
    known && !path.exists()
}

pub fn remove(path: &Path) {
    ENTRIES.write().unwrap().remove(path);
}

static TRASHING: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(|| RwLock::new(HashSet::new()));

pub fn mark_trashing(asset_ids: &[String]) {
    TRASHING.write().unwrap().extend(asset_ids.iter().cloned());
}

pub fn done_trashing(asset_ids: &[String]) {
    let mut trashing = TRASHING.write().unwrap();
    for id in asset_ids {
        trashing.remove(id);
    }
}

pub fn is_trashing(asset_id: &str) -> bool {
    TRASHING.read().unwrap().contains(asset_id)
}

pub fn clear() {
    ENTRIES.write().unwrap().clear();
    DETAILS.write().unwrap().clear();
}
