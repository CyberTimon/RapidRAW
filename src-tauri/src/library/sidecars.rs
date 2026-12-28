use crate::adjustments::auto_adjust::{
    AutoAdjustMode, auto_results_to_json, perform_auto_analysis,
};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader;
use crate::library::albums::add_paths;
use crate::library::file_ops::{read_file_mapped, write_file_atomic};
use crate::library::thumbnails::{
    add_to_thumbnail_queue, emit_thumbnail_cache_setup_error, emit_thumbnail_generated,
    generate_single_thumbnail_and_cache, increment_thumbnail_progress, regenerate_thumbnails,
    resolve_thumbnail_cache_dir,
};
use crate::metadata::history::{Kind, Record};
use crate::metadata::sidecar::{ImageFlag, ImageMetadata, update_sidecar_recorded};
use crate::render::adjustment_utils::{CAMERA_MATCH_KEY, base_look, default_adjustments};
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::options::resolve_render_options;
use anyhow::Result;
use image::DynamicImage;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, Once};
use std::{fs, thread};
use tauri::ipc::Invoke;
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;
use walkdir::WalkDir;

pub fn parse_sidecar_name(file_name: &str) -> Option<(&str, Option<&str>)> {
    let base = file_name.strip_suffix(".rrdata")?;
    if base.len() >= 7 && base.as_bytes()[base.len() - 7] == b'.' {
        let id = &base[base.len() - 6..];
        if id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
            return Some((&base[..base.len() - 7], Some(id)));
        }
    }
    Some((base, None))
}

