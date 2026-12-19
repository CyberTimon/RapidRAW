pub mod encode;
pub mod gain_map;
pub mod geometry;
pub mod masks;
pub mod original;
pub mod records;
pub mod settings;
pub mod size_estimate;
pub mod tasks;
pub mod watermark;

use crate::adjustments::develop_defaults;
use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(not(target_os = "android"))]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use image::{DynamicImage, ImageBuffer, Luma};
use serde_json::Value;
use tauri::Emitter;
use tauri::Manager;

use crate::adjustments::lut_processing::{export_adjustments_as_lut, get_or_load_lut};
use crate::app::launch_request::HeadlessExportSession;
use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::prepare_base_image;
use crate::export::encode::{save_image_with_metadata, set_timestamps_from_exif};
use crate::export::geometry::apply_export_geometry_and_watermark;
use crate::export::masks::export_masks_for_image;
use crate::export::original::{
    load_export_source_image, original_export_adjustments, original_output_path,
};
use crate::export::records::ExportRecords;
use crate::export::settings::{
    ConflictAction, ExportAdjustmentsMode, ExportSettings, render_output_precision,
};
use crate::export::tasks::{
    ExportTaskGuard, ensure_export_not_cancelled, estimate_export_memory, finish_export_task,
    register_export_task,
};
use crate::export::watermark::{WatermarkCacheGuard, clear_watermark_cache};
use crate::library::file_ops::generate_filename_from_template;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{
    MaskContent, MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap,
};
use crate::metadata::exif_processing;
use crate::render::adjustment_utils::hydrate_adjustments;
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image_with_precision;
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::options::RenderOptions;
use crate::render::preview::cached_base_image;
use crate::render::source::{RenderSource, fit_to_gpu, source_id};
use crate::render::uniforms::get_all_adjustments_from_json;

#[allow(clippy::too_many_arguments)]
fn process_image_for_export_pipeline(
    path: &str,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    debug_tag: &str,
    renders: &[(RenderOptions, RenderOutputPrecision)],
    image_id: u64,
) -> Result<Vec<DynamicImage>, String> {
    let anchored = crate::masks::anchor::anchored(
        js_adjustments,
        path,
        crate::masks::anchor::original_dims(base_image, base_scale),
    );
    let js_adjustments = &*anchored;
    let (fitted, fit_scale) = fit_to_gpu(context, base_image);
    let scale = fit_scale * base_scale;
    let source = RenderSource::edited(&fitted, image_id, path, js_adjustments).scaled(scale);
    let crop_offset = source.crop_offset();
    let source = source.retouched(scale, crop_offset, is_raw);
    let (img_w, img_h) = source.size();

    let mask_definitions: Vec<MaskDefinition> = js_adjustments
        .get("masks")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default();

    let warped_image = build_warped_image_for_masks(
        base_image,
        base_scale,
        is_raw,
        path,
        js_adjustments,
        &mask_definitions,
    );
    let mask_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = mask_definitions
        .iter()
        .filter_map(|def| {
            generate_mask_bitmap(
                def,
                img_w,
                img_h,
                scale,
                crop_offset,
                MaskContent::of(js_adjustments, warped_image.as_ref()),
            )
        })
        .collect();

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());

    renders
        .iter()
        .map(|(render, output_precision)| {
            let mut all_adjustments =
                get_all_adjustments_from_json(js_adjustments, is_raw, as_shot(path), *render);
            all_adjustments.global.show_clipping = 0;

            process_and_get_dynamic_image_with_precision(
                context,
                state,
                &source,
                RenderRequest {
                    adjustments: all_adjustments,
                    mask_bitmaps: &mask_bitmaps,
                    mask_cache_key: None,
                    lut: lut.clone(),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                        &source,
                        (img_w, img_h),
                        crop_offset,
                        base_image.width().max(base_image.height()) as f32 * fit_scale,
                    ),
                },
                debug_tag,
                *output_precision,
            )
        })
        .collect()
}

struct ExportImage {
    image: DynamicImage,
    hdr: Option<DynamicImage>,
}

