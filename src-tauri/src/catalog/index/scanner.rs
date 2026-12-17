use super::roots::{self, Root};
use super::rows::{self, ExifColumns, ScanResult, Stamp, UnreadFile};
use crate::catalog::fingerprint;
use crate::library::listing::{ListingContext, emit_folder_changed, refresh_dir, walk_tree};
use crate::metadata::exif_cache::{self, FolderCache};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tauri::Emitter;

enum Task {
    Root(Arc<Root>, Duration),
    Tree(PathBuf),
    Folder(PathBuf, bool),
}

struct Queue {
    tasks: VecDeque<Task>,
    retries: Vec<(Instant, Arc<Root>, Duration)>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    tasks: VecDeque::new(),
    retries: Vec::new(),
});
static WAKE: Condvar = Condvar::new();
static STOP: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
static JOB_IDS: AtomicU64 = AtomicU64::new(0);
static SCANNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const BATCH: usize = 200;
const NETWORK_READS: usize = 4;
const OFFLINE_RETRY: Duration = Duration::from_secs(30);
const OFFLINE_RETRY_MAX: Duration = Duration::from_secs(300);
const IDLE_POLL: Duration = Duration::from_millis(500);

pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("library-scanner".to_string())
        .spawn(|| {
            crate::decode::image_preload::set_current_thread_background(true);
            run();
        });
    if let Err(e) = spawned {
        log::error!("Failed to start the library scanner: {}", e);
    }
}

pub fn stop() {
    STOP.store(true, Ordering::SeqCst);
    WAKE.notify_all();
}

pub fn is_stopped() -> bool {
    STOP.load(Ordering::SeqCst)
}

pub fn schedule_roots(library: &[Arc<Root>]) {
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    let ids: HashSet<&str> = library.iter().map(|root| root.id.as_str()).collect();
    queue
        .tasks
        .retain(|task| !matches!(task, Task::Root(root, _) if ids.contains(root.id.as_str())));
    queue
        .retries
        .retain(|(_, root, _)| !ids.contains(root.id.as_str()));
    queue.tasks.extend(
        library
            .iter()
            .filter(|root| root.is_online())
            .cloned()
            .map(|root| Task::Root(root, OFFLINE_RETRY)),
    );
    WAKE.notify_all();
}

pub fn scanning_roots() -> Vec<String> {
    SCANNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .flatten()
        .cloned()
        .collect()
}

fn set_scanning(id: &str, scanning: bool) {
    {
        let mut set = SCANNING.lock().unwrap_or_else(PoisonError::into_inner);
        let set = set.get_or_insert_with(HashSet::new);
        if scanning {
            set.insert(id.to_string());
        } else {
            set.remove(id);
        }
    }
    crate::catalog::changed("roots");
}

pub fn schedule_folder(path: &Path, recursive: bool) {
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    queue.tasks.retain(|task| match task {
        Task::Folder(existing, existing_recursive) => {
            !(existing == path && *existing_recursive == recursive)
        }
        _ => true,
    });
    queue
        .tasks
        .push_front(Task::Folder(path.to_path_buf(), recursive));
    WAKE.notify_all();
}

pub fn schedule_tree(path: &Path) {
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    queue
        .tasks
        .retain(|task| !matches!(task, Task::Tree(existing) if existing == path));
    queue.tasks.push_front(Task::Tree(path.to_path_buf()));
    WAKE.notify_all();
}

fn retry_later(root: &Arc<Root>, delay: Duration) {
    let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
    queue
        .retries
        .retain(|(_, waiting, _)| waiting.id != root.id);
    queue.retries.push((
        Instant::now() + delay,
        root.clone(),
        (delay * 2).min(OFFLINE_RETRY_MAX),
    ));
    WAKE.notify_all();
}

