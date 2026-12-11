// AI denoise on AMD GPUs through MIGraphX (ROCm), with AMD's onnxruntime-ep-migraphx plugin.
// Other models keep using WebGPU.
use crate::ai::models::{
    AddProvider, DENOISE_FILENAME, DENOISE_HALF_PRECISION_EXCEPT, ModelPatch, SessionKind,
    create_session_with, denoise_crop_as_slice, environment, get_models_dir,
    gpu_acceleration_enabled, gpu_half_precision_enabled, mark_gpu_active,
};
use once_cell::sync::OnceCell;
use ort::session::Session;
use ort::session::builder::SessionBuilder;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

const MIGRAPHX_EP: &str = "MIGraphXExecutionProvider";

const PLUGIN: &str = "onnxruntime_ep_migraphx/libmigraphx-ep.so";

const AMD_VENDOR: &str = "0x1002";

/// Compiling a model for MIGraphX can take a minute, so the user is told about loads that take
/// longer than this. A compiled model from the cache loads in about a second.
const NOTIFY_AFTER: Duration = Duration::from_secs(3);

/// The plugin from `RAPIDRAW_MIGRAPHX_EP`, a `pip install --target` into the app data folder's
/// `migraphx` folder, or a user or system wide `pip install`.
fn plugin_path(app_handle: &tauri::AppHandle) -> Option<&'static Path> {
    static PLUGIN_PATH: OnceCell<Option<PathBuf>> = OnceCell::new();
    PLUGIN_PATH
        .get_or_init(|| {
            if let Some(path) = std::env::var_os("RAPIDRAW_MIGRAPHX_EP") {
                return Some(PathBuf::from(path));
            }
            let mut folders: Vec<PathBuf> = app_handle
                .path()
                .app_data_dir()
                .map(|dir| dir.join("migraphx"))
                .into_iter()
                .collect();
            let lib_dirs = std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/lib"))
                .into_iter()
                .chain(["/usr/local/lib", "/usr/lib", "/usr/lib64"].map(PathBuf::from));
            for lib_dir in lib_dirs {
                let Ok(entries) = fs::read_dir(&lib_dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().starts_with("python3") {
                        folders.push(entry.path().join("site-packages"));
                        folders.push(entry.path().join("dist-packages"));
                    }
                }
            }
            folders
                .into_iter()
                .map(|folder| folder.join(PLUGIN))
                .find(|path| path.is_file())
        })
        .as_deref()
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum MigraphxStatus {
    Ready,
    NoDriver,
    NoAccess,
    NotInstalled { folder: String },
}

/// Whether AI denoise can use MIGraphX, or what is missing. None without an AMD graphics card.
#[tauri::command]
pub fn get_migraphx_status(app_handle: tauri::AppHandle) -> Option<MigraphxStatus> {
    status(&app_handle)
}

fn status(app_handle: &tauri::AppHandle) -> Option<MigraphxStatus> {
    let amd_gpu = std::env::var_os("RAPIDRAW_MIGRAPHX_EP").is_some()
        || crate::platform::linux_graphics::has_gpu(
            Path::new("/sys/class/drm"),
            AMD_VENDOR,
            "amdgpu",
        );
    if !amd_gpu {
        return None;
    }
    // ROCm talks to the GPU through the amdgpu driver's compute interface.
    let kfd = Path::new("/dev/kfd");
    if !kfd.exists() {
        return Some(MigraphxStatus::NoDriver);
    }
    if unsafe { libc::access(c"/dev/kfd".as_ptr(), libc::R_OK | libc::W_OK) } != 0 {
        return Some(MigraphxStatus::NoAccess);
    }
    if plugin_path(app_handle).is_some() {
        return Some(MigraphxStatus::Ready);
    }
    let folder = app_handle
        .path()
        .app_data_dir()
        .map(|dir| dir.join("migraphx").display().to_string())
        .unwrap_or_default();
    Some(MigraphxStatus::NotInstalled { folder })
}

/// MIGraphX reads its settings from the environment, so they are set at startup, before any
/// thread loads it. Values already in the environment are kept.
pub fn configure(app_handle: &tauri::AppHandle) {
    if plugin_path(app_handle).is_none() {
        return;
    }
    let Ok(cache) = app_handle
        .path()
        .app_cache_dir()
        .map(|dir| dir.join("migraphx"))
    else {
        return;
    };
    let _ = fs::create_dir_all(cache.join("models"));
    let settings: [(&str, std::ffi::OsString); 8] = [
        // MIOpen's convolutions run the denoise model faster than MLIR's and compile much faster.
        ("MIGRAPHX_DISABLE_MLIR", "1".into()),
        // Otherwise MIOpen benchmarks its slow reference convolution on every compile.
        ("MIOPEN_DEBUG_CONV_DIRECT_NAIVE_CONV_FWD", "0".into()),
        ("ORT_MIGRAPHX_PRECOMPILE_AT_LOAD", "1".into()),
        ("ORT_MIGRAPHX_CACHE_DIR", cache.join("models").into()),
        (
            "MIGRAPHX_PROBLEM_CACHE",
            cache.join("problem_cache.json").into(),
        ),
        // The compiled models are cached already; the kernel cache would add about 550 MB.
        ("AMD_COMGR_CACHE", "0".into()),
        ("MIOPEN_USER_DB_PATH", cache.join("miopen").into()),
        ("MIOPEN_CUSTOM_CACHE_DIR", cache.join("miopen").into()),
    ];
    for (name, value) in settings {
        if std::env::var_os(name).is_none() {
            unsafe { std::env::set_var(name, value) };
        }
    }
}