#[allow(clippy::too_many_arguments)]
fn process_image_for_export(
    path: &str,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    export_settings: &ExportSettings,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    app_handle: &tauri::AppHandle,
    output_format: &str,
) -> Result<ExportImage, String> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let color_space = export_settings.color_space_for(output_format);
    let mut renders = vec![(
        export_settings.render_options(output_format, &settings, is_raw),
        render_output_precision(output_format, export_settings),
    )];
    renders.extend(
        export_settings
            .gain_map_render_options(output_format, &settings, is_raw)
            .map(|options| (options, RenderOutputPrecision::Float)),
    );

    let gains: Vec<_> = renders
        .iter()
        .map(|(options, _)| {
            crate::decode::image_loader::gain_layer_for(path, &settings, options.headroom)
        })
        .collect();
    let rendered = if gains.iter().all(Option::is_none) {
        process_image_for_export_pipeline(
            path,
            base_image,
            base_scale,
            js_adjustments,
            context,
            state,
            is_raw,
            "process_image_for_export",
            &renders,
            source_id("export", path, js_adjustments),
        )?
    } else {
        let mut rendered = Vec::with_capacity(renders.len());
        for (render, gain) in renders.iter().zip(&gains) {
            let gained = gain
                .as_ref()
                .and_then(|(layer, weight)| layer.apply(base_image, *weight));
            rendered.extend(process_image_for_export_pipeline(
                path,
                gained.as_ref().unwrap_or(base_image),
                base_scale,
                js_adjustments,
                context,
                state,
                is_raw,
                "process_image_for_export",
                std::slice::from_ref(render),
                source_id("export", path, js_adjustments),
            )?);
        }
        rendered
    };
    let mut images = rendered.into_iter().map(|image| {
        apply_export_geometry_and_watermark(image, export_settings, color_space)
            .map(|(image, _)| image)
    });

    Ok(ExportImage {
        image: images.next().ok_or("Export produced no image")??,
        hdr: images.next().transpose()?,
    })
}

struct PathTurn {
    turn: Arc<(Mutex<usize>, Condvar)>,
    index: usize,
}

impl PathTurn {
    fn lock_turn(&self) -> MutexGuard<'_, usize> {
        let (lock, cvar) = &*self.turn;
        cvar.wait_while(
            lock.lock().unwrap_or_else(PoisonError::into_inner),
            |current| *current != self.index,
        )
        .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self) {
        drop(self.lock_turn());
    }
}

impl Drop for PathTurn {
    fn drop(&mut self) {
        *self.lock_turn() += 1;
        self.turn.1.notify_all();
    }
}