fn run() {
    loop {
        let task = {
            let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if is_stopped() {
                    return;
                }
                let now = Instant::now();
                let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut queue.retries)
                    .into_iter()
                    .partition(|(at, _, _)| *at <= now);
                queue.retries = waiting;
                queue.tasks.extend(
                    due.into_iter()
                        .map(|(_, root, delay)| Task::Root(root, delay)),
                );
                if let Some(task) = queue.tasks.pop_front() {
                    break task;
                }
                queue = match queue.retries.iter().map(|(at, _, _)| *at).min() {
                    Some(at) => {
                        WAKE.wait_timeout(queue, at.saturating_duration_since(now))
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                    None => WAKE.wait(queue).unwrap_or_else(PoisonError::into_inner),
                };
            }
        };
        match task {
            Task::Root(root, delay) => scan_root(&root, delay),
            Task::Tree(path) => scan_subtree(&path),
            Task::Folder(path, recursive) => fill_folder(&path, recursive),
        }
    }
}

struct Progress {
    id: String,
    label: String,
    phase: &'static str,
    total: usize,
    current: usize,
    last: Option<Instant>,
    quiet: bool,
}

impl Progress {
    fn new(label: String, phase: &'static str, total: usize, quiet: bool) -> Progress {
        let progress = Progress {
            id: format!(
                "library-scan-{}",
                JOB_IDS.fetch_add(1, Ordering::SeqCst) + 1
            ),
            label,
            phase,
            total,
            current: 0,
            last: None,
            quiet,
        };
        progress.emit("started");
        progress
    }

    fn start_phase(&mut self, phase: &'static str, total: usize, has_new: bool) {
        self.quiet &= !has_new;
        self.phase = phase;
        self.total = total;
        self.current = 0;
        self.last = Some(Instant::now());
        self.emit("progress");
    }

    fn emit(&self, state: &str) {
        if self.quiet {
            return;
        }
        if let Some(app) = crate::catalog::app() {
            let _ = app.emit(
                "library-scan",
                serde_json::json!({
                    "state": state,
                    "id": self.id,
                    "label": self.label,
                    "phase": self.phase,
                    "current": self.current,
                    "total": self.total,
                }),
            );
        }
    }

    fn advance(&mut self, by: usize) {
        self.current = (self.current + by).min(self.total);
        if self
            .last
            .is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL)
        {
            self.last = Some(Instant::now());
            self.emit("progress");
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.current = self.total;
        self.emit("finished");
    }
}

pub fn reachable(root: &Root) -> bool {
    std::fs::read_dir(&root.mount).is_ok()
}

fn wait_until_idle() -> bool {
    let mut waited = false;
    while !is_stopped() && !crate::catalog::background::is_idle() {
        waited = true;
        serve_folders();
        std::thread::sleep(IDLE_POLL);
    }
    waited
}

fn scan_tree(
    root: &Root,
    base: &Path,
    label: String,
    announce: bool,
    gated: bool,
    fill_gated: bool,
) -> Option<Progress> {
    let dirs = walk_tree(base);
    let mut progress = Progress::new(label, "folders", dirs.len(), gated);
    let ctx = ListingContext::current();
    for dir in &dirs {
        if is_stopped() || roots::root_by_id(&root.id).is_none() {
            return Some(progress);
        }
        if gated {
            wait_until_idle();
        }
        serve_folders();
        match refresh_dir(dir, &ctx) {
            Some(refreshed) => {
                if refreshed.visible_change || (announce && refreshed.new_media) {
                    emit_folder_changed(&dir.to_string_lossy());
                }
                for name in &refreshed.removed {
                    emit_folder_changed(&dir.join(name).to_string_lossy());
                }
            }
            None if dir == base || !reachable(root) => return None,
            None => {}
        }
        progress.advance(1);
    }
    crate::catalog::changed("counts");
    let pending: Vec<(&PathBuf, usize, bool)> = dirs
        .iter()
        .take_while(|_| !is_stopped())
        .filter_map(|dir| {
            serve_folders();
            let files = unread(dir);
            (!files.is_empty()).then(|| (dir, files.len(), files.iter().any(|file| !file.tried)))
        })
        .collect();
    progress.start_phase(
        "photos",
        pending.iter().map(|(_, count, _)| count).sum(),
        pending.iter().any(|(_, _, has_new)| *has_new),
    );
    for (dir, _, _) in pending {
        if is_stopped() || roots::root_by_id(&root.id).is_none() {
            return Some(progress);
        }
        serve_folders();
        fill_dir(dir, root, false, fill_gated, &mut progress);
    }
    Some(progress)
}