pub fn parse_virtual_path(virtual_path: &str) -> (PathBuf, PathBuf) {
    let (source_path_str, copy_id) = if let Some((base, id)) = virtual_path.rsplit_once("?vc=") {
        (base.to_string(), Some(id.to_string()))
    } else {
        (virtual_path.to_string(), None)
    };

    let source_path = PathBuf::from(source_path_str);

    let sidecar_filename = if let Some(id) = copy_id {
        format!(
            "{}.{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            id
        )
    } else {
        format!(
            "{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    };

    let sidecar_path = source_path.with_file_name(sidecar_filename);
    (source_path, sidecar_path)
}

struct SaveJob {
    path: String,
    adjustments: Value,
    record: Record,
    gpu_context: Option<GpuContext>,
    app_handle: AppHandle,
}

#[derive(Default)]
struct SaveQueue {
    jobs: VecDeque<SaveJob>,
    saving: bool,
}

static SAVE_QUEUE: LazyLock<(Mutex<SaveQueue>, Condvar)> = LazyLock::new(Default::default);

const RUNS_DURING_SAVE: &[&str] = &[
    "save_metadata_and_update_thumbnail",
    "apply_adjustments",
    "generate_uncropped_preview",
    "generate_mask_overlay",
    "update_wgpu_transform",
    "release_original_preview",
    "warp_grid",
    "sample_white_balance",
    "frontend_log",
    "note_user_activity",
];

pub fn wait_for_pending_saves() {
    let (queue, changed) = &*SAVE_QUEUE;
    let _idle = changed
        .wait_while(queue.lock().unwrap(), |queue| {
            queue.saving || !queue.jobs.is_empty()
        })
        .unwrap();
}

pub fn with_pending_saves<R: tauri::Runtime>(
    handler: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let command = invoke.message.command();
        if !RUNS_DURING_SAVE.contains(&command) {
            let started = std::time::Instant::now();
            wait_for_pending_saves();
            if started.elapsed().as_millis() > 0 {
                log::info!(
                    "'{}' waited {:?} for pending saves",
                    command,
                    started.elapsed()
                );
            }
        }
        handler(invoke)
    }
}

fn queue_save(job: SaveJob) {
    static WORKER: Once = Once::new();
    WORKER.call_once(|| {
        thread::spawn(run_save_worker);
    });

    let (queue, changed) = &*SAVE_QUEUE;
    let mut queue = queue.lock().unwrap();
    match queue.jobs.back_mut() {
        Some(last)
            if last.path == job.path
                && last.record.kind == Kind::Edit
                && job.record.kind == Kind::Edit =>
        {
            last.adjustments = job.adjustments;
        }
        _ => queue.jobs.push_back(job),
    }
    changed.notify_all();
}

fn run_save_worker() {
    let (queue, changed) = &*SAVE_QUEUE;
    loop {
        let job = {
            let mut queue = changed
                .wait_while(queue.lock().unwrap(), |queue| queue.jobs.is_empty())
                .unwrap();
            queue.saving = true;
            queue.jobs.pop_front()
        };

        if let Some(job) = job {
            let path = job.path.clone();
            let app_handle = job.app_handle.clone();
            let result = panic::catch_unwind(AssertUnwindSafe(|| save_edits(job)))
                .unwrap_or_else(|_| Err("the save crashed".to_string()));
            if let Err(e) = result {
                log::error!("Failed to save edits for '{}': {}", path, e);
                let _ = app_handle.emit("sidecar-save-failed", e);
            }
        }

        queue.lock().unwrap().saving = false;
        changed.notify_all();
    }
}

#[tauri::command]
pub fn save_metadata_and_update_thumbnail(
    path: String,
    adjustments: Value,
    history_kind: Option<Kind>,
    history_label: Option<String>,
    app_handle: AppHandle,
    state: tauri::State<AppState>,
) {
    queue_save(SaveJob {
        path,
        adjustments,
        record: Record {
            kind: history_kind.unwrap_or(Kind::Edit),
            label: history_label,
        },
        gpu_context: get_or_init_gpu_context(&state, &app_handle).ok(),
        app_handle,
    });
}

fn save_edits(job: SaveJob) -> Result<(), String> {
    let SaveJob {
        path,
        adjustments,
        record,
        gpu_context,
        app_handle,
    } = job;
    let started = std::time::Instant::now();
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let source_id = crate::ai::jobs::source_id(&source_path);
    let mut stripped_ai_results = false;
    let mut had_ai_work = false;
    let mut dropped_ai_bases = Vec::new();

    let metadata =
        update_sidecar_recorded(&sidecar_path, &source_path, Some(&record), |metadata| {
            crate::metadata::sidecar::fill_missing_exif(metadata, &source_path);
            had_ai_work = crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path);
            let mut final_adjustments = adjustments;
            let dropped =
                crate::video::ai_maps::drop_clip_maps(&mut final_adjustments, &source_path);
            if let Some(source_id) = &source_id {
                stripped_ai_results = crate::ai::jobs::reconcile_ai_results(
                    &mut final_adjustments,
                    &metadata.adjustments,
                    source_id,
                    true,
                ) || (dropped
                    && crate::ai::jobs::has_ai_results(&final_adjustments));
            }
            dropped_ai_bases =
                crate::ai::jobs::dropped_bases(&path, &metadata.adjustments, &final_adjustments);
            metadata.adjustments = final_adjustments;
        })
        .map_err(|e| e.to_string())?;
    log::info!("Saved edits for '{}' in {:?}", path, started.elapsed());

    crate::ai::jobs::cancel_dropped(&path, &dropped_ai_bases);

    if stripped_ai_results {
        crate::ai::jobs::enqueue(&app_handle, std::slice::from_ref(&path), true);
    } else if had_ai_work && !crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path)
    {
        crate::ai::jobs::resolve(&app_handle, std::slice::from_ref(&path));
    }

    let state = app_handle.state::<AppState>();
    let loaded_image_lock = state.original_image.lock().unwrap();
    let preloaded_image_option = if let Some(loaded_image) = loaded_image_lock.as_ref() {
        if loaded_image.path == path && !crate::decode::formats::is_video_file(&source_path) {
            Some(loaded_image.image.clone())
        } else {
            None
        }
    } else {
        None
    };
    drop(loaded_image_lock);

    let app_handle_clone = app_handle.clone();
    let path_clone = path.clone();

    add_to_thumbnail_queue(&state, 1, &app_handle);

    thread::spawn(move || {
        let state = app_handle_clone.state::<AppState>();
        let settings = load_settings(app_handle_clone.clone()).unwrap_or_default();

        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle_clone) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!(
                    "Unable to initialize thumbnail cache directory for '{}': {}",
                    path_clone,
                    e
                );
                emit_thumbnail_cache_setup_error(&app_handle_clone, &path_clone, &e);
                increment_thumbnail_progress(&state, &app_handle_clone);
                return;
            }
        };

        let result = generate_single_thumbnail_and_cache(
            &path_clone,
            &thumb_cache_dir,
            gpu_context.as_ref(),
            preloaded_image_option.as_deref(),
            true,
            &app_handle_clone,
            &settings,
            None,
        );

        if let Some((small_path, medium_path, rating, is_edited)) = result {
            emit_thumbnail_generated(
                &app_handle_clone,
                &path_clone,
                &small_path,
                &medium_path,
                rating,
                is_edited,
            );
        }

        increment_thumbnail_progress(&state, &app_handle_clone);
    });

    Ok(())
}

