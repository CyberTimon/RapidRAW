pub mod roots;
pub mod rows;
pub mod scanner;
pub mod schema;
pub mod watcher;

use crate::app::settings::{AppSettings, load_settings};
use crate::decode::formats::is_video_project_file;
use crate::library::listing::virtual_path;
use crate::library::sidecars::parse_virtual_path;
use crate::library::thumbnails::{
    thumbnail_adjustments, thumbnail_cache_key, thumbnail_render_key,
};
use crate::metadata::sidecar::{ImageMetadata, get_primary_sidecar_path};
use rows::{ImageRow, SidecarFacts, Stamp};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use serde_json::Value;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};
use std::thread::ThreadId;
use std::time::Duration;

pub struct Index {
    path: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct XmpState {
    pub hash: String,
    pub size: u64,
    pub mtime: i64,
    pub base: Value,
}

type Work = Box<dyn FnOnce(&Connection) -> rusqlite::Result<()> + Send>;

enum Job {
    Write { weight: usize, work: Work },
    Barrier(SyncSender<()>),
}

const BATCH_ROWS: usize = 200;
const BARRIER_TIMEOUT: Duration = Duration::from_secs(30);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

static INDEX: OnceLock<Index> = OnceLock::new();
static QUEUE: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
static WRITER_THREAD: OnceLock<ThreadId> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(1);
static TONEMAPPERS: RwLock<(Option<u32>, Option<u32>)> = RwLock::new((None, None));
static THUMBNAIL_RENDER: RwLock<(String, String)> = RwLock::new((String::new(), String::new()));

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut file = path.as_os_str().to_os_string();
    file.push(suffix);
    PathBuf::from(file)
}

fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(sibling(path, suffix));
    }
}

fn is_damaged(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

pub fn register_functions(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "ulower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(match ctx.get_raw(0) {
                ValueRef::Null => None,
                ValueRef::Text(text) => Some(String::from_utf8_lossy(text).to_lowercase()),
                ValueRef::Integer(number) => Some(number.to_string()),
                ValueRef::Real(number) => Some(number.to_string()),
                ValueRef::Blob(bytes) => Some(String::from_utf8_lossy(bytes).to_lowercase()),
            })
        },
    )
}

pub fn create_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&schema::schema())?;
    crate::catalog::suggest::ensure_schema(conn)?;
    crate::catalog::duplicates::ensure_schema(conn)
}

fn create(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(schema::PRAGMAS)?;
    create_schema(&conn)?;
    conn.execute_batch(&format!("PRAGMA user_version = {}", schema::SCHEMA_VERSION))?;
    Ok(conn)
}

fn recreate(path: &Path) -> rusqlite::Result<Connection> {
    remove_db(path);
    create(path)
}

fn open_writer(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(schema::PRAGMAS)?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let conn = if version != schema::SCHEMA_VERSION {
        drop(conn);
        recreate(path)?
    } else {
        create_schema(&conn)?;
        conn
    };
    conn.set_prepared_statement_cache_capacity(64);
    Ok(conn)
}

impl Index {
    pub fn open(path: &Path) -> rusqlite::Result<Index> {
        let damaged = sibling(path, ".damaged");
        if damaged.exists() {
            log::warn!("Library index was damaged, rebuilding it");
            remove_db(path);
            let _ = std::fs::remove_file(&damaged);
        }
        let writer = match open_writer(path) {
            Err(e) if is_damaged(&e) => {
                log::warn!("Library index is damaged, rebuilding it: {}", e);
                recreate(path)
            }
            opened => opened,
        }?;
        register_functions(&writer)?;
        if let Err(e) =
            writer.execute_batch("PRAGMA analysis_limit = 1000; PRAGMA optimize = 0x10002;")
        {
            log::warn!("Failed to refresh library index statistics: {}", e);
        }
        let touched: i64 =
            writer.query_row("SELECT coalesce(max(touched), 0) FROM dirs", [], |row| {
                row.get(0)
            })?;
        SEQ.fetch_max(touched.max(0) as u64, Ordering::SeqCst);
        Ok(Index {
            path: path.to_path_buf(),
            writer: Mutex::new(writer),
            readers: Mutex::new(Vec::new()),
        })
    }