fn wait_for_ai_bases(
    app_handle: &tauri::AppHandle,
    path: &str,
    base: &DynamicImage,
    adjustments: &Value,
    cancellation_token: &AtomicBool,
) -> Result<(), String> {
    let generate = || -> Result<bool, String> {
        let steady = crate::ai::shake_reduction::is_enabled(adjustments);
        if steady && !crate::ai::shake_reduction::generate_for_base(app_handle, path, base)? {
            return Ok(false);
        }
        if crate::ai::denoise::is_enabled(adjustments)
            && !crate::ai::denoise::generate_for_base(
                app_handle,
                path,
                base,
                crate::ai::denoise::DenoiseMethod::from_adjustments(adjustments),
                steady,
            )?
        {
            return Ok(false);
        }
        Ok(!crate::ai::upscale::is_enabled(adjustments)
            || crate::ai::upscale::generate_for_base(app_handle, path, base, adjustments)?)
    };
    loop {
        ensure_export_not_cancelled(cancellation_token)?;
        if generate().map_err(|e| format!("Failed to generate AI results for export: {}", e))? {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_images_impl(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    open_folder_after_export: bool,
    output_format: String,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
    completion_tx: Option<tokio::sync::oneshot::Sender<Result<usize, usize>>>,
) -> Result<(), String> {
    let cancellation_token = register_export_task(&state.export_task_token)?;
    clear_watermark_cache();
    let task_guard = ExportTaskGuard::with_app_handle(
        Arc::clone(&state.export_task_token),
        Arc::clone(&cancellation_token),
        app_handle.clone(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    if cancellation_token.load(Ordering::SeqCst) {
        return Ok(());
    }

    let context = match get_or_init_gpu_context(&state, &app_handle) {
        Ok(context) => context,
        Err(_) if cancellation_token.load(Ordering::SeqCst) => return Ok(()),
        Err(error) => return Err(error),
    };

    if cancellation_token.load(Ordering::SeqCst) {
        return Ok(());
    }

    let context = Arc::new(context);
    let progress_counter = Arc::new(AtomicUsize::new(0));
    let skipped_counter = Arc::new(AtomicUsize::new(0));

    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let mut sys = match sysinfo::System::new() {
        Ok(sys) => sys,
        Err(_) => sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing())
            .expect("sysinfo must support this platform"),
    };
    sys.refresh_memory();

    let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let memory_limit = app_settings.export_memory_limit.unwrap_or(80).clamp(25, 95);

    let available_ram = sys.available_memory();
    let available_ram_gb = available_ram as f64 / 1024.0 / 1024.0 / 1024.0;
    let memory_budget = crate::app::memory_budget::MemoryBudget::new(
        (available_ram as f64 * memory_limit as f64 / 100.0) as u64,
    );

    let num_threads = if paths.len() == 1 {
        1
    } else {
        match app_settings.export_worker_threads {
            Some(threads) if threads > 0 => (threads as usize).clamp(1, 8),
            _ => available_cores.clamp(1, 4),
        }
    };

    log::info!(
        "Batch Export: {} cores, {:.1} GB free RAM -> up to {} threads",
        available_cores,
        available_ram_gb,
        num_threads
    );

    let _export_task = tokio::spawn(async move {
        let _watermark_cache_guard = WatermarkCacheGuard;
        let _task_guard = task_guard;
        let output_folder_path = std::path::Path::new(&output_folder_or_file);
        let total_paths = paths.len();
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let mut copy_counts: HashMap<PathBuf, usize> = HashMap::new();
        let export_items: Vec<_> = paths
            .into_iter()
            .enumerate()
            .map(|(i, path_str)| {
                let copy_number = path_str.contains("?vc=").then(|| {
                    let count = copy_counts
                        .entry(parse_virtual_path(&path_str).0)
                        .or_default();
                    *count += 1;
                    *count
                });
                (i, path_str, copy_number)
            })
            .collect();

        let used_paths = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let path_turn = Arc::new((Mutex::new(0), Condvar::new()));
        let export_records = Arc::new(ExportRecords::load(&app_handle));
        let semaphore = Arc::new(tokio::sync::Semaphore::new(num_threads));
        let mut join_handles = Vec::new();

        for (global_index, image_path_str, copy_number) in export_items {
            if cancellation_token.load(Ordering::SeqCst) {
                break;
            }
            let permit = semaphore.clone().acquire_owned().await.unwrap();
            if cancellation_token.load(Ordering::SeqCst) {
                drop(permit);
                break;
            }

            let app_handle_clone = app_handle.clone();
            let context_clone = Arc::clone(&context);
            let progress_counter_clone = Arc::clone(&progress_counter);
            let skipped_counter_clone = Arc::clone(&skipped_counter);
            let output_folder_path = output_folder_path.to_path_buf();
            let base_origin_folders = base_origin_folders.clone();
            let export_settings = export_settings.clone();
            let output_format = output_format.clone();
            let settings = settings.clone();
            let cancellation_token_clone = Arc::clone(&cancellation_token);
            let adjustments_mode = adjustments_mode.clone();
            let used_paths_clone = Arc::clone(&used_paths);
            let export_records = Arc::clone(&export_records);
            let path_turn = PathTurn {
                turn: Arc::clone(&path_turn),
                index: global_index,
            };
            let memory_budget = Arc::clone(&memory_budget);

            let handle = tokio::task::spawn_blocking(move || {
                ensure_export_not_cancelled(&cancellation_token_clone)?;

                let state = app_handle_clone.state::<AppState>();
                let (source_path, sidecar_path) = parse_virtual_path(&image_path_str);
                let source_path_str = source_path.to_string_lossy().to_string();
                tauri::async_runtime::block_on(crate::integrations::immich::ensure_local(
                    &app_handle_clone,
                    &source_path,
                ))?;

                let is_current_edit = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars { active_path, .. } => {
                        Some(&image_path_str) == active_path.as_ref()
                    }
                    ExportAdjustmentsMode::GlobalOverride(_) => false,
                };

                let new_stem = export_file_stem(
                    export_settings.filename_template.as_deref(),
                    &source_path,
                    global_index + 1,
                    total_paths,
                    copy_number,
                );

                let new_filename = format!("{}.{}", new_stem, output_format);

                let mut output_path =
                    if export_settings.destination_type.as_deref() == Some("originalFolder") {
                        let mut dir = source_path
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .to_path_buf();
                        if let Some(sub) = &export_settings.subfolder {
                            let mut trimmed = sub.trim();

                            while trimmed.starts_with('/') || trimmed.starts_with('\\') {
                                trimmed = &trimmed[1..];
                            }

                            if !trimmed.is_empty() {
                                dir = dir.join(trimmed);
                            }
                        }

                        if let Err(e) = std::fs::create_dir_all(&dir) {
                            return Err(format!(
                                "Failed to create export subdirectory '{}': {}",
                                dir.display(),
                                e
                            ));
                        }

                        dir.join(&new_filename)
                    } else if is_explicit_file_path && total_paths == 1 {
                        output_folder_path.clone()
                    } else if export_settings.preserve_folders {
                        if let Some(rel_dir) = relative_export_dir_for_preserved_folders(
                            source_path.as_path(),
                            &base_origin_folders,
                        ) {
                            let full_dir = output_folder_path.join(rel_dir);
                            if let Err(e) = std::fs::create_dir_all(&full_dir) {
                                return Err(format!(
                                    "Failed to create export subdirectory '{}': {}",
                                    full_dir.display(),
                                    e
                                ));
                            }
                            full_dir.join(&new_filename)
                        } else {
                            output_folder_path.join(&new_filename)
                        }
                    } else {
                        output_folder_path.join(&new_filename)
                    };

                let (resolved_path, extension) = resolve_export_output(
                    output_path,
                    &output_format,
                    is_explicit_file_path && total_paths == 1,
                );
                output_path = resolved_path;

                let on_conflict = export_settings.on_conflict.unwrap_or(
                    if is_explicit_file_path && total_paths == 1 {
                        ConflictAction::Overwrite
                    } else {
                        ConflictAction::CreateUnique
                    },
                );
                let export_original = export_settings.export_original.is_some();
                path_turn.wait();
                {
                    let mut used = used_paths_clone.lock().unwrap();
                    let parent_dir = output_path
                        .parent()
                        .unwrap_or(std::path::Path::new(""))
                        .to_path_buf();
                    let stem = output_path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_else(|| new_stem.clone());
                    let output_extension = output_path
                        .extension()
                        .map(|ext| ext.to_string_lossy().into_owned())
                        .unwrap_or_else(|| extension.clone());
                    let mut counter = 1;
                    let avoid_existing = on_conflict == ConflictAction::CreateUnique;
                    let is_taken =
                        |path: &PathBuf| used.contains(path) || (avoid_existing && path.exists());

                    while is_taken(&output_path)
                        || (export_original && is_taken(&original_output_path(&output_path)))
                    {
                        output_path =
                            parent_dir.join(format!("{}_{}.{}", stem, counter, output_extension));
                        counter += 1;
                    }
                    if export_original {
                        used.insert(original_output_path(&output_path));
                    }
                    used.insert(output_path.clone());
                }
                drop(path_turn);
                let outputs_exist = output_path.exists()
                    && (!export_original || original_output_path(&output_path).exists());

                let report_progress = || {
                    if !cancellation_token_clone.load(Ordering::SeqCst) {
                        let current_progress =
                            progress_counter_clone.fetch_add(1, Ordering::SeqCst) + 1;
                        let _ = app_handle_clone.emit(
                            "batch-export-progress",
                            serde_json::json!({
                                "current": current_progress,
                                "total": total_paths,
                                "path": &image_path_str
                            }),
                        );
                    }
                };
                let skip = || {
                    skipped_counter_clone.fetch_add(1, Ordering::SeqCst);
                    report_progress();
                    ensure_export_not_cancelled(&cancellation_token_clone).map(|()| None)
                };
                if on_conflict == ConflictAction::Skip && outputs_exist {
                    return skip();
                }

                let is_raw = is_raw_file(&source_path_str);
                let load_adjustments = || -> Result<_, String> {
                    let sidecar = crate::metadata::sidecar::load_sidecar(&sidecar_path);
                    let mut js_adjustments = match &adjustments_mode {
                        ExportAdjustmentsMode::UseSidecars {
                            active_adjustments, ..
                        } => match active_adjustments.as_ref().filter(|_| is_current_edit) {
                            Some(adj) => adj.clone(),
                            None => develop_defaults::resolve(&sidecar.adjustments, &source_path)
                                .into_owned(),
                        },
                        ExportAdjustmentsMode::GlobalOverride(adj) => {
                            let mut adj = adj.clone();
                            crate::ai::jobs::resolve_detached(
                                &app_handle_clone,
                                &image_path_str,
                                &mut adj,
                                &cancellation_token_clone,
                            )
                            .map_err(|e| {
                                format!("Failed to generate AI results for export: {}", e)
                            })?;
                            adj
                        }
                    };
                    hydrate_adjustments(&state, &mut js_adjustments);
                    let export_xmp =
                        crate::metadata::export_metadata::ExportXmp::from_metadata(&sidecar);
                    let fingerprint =
                        (on_conflict == ConflictAction::OverwriteIfChanged).then(|| {
                            export_records.fingerprint(
                                &source_path,
                                &js_adjustments,
                                &extension,
                                &export_settings,
                                &settings,
                                is_raw,
                                &export_xmp,
                            )
                        });
                    Ok((js_adjustments, export_xmp, fingerprint))
                };

                let is_unchanged = |fingerprint: &Option<String>| {
                    outputs_exist
                        && fingerprint.as_ref().is_some_and(|fingerprint| {
                            export_records.is_current(&output_path, fingerprint)
                        })
                };

                let mut loaded = None;
                if outputs_exist && on_conflict == ConflictAction::OverwriteIfChanged {
                    let prepared = load_adjustments()?;
                    if is_unchanged(&prepared.2) {
                        return skip();
                    }
                    loaded = Some(prepared);
                }

                if !is_current_edit
                    && matches!(adjustments_mode, ExportAdjustmentsMode::UseSidecars { .. })
                {
                    crate::ai::jobs::ensure_ready(
                        &app_handle_clone,
                        &image_path_str,
                        &cancellation_token_clone,
                    )
                    .map_err(|e| format!("Failed to generate AI results for export: {}", e))?;
                    loaded = None;
                }

                let (js_adjustments, export_xmp, fingerprint) = match loaded {
                    Some(prepared) => prepared,
                    None => load_adjustments()?,
                };
                if is_unchanged(&fingerprint) {
                    return skip();
                }

                let mut primary_write_started = false;
                let result: Result<(), String> = (|| {
                    if extension == "cube" {
                        let cube_bytes = export_adjustments_as_lut(
                            &js_adjustments,
                            &source_path_str,
                            &context_clone,
                            &state,
                            &app_handle_clone,
                            &cancellation_token_clone,
                        )?;
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        primary_write_started = true;
                        #[cfg(target_os = "android")]
                        {
                            let file_name = output_path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .ok_or_else(|| "Missing Android LUT file name".to_string())?;
                            crate::platform::android::save_file_bytes_to_android_downloads(
                                file_name,
                                "application/octet-stream",
                                &cube_bytes,
                            )?;
                        }
                        #[cfg(not(target_os = "android"))]
                        fs::write(&output_path, cube_bytes).map_err(|e| e.to_string())?;
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        return Ok(());
                    }

                    let loaded_image = if is_current_edit {
                        state
                            .original_image
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone()
                            .filter(|loaded| {
                                parse_virtual_path(&loaded.path).0
                                    == parse_virtual_path(&source_path_str).0
                            })
                    } else {
                        None
                    };

                    let estimated_memory = estimate_export_memory(
                        &source_path_str,
                        is_raw,
                        loaded_image
                            .as_ref()
                            .map(|loaded| (loaded.image.width(), loaded.image.height())),
                        crate::export::geometry::upscale_factor(&js_adjustments),
                        js_adjustments["masks"].as_array().map_or(0, |m| m.len()),
                        &output_format,
                        export_settings.jpeg_quality,
                    );
                    let Some(_export_reservation) =
                        memory_budget.reserve(estimated_memory, Some(&cancellation_token_clone))
                    else {
                        return Err("Export cancelled".to_string());
                    };
                    let Some(_app_reservation) = state
                        .memory_budget
                        .reserve(estimated_memory, Some(&cancellation_token_clone))
                    else {
                        return Err("Export cancelled".to_string());
                    };

                    let (source_image, source_image_path) = match &loaded_image {
                        Some(loaded_image) => {
                            (Arc::clone(&loaded_image.image), loaded_image.path.as_str())
                        }
                        None => (
                            Arc::new(load_export_source_image(&source_path_str, &settings)?),
                            source_path_str.as_str(),
                        ),
                    };
                    if is_current_edit {
                        wait_for_ai_bases(
                            &app_handle_clone,
                            &image_path_str,
                            &source_image,
                            &js_adjustments,
                            &cancellation_token_clone,
                        )?;
                    }

                    let cached_base = loaded_image.as_ref().and_then(|loaded_image| {
                        cached_base_image(&state, &loaded_image.image, &js_adjustments)
                    });
                    let prepare_base = |adjustments: &Value| -> Arc<DynamicImage> {
                        match prepare_base_image(&source_image, source_image_path, adjustments) {
                            Cow::Owned(prepared) => Arc::new(prepared),
                            Cow::Borrowed(_) => Arc::clone(&source_image),
                        }
                    };

                    let base_image = cached_base.unwrap_or_else(|| prepare_base(&js_adjustments));
                    let base_scale = crate::ai::upscale::scale_between(&source_image, &base_image);
                    let original_render = export_settings.export_original.as_ref().map(|options| {
                        let adjustments = original_export_adjustments(&js_adjustments, options);
                        let base = prepare_base(&adjustments);
                        let scale = crate::ai::upscale::scale_between(&source_image, &base);
                        (base, scale, adjustments)
                    });
                    drop(source_image);
                    let mut base_image = Some(base_image);
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    let mut main_export_adjustments = js_adjustments.clone();
                    if export_settings.export_masks
                        && let Some(obj) = main_export_adjustments.as_object_mut()
                    {
                        obj.insert("masks".to_string(), serde_json::json!([]));
                    }

                    let final_image = process_image_for_export(
                        &source_path_str,
                        base_image.as_deref().unwrap(),
                        base_scale,
                        &main_export_adjustments,
                        &export_settings,
                        &context_clone,
                        &state,
                        is_raw,
                        &app_handle_clone,
                        &extension,
                    )?;
                    if !export_settings.export_masks {
                        base_image = None;
                    }
                    ensure_export_not_cancelled(&cancellation_token_clone)?;
                    primary_write_started = true;
                    save_image_with_metadata(
                        &final_image.image,
                        final_image.hdr.as_ref(),
                        &output_path,
                        &source_path_str,
                        &export_xmp,
                        &export_settings,
                    )?;
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    if export_settings.preserve_timestamps {
                        set_timestamps_from_exif(Path::new(&source_path_str), &output_path);
                    }
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    if let Some((original_base, original_scale, original_adjustments)) =
                        original_render
                    {
                        let original_image = process_image_for_export(
                            &source_path_str,
                            &original_base,
                            original_scale,
                            &original_adjustments,
                            &export_settings,
                            &context_clone,
                            &state,
                            is_raw,
                            &app_handle_clone,
                            &extension,
                        )?;
                        drop(original_base);
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        let original_path = original_output_path(&output_path);
                        save_image_with_metadata(
                            &original_image.image,
                            original_image.hdr.as_ref(),
                            &original_path,
                            &source_path_str,
                            &export_xmp,
                            &export_settings,
                        )?;
                        if export_settings.preserve_timestamps {
                            set_timestamps_from_exif(Path::new(&source_path_str), &original_path);
                        }
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                    }

                    if export_settings.export_masks
                        && let Some(base_image) = &base_image
                    {
                        export_masks_for_image(
                            base_image,
                            base_scale,
                            &js_adjustments,
                            &export_settings,
                            &output_path,
                            &source_path_str,
                            &export_xmp,
                            &context_clone,
                            &state,
                            is_raw,
                            &app_handle_clone,
                            &cancellation_token_clone,
                        )?;
                    }

                    crate::integrations::immich::on_exported(
                        &app_handle_clone,
                        &source_path_str,
                        &output_path,
                    )
                })();

                if result.is_ok() {
                    match fingerprint {
                        Some(fingerprint) => export_records.record(&output_path, fingerprint),
                        None => export_records.forget(&output_path),
                    }
                } else if primary_write_started {
                    export_records.forget(&output_path);
                }
                report_progress();

                drop(permit);
                if cancellation_token_clone.load(Ordering::SeqCst) {
                    Err("Export cancelled".to_string())
                } else {
                    result.map(|()| open_folder_after_export.then_some(output_path))
                }
            });

            join_handles.push(handle);
        }

        let mut errors = Vec::new();
        let mut reveal_path = None;
        for handle in join_handles {
            match handle.await {
                Ok(Ok(path)) => reveal_path = reveal_path.or(path),
                Ok(Err(error)) => errors.push(error),
                Err(e) => errors.push(format!("Thread crashed: {}", e)),
            }
        }

        let records = Arc::clone(&export_records);
        let _ = tokio::task::spawn_blocking(move || records.save()).await;

        let error_count = errors.len();
        let skipped_count = skipped_counter.load(Ordering::SeqCst);
        let export_state = app_handle.state::<AppState>();
        let finalized = finish_export_task(
            &export_state.export_task_token,
            &cancellation_token,
            |cancelled| {
                if cancelled {
                    log::info!("Batch export cancelled and worker cleanup completed");
                    let _ = app_handle.emit("export-cancelled", ());
                    return;
                }

                for error in &errors {
                    log::error!("Export error: {}", error);
                    if total_paths == 1 {
                        let _ = app_handle.emit("export-error", error.clone());
                    }
                }

                if error_count > 0 && total_paths > 1 {
                    let _ = app_handle.emit(
                        "export-error",
                        format!("{error_count} of {total_paths} exports failed"),
                    );
                } else if error_count == 0 {
                    let _ = app_handle.emit(
                        "batch-export-progress",
                        serde_json::json!({ "current": total_paths, "total": total_paths, "path": "" }),
                    );
                    let _ = app_handle.emit(
                        "export-complete",
                        serde_json::json!({
                            "exported": total_paths.saturating_sub(skipped_count),
                            "skipped": skipped_count,
                            "revealPath": reveal_path,
                        }),
                    );
                }
            },
        );

        if !finalized {
            log::warn!("Ignoring terminal events from a stale export task");
        }

        if let Some(tx) = completion_tx {
            if error_count > 0 {
                let _ = tx.send(Err(error_count));
            } else {
                let _ = tx.send(Ok(skipped_count));
            }
        }
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_images_and_wait(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<usize, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    export_images_impl(
        paths,
        output_folder_or_file,
        is_explicit_file_path,
        base_origin_folders,
        export_settings,
        false,
        output_format,
        adjustments_mode,
        state,
        app_handle,
        Some(tx),
    )
    .await?;

    match rx.await {
        Ok(Ok(skipped)) => Ok(skipped),
        Ok(Err(errors)) => Err(format!("Export completed with {} errors.", errors)),
        Err(_) => Err("Export task panicked or was cancelled.".to_string()),
    }
}

fn resolve_export_output(
    mut path: PathBuf,
    panel_format: &str,
    explicit_file: bool,
) -> (PathBuf, String) {
    let panel_format = panel_format.to_lowercase();
    let path_format = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_lowercase)
        .filter(|extension| {
            matches!(
                extension.as_str(),
                "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" | "jxl" | "avif" | "cube"
            )
        });
    if explicit_file {
        if let Some(path_format) = path_format {
            return (path, path_format);
        }
        path.set_file_name(format!(
            "{}.{}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            panel_format
        ));
    }
    (path, panel_format)
}

fn export_file_stem(
    filename_template: Option<&str>,
    source_path: &std::path::Path,
    sequence: usize,
    total: usize,
    copy_number: Option<usize>,
) -> String {
    let file_date = exif_processing::get_creation_date_from_path(source_path);
    let stem = generate_filename_from_template(
        filename_template.unwrap_or("{original_filename}_edited"),
        source_path,
        sequence,
        total,
        &file_date,
    );
    match copy_number {
        Some(copy_number) => format!("{}_VC{:02}", stem, copy_number),
        None => stem,
    }
}

#[tauri::command]
pub async fn resolve_export_file_stem(path: String, filename_template: Option<String>) -> String {
    let (source_path, _) = parse_virtual_path(&path);
    export_file_stem(
        filename_template.as_deref(),
        &source_path,
        1,
        1,
        path.contains("?vc=").then_some(1),
    )
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn export_images(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    open_folder_after_export: Option<bool>,
    output_format: String,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let open_folder_after_export = open_folder_after_export.unwrap_or(false)
        && cfg!(any(
            target_os = "windows",
            target_os = "macos",
            target_os = "linux"
        ))
        && !matches!(
            export_settings.destination_type.as_deref(),
            Some("immich" | "originalFolder")
        );
    export_images_impl(
        paths,
        output_folder_or_file,
        is_explicit_file_path,
        base_origin_folders,
        export_settings,
        open_folder_after_export,
        output_format,
        ExportAdjustmentsMode::UseSidecars {
            active_path: current_edit_path,
            active_adjustments: current_edit_adjustments,
        },
        state,
        app_handle,
        None,
    )
    .await
}

pub async fn run_headless_export(
    session: HeadlessExportSession,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    cli_println!("Starting headless export...");
    let state = app_handle.state::<AppState>();

    let source_path = std::path::Path::new(&session.source);
    if !source_path.exists() {
        return Err(format!("Source path does not exist: {}", session.source));
    }

    let mut paths = Vec::new();
    if source_path.is_dir() {
        let images = crate::library::listing::list_images_recursive(
            session.source.clone(),
            app_handle.clone(),
        )
        .await?;
        paths = images.into_iter().map(|img| img.path).collect();
    } else {
        paths.push(session.source.clone());
    }

    if paths.is_empty() {
        return Err("No supported images found at the source path.".to_string());
    }

    let output_path = std::path::Path::new(&session.output);
    let is_explicit_file_path =
        paths.len() == 1 && output_path.extension().is_some() && !output_path.is_dir();

    if is_explicit_file_path {
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create output parent directory: {}", e))?;
        }
    } else {
        std::fs::create_dir_all(&session.output)
            .map_err(|e| format!("Failed to create output directory: {}", e))?;
    }

    cli_println!("Found {} images to export. Processing...", paths.len());

    let export_settings = ExportSettings {
        jpeg_quality: session.quality,
        tiff_bit_depth: session.tiff_bit_depth,
        color_space: session.color_space,
        hdr: session.hdr,
        hdr_headroom: session.hdr_headroom,
        resize: None,
        border: None,
        pad: None,
        keep_metadata: session.keep_metadata,
        preserve_timestamps: true,
        strip_gps: false,
        filename_template: None,
        watermark: None,
        export_masks: false,
        preserve_folders: true,
        destination_type: None,
        subfolder: None,
        dpi: None,
        on_conflict: session.on_conflict,
        export_original: session.export_original,
    };

    let mut custom_adjustments = None;
    if let Some(adj_path) = &session.adjustments_override {
        let content = std::fs::read_to_string(adj_path)
            .map_err(|e| format!("Failed to read adjustments file: {}", e))?;
        let json: serde_json::Value = serde_json::from_str(&content)
            .map_err(|e| format!("Failed to parse adjustments JSON: {}", e))?;
        custom_adjustments = Some(json);
        cli_println!(
            "Loaded custom adjustments to override sidecars from: {}",
            adj_path
        );
    }

    let mode = if let Some(adj) = custom_adjustments {
        ExportAdjustmentsMode::GlobalOverride(adj)
    } else {
        ExportAdjustmentsMode::UseSidecars {
            active_path: None,
            active_adjustments: None,
        }
    };

    let total = paths.len();
    let skipped = export_images_and_wait(
        paths,
        session.output,
        is_explicit_file_path,
        vec![session.source],
        export_settings,
        session.format,
        mode,
        state.clone(),
        app_handle.clone(),
    )
    .await?;
    if skipped > 0 {
        cli_println!(
            "Skipped {} of {} images because their output files already exist.",
            skipped,
            total
        );
    }
    Ok(())
}

fn relative_dir_is_safe(rel_dir: &Path) -> bool {
    rel_dir.components().all(|component| {
        matches!(
            component,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    })
}

#[cfg(windows)]
fn component_matches(left: std::path::Component<'_>, right: std::path::Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

#[cfg(not(windows))]
fn component_matches(left: std::path::Component<'_>, right: std::path::Component<'_>) -> bool {
    left == right
}

fn strip_prefix_preserving_source_case(source_path: &Path, base_path: &Path) -> Option<PathBuf> {
    let source_components: Vec<_> = source_path.components().collect();
    let base_components: Vec<_> = base_path.components().collect();

    if base_components.len() > source_components.len() {
        return None;
    }

    if !source_components
        .iter()
        .zip(base_components.iter())
        .all(|(source, base)| component_matches(*source, *base))
    {
        return None;
    }

    Some(source_components[base_components.len()..].iter().collect())
}

fn relative_export_dir_for_preserved_folders(
    source_path: &Path,
    base_origin_folders: &[String],
) -> Option<PathBuf> {
    base_origin_folders
        .iter()
        .filter_map(|base| {
            let base_path = Path::new(base);
            strip_prefix_preserving_source_case(source_path, base_path)
                .map(|rel_path| (base_path.components().count(), rel_path))
        })
        .max_by_key(|(component_count, _)| *component_count)
        .and_then(|(_, rel_path)| {
            let rel_dir = rel_path.parent().unwrap_or_else(|| Path::new(""));
            if relative_dir_is_safe(rel_dir) {
                Some(rel_dir.to_path_buf())
            } else {
                None
            }
        })
}