#[tauri::command]
pub async fn apply_adjustments_to_paths(
    paths: Vec<String>,
    adjustments: Value,
    history_kind: Option<Kind>,
    history_label: Option<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let record = Record {
        kind: history_kind.unwrap_or(Kind::Paste),
        label: history_label,
    };
    let regenerates_ai = crate::ai::jobs::has_ai_results(&adjustments);
    if regenerates_ai {
        crate::ai::jobs::reserve(&paths);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let reserved_paths = paths.clone();
        let jobs_app_handle = app_handle.clone();
        let ai_work = std::sync::Mutex::new(Vec::new());
        let ai_work_ref = &ai_work;
        update_sidecars_and_thumbnails(
            paths,
            app_handle,
            record,
            move |path, source_path, metadata| {
                crate::metadata::sidecar::fill_missing_exif(metadata, source_path);

                if metadata.adjustments.is_null() {
                    metadata.adjustments = default_adjustments(source_path);
                }

                let mut pasted = adjustments.clone();
                if let Some(camera_match) = pasted.get_mut(CAMERA_MATCH_KEY)
                    && !is_raw_file(source_path)
                {
                    *camera_match = Value::Bool(false);
                }
                crate::video::ai_maps::drop_clip_maps(&mut pasted, source_path);
                let source_id = regenerates_ai
                    .then(|| crate::ai::jobs::source_id(source_path))
                    .flatten();
                if let Some(source_id) = &source_id {
                    crate::ai::jobs::reconcile_ai_results(
                        &mut pasted,
                        &metadata.adjustments,
                        source_id,
                        false,
                    );
                }

                if let (Some(new_map), Some(pasted_map)) =
                    (metadata.adjustments.as_object_mut(), pasted.as_object())
                {
                    for (k, v) in pasted_map {
                        new_map.insert(k.clone(), v.clone());
                    }
                }

                if let Some(source_id) = &source_id
                    && crate::ai::jobs::has_pending_jobs(&metadata.adjustments, path, source_id)
                {
                    ai_work_ref.lock().unwrap().push(path.to_string());
                }
            },
        );

        if regenerates_ai {
            crate::ai::jobs::enqueue(&jobs_app_handle, &ai_work.into_inner().unwrap(), false);
            crate::ai::jobs::release(&reserved_paths);
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn reset_adjustments_for_paths(
    paths: Vec<String>,
    to_neutral: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let reset_to = if to_neutral.unwrap_or(false) {
        crate::render::adjustment_utils::neutral_adjustments()
    } else {
        Value::Null
    };
    tauri::async_runtime::spawn_blocking(move || {
        update_sidecars_and_thumbnails(
            paths,
            app_handle,
            Record::new(Kind::Reset),
            move |_, _, metadata| {
                metadata.adjustments = reset_to.clone();
            },
        );
    })
    .await
    .map_err(|e| e.to_string())
}

fn update_sidecars_and_thumbnails(
    paths: Vec<String>,
    app_handle: AppHandle,
    record: Record,
    update: impl Fn(&str, &Path, &mut ImageMetadata) + Sync,
) {
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    let settings = load_settings(app_handle.clone()).unwrap_or_default();

    let (updated_tx, updated_rx) = std::sync::mpsc::channel::<String>();
    let thumbnail_app_handle = app_handle.clone();
    let thumbnail_settings = settings.clone();
    tauri::async_runtime::spawn_blocking(move || {
        regenerate_thumbnails(
            updated_rx.into_iter(),
            &thumbnail_app_handle,
            &thumbnail_settings,
            false,
        );
    });

    let resolved_ai = std::sync::Mutex::new(Vec::new());
    paths
        .par_iter()
        .for_each_with(updated_tx, |updated_tx, path| {
            let (source_path, sidecar_path) = parse_virtual_path(path);
            let mut had_ai_work = false;
            match update_sidecar_recorded(&sidecar_path, &source_path, Some(&record), |metadata| {
                had_ai_work =
                    crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path);
                update(path, &source_path, metadata)
            }) {
                Ok(metadata) => {
                    if had_ai_work
                        && !crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path)
                    {
                        resolved_ai.lock().unwrap().push(path.clone());
                    }
                }
                Err(e) => log::error!("Failed to update sidecar for {}: {}", path, e),
            }

            let _ = updated_tx.send(path.clone());
        });

    crate::ai::jobs::resolve(&app_handle, &resolved_ai.into_inner().unwrap());
}

const RAM_PER_BATCH_DECODE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

fn batch_workers() -> usize {
    static WORKERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *WORKERS.get_or_init(|| {
        let mut sys = match sysinfo::System::new() {
            Ok(sys) => sys,
            Err(_) => sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing())
                .expect("sysinfo must support this platform"),
        };
        sys.refresh_memory();
        let ram_limit = (sys.total_memory() / RAM_PER_BATCH_DECODE_BYTES).max(1) as usize;
        rayon::current_num_threads().min(ram_limit).max(1)
    })
}