    pub fn read<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let pooled = self
            .readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        let conn = match pooled {
            Some(conn) => conn,
            None => {
                let conn = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                conn.execute_batch(
                    "PRAGMA busy_timeout = 5000; PRAGMA mmap_size = 1073741824; PRAGMA cache_size = -65536;",
                )?;
                register_functions(&conn)?;
                conn.set_prepared_statement_cache_capacity(64);
                conn
            }
        };
        let result = f(&conn);
        self.readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(conn);
        result
    }

    pub fn write<T>(
        &self,
        f: impl FnOnce(&Transaction) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let mut conn = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

pub fn init(library_dir: &Path) {
    if INDEX.get().is_some() {
        return;
    }
    let _ = std::fs::create_dir_all(library_dir);
    match Index::open(&library_dir.join("index.db")) {
        Ok(index) => {
            if INDEX.set(index).is_ok() {
                start_writer();
            }
        }
        Err(e) => log::error!("Failed to open library index: {}", e),
    }
}

pub fn get() -> Option<&'static Index> {
    INDEX.get()
}

fn start_writer() {
    let (sender, receiver) = mpsc::channel();
    if QUEUE.set(Mutex::new(sender)).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("library-index-writer".to_string())
        .spawn(move || run_writer(receiver));
    if let Err(e) = spawned {
        log::error!("Failed to start the library index writer: {}", e);
    }
}

fn run_writer(receiver: Receiver<Job>) {
    let _ = WRITER_THREAD.set(std::thread::current().id());
    while let Ok(first) = receiver.recv() {
        let mut works = Vec::new();
        let mut barriers = Vec::new();
        let mut weight = 0;
        let mut next = Some(first);
        while let Some(job) = next.take() {
            match job {
                Job::Write { weight: w, work } => {
                    weight += w.max(1);
                    works.push(work);
                }
                Job::Barrier(done) => barriers.push(done),
            }
            if weight >= BATCH_ROWS {
                break;
            }
            next = receiver.try_recv().ok();
        }
        if !works.is_empty() {
            commit(works);
        }
        for done in barriers {
            let _ = done.send(());
        }
    }
}

fn commit(works: Vec<Work>) {
    let Some(index) = get() else {
        return;
    };
    let result = index.write(|tx| {
        let conn: &Connection = tx;
        for work in works {
            conn.execute_batch("SAVEPOINT job")?;
            match catch_unwind(AssertUnwindSafe(|| work(conn))) {
                Ok(Ok(())) => {
                    conn.execute_batch("RELEASE job")?;
                    continue;
                }
                Ok(Err(e)) if is_damaged(&e) => return Err(e),
                Ok(Err(e)) => log::warn!("Library index write failed: {}", e),
                Err(_) => log::error!("Library index write panicked"),
            }
            conn.execute_batch("ROLLBACK TO job; RELEASE job")?;
        }
        Ok(())
    });
    if let Err(e) = result {
        log::warn!("Library index batch failed: {}", e);
        if is_damaged(&e) {
            let _ = std::fs::write(sibling(&index.path, ".damaged"), b"");
        }
    }
}

fn on_writer_thread() -> bool {
    WRITER_THREAD.get() == Some(&std::thread::current().id())
}

fn send(job: Job) -> bool {
    QUEUE.get().is_some_and(|queue| {
        queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(job)
            .is_ok()
    })
}

fn submit_ordered(
    weight: usize,
    work: impl FnOnce(&Connection, u64) -> rusqlite::Result<()> + Send + 'static,
) {
    let Some(queue) = QUEUE.get() else {
        return;
    };
    let queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
    let seq = next_seq();
    let _ = queue.send(Job::Write {
        weight,
        work: Box::new(move |conn| work(conn, seq)),
    });
}

pub fn submit(
    weight: usize,
    work: impl FnOnce(&Connection) -> rusqlite::Result<()> + Send + 'static,
) {
    send(Job::Write {
        weight,
        work: Box::new(work),
    });
}

pub fn submit_wait<T: Send + 'static>(
    weight: usize,
    work: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
) -> Option<T> {
    if on_writer_thread() {
        return None;
    }
    let (done, wait) = mpsc::sync_channel(1);
    let queued = send(Job::Write {
        weight,
        work: Box::new(move |conn| match work(conn) {
            Ok(value) => {
                let _ = done.send(Some(value));
                Ok(())
            }
            Err(e) => {
                let _ = done.send(None);
                Err(e)
            }
        }),
    });
    if !queued {
        return None;
    }
    wait.recv_timeout(BARRIER_TIMEOUT).ok().flatten()
}

fn barrier_within(timeout: Option<Duration>) {
    if on_writer_thread() {
        return;
    }
    let (done, wait) = mpsc::sync_channel(1);
    if send(Job::Barrier(done)) {
        let _ = match timeout {
            Some(timeout) => wait.recv_timeout(timeout).ok(),
            None => wait.recv().ok(),
        };
    }
}

pub fn barrier() {
    barrier_within(Some(BARRIER_TIMEOUT));
}

