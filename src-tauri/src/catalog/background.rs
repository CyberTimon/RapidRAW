use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const QUIET_MS: u64 = 5000;

static ACTIVE_AT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

pub fn is_idle() -> bool {
    now_ms().saturating_sub(ACTIVE_AT.load(Ordering::Relaxed)) >= QUIET_MS
        && !crate::video::is_busy()
}

#[tauri::command]
pub fn note_user_activity() {
    ACTIVE_AT.store(now_ms(), Ordering::Relaxed);
}

pub fn run<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    match pool() {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads =
            std::thread::available_parallelism().map_or(2, |count| (count.get() / 2).max(1));
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .stack_size(8 * 1024 * 1024)
            .thread_name(|index| format!("library-background-{index}"))
            .start_handler(|_| crate::decode::image_preload::set_current_thread_background(true))
            .build()
            .ok()
    })
    .as_ref()
}