fn serve_folders() {
    loop {
        let task = {
            let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
            queue
                .tasks
                .iter()
                .position(|task| matches!(task, Task::Folder(..)))
                .and_then(|at| queue.tasks.remove(at))
        };
        match task {
            Some(Task::Folder(path, recursive)) => fill_folder(&path, recursive),
            _ => return,
        }
    }
}

fn scan_subtree(path: &Path) {
    let Some((root, _)) = roots::locate_dir(path) else {
        return;
    };
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    scan_tree(&root, path, label, true, false, false);
}

fn scan_root(root: &Arc<Root>, delay: Duration) {
    let Some(current) = roots::root_by_id(&root.id) else {
        return;
    };
    if current.is_unavailable() || current.mount != root.mount {
        return;
    }
    if !reachable(root) {
        if !is_stopped() {
            retry_later(root, delay);
        }
        return;
    }
    let marker = format!("scanned:{}", root.id);
    let gated = super::get().is_some_and(|index| {
        index
            .read(|conn| {
                conn.query_row("SELECT 1 FROM meta WHERE key = ?1", [&marker], |_| Ok(()))
                    .map(|_| true)
                    .or_else(|e| match e {
                        rusqlite::Error::QueryReturnedNoRows => Ok(false),
                        e => Err(e),
                    })
            })
            .unwrap_or(false)
    });
    if gated {
        wait_until_idle();
    } else {
        set_scanning(&root.id, true);
    }
    let scanned = scan_tree(root, &root.mount, root.name.clone(), false, gated, true);
    if !gated {
        set_scanning(&root.id, false);
    }
    let Some(progress) = scanned else {
        if !is_stopped() {
            retry_later(root, delay);
        }
        return;
    };
    if is_stopped() {
        return;
    }
    let root_id = root.id.clone();
    super::submit(1, move |conn| {
        if !gated {
            conn.execute(
                "UPDATE images SET added_at = min(added_at,
                   (SELECT f.mtime / 1000000 FROM files f WHERE f.file_id = images.file_id))
                 WHERE file_id IN (SELECT f.file_id FROM files f
                   JOIN dirs d ON d.dir_id = f.dir_id WHERE d.root_id = ?1)",
                [&root_id],
            )?;
        }
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![marker, rows::now_ms().to_string()],
        )?;
        conn.execute_batch("PRAGMA analysis_limit = 1000; PRAGMA optimize;")
    });
    drop(progress);
    crate::catalog::changed("counts");
}

fn fill_folder(path: &Path, recursive: bool) {
    let Some((root, _)) = roots::locate_dir(path) else {
        return;
    };
    let dirs = if recursive {
        walk_tree(path)
    } else {
        vec![path.to_path_buf()]
    };
    let pending: Vec<(PathBuf, usize)> = dirs
        .into_iter()
        .map(|dir| {
            let count = unread(&dir).len();
            (dir, count)
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    let total: usize = pending.iter().map(|(_, count)| count).sum();
    if total == 0 {
        return;
    }
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mut progress = Progress::new(label, "photos", total, false);
    for (dir, _) in pending {
        if is_stopped() {
            return;
        }
        fill_dir(&dir, &root, true, false, &mut progress);
    }
}

fn unread(dir: &Path) -> Vec<UnreadFile> {
    let Some((root, rel)) = roots::locate_dir(dir) else {
        return Vec::new();
    };
    super::drain();
    super::get()
        .and_then(|index| {
            index
                .read(|conn| rows::unread_files(conn, &root.id, &rel))
                .ok()
        })
        .unwrap_or_default()
}

fn network_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(NETWORK_READS)
            .thread_name(|i| format!("library-scan-net-{}", i))
            .start_handler(|_| crate::decode::image_preload::set_current_thread_background(true))
            .build()
            .ok()
    })
    .as_ref()
}

fn video_columns(path: &Path) -> Option<(HashMap<String, String>, ExifColumns)> {
    crate::video::libav::get()?;
    let info = crate::video::ffmpeg::probe(path).ok()?;
    let exif = info.as_exif();
    let mut columns = rows::exif_columns(&exif);
    columns.duration = (info.duration > 0.0).then_some(info.duration);
    columns.fps = (info.fps > 0.0 && info.has_video).then_some(info.fps);
    columns.codec = info.codec.clone();
    columns.bit_depth = info
        .has_video
        .then_some(info.color.layout.bits as i64)
        .filter(|bits| *bits > 0);
    columns.log_profile = info
        .detected_log
        .and_then(|log| serde_json::to_value(log).ok())
        .and_then(|value| value.as_str().map(str::to_string));
    Some((exif, columns))
}