pub fn run_batch_workers<T: Send>(items: impl Iterator<Item = T> + Send, work: impl Fn(T) + Sync) {
    run_workers(batch_workers(), items, work);
}

fn run_workers<T: Send>(
    workers: usize,
    items: impl Iterator<Item = T> + Send,
    work: impl Fn(T) + Sync,
) {
    let items = std::sync::Mutex::new(items);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = items.lock().unwrap_or_else(|e| e.into_inner()).next();
                    match next {
                        Some(item) => work(item),
                        None => break,
                    }
                }
            });
        }
    });
}

#[tauri::command]
pub async fn apply_auto_lens_correction_to_paths(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_sidecars_and_thumbnails(
            paths,
            app_handle,
            Record::new(Kind::Auto),
            move |_, source_path, metadata| {
                crate::metadata::sidecar::fill_missing_exif(metadata, source_path);

                if metadata.adjustments.is_null() {
                    metadata.adjustments = default_adjustments(source_path);
                }

                if let Some(obj) = metadata.adjustments.as_object_mut() {
                    for (key, value) in
                        crate::adjustments::develop_defaults::auto_lens_correction_adjustments()
                    {
                        obj.insert(key.to_string(), value);
                    }
                }
            },
        );
    })
    .await
    .map_err(|e| e.to_string())
}

const FULL_DECODE_WORKER_THREADS: usize = 2;

