use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::Emitter;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

static JOBS: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct JobEvent<'a> {
    id: &'a str,
    kind: &'a str,
    label: &'a str,
    state: &'a str,
    current: usize,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
}

pub struct Job {
    id: String,
    kind: &'static str,
    label: String,
    cancel: Arc<AtomicBool>,
    last: Mutex<Option<Instant>>,
    ended: AtomicBool,
}

impl Job {
    pub fn start(kind: &'static str, label: impl Into<String>) -> Job {
        let id = format!("{}-{}", kind, NEXT.fetch_add(1, Ordering::Relaxed));
        let cancel = Arc::new(AtomicBool::new(false));
        JOBS.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());
        let job = Job {
            id,
            kind,
            label: label.into(),
            cancel,
            last: Mutex::new(None),
            ended: AtomicBool::new(false),
        };
        job.emit("started", 0, 0, None);
        job
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn progress(&self, current: usize, total: usize) {
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) && current < total {
                return;
            }
            *last = Some(Instant::now());
        }
        self.emit("progress", current, total, None);
    }

    pub fn finish(&self, detail: Option<&str>) {
        if !self.ended.swap(true, Ordering::SeqCst) {
            self.emit("finished", 0, 0, detail);
        }
    }

    pub fn fail(&self, error: &str) {
        if !self.ended.swap(true, Ordering::SeqCst) {
            self.emit("failed", 0, 0, Some(error));
        }
    }

    fn emit(&self, state: &str, current: usize, total: usize, detail: Option<&str>) {
        if let Some(app) = crate::catalog::app() {
            let _ = app.emit(
                "library-job",
                JobEvent {
                    id: &self.id,
                    kind: self.kind,
                    label: &self.label,
                    state,
                    current,
                    total,
                    detail,
                },
            );
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.finish(None);
        JOBS.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

pub fn cancel(id: &str) -> bool {
    JOBS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(id)
        .map(|flag| flag.store(true, Ordering::Relaxed))
        .is_some()
}

#[tauri::command]
pub fn library_cancel_job(id: String) -> bool {
    cancel(&id) || crate::catalog::suggest::cancel_job(&id)
}
