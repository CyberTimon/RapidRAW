use super::roots::{self, Root};
use super::rows::{self, Stamp};
use crate::decode::formats::is_supported_media_file;
use crate::library::listing::{
    ListingContext, Refreshed, emit_folder_changed, in_skipped_dir, refresh_dir,
};
use crate::library::sidecars::parse_sidecar_name;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(3);
const NETWORK_PASS_MIN: Duration = Duration::from_secs(60);
const NETWORK_PASS_MAX: Duration = Duration::from_secs(900);
const RESCAN_INTERVAL: Duration = Duration::from_secs(600);

#[derive(Default)]
struct State {
    watcher: Option<RecommendedWatcher>,
    roots: Vec<PathBuf>,
    listed: Option<(PathBuf, bool)>,
    network: Vec<Arc<Root>>,
    listed_network: Option<(PathBuf, bool)>,
    open: Option<PathBuf>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);
static NUDGED: AtomicBool = AtomicBool::new(false);

fn mode(recursive: bool) -> RecursiveMode {
    if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    }
}

pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let (sender, receiver) = mpsc::channel::<PathBuf>();
    let watcher = notify::recommended_watcher(forward(sender))
        .map_err(|e| log::warn!("Folder watcher unavailable: {}", e))
        .ok();
    *STATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(State {
        watcher,
        ..State::default()
    });
    let _ = std::thread::Builder::new()
        .name("library-watcher".to_string())
        .spawn(move || debounce(receiver));
    let _ = std::thread::Builder::new()
        .name("library-network-pass".to_string())
        .spawn(network_pass);
}

fn forward(sender: Sender<PathBuf>) -> impl FnMut(notify::Result<Event>) + Send + 'static {
    let mut rescanned: Option<Instant> = None;
    move |event: notify::Result<Event>| {
        let missed = event.as_ref().map_or(true, Event::need_rescan);
        if missed && rescanned.is_none_or(|at| at.elapsed() >= RESCAN_INTERVAL) {
            rescanned = Some(Instant::now());
            let local: Vec<Arc<Root>> = roots::library_roots()
                .into_iter()
                .filter(|root| !root.network && root.is_online())
                .collect();
            super::scanner::schedule_roots(&local);
        }
        let Ok(event) = event else {
            return;
        };
        if event.kind.is_access() {
            return;
        }
        for path in event.paths {
            let _ = sender.send(path);
        }
    }
}

fn with_state(f: impl FnOnce(&mut State)) {
    let mut guard = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(state) = guard.as_mut() {
        f(state);
    }
}

fn unwatch(state: &mut State, path: &Path) {
    if let Some(watcher) = state.watcher.as_mut() {
        let _ = watcher.unwatch(path);
    }
}

fn watch(state: &mut State, path: &Path, recursive: bool) -> bool {
    state
        .watcher
        .as_mut()
        .is_some_and(|watcher| watcher.watch(path, mode(recursive)).is_ok())
}

pub fn update_roots(library: &[Arc<Root>]) {
    with_state(|state| {
        let local: Vec<PathBuf> = library
            .iter()
            .filter(|root| !root.network && root.is_online())
            .map(|root| root.mount.clone())
            .collect();
        for old in std::mem::take(&mut state.roots) {
            if !local.contains(&old) {
                unwatch(state, &old);
            } else {
                state.roots.push(old);
            }
        }
        for path in local {
            if !state.roots.contains(&path) && watch(state, &path, true) {
                state.roots.push(path);
            }
        }
        let network: Vec<Arc<Root>> = library
            .iter()
            .filter(|root| root.network)
            .cloned()
            .collect();
        if network.iter().any(|root| !state.network.contains(root)) {
            nudge_network();
        }
        state.network = network;
    });
}

pub fn announce_listed(changed: &[Arc<Root>]) {
    let open = STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|state| state.open.clone());
    if let Some(path) = open
        && changed
            .iter()
            .any(|root| roots::rel_under(&root.mount, &path).is_some())
    {
        crate::library::listing::emit_folder_changed(&path.to_string_lossy());
    }
}

pub fn note_open(path: &Path) {
    with_state(|state| state.open = Some(path.to_path_buf()));
}

pub fn nudge_network() {
    NUDGED.store(true, Ordering::SeqCst);
}

pub fn watch_listed(path: &Path, recursive: bool) {
    let located = roots::locate_dir(path);
    with_state(|state| {
        let wanted = (path.to_path_buf(), recursive);
        if state.listed.as_ref() == Some(&wanted) || state.listed_network.as_ref() == Some(&wanted)
        {
            return;
        }
        if let Some((previous, _)) = state.listed.take() {
            unwatch(state, &previous);
        }
        state.listed_network = None;
        let covered = state
            .roots
            .iter()
            .any(|root| roots::rel_under(root, path).is_some());
        if covered {
            return;
        }
        match located {
            Some((root, _)) if root.network => state.listed_network = Some(wanted),
            Some(_) if watch(state, path, recursive) => state.listed = Some(wanted),
            _ => {}
        }
    });
}