fn photo_exif(
    path: &Path,
    network: bool,
    cached: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let primary = crate::metadata::sidecar::get_primary_sidecar_path(path);
    if primary.exists()
        && let Some(exif) = crate::metadata::sidecar::load_sidecar(&primary).exif
        && !exif.is_empty()
    {
        return exif;
    }
    if let Some(exif) = cached.filter(|exif| !exif.is_empty()) {
        return exif.clone();
    }
    let path_str = path.to_string_lossy();
    let exif = |bytes: &[u8]| {
        crate::metadata::exif_processing::read_exif_data_from_bytes(&path_str, bytes)
    };
    if network {
        std::fs::read(path).ok().map(|bytes| exif(&bytes))
    } else {
        crate::library::file_ops::read_file_mapped(path)
            .ok()
            .map(|mmap| exif(&mmap))
    }
    .unwrap_or_default()
}

fn media_columns(
    path: &Path,
    kind: &str,
    network: bool,
    cached: Option<&HashMap<String, String>>,
) -> (HashMap<String, String>, ExifColumns) {
    match kind {
        "video" => video_columns(path).unwrap_or_default(),
        "project" | "audio" => Default::default(),
        _ => {
            let exif = photo_exif(path, network, cached);
            let columns = rows::exif_columns(&exif);
            (exif, columns)
        }
    }
}

fn scan_file(
    dir: &Path,
    file: &UnreadFile,
    network: bool,
    cache: &FolderCache,
) -> Option<ScanResult> {
    let UnreadFile {
        id: file_id,
        name,
        stamp,
        kind,
        ..
    } = file;
    let path = dir.join(name);
    if Stamp::read(&path) != Some(*stamp) {
        return None;
    }
    let cached = cache.get(name, stamp.mtime, stamp.size);
    let (exif, columns) = catch_unwind(AssertUnwindSafe(|| {
        media_columns(&path, kind, network, cached)
    }))
    .unwrap_or_else(|_| {
        log::warn!("Reading metadata of {} panicked", path.display());
        Default::default()
    });
    let fingerprint = catch_unwind(AssertUnwindSafe(|| fingerprint::fingerprint(&path)))
        .unwrap_or_else(|_| {
            log::warn!("Fingerprinting {} panicked", path.display());
            None
        });
    Some(ScanResult {
        file_id: *file_id,
        stamp: *stamp,
        capture_key: fingerprint::capture_key(&exif),
        fingerprint,
        exif,
        columns,
    })
}

fn submit_results(results: Vec<ScanResult>) {
    if results.is_empty() {
        return;
    }
    super::submit(results.len(), move |conn| {
        for result in &results {
            rows::store_scan(conn, result)?;
        }
        Ok(())
    });
}

fn fill_dir(dir: &Path, root: &Root, urgent: bool, gated: bool, progress: &mut Progress) {
    let files = unread(dir);
    if files.is_empty() {
        return;
    }
    let cache = exif_cache::read_folder(dir);
    let mut still_unread: Option<HashSet<i64>> = None;
    for chunk in files.chunks(BATCH) {
        if gated && wait_until_idle() {
            still_unread = Some(unread(dir).into_iter().map(|file| file.id).collect());
        }
        if is_stopped() {
            break;
        }
        let pending: Vec<_> = chunk
            .iter()
            .filter(|file| {
                still_unread
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&file.id))
            })
            .collect();
        let parallel = || {
            pending
                .par_iter()
                .filter_map(|file| scan_file(dir, file, root.network, &cache))
                .collect()
        };
        let results: Vec<ScanResult> = if root.rotational {
            pending
                .iter()
                .filter_map(|file| scan_file(dir, file, root.network, &cache))
                .collect()
        } else if root.network
            && let Some(pool) = network_pool()
        {
            pool.install(parallel)
        } else if urgent {
            parallel()
        } else {
            crate::catalog::background::run(parallel)
        };
        submit_results(results);
        progress.advance(chunk.len());
    }
}