async fn update_sidecars_from_images(
    paths: Vec<String>,
    app_handle: AppHandle,
    operation: &'static str,
    fast_decode: bool,
    update: impl Fn(&DynamicImage, &str, &AppSettings, &mut Value) + Send + Sync + 'static,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let state = app_handle.state::<AppState>();
        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!("Unable to initialize thumbnail cache directory: {}", e);
                for path in &paths {
                    emit_thumbnail_cache_setup_error(&app_handle, path, &e);
                }
                for _ in 0..paths.len() {
                    increment_thumbnail_progress(&state, &app_handle);
                }
                return;
            }
        };

        let gpu_context = get_or_init_gpu_context(&state, &app_handle).ok();

        let process = |path: &String| {
            let loaded_image: Option<DynamicImage> = (|| -> Result<DynamicImage, String> {
                let (source_path, sidecar_path) = parse_virtual_path(path);
                let source_path_str = source_path.to_string_lossy().to_string();

                let file_bytes = read_file_mapped(&source_path).map_err(|e| e.to_string())?;
                let image = image_loader::load_base_image_from_bytes(
                    &file_bytes,
                    &source_path_str,
                    fast_decode,
                    &settings,
                    None,
                )
                .map_err(|e| e.to_string())?;

                let record = Record::new(Kind::Auto);
                update_sidecar_recorded(&sidecar_path, &source_path, Some(&record), |metadata| {
                    if metadata.adjustments.is_null() {
                        metadata.adjustments = default_adjustments(&source_path);
                    }
                    update(
                        &image,
                        &source_path_str,
                        &settings,
                        &mut metadata.adjustments,
                    );
                })
                .map_err(|e| e.to_string())?;
                Ok(image)
            })()
            .map_err(|e| eprintln!("Failed to apply {} to {}: {}", operation, path, e))
            .ok();

            let result = generate_single_thumbnail_and_cache(
                path,
                &thumb_cache_dir,
                gpu_context.as_ref(),
                loaded_image
                    .as_ref()
                    .filter(|_| !crate::decode::formats::is_video_file(path)),
                true,
                &app_handle,
                &settings,
                None,
            );

            if let Some((small_path, medium_path, rating, is_edited)) = result {
                emit_thumbnail_generated(
                    &app_handle,
                    path,
                    &small_path,
                    &medium_path,
                    rating,
                    is_edited,
                );
            }

            increment_thumbnail_progress(&state, &app_handle);
        };

        let workers = if fast_decode {
            batch_workers()
        } else {
            batch_workers().min(FULL_DECODE_WORKER_THREADS)
        };
        run_workers(workers, paths.iter(), process);
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn apply_auto_adjustments_to_paths(
    paths: Vec<String>,
    mode: Option<AutoAdjustMode>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let mode = mode.unwrap_or_default();
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto adjustments",
        true,
        move |image, source_path, settings, adjustments| {
            let is_raw = is_raw_file(source_path);
            let base = base_look(
                adjustments,
                is_raw,
                as_shot(source_path),
                resolve_render_options(settings, is_raw),
            );
            let auto_results = perform_auto_analysis(image, base.exposure);
            let auto_adjustments_json = auto_results_to_json(&auto_results, mode);

            let mut active_tools = crate::render::adjustment_utils::active_tools(adjustments);

            if let (Some(existing_map), Some(auto_map)) = (
                adjustments.as_object_mut(),
                auto_adjustments_json.as_object(),
            ) {
                for (k, v) in auto_map {
                    if k == "activeTools" {
                        if let Some(auto_tools) = v.as_object() {
                            active_tools.extend(auto_tools.clone());
                        }
                        existing_map.insert(
                            k.clone(),
                            serde_json::Value::Object(std::mem::take(&mut active_tools)),
                        );
                    } else {
                        existing_map.insert(k.clone(), v.clone());
                    }
                }
            }
        },
    )
    .await
}

#[tauri::command]
pub async fn apply_auto_straighten_to_paths(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto straighten",
        false,
        |image, source_path, _, adjustments| {
            crate::adjustments::auto_straighten::straighten_adjustments(
                image,
                source_path,
                adjustments,
            )
        },
    )
    .await
}

pub(crate) fn ensure_online(paths: &[String]) -> Result<(), String> {
    let offline = paths
        .iter()
        .filter(|path| {
            crate::catalog::index::roots::unavailable_source(&parse_virtual_path(path).0).is_some()
        })
        .count();
    match offline {
        0 => Ok(()),
        1 => Err("This file is offline".to_string()),
        count => Err(format!("{} files are offline", count)),
    }
}

pub(crate) fn update_metadata_for_paths(
    paths: &[String],
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    ensure_online(paths)?;
    let failed: Vec<String> = paths
        .par_iter()
        .filter_map(|path| {
            let (source_path, sidecar_path) = parse_virtual_path(path);
            crate::metadata::xmp::adopt_changes(&source_path, &sidecar_path);
            let e = crate::metadata::sidecar::update_sidecar(&sidecar_path, &source_path, &update)
                .err()?;
            log::error!("Failed to update sidecar for {}: {}", path, e);
            Some(format!("{}: {}", path, e))
        })
        .collect();
    failed.into_iter().next().map_or(Ok(()), Err)
}

#[tauri::command]
pub fn set_color_label_for_paths(paths: Vec<String>, color: Option<String>) -> Result<(), String> {
    let label = color
        .map(|color| color.trim().to_lowercase())
        .filter(|color| !color.is_empty());
    update_metadata_for_paths(&paths, |metadata| {
        metadata.meta.label = label.clone();
    })
}