fn debounce(receiver: Receiver<PathBuf>) {
    while let Ok(first) = receiver.recv() {
        let started = Instant::now();
        let mut paths: HashSet<PathBuf> = HashSet::from([first]);
        loop {
            match receiver.recv_timeout(DEBOUNCE) {
                Ok(path) => {
                    paths.insert(path);
                    if started.elapsed() >= MAX_DELAY {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        handle(paths);
    }
}

fn is_relevant_name(name: &str) -> bool {
    parse_sidecar_name(name).is_some()
        || is_supported_media_file(name, || true)
        || Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xmp"))
}

fn matches_index(conn: &rusqlite::Connection, path: &Path) -> rusqlite::Result<bool> {
    let Some(name) = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return Ok(true);
    };
    let metadata = std::fs::metadata(path).ok();
    if metadata.as_ref().is_some_and(|m| m.is_dir()) {
        return rows::known_dir(conn, path);
    }
    if metadata.is_none() && rows::known_dir(conn, path)? {
        return Ok(false);
    }
    if !is_relevant_name(&name) {
        return Ok(true);
    }
    let stamp = metadata.as_ref().map(Stamp::of);
    if Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xmp"))
    {
        let Some(stamp) = stamp else {
            return Ok(true);
        };
        return Ok(super::xmp_state(path)
            .is_some_and(|state| super::xmp_stamp_matches((state.size, state.mtime), stamp)));
    }
    if let Some((source_name, copy_tag)) = parse_sidecar_name(&name) {
        let source = path.with_file_name(source_name);
        let stamp = Stamp::read(path);
        let tag = copy_tag.unwrap_or("");
        let known = rows::known_file(conn, &source)?;
        return Ok(match known {
            Some((_, images)) => match images.iter().find(|(t, _)| t == tag) {
                Some((_, sidecar)) => *sidecar == stamp,
                None => stamp.is_none(),
            },
            None => true,
        });
    }
    let known = rows::known_file(conn, path)?;
    Ok(match (known, stamp) {
        (Some((stored, _)), Some(stamp)) => stored == stamp,
        (None, None) => true,
        _ => false,
    })
}

fn handle(paths: HashSet<PathBuf>) {
    let Some(index) = super::get() else {
        return;
    };
    super::barrier();
    let dirs: HashSet<PathBuf> = index
        .read(|conn| {
            let mut dirs = HashSet::new();
            for path in &paths {
                let Some(parent) = path.parent() else {
                    continue;
                };
                let skipped = roots::locate_dir(parent)
                    .is_some_and(|(root, _)| in_skipped_dir(&root.mount, parent));
                if !skipped && !matches_index(conn, path).unwrap_or(false) {
                    dirs.insert(parent.to_path_buf());
                }
            }
            Ok(dirs)
        })
        .unwrap_or_default();
    if dirs.is_empty() {
        return;
    }
    let ctx = ListingContext::current();
    for dir in dirs {
        if let Some(refreshed) = refresh_dir(&dir, &ctx) {
            announce(&dir, &refreshed, true);
        }
    }
}

fn announce(dir: &Path, refreshed: &Refreshed, new_media: bool) -> bool {
    let changed = refreshed.visible_change || (new_media && refreshed.new_media);
    if changed {
        emit_folder_changed(&dir.to_string_lossy());
    }
    for name in &refreshed.removed {
        emit_folder_changed(&dir.join(name).to_string_lossy());
    }
    for name in &refreshed.added {
        super::scanner::schedule_tree(&dir.join(name));
    }
    if refreshed.needs_fill {
        super::scanner::schedule_folder(dir, false);
    }
    changed || !refreshed.removed.is_empty()
}

fn pass_targets() -> Vec<(Arc<Root>, String)> {
    let guard = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(state) = guard.as_ref() else {
        return Vec::new();
    };
    let mut targets: Vec<(Arc<Root>, String)> = state
        .network
        .iter()
        .filter(|root| root.is_online())
        .map(|root| (root.clone(), String::new()))
        .collect();
    if let Some((path, _)) = &state.listed_network
        && let Some(located) = roots::locate_dir(path)
    {
        targets.push(located);
    }
    targets
}

fn network_pass() {
    let mut delay = NETWORK_PASS_MIN;
    let mut next_pass = Instant::now() + delay;
    loop {
        let deadline = Instant::now() + NETWORK_PASS_MIN;
        while Instant::now() < deadline {
            if super::scanner::is_stopped() {
                return;
            }
            if NUDGED.swap(false, Ordering::SeqCst) {
                next_pass = Instant::now();
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if roots::library_roots()
            .iter()
            .any(|root| root.is_online() != root.mount.is_dir())
        {
            crate::catalog::folders::reload();
        }
        if Instant::now() < next_pass {
            continue;
        }
        let targets = pass_targets();
        if targets.is_empty() {
            continue;
        }
        let ctx = ListingContext::current();
        let mut changed = false;
        for (root, rel) in targets {
            if !super::scanner::reachable(&root) {
                continue;
            }
            let dirs = super::get()
                .and_then(|index| {
                    index
                        .read(|conn| rows::listed_dirs(conn, &root.id, &rel))
                        .ok()
                })
                .unwrap_or_default();
            for rel_path in dirs {
                let dir = roots::dir_path(&root.mount, &rel_path);
                match refresh_dir(&dir, &ctx) {
                    Some(refreshed) => changed |= announce(&dir, &refreshed, false),
                    None if rel_path.is_empty() => break,
                    None => {}
                }
            }
        }
        delay = if changed {
            NETWORK_PASS_MIN
        } else {
            (delay * 2).min(NETWORK_PASS_MAX)
        };
        next_pass = Instant::now() + delay;
    }
}