pub fn drain() {
    barrier_within(None);
}

pub fn flush() {
    scanner::stop();
    barrier_within(Some(FLUSH_TIMEOUT));
}

pub fn next_seq() -> u64 {
    SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn current_seq() -> u64 {
    SEQ.load(Ordering::SeqCst)
}

pub fn set_edit_context(settings: &AppSettings) {
    let raw = crate::render::options::resolve_tonemapper_override(settings, true);
    let non_raw = crate::render::options::resolve_tonemapper_override(settings, false);
    *TONEMAPPERS.write().unwrap_or_else(PoisonError::into_inner) = (raw, non_raw);
    *THUMBNAIL_RENDER
        .write()
        .unwrap_or_else(PoisonError::into_inner) = (
        thumbnail_render_key(settings, true),
        thumbnail_render_key(settings, false),
    );
}

pub fn tonemapper_for(source: &Path) -> Option<u32> {
    let (raw, non_raw) = *TONEMAPPERS.read().unwrap_or_else(PoisonError::into_inner);
    if crate::decode::formats::is_raw_file(source) {
        raw
    } else {
        non_raw
    }
}

pub fn thumbnail_key(
    virtual_path: &str,
    source: Stamp,
    metadata: Option<&ImageMetadata>,
) -> String {
    let (source_path, _) = parse_virtual_path(virtual_path);
    let adjustments = thumbnail_adjustments(metadata, &source_path);
    let render = THUMBNAIL_RENDER
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let render_key = if crate::decode::formats::is_raw_file(&source_path) {
        &render.0
    } else {
        &render.1
    };
    thumbnail_cache_key(
        virtual_path,
        source.modified_secs(),
        &adjustments,
        render_key,
    )
}

pub fn project_thumbnail(project: &Path, stamp: Stamp) -> Option<(String, String)> {
    let cover = crate::video::project_files::project_cover(project)
        .filter(|cover| !is_video_project_file(cover))?;
    let (cover_source, cover_sidecar) = parse_virtual_path(&cover);
    if roots::unavailable_source(&cover_source).is_some() {
        return None;
    }
    let metadata = std::fs::read_to_string(&cover_sidecar)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let cover_key = thumbnail_key(&cover, Stamp::read(&cover_source)?, metadata.as_ref());
    let render = THUMBNAIL_RENDER
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let key = thumbnail_cache_key(
        &project.to_string_lossy(),
        stamp.modified_secs(),
        cover_key.as_bytes(),
        &render.1,
    );
    Some((cover, key))
}

pub fn unedited_thumbnail_key(source: &Path, stamp: Stamp) -> Option<String> {
    if is_video_project_file(source) {
        if crate::library::file_ops::is_cloud_placeholder(source) {
            return None;
        }
        project_thumbnail(source, stamp).map(|(_, key)| key)
    } else {
        Some(thumbnail_key(&source.to_string_lossy(), stamp, None))
    }
}

pub fn current_settings() -> AppSettings {
    crate::catalog::app()
        .and_then(|app| load_settings(app.clone()).ok())
        .unwrap_or_default()
}

pub fn sidecar_row(metadata: &ImageMetadata, source: &Path, sidecar: Option<Stamp>) -> ImageRow {
    ImageRow {
        copy_tag: String::new(),
        sidecar,
        pending: false,
        facts: SidecarFacts::from_metadata(metadata, source, sidecar, tonemapper_for(source)),
        thumb_key: None,
    }
}

pub fn note_sidecar(source: &Path, sidecar: &Path, metadata: &ImageMetadata, stamp: Option<Stamp>) {
    if get().is_none() {
        return;
    }
    let source = source.to_path_buf();
    let sidecar = sidecar.to_path_buf();
    let row = stamp.map(|stamp| ImageRow {
        thumb_key: Stamp::read(&source).map(|source_stamp| {
            let copy_tag = rows::sidecar_copy_tag(&sidecar);
            let path = virtual_path(&source.to_string_lossy(), &copy_tag);
            thumbnail_key(&path, source_stamp, Some(metadata))
        }),
        ..sidecar_row(metadata, &source, Some(stamp))
    });
    let exif = metadata
        .exif
        .clone()
        .filter(|_| sidecar == get_primary_sidecar_path(&source));
    submit_ordered(1, move |conn, seq| {
        rows::apply_sidecar(conn, seq, &source, &sidecar, row, exif.as_ref())
    });
}

pub fn note_sidecar_written(source: &Path, sidecar: &Path, metadata: &ImageMetadata) {
    note_sidecar(source, sidecar, metadata, Stamp::read(sidecar));
}

pub fn note_sidecar_removed(source: &Path, sidecar: &Path) {
    if get().is_none() {
        return;
    }
    let row = rows::sidecar_copy_tag(sidecar)
        .is_empty()
        .then(|| ImageRow {
            thumb_key: Stamp::read(source)
                .map(|stamp| thumbnail_key(&source.to_string_lossy(), stamp, None)),
            ..rows::default_row("")
        });
    let source = source.to_path_buf();
    let sidecar = sidecar.to_path_buf();
    submit_ordered(1, move |conn, seq| {
        rows::apply_sidecar(conn, seq, &source, &sidecar, row, None)
    });
}

pub fn note_file_written(path: &Path) {
    if get().is_none() {
        return;
    }
    let Some(stamp) = Stamp::read(path) else {
        return;
    };
    let thumb_key = unedited_thumbnail_key(path, stamp);
    let path = path.to_path_buf();
    submit_ordered(1, move |conn, seq| {
        rows::note_written(conn, seq, &path, stamp, thumb_key)
    });
}

pub fn project_files() -> Vec<PathBuf> {
    get()
        .and_then(|index| index.read(rows::project_paths).ok())
        .unwrap_or_default()
}

pub fn note_paths_moved(moves: &[(PathBuf, PathBuf)]) {
    if get().is_none() || moves.is_empty() {
        return;
    }
    let moves = moves.to_vec();
    submit_ordered(moves.len(), move |conn, seq| {
        rows::apply_moves(conn, seq, &moves)
    });
}

pub fn note_paths_deleted(paths: &[PathBuf]) {
    if get().is_none() || paths.is_empty() {
        return;
    }
    let paths = paths.to_vec();
    submit_ordered(paths.len(), move |conn, seq| {
        rows::apply_deletes(conn, seq, &paths)
    });
}

pub fn xmp_state(xmp_path: &Path) -> Option<XmpState> {
    let index = get()?;
    index
        .read(|conn| {
            conn.query_row(
                "SELECT hash, size, mtime, base FROM xmp_state WHERE path = ?1",
                [xmp_path.to_string_lossy()],
                |row| {
                    let base: String = row.get(3)?;
                    Ok(XmpState {
                        hash: row.get(0)?,
                        size: row.get::<_, i64>(1)? as u64,
                        mtime: row.get(2)?,
                        base: serde_json::from_str(&base).unwrap_or(Value::Null),
                    })
                },
            )
        })
        .ok()
}

pub fn xmp_states_in(dir: &Path) -> HashMap<String, XmpState> {
    let Some(index) = get() else {
        return HashMap::new();
    };
    let prefix = format!(
        "{}{}",
        dir.to_string_lossy().trim_end_matches(['/', '\\']),
        std::path::MAIN_SEPARATOR
    );
    let mut upper = prefix.clone();
    upper.pop();
    upper.push(char::from(std::path::MAIN_SEPARATOR as u8 + 1));
    index
        .read(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT path, hash, size, mtime FROM xmp_state WHERE path > ?1 AND path < ?2",
            )?;
            let rows = statement.query_map(rusqlite::params![prefix, upper], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    XmpState {
                        hash: row.get(1)?,
                        size: row.get::<_, i64>(2)? as u64,
                        mtime: row.get(3)?,
                        base: Value::Null,
                    },
                ))
            })?;
            Ok(rows
                .filter_map(Result::ok)
                .filter_map(|(path, state)| {
                    let name = path.strip_prefix(&prefix)?;
                    (!name.contains(['/', '\\'])).then(|| (name.to_string(), state))
                })
                .collect())
        })
        .unwrap_or_default()
}

pub fn xmp_stamp_matches(stored: (u64, i64), stamp: Stamp) -> bool {
    stored == (stamp.size, stamp.millis() as i64)
}

pub fn set_xmp_state(xmp_path: &Path, state: &XmpState) {
    let Some(index) = get() else {
        return;
    };
    let result = index.write(|tx| {
        tx.execute(
            "INSERT INTO xmp_state (path, hash, size, mtime, base) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET hash = excluded.hash, size = excluded.size,
               mtime = excluded.mtime, base = excluded.base",
            rusqlite::params![
                xmp_path.to_string_lossy(),
                state.hash,
                state.size as i64,
                state.mtime,
                state.base.to_string(),
            ],
        )?;
        Ok(())
    });
    if let Err(e) = result {
        log::warn!(
            "Failed to store XMP state for {}: {}",
            xmp_path.display(),
            e
        );
    }
}

pub fn start() {
    if get().is_none() {
        return;
    }
    scanner::start();
    watcher::start();
}
