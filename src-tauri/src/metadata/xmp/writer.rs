use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_secs(2);
const RETRIES: u32 = 6;
const FLUSH_ROUNDS: usize = 3;
const FLUSH_PAUSE: Duration = Duration::from_millis(100);

struct Job {
    sidecar: PathBuf,
    due: Instant,
    attempt: u32,
    keywords: bool,
}

#[derive(Default)]
struct Queue {
    pending: HashMap<PathBuf, Job>,
    busy: usize,
    started: bool,
}

static QUEUE: LazyLock<Mutex<Queue>> = LazyLock::new(|| Mutex::new(Queue::default()));
static WAKE: Condvar = Condvar::new();

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn schedule_write(source_path: &Path, sidecar_path: &Path) {
    if super::updates_xmp() && super::is_shared_sidecar(source_path, sidecar_path) {
        enqueue(source_path, sidecar_path);
    }
}

pub fn schedule_keyword_rewrite(source_path: &Path, sidecar_path: &Path) {
    if super::is_shared_sidecar(source_path, sidecar_path) {
        add(source_path, sidecar_path, true);
    }
}

pub(super) fn enqueue(source_path: &Path, sidecar_path: &Path) {
    add(source_path, sidecar_path, false);
}

fn add(source_path: &Path, sidecar_path: &Path, keywords: bool) {
    let mut queue = queue();
    let keywords = keywords
        || queue
            .pending
            .get(source_path)
            .is_some_and(|job| job.keywords);
    queue.pending.insert(
        source_path.to_path_buf(),
        Job {
            sidecar: sidecar_path.to_path_buf(),
            due: Instant::now() + DEBOUNCE,
            attempt: 0,
            keywords,
        },
    );
    if !queue.started {
        match std::thread::Builder::new()
            .name("xmp-writer".to_string())
            .spawn(run)
        {
            Ok(_) => queue.started = true,
            Err(e) => log::error!("Failed to start the XMP writer: {}", e),
        }
    }
    WAKE.notify_all();
}

fn retry(queue: &mut Queue, source: PathBuf, mut job: Job) {
    if job.attempt >= RETRIES {
        log::warn!("Gave up writing the XMP sidecar of {}", source.display());
        return;
    }
    job.attempt += 1;
    job.due = Instant::now() + DEBOUNCE * 2u32.pow(job.attempt);
    queue.pending.entry(source).or_insert(job);
}

fn write_all(jobs: Vec<(PathBuf, Job)>) -> Vec<(PathBuf, Job)> {
    jobs.into_iter()
        .filter(|(source, job)| !super::write_now(source, &job.sidecar, job.keywords))
        .collect()
}

fn run() {
    let mut queue = queue();
    loop {
        let now = Instant::now();
        let due: Vec<PathBuf> = queue
            .pending
            .iter()
            .filter(|(_, job)| job.due <= now)
            .map(|(source, _)| source.clone())
            .collect();
        if due.is_empty() {
            queue = match queue.pending.values().map(|job| job.due).min() {
                Some(at) => {
                    WAKE.wait_timeout(queue, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => WAKE.wait(queue).unwrap_or_else(PoisonError::into_inner),
            };
            continue;
        }
        let jobs: Vec<(PathBuf, Job)> = due
            .into_iter()
            .filter_map(|source| queue.pending.remove_entry(&source))
            .collect();
        queue.busy += 1;
        drop(queue);
        let failed = write_all(jobs);
        queue = self::queue();
        for (source, job) in failed {
            retry(&mut queue, source, job);
        }
        queue.busy -= 1;
        WAKE.notify_all();
    }
}

pub fn flush_pending() {
    for round in 0..FLUSH_ROUNDS {
        if round > 0 {
            std::thread::sleep(FLUSH_PAUSE);
        }
        let jobs: Vec<(PathBuf, Job)> = queue().pending.drain().collect();
        let failed = write_all(jobs);
        let mut queue = queue();
        while queue.busy > 0 {
            queue = WAKE.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
        for (source, job) in failed {
            retry(&mut queue, source, job);
        }
        if queue.pending.is_empty() {
            return;
        }
    }
}