fn register(app_handle: &tauri::AppHandle) -> bool {
    static REGISTERED: OnceCell<bool> = OnceCell::new();
    *REGISTERED.get_or_init(|| {
        let (Some(path), Ok(environment)) = (plugin_path(app_handle), environment()) else {
            return false;
        };
        match environment.register_ep_library(MIGRAPHX_EP, path) {
            Ok(()) => {
                log::info!("AI denoise can use MIGraphX through {}", path.display());
                true
            }
            Err(e) => {
                log::warn!("MIGraphX for AI denoise is unavailable: {}", e);
                let _ = app_handle.emit("migraphx-unavailable", e.to_string());
                false
            }
        }
    })
}

fn device() -> Option<ort::device::Device<'static>> {
    environment()
        .ok()?
        .devices()
        .find(|device| device.ep().is_ok_and(|ep| ep == MIGRAPHX_EP))
}

fn add_provider(builder: SessionBuilder, _model_path: &Path) -> ort::Result<SessionBuilder> {
    let device = device().ok_or_else(|| ort::Error::new("No MIGraphX device"))?;
    Ok(builder.with_devices([device], None)?)
}

/// Whether the setting is on and everything MIGraphX needs was found.
pub(super) fn enabled(app_handle: &tauri::AppHandle) -> bool {
    crate::app::settings::load_settings(app_handle.clone())
        .is_ok_and(|settings| settings.ai_migraphx.unwrap_or(false))
        && matches!(status(app_handle), Some(MigraphxStatus::Ready))
}

/// The denoise model on MIGraphX, loaded on a blocking thread since compiling it can take a
/// minute. None makes the caller use the default providers.
pub(super) async fn denoise_session(
    app_handle: &tauri::AppHandle,
    model_path: &Path,
    half_precision_except: Option<&'static [&'static str]>,
) -> Option<Session> {
    let (app_handle, model_path) = (app_handle.clone(), model_path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        session(
            &app_handle,
            &model_path,
            Some(denoise_crop_as_slice),
            half_precision_except,
        )
    })
    .await
    .ok()
    .flatten()
}

fn session(
    app_handle: &tauri::AppHandle,
    model_path: &Path,
    patch: Option<ModelPatch>,
    half_precision_except: Option<&[&str]>,
) -> Option<Session> {
    static LOADING: Mutex<()> = Mutex::new(());
    if !enabled(app_handle) || !register(app_handle) {
        return None;
    }
    if device().is_none() {
        log::warn!("MIGraphX found no graphics card for AI denoise");
        let _ = app_handle.emit("migraphx-unavailable", "No supported graphics card");
        return None;
    }
    // A load waits for one that is already compiling the model, and then reads it from the cache.
    let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    let start = Instant::now();
    let result = std::thread::scope(|scope| {
        let (done, finished) = std::sync::mpsc::channel();
        let load = scope.spawn(move || {
            let session = create_session_with(
                model_path,
                SessionKind::Persistent,
                Some(add_provider as AddProvider),
                patch,
                &[],
                half_precision_except,
            );
            let _ = done.send(());
            session
        });
        let compiling = matches!(
            finished.recv_timeout(NOTIFY_AFTER),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        if compiling {
            let _ = app_handle.emit("migraphx-compile-start", start.elapsed().as_millis() as u64);
        }
        let session = load
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if compiling {
            let error = session.as_ref().err().map(|e| e.to_string());
            let _ = app_handle.emit("migraphx-compile-finish", error);
        }
        session
    });
    match result {
        Ok(session) => {
            log::info!(
                "Loaded {} on MIGraphX in {:.1?}",
                model_path.display(),
                start.elapsed()
            );
            mark_gpu_active();
            Some(session)
        }
        Err(e) => {
            log::warn!(
                "MIGraphX failed for {}, using the default provider: {}",
                model_path.display(),
                e
            );
            let _ = app_handle.emit("migraphx-unavailable", e.to_string());
            None
        }
    }
}

/// Compiles the denoise model for MIGraphX in the background, so that the first denoise doesn't
/// wait for it. The session is dropped: the compiled model stays in MIGraphX's cache.
pub fn prepare(app_handle: &tauri::AppHandle, delay: Duration) {
    let app_handle = app_handle.clone();
    let _ = std::thread::Builder::new()
        .name("migraphx-prepare".into())
        .spawn(move || {
            // Compiling keeps all cores busy; the threads MIGraphX starts inherit this priority.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
            std::thread::sleep(delay);
            let Ok(model_path) = get_models_dir(&app_handle).map(|dir| dir.join(DENOISE_FILENAME))
            else {
                return;
            };
            if !gpu_acceleration_enabled(&app_handle) || !model_path.is_file() {
                return;
            }
            let half_precision_except =
                gpu_half_precision_enabled(&app_handle).then_some(DENOISE_HALF_PRECISION_EXCEPT);
            drop(session(
                &app_handle,
                &model_path,
                Some(denoise_crop_as_slice),
                half_precision_except,
            ));
        });
}