#[tauri::command]
pub fn set_rating_for_paths(paths: Vec<String>, rating: u8) -> Result<(), String> {
    update_metadata_for_paths(&paths, |metadata| {
        metadata.meta.rating = rating;
        if rating > 0 && metadata.meta.flag == Some(ImageFlag::Reject) {
            metadata.meta.flag = None;
        }
    })
}

#[tauri::command]
pub fn set_flag_for_paths(paths: Vec<String>, flag: Option<ImageFlag>) -> Result<(), String> {
    update_metadata_for_paths(&paths, |metadata| {
        metadata.meta.flag = flag;
    })
}

#[tauri::command]
pub async fn load_metadata(
    path: String,
    reconcile: Option<bool>,
    app_handle: AppHandle,
) -> Result<ImageMetadata, String> {
    let (source_path, _) = parse_virtual_path(&path);
    crate::integrations::immich::fetch_edits(&app_handle, &source_path).await;

    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let mut metadata = crate::metadata::xmp::load_shown(
            &source_path,
            &sidecar_path,
            reconcile.unwrap_or(false),
        );
        resolve_for_editor(&mut metadata.adjustments, &source_path);
        metadata
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

#[tauri::command]
pub fn clear_all_sidecars(root_path: String) -> Result<usize, String> {
    if !Path::new(&root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }

    let mut deleted_count = 0;
    let walker = WalkDir::new(root_path).into_iter();

    for entry in walker.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_file()
            && let Some(extension) = path.extension()
            && (extension == "rrdata" || extension == "rrexif")
        {
            if fs::remove_file(path).is_ok() {
                deleted_count += 1;
            } else {
                eprintln!("Failed to delete sidecar file: {:?}", path);
            }
        }
    }

    Ok(deleted_count)
}

pub(crate) fn resolve_for_editor(adjustments: &mut Value, source_path: &Path) {
    crate::adjustments::develop_defaults::resolve_in_place(adjustments, source_path);
    if crate::ai::jobs::has_ai_results(adjustments)
        && let Some(source_id) = crate::ai::jobs::source_id(source_path)
    {
        crate::ai::jobs::reconcile_ai_results(adjustments, &Value::Null, &source_id, true);
    }
}

#[tauri::command]
pub fn create_virtual_copy(
    source_virtual_path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    virtual_copy(&source_virtual_path, None, target_album_id, &app_handle)
}

pub(crate) fn virtual_copy(
    source_virtual_path: &str,
    adjustments: Option<Value>,
    target_album_id: Option<String>,
    app_handle: &AppHandle,
) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(source_virtual_path);

    let new_copy_id = Uuid::new_v4().to_string()[..6].to_string();
    let new_virtual_path = format!("{}?vc={}", source_path.to_string_lossy(), new_copy_id);
    let (_, new_sidecar_path) = parse_virtual_path(&new_virtual_path);

    let default_json =
        serde_json::to_string_pretty(&ImageMetadata::default()).map_err(|e| e.to_string())?;
    let primary_sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(&source_path);

    {
        let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if source_sidecar_path.exists() {
            fs::copy(&source_sidecar_path, &new_sidecar_path)
                .map_err(|e| format!("Failed to copy sidecar file: {}", e))?;
        } else {
            write_file_atomic(&new_sidecar_path, default_json.as_bytes())
                .map_err(|e| e.to_string())?;
        }

        // The library hides the original when only virtual copy sidecars exist.
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&primary_sidecar_path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(default_json.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    crate::metadata::xmp::adopt_changes(&source_path, &primary_sidecar_path);

    crate::metadata::sidecar::update_sidecar(&new_sidecar_path, &source_path, |metadata| {
        metadata.snapshots.clear();
        if let Some(adjustments) = adjustments {
            metadata.adjustments = adjustments;
        }
    })
    .map_err(|e| e.to_string())?;

    if let Some(album_id) = target_album_id {
        let _ = add_paths(&album_id, vec![new_virtual_path.clone()], app_handle);
    }

    Ok(new_virtual_path)
}
