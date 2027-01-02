use crate::library::file_ops;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const WRITE_RETRY_DELAY: Duration = Duration::from_secs(30);
static CACHE_WRITE_LOCK: Mutex<()> = Mutex::new(());

type FolderExifMap = HashMap<String, CachedExifEntry>;

#[derive(Serialize, Deserialize, Clone)]
struct CachedExifEntry {
    mtime_ns: u128,
    size: u64,
    data: HashMap<String, String>,
}

struct ExifCacheState {
    cache: HashMap<PathBuf, Arc<FolderExifMap>>,
    dirty: HashMap<PathBuf, Instant>,
    cache_dir: Option<PathBuf>,
}

impl ExifCacheState {
    fn get_cache_file_path(&self, folder: &Path) -> Option<PathBuf> {
        let base_dir = self.cache_dir.as_ref()?;
        let hash = blake3::hash(folder.to_string_lossy().as_bytes())
            .to_hex()
            .to_string();
        Some(base_dir.join(format!("{}.json", hash)))
    }
}

fn get_exif_cache() -> &'static Mutex<ExifCacheState> {
    static EXIF_CACHE: OnceLock<Mutex<ExifCacheState>> = OnceLock::new();
    EXIF_CACHE.get_or_init(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(3));
                flush_dirty_caches(false);
            }
        });

        Mutex::new(ExifCacheState {
            cache: HashMap::new(),
            dirty: HashMap::new(),
            cache_dir: None,
        })
    })
}

pub fn initialize_cache_dir(cache_dir: PathBuf) {
    let dir = cache_dir.join("exif");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut state) = get_exif_cache().lock() {
        state.cache_dir = Some(dir);
    }
}

pub fn flush_all_dirty_caches() {
    flush_dirty_caches(true);
}

fn flush_dirty_caches(force: bool) {
    // Serialize background writes, shutdown writes and cache clearing.
    let _write_guard = CACHE_WRITE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cache = get_exif_cache();
    let pending: Vec<_> = {
        let Ok(state) = cache.lock() else { return };
        let now = Instant::now();
        state
            .dirty
            .iter()
            .filter(|(_, retry_at)| force || now >= **retry_at)
            .filter_map(|(folder, _)| {
                let path = state.get_cache_file_path(folder)?;
                let entries = Arc::clone(state.cache.get(folder)?);
                Some((folder.clone(), path, entries))
            })
            .collect()
    };

    for (folder, path, entries) in pending {
        let result = if entries.is_empty() {
            fs::remove_file(&path).or_else(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
        } else {
            serde_json::to_vec(entries.as_ref())
                .map_err(io::Error::other)
                .and_then(|json| file_ops::write_file_atomic(&path, &json))
        };
        if let Err(error) = &result {
            log::warn!("Failed to write EXIF cache {}: {}", path.display(), error);
        }
        let Ok(mut state) = cache.lock() else { return };
        if result.is_err() {
            state
                .dirty
                .insert(folder, Instant::now() + WRITE_RETRY_DELAY);
        } else if state
            .cache
            .get(&folder)
            .is_some_and(|current| Arc::ptr_eq(current, &entries))
        {
            state.dirty.remove(&folder);
        }
    }
}

pub fn clear_disk_cache() -> Result<(), String> {
    let _write_guard = CACHE_WRITE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut state = get_exif_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    state.cache.clear();
    state.dirty.clear();
    let Some(read_dir) = state
        .cache_dir
        .as_ref()
        .and_then(|dir| fs::read_dir(dir).ok())
    else {
        return Ok(());
    };
    for path in read_dir.filter_map(|e| e.ok()).map(|e| e.path()) {
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove {}: {}", path.display(), e))?;
        }
    }
    Ok(())
}

fn load_rrcache_for_folder(folder: &Path) {
    let mut cache_path = None;

    if let Ok(state) = get_exif_cache().lock() {
        if state.cache.contains_key(folder) {
            return;
        }
        cache_path = state.get_cache_file_path(folder);
    }

    let Some(path) = cache_path else {
        return;
    };

    let loaded_map = if let Ok(content) = std::fs::read_to_string(&path) {
        serde_json::from_str::<FolderExifMap>(&content).unwrap_or_default()
    } else {
        HashMap::new()
    };

    if let Ok(mut state) = get_exif_cache().lock() {
        state
            .cache
            .entry(folder.to_path_buf())
            .or_insert_with(|| Arc::new(loaded_map));
    }
}

fn get_file_stamp(path: &Path) -> Option<(u128, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((mtime_ns, meta.len()))
}

#[derive(Default)]
pub struct FolderCache(Arc<FolderExifMap>);

impl FolderCache {
    pub fn get(&self, name: &str, mtime_ns: i64, size: u64) -> Option<&HashMap<String, String>> {
        self.0
            .get(name)
            .filter(|entry| {
                u128::try_from(mtime_ns).ok() == Some(entry.mtime_ns) && entry.size == size
            })
            .map(|entry| &entry.data)
    }
}

pub fn read_folder(folder: &Path) -> FolderCache {
    let path = {
        let Ok(state) = get_exif_cache().lock() else {
            return FolderCache::default();
        };
        if let Some(entries) = state.cache.get(folder) {
            return FolderCache(Arc::clone(entries));
        }
        state.get_cache_file_path(folder)
    };
    FolderCache(Arc::new(
        path.and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default(),
    ))
}

pub fn get_exif_from_rrcache(image_path: &Path) -> Option<HashMap<String, String>> {
    let folder = image_path.parent()?;
    let filename = image_path.file_name()?.to_string_lossy().to_string();

    let (current_mtime, current_size) = get_file_stamp(image_path)?;

    load_rrcache_for_folder(folder);

    let mut state = get_exif_cache().lock().ok()?;
    let folder_map = state.cache.get_mut(folder)?;

    if let Some(entry) = folder_map.get(&filename) {
        if entry.mtime_ns == current_mtime && entry.size == current_size {
            return Some(entry.data.clone());
        }

        Arc::make_mut(folder_map).remove(&filename);
        state
            .dirty
            .entry(folder.to_path_buf())
            .or_insert_with(Instant::now);
    }

    None
}

pub fn save_exif_to_rrcache(image_path: &Path, exif: HashMap<String, String>) {
    let Some(folder) = image_path.parent() else {
        return;
    };
    let Some(filename) = image_path.file_name() else {
        return;
    };

    let Some((mtime_ns, size)) = get_file_stamp(image_path) else {
        return;
    };

    load_rrcache_for_folder(folder);

    let mut state = match get_exif_cache().lock() {
        Ok(s) => s,
        Err(_) => return,
    };
    let folder_map = state.cache.entry(folder.to_path_buf()).or_default();
    Arc::make_mut(folder_map).insert(
        filename.to_string_lossy().to_string(),
        CachedExifEntry {
            mtime_ns,
            size,
            data: exif,
        },
    );
    state
        .dirty
        .entry(folder.to_path_buf())
        .or_insert_with(Instant::now);
}
