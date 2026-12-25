#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
use mimalloc::MiMalloc;

#[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

macro_rules! cli_println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

macro_rules! cli_eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod adjustments;
mod ai;
mod app;
mod app_update;
mod catalog;
mod decode;
mod effects;
mod export;
mod integrations;
mod library;
mod masks;
mod merge;
mod metadata;
mod platform;
mod render;
mod retouch;
mod video;

use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::Manager;
use tokio::sync::Mutex as TokioMutex;

use crate::adjustments::lut_processing::{
    LUT_CACHE_BUDGET_BYTES, LutCache, SWATCH_LUT_CACHE_BUDGET_BYTES,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use crate::app::launch_request::emit_launch_request;
#[cfg(target_os = "macos")]
use crate::app::launch_request::open_paths;
use crate::app::launch_request::{
    LaunchRequest, parse_launch_args, process_exit_code, resolve_exit_code,
    resolve_gui_launch_paths, set_process_exit_code,
};
use crate::app::logging::setup_logging;
use crate::app::settings::{AppSettings, load_settings};
#[cfg(not(target_os = "android"))]
use crate::app::state::WindowState;
use crate::app::state::{
    AppState, MetadataManager, ThumbnailManager, ThumbnailProgressTracker, ViewerSession,
    ViewerState,
};
#[cfg(not(target_os = "android"))]
use crate::platform::main_window::{
    MAIN_WINDOW_MIN_SIZE, MAIN_WINDOW_STATE_FILE, available_monitor_bounds, read_window_state,
    saved_window_state_is_usable, write_window_state,
};
use crate::platform::window_customizer::PinchZoomDisablePlugin;
use crate::render::cache_utils::DecodedImageCache;
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::preview_worker::{start_analytics_worker, start_preview_worker};

#[cfg(target_os = "macos")]
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
extern "C" fn mark_shutting_down() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
}

#[cfg(target_os = "macos")]
extern "C" fn force_exit(_signal: libc::c_int) {
    if SHUTTING_DOWN.load(Ordering::SeqCst) {
        unsafe {
            libc::_exit(process_exit_code());
        }
    }
}

#[cfg(target_os = "macos")]
pub fn register_exit_handler() {
    static ATEXIT: std::sync::Once = std::sync::Once::new();
    unsafe {
        libc::signal(libc::SIGABRT, force_exit as *const () as libc::sighandler_t);
    }
    ATEXIT.call_once(|| unsafe {
        libc::atexit(mark_shutting_down);
    });
}

#[cfg(not(target_os = "macos"))]
pub fn register_exit_handler() {}

#[cfg(target_os = "linux")]
fn force_c_numeric_locale() {
    unsafe {
        if let Some(all) = std::env::var_os("LC_ALL").filter(|v| !v.is_empty()) {
            std::env::set_var("LANG", all);
            std::env::remove_var("LC_ALL");
        }
        std::env::set_var("LC_NUMERIC", "C");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    force_c_numeric_locale();

    let _ = rayon::ThreadPoolBuilder::new()
        .stack_size(8 * 1024 * 1024)
        .build_global();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let launch_req = resolve_gui_launch_paths(
        parse_launch_args(&args),
        &std::env::current_dir().unwrap_or_default(),
    );
    if let LaunchRequest::InvalidHeadless(error) = &launch_req {
        eprintln!("Headless export failed: {}", error);
        std::process::exit(2);
    }
    let is_headless = matches!(launch_req, LaunchRequest::HeadlessExport(_));

    #[cfg_attr(any(target_os = "android", target_os = "ios"), allow(unused_mut))]
    let mut builder = tauri::Builder::default();

    #[cfg(target_os = "linux")]
    {
        if !is_headless {
            builder = builder.setup(|app| {
                platform::wayland_nvidia_quirk::setup(app.handle());
                Ok(())
            });
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        if !is_headless {
            builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
                log::info!(
                    "New instance launched with args: {:?}. Focusing main window.",
                    argv
                );
                if let Some(window) = app.get_webview_window("main") {
                    if let Err(e) = window.unminimize() {
                        log::error!("Failed to unminimize window: {}", e);
                    }
                    if let Err(e) = window.set_focus() {
                        log::error!("Failed to set focus on window: {}", e);
                    }
                }

                let forwarded_args = argv.get(1..).unwrap_or(&[]);
                emit_launch_request(
                    app,
                    resolve_gui_launch_paths(
                        parse_launch_args(forwarded_args),
                        std::path::Path::new(&cwd),
                    ),
                );
            }));
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        builder = builder
            .plugin(tauri_plugin_store::Builder::new().build())
            .plugin(
                tauri_plugin_clerk::ClerkPluginBuilder::new()
                    .publishable_key("pk_live_Y2xlcmsuZ2V0cmFwaWRyYXcuY29tJA".to_string())
                    .with_tauri_store()
                    .build(),
            );
        if let Some(updater) = app_update::plugin() {
            builder = builder.plugin(updater);
        }
    }

    builder
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_http::init())
        .plugin(PinchZoomDisablePlugin)
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Resized(size) => {
                render::gpu::display::resize_display(window, *size);
                if window.label() == platform::viewer_window::VIEWER_LABEL {
                    platform::viewer_window::handle_viewer_resized(window, *size);
                }
            }
            tauri::WindowEvent::Moved(_)
            | tauri::WindowEvent::Focused(true)
            | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                render::gpu::display::request_display_refresh(window.app_handle());
            }
            tauri::WindowEvent::CloseRequested { api, .. } => {
                platform::viewer_window::handle_close_requested(window, api)
            }
            tauri::WindowEvent::Destroyed if window.label() == platform::viewer_window::VIEWER_LABEL => {
                platform::viewer_window::handle_viewer_destroyed(window.app_handle())
            }
            tauri::WindowEvent::Destroyed if window.label() == "main" => {
                platform::viewer_window::close_viewer_later(window.app_handle())
            }
            _ => {}
        })
        .setup(move |app| {
            platform::monitor::watch_screen_changes(app.handle());

            #[cfg(feature = "tethering")]
            {
                std::thread::spawn(|| {
                    match gphoto2::Context::new() {
                        Ok(context) => {
                            log::info!("gphoto2 context initialized successfully.");
                            match gphoto2::Camera::autodetect(&context) {
                                Ok(cameras) => {
                                    log::info!("Found {} attached camera(s)", cameras.len());
                                }
                                Err(e) => log::warn!("Failed to autodetect cameras: {}", e),
                            }
                        }
                        Err(e) => log::error!("Failed to initialize gphoto2 context: {}", e),
                    }
                });
            }

            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            let state = app.state::<AppState>();

            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            {
                match launch_req.clone() {
                    LaunchRequest::EditSession(session) => {
                        log::info!("Initial launch with external edit session for: {}", session.source);
                        *state.pending_edit_session.lock().unwrap() = Some(session);
                    }
                    LaunchRequest::OpenFiles(paths) => {
                        log::info!("Initial open: Storing {} paths for later.", paths.len());
                        state.pending_open_paths.lock().unwrap().extend(paths);
                    }
                    _ => {}
                }
            }

            let app_handle = app.handle().clone();
            crate::render::gpu::context::register_app_handle(&app_handle);
            adjustments::develop_defaults::refresh(&app_handle);

            if !is_headless {
                crate::integrations::immich::start(&app_handle);
                crate::catalog::init(&app_handle);
            }

            if let Ok(cache_dir) = app_handle.path().app_cache_dir() {
                crate::ai::denoise::initialize_cache_dir(&cache_dir);
                crate::ai::upscale::initialize_cache_dir(&cache_dir);
                crate::ai::shake_reduction::initialize_cache_dir(&cache_dir);
                crate::effects::maps::initialize_cache_dir(cache_dir.clone());
                crate::metadata::exif_cache::initialize_cache_dir(cache_dir.clone());
                crate::app::storage::initialize_caches(cache_dir);
            }

            if let Ok(config_dir) = app_handle.path().app_config_dir() {
                let _ = std::fs::remove_file(config_dir.join(".gpu_init_crash_flag"));
            }

            let settings: AppSettings = load_settings(app_handle.clone()).unwrap_or_default();

            {
                let state = app.state::<AppState>();
                let cache_size = settings.image_cache_size.unwrap_or(5) as usize;
                state.decoded_image_cache.lock().unwrap().set_capacity(cache_size);
            }
            crate::app::storage::apply_cache_limits(&settings);

            let backend =
                render::gpu::fallback::choose_backend(settings.processing_backend.as_deref());

            adjustments::lens_correction::init_lensfun_db(&app_handle);

            #[cfg(target_os = "linux")]
            let webkit_transport = platform::linux_graphics::configure_webkit_transport(
                settings.linux_gpu_optimization.unwrap_or(false),
            );

            unsafe {
                if let Some(backend) = &backend {
                    std::env::set_var("WGPU_BACKEND", backend);
                }

                #[cfg(target_os = "linux")]
                {
                    if settings.linux_gpu_optimization.unwrap_or(false) {
                        std::env::set_var("NODEVICE_SELECT", "1");
                    }
                }

                std::env::set_var("ORT_DISABLE_TELEMETRY", "1");

                #[cfg(not(target_os = "android"))]
                {
                    let resource_path = app_handle
                        .path()
                        .resolve("resources", tauri::path::BaseDirectory::Resource)
                        .expect("failed to resolve resource directory");

                    let ort_library_name = {
                        #[cfg(target_os = "windows")]
                        { "onnxruntime.dll" }
                        #[cfg(target_os = "linux")]
                        { "libonnxruntime.so" }
                        #[cfg(target_os = "macos")]
                        { "libonnxruntime.dylib" }
                        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                        { "libonnxruntime.so" }
                    };
                    let ort_library_path = resource_path.join(ort_library_name);
                    std::env::set_var("ORT_DYLIB_PATH", &ort_library_path);
                    cli_println!("Set ORT_DYLIB_PATH to: {}", ort_library_path.display());
                }
            }

            setup_logging(&app_handle);

            if let Some(backend) = &backend {
                log::info!("Applied processing backend: {}", backend);
            }

            #[cfg(target_os = "linux")]
            {
                log::info!(
                    "WebKitGTK {}, buffer transport: {:?}",
                    platform::linux_graphics::webkit_version(),
                    webkit_transport
                );
                log::info!(
                    "Wayland Nvidia quirk status: {:?}",
                    platform::wayland_nvidia_quirk::status()
                );
            }

            jxl_image_rs_integration::register_image_decoding_hook();

            match launch_req {
                LaunchRequest::HeadlessExport(session) => {
                    let app_handle_clone = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        match crate::export::run_headless_export(session, app_handle_clone.clone()).await {
                            Ok(_) => {
                                cli_println!("Headless export completed successfully.");
                                app_handle_clone.exit(0);
                            }
                            Err(e) => {
                                cli_eprintln!("Headless export failed: {}", e);
                                set_process_exit_code(1);
                                app_handle_clone.exit(1);
                            }
                        }
                    });

                    return Ok(());
                }
                LaunchRequest::InvalidHeadless(_) => unreachable!("invalid headless arguments exit before app setup"),
                _ => {}
            }

            start_preview_worker(app_handle.clone());
            start_analytics_worker(app_handle.clone());
            decode::image_preload::start_preload_worker(app_handle.clone());
            library::thumbnails::start_thumbnail_workers(app_handle.clone());
            library::listing::start_metadata_workers(app_handle.clone());
            ai::jobs::start_worker(app_handle.clone());
            crate::catalog::start();

            let window_cfg = app.config().app.windows.first().unwrap().clone();
            let decorations = settings.decorations.unwrap_or(window_cfg.decorations);
            #[cfg(target_os = "android")]
            let _ = decorations;

            let main_window_cfg = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .expect("Main window config not found")
                .clone();

            #[cfg_attr(target_os = "android", allow(unused_mut))]
            let mut window_builder =
                tauri::WebviewWindowBuilder::from_config(app.handle(), &main_window_cfg)
                    .unwrap();

            #[cfg(not(target_os = "android"))]
            {
                window_builder = window_builder.decorations(decorations).visible(false);
            }

            let window = window_builder.build().expect("Failed to build window");

            #[cfg(not(target_os = "android"))]
            app::settings::apply_saved_ui_scale(&window, &settings);

            #[cfg(target_os = "android")]
            platform::android::initialize_android(&window);

            #[cfg(not(target_os = "android"))]
            {
                let app_state = app.state::<AppState>();
                if let Err(error) = get_or_init_gpu_context(&app_state, app.handle()) {
                    log::warn!(
                        "GPU pre-initialization failed (editing and thumbnails may be degraded): {}",
                        error
                    );
                }

                #[cfg(target_os = "linux")]
                {
                    let app_handle = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        use tokio::signal::unix::{SignalKind, signal};

                        if let (Ok(mut terminate), Ok(mut interrupt)) =
                            (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
                        {
                            tokio::select! {
                                _ = terminate.recv() => {}
                                _ = interrupt.recv() => {}
                            }
                            app_handle.exit(0);
                        }
                    });
                }

                let scale = window.scale_factor().unwrap_or(1.0);
                let default_w = (1280.0 * scale) as u32;
                let default_h = (720.0 * scale) as u32;

                let mut initial_normal_rect = (default_w, default_h, 100i32, 100i32);
                let mut state_loaded = false;

                if let Some(state) = read_window_state(app.handle(), MAIN_WINDOW_STATE_FILE) {
                    let monitor_bounds = available_monitor_bounds(&window);
                    let monitor_size = window.current_monitor().ok().flatten().map(|m| *m.size());

                    let is_maximized_size = monitor_size.map(|m| {
                        state.width >= m.width.saturating_sub(60) && state.height >= m.height.saturating_sub(60)
                    }).unwrap_or(false);

                    if saved_window_state_is_usable(&state, &monitor_bounds, scale, MAIN_WINDOW_MIN_SIZE) && !is_maximized_size {
                        initial_normal_rect = (state.width, state.height, state.x, state.y);
                        state_loaded = true;

                        let _ = window.set_size(tauri::Size::Physical(
                            tauri::PhysicalSize::new(state.width, state.height),
                        ));
                        let _ = window.set_position(tauri::Position::Physical(
                            tauri::PhysicalPosition::new(state.x, state.y),
                        ));
                    }
                }

                if !state_loaded {
                    let (mut w, mut h) = (1280.0_f64, 720.0_f64);
                    if let Some(m) = window.current_monitor().ok().flatten() {
                        let ms = m.size().to_logical::<f64>(m.scale_factor());
                        w = w.min(ms.width - 80.0).max(MAIN_WINDOW_MIN_SIZE.0);
                        h = h.min(ms.height - 120.0).max(MAIN_WINDOW_MIN_SIZE.1);
                    }

                    let _ = window.set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)));
                    let _ = window.center();

                    initial_normal_rect.0 = (w * scale) as u32;
                    initial_normal_rect.1 = (h * scale) as u32;
                    if let Ok(pos) = window.outer_position() {
                        initial_normal_rect.2 = pos.x;
                        initial_normal_rect.3 = pos.y;
                    }
                }

                let window_failsafe = window.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    if let Ok(false) = window_failsafe.is_visible() {
                        log::warn!(
                            "Frontend failed to report ready within timeout. Forcing window visibility."
                        );
                        let _ = window_failsafe.show();
                        let _ = window_failsafe.set_focus();
                    }
                });

                let pending_window_state = Arc::new(Mutex::new(None::<WindowState>));
                let pending_state_for_saver = Arc::clone(&pending_window_state);
                let app_handle_for_saver = app.handle().clone();

                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_millis(500)).await;

                        let state_to_save = {
                            let mut lock = pending_state_for_saver.lock().unwrap();
                            lock.take()
                        };

                        if let Some(state) = state_to_save {
                            write_window_state(&app_handle_for_saver, MAIN_WINDOW_STATE_FILE, &state);
                        }
                    }
                });

                let window_for_handler = window.clone();
                let pending_state_for_handler = Arc::clone(&pending_window_state);
                let last_normal_rect = Arc::new(Mutex::new(initial_normal_rect));
                let last_normal_rect_handler = Arc::clone(&last_normal_rect);

                window.on_window_event(move |event| match event {
                    tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_) => {
                        #[cfg(any(windows, target_os = "linux"))]
                        let maximized = window_for_handler.is_maximized().unwrap_or(false);
                        #[cfg(not(any(windows, target_os = "linux")))]
                        let maximized = false;

                        #[cfg(any(windows, target_os = "linux"))]
                        let fullscreen = window_for_handler.is_fullscreen().unwrap_or(false);
                        #[cfg(not(any(windows, target_os = "linux")))]
                        let fullscreen = false;

                        if window_for_handler.is_minimized().unwrap_or(false) {
                            return;
                        }

                        let mut normal = last_normal_rect_handler.lock().unwrap();

                        if !maximized && !fullscreen {
                            let (curr_w, curr_h) = window_for_handler
                                .outer_size()
                                .map(|s| (s.width, s.height))
                                .unwrap_or((0, 0));

                            let event_scale = window_for_handler.scale_factor().unwrap_or(1.0);
                            let min_w = (MAIN_WINDOW_MIN_SIZE.0 * event_scale) as u32;
                            let min_h = (MAIN_WINDOW_MIN_SIZE.1 * event_scale) as u32;

                            let is_maximize_in_progress = window_for_handler
                                .current_monitor()
                                .ok()
                                .flatten()
                                .map(|m| {
                                    let ms = m.size();
                                    curr_w >= ms.width.saturating_sub(20) && curr_h >= ms.height.saturating_sub(20)
                                })
                                .unwrap_or(false);

                            if !is_maximize_in_progress && curr_w >= min_w && curr_h >= min_h {
                                normal.0 = curr_w;
                                normal.1 = curr_h;

                                if let Ok(position) = window_for_handler.outer_position() {
                                    normal.2 = position.x;
                                    normal.3 = position.y;
                                }
                            }
                        }

                        let state = WindowState {
                            width: normal.0,
                            height: normal.1,
                            x: normal.2,
                            y: normal.3,
                            maximized,
                            fullscreen,
                        };

                        *pending_state_for_handler.lock().unwrap() = Some(state);
                    }
                    _ => {}
                });
            }

            Ok(())
        })
        .manage(AppState {
            window_setup_complete: AtomicBool::new(false),
            original_image: Mutex::new(None),
            cached_preview: Mutex::new(None),
            viewer_cached_preview: Mutex::new(None),
            gpu_context: Mutex::new(None),
            gpu_image_cache: Mutex::new(None),
            viewer_gpu_image_cache: Mutex::new(None),
            gpu_processor: Mutex::new(None),
            ai_state: Mutex::new(None),
            ai_init_lock: TokioMutex::new(()),
            active_ai_tasks: Mutex::new(HashMap::new()),
            export_task_token: Arc::new(Mutex::new(None)),
            merge_session: Arc::new(Mutex::new(None)),
            merge_generation: Arc::new(AtomicU64::new(0)),
            lut_cache: Mutex::new(LutCache::new(LUT_CACHE_BUDGET_BYTES)),
            swatch_lut_cache: Mutex::new(LutCache::new(SWATCH_LUT_CACHE_BUDGET_BYTES)),
            pending_open_paths: Mutex::new(Vec::new()),
            open_generation: AtomicUsize::new(0),
            pending_edit_session: Mutex::new(None),
            thumbnail_progress: Mutex::new(ThumbnailProgressTracker { total: 0, completed: 0 }),
            preview_worker_tx: Mutex::new(None),
            analytics_worker_tx: Mutex::new(None),
            analytics_channel: Mutex::new(None),
            mask_cache: Mutex::new(HashMap::new()),
            patch_cache: Mutex::new(HashMap::new()),
            uncropped_source_cache: Mutex::new(HashMap::new()),
            thumbnail_source_cache: Mutex::new(HashMap::new()),
            load_image_generation: Arc::new(AtomicUsize::new(0)),
            image_load_epoch: AtomicUsize::new(0),
            full_warped_cache: Mutex::new(None),
            full_warped_build_lock: Mutex::new(()),
            lazy_mask_source_cache: Mutex::new(None),
            lazy_mask_source_lock: Mutex::new(()),
            wgpu_presented_generation: AtomicUsize::new(usize::MAX),
            base_cache: Mutex::new(None),
            base_build_lock: Mutex::new(()),
            working_cache: Mutex::new(None),
            decoded_image_cache: Mutex::new(DecodedImageCache::new(5)),
            decode_flights: Default::default(),
            image_preloader: Default::default(),
            thumbnail_manager: ThumbnailManager::new(),
            memory_budget: crate::app::memory_budget::MemoryBudget::from_total_ram(0.6),
            metadata_manager: MetadataManager::new(),
            camera_session: Mutex::new(integrations::tethering::CameraSession::new()),
            viewer: Mutex::new(ViewerState {
                background: render::gpu::display::DisplayTransform::default().bg_secondary,
                session: ViewerSession::default(),
            }),
        })
        .manage(video::VideoState::default())
        .manage(crate::video::jobs::JobManager::default())
        .invoke_handler(tauri::generate_handler![
            app_update::app_update_supported,
            app_update::check_app_update,
            app_update::install_app_update,
            render::gpu::fallback::get_gpu_fallbacks,
            render::gpu::fallback::reset_gpu_fallback,
            render::commands::apply_adjustments,
            render::commands::subscribe_analytics,
            render::commands::generate_preview_for_path,
            library::presets::generate_preset_preview,
            render::commands::warp_grid,
            render::commands::generate_uncropped_preview,
            app::logging::get_log_file_path,
            app::logging::frontend_log,
            merge::save_collage,
            merge::start_merge,
            merge::update_merge_preview,
            merge::save_merge,
            merge::discard_merge,
            adjustments::lut_processing::load_and_parse_lut,
            adjustments::lut_processing::list_luts,
            adjustments::lut_processing::import_luts,
            adjustments::lut_processing::remove_lut,
            adjustments::lut_processing::generate_lut_previews,
            library::presets::fetch_community_presets,
            library::presets::generate_all_community_previews,
            library::file_ops::save_temp_file,
            render::commands::get_image_dimensions,
            platform::main_window::frontend_ready,
            platform::haptics::haptic,
            render::commands::update_wgpu_transform,
            render::commands::release_original_preview,
            platform::viewer_window::open_viewer_window,
            platform::viewer_window::close_viewer_window,
            platform::viewer_window::set_viewer_view,
            platform::viewer_window::get_viewer_info,
            platform::viewer_window::get_viewer_frame,
            platform::viewer_window::release_viewer_video,
            render::commands::sample_preview_area,
            platform::android::resolve_android_content_uri_name,
            render::cache_utils::clear_session_caches,
            render::cache_utils::clear_image_caches,
            app::settings::load_settings,
            app::settings::save_settings,
            app::settings::set_ui_scale,
            app::settings::is_tethering_supported,
            app::settings::is_wgpu_renderer_supported,
            app::settings::get_display_status,
            ai::commands::generate_ai_subject_mask,
            ai::commands::precompute_ai_subject_mask,
            ai::commands::generate_ai_foreground_mask,
            ai::commands::generate_ai_sky_mask,
            ai::commands::generate_ai_text_mask,
            ai::commands::generate_ai_face_mask,
            ai::commands::generate_ai_depth_mask,
            ai::commands::check_ai_connector_status,
            ai::commands::test_ai_connector_connection,
            ai::commands::generate_full_image_depth_map,
            ai::commands::generate_relight_normal_map,
            ai::commands::get_depth_preview,
            ai::denoise::clear_ai_denoise_cache,
            ai::upscale::clear_ai_upscale_cache,
            ai::shake_reduction::clear_ai_shake_reduction_cache,
            ai::jobs::get_ai_jobs_status,
            ai::jobs::get_pending_ai_paths,
            ai::jobs::pause_ai_jobs,
            ai::jobs::resume_ai_jobs,
            ai::jobs::discard_ai_jobs,
            ai::jobs::queue_ai_jobs,
            ai::jobs::retry_failed_ai_jobs,
            ai::commands::cancel_ai_task,
            retouch::inpainting::invoke_generative_replace_with_mask_def,
            retouch::inpainting::find_clone_source,
            decode::image_loader::load_image,
            decode::image_loader::is_image_cached,
            decode::image_preload::preload_images,
            export::export_images,
            export::resolve_export_file_stem,
            export::tasks::cancel_export,
            export::size_estimate::estimate_export_sizes,
            export::watermark::load_watermark_preview,
            render::text::system_fonts,
            render::text::font_weights,
            integrations::edit_in::edit_in_app,
            integrations::edit_in::cancel_edit_in_app,
            adjustments::auto_adjust::calculate_auto_adjustments,
            adjustments::white_balance_picker::sample_white_balance,
            adjustments::auto_straighten::calculate_auto_straighten,
            library::sidecars::apply_auto_straighten_to_paths,
            masks::generation::generate_mask_overlay,
            masks::anchor::reanchor_sub_masks,
            masks::anchor::reanchor_relight_lights,
            masks::anchor::anchored_boxes,
            masks::generation::sample_mask_reference,
            library::listing::update_exif_fields,
            library::listing::get_supported_file_types,
            library::listing::read_exif_for_paths,
            library::listing::read_sort_values,
            library::listing::list_images_in_dir,
            library::listing::list_images_recursive,
            library::folders::get_folder_tree,
            library::folders::get_folder_children,
            library::folders::get_pinned_folder_trees,
            library::thumbnails::update_thumbnail_queue,
            library::folders::create_folder,
            library::folders::move_folder,
            library::folders::copy_folder,
            library::folders::delete_folder,
            library::file_ops::copy_files,
            library::file_ops::move_files,
            library::folders::rename_folder,
            library::file_ops::rename_files,
            library::file_ops::duplicate_file,
            library::file_ops::show_in_finder,
            library::file_ops::delete_files_from_disk,
            library::file_ops::delete_files_with_associated,
            library::sidecars::save_metadata_and_update_thumbnail,
            library::sidecars::apply_adjustments_to_paths,
            library::sidecars::load_metadata,
            library::presets::load_presets,
            library::presets::save_presets,
            library::folders::get_or_create_internal_library_root,
            library::sidecars::reset_adjustments_for_paths,
            library::sidecars::apply_auto_lens_correction_to_paths,
            adjustments::develop_defaults::get_default_adjustments,
            library::sidecars::apply_auto_adjustments_to_paths,
            library::presets::handle_import_presets_from_file,
            library::presets::handle_import_legacy_presets_from_file,
            library::presets::handle_import_presets_from_files,
            library::presets::handle_export_presets_to_file,
            library::presets::save_community_preset,
            library::sidecars::clear_all_sidecars,
            library::thumbnails::clear_thumbnail_cache,
            app::storage::get_storage_usage,
            app::storage::clear_ai_maps_cache,
            app::storage::clear_metadata_cache,
            app::storage::clear_immich_cache,
            app::storage::clear_ai_models,
            library::sidecars::set_color_label_for_paths,
            library::sidecars::set_rating_for_paths,
            library::sidecars::set_flag_for_paths,
            library::file_ops::import_files,
            library::sidecars::create_virtual_copy,
            library::albums::get_albums,
            library::albums::album_create,
            library::albums::album_update,
            library::albums::album_delete,
            library::albums::album_restore,
            library::albums::add_to_album,
            library::albums::album_remove,
            library::albums::set_opened_album,
            library::albums::get_album_images,
            library::history::history_list,
            library::history::history_state,
            library::history::history_clear,
            library::history::snapshot_list,
            library::history::snapshot_create,
            library::history::snapshot_from_step,
            library::history::snapshot_rename,
            library::history::snapshot_update,
            library::history::snapshot_delete,
            library::history::snapshot_state,
            library::history::snapshot_to_virtual_copy,
            library::tagging::clear_ai_tags,
            library::tagging::clear_all_tags,
            library::tagging::add_keywords_for_paths,
            library::tagging::remove_keywords_for_paths,
            catalog::background::note_user_activity,
            catalog::folders::library_roots,
            catalog::folders::library_rescan,
            catalog::jobs::library_cancel_job,
            catalog::query::library_query,
            catalog::facets::library_list,
            catalog::facets::library_counts,
            catalog::facets::library_facets,
            catalog::facets::library_facet_kinds,
            catalog::facets::library_complete,
            catalog::keywords::keyword_tree,
            catalog::keywords::keyword_create,
            catalog::keywords::keyword_rename,
            catalog::keywords::keyword_move,
            catalog::keywords::keyword_merge,
            catalog::keywords::keyword_delete,
            catalog::keywords::keyword_restore,
            catalog::keywords::keyword_set_synonyms,
            catalog::keywords::keyword_set_flags,
            catalog::keywords::keyword_export_list,
            catalog::keywords::keyword_import_list,
            catalog::suggest::keyword_suggestions,
            catalog::suggest::keyword_dismiss_suggestion,
            catalog::duplicates::duplicates_find,
            catalog::iptc::set_meta_for_paths,
            catalog::iptc::load_meta_for_paths,
            catalog::importers::apply::import_catalog_preview,
            catalog::importers::apply::import_catalog_apply,
            catalog::importers::linked::linked_sync,
            catalog::importers::linked::unlink_catalog,
            catalog::lrbridge::lr_bridge_status,
            catalog::lrbridge::lr_bridge_install_plugin,
            library::culling::cull_images,
            adjustments::lens_correction::get_lensfun_makers,
            adjustments::lens_correction::get_lensfun_lenses_for_maker,
            adjustments::lens_correction::get_lens_correction_info,
            integrations::tethering::tether_list_cameras,
            integrations::tethering::tether_connect,
            integrations::tethering::tether_get_settings,
            integrations::tethering::tether_set_setting,
            integrations::tethering::tether_capture,
            integrations::tethering::tether_get_preview,
            integrations::tethering::tether_autofocus,
            adjustments::guided_perspective::calculate_guided_perspective,
            integrations::immich::commands::immich_get_api_key,
            integrations::immich::commands::immich_set_api_key,
            integrations::immich::commands::immich_test_connection,
            integrations::immich::commands::immich_list_albums,
            integrations::immich::commands::immich_create_album,
            integrations::immich::commands::immich_get_images,
            integrations::immich::commands::immich_sync_status,
            integrations::immich::commands::immich_flush,
            integrations::immich::commands::immich_prepare_export,
            integrations::immich::commands::immich_remove_from_album,
            integrations::immich::commands::immich_timeline,
            integrations::immich::commands::immich_media_refs,
            integrations::immich::commands::immich_link_media,
            integrations::immich::commands::immich_cancel_download,
            video::commands::video_ffmpeg_version,
            video::encoders::video_encoders,
            video::commands::video_probe,
            video::commands::video_existing_files,
            video::commands::video_seek,
            video::commands::video_filmstrip,
            video::commands::video_waveform,
            video::commands::video_cancel_strip,
            video::beats::video_beats,
            video::audio::video_audio_chunk,
            video::audio::video_duck_curves,
            video::audio::video_item_loudness,
            video::separation::video_separate,
            video::separation::video_separation_status,
            video::captions::video_transcribe,
            video::captions::video_cancel_transcription,
            video::captions::video_speech_model_ready,
            video::captions::video_read_subtitles,
            video::captions::video_write_subtitles,
            video::project_files::video_save_project,
            video::project_files::video_project_saved,
            video::history::video_history_load,
            video::history::video_history_save,
            video::project_files::video_load_project,
            video::project_files::video_recent_projects,
            video::project_files::video_remove_recent_project,
            video::project_files::video_new_project_path,
            video::project_files::video_project_thumbnail_path,
            video::project_files::video_rename_project,
            video::revisions::video_set_project,
            video::playback::video_play,
            video::playback::video_stop,
            video::playback::video_release,
            video::playback::video_update_playback,
            video::playback::video_render_frame,
            video::playback::video_prepare,
            video::playback::video_install_frame,
            video::playback::video_export_frame,
            video::playback::video_sequence_filmstrip,
            video::engine::titles::video_upload_title,
            video::engine::titles::video_missing_titles,
            video::export::video_export,
            video::export::video_cancel_export,
            video::jobs::video_jobs,
            video::jobs::video_cancel_job,
            video::proxy::video_proxy_status,
            video::proxy::video_create_proxies,
            video::proxy::video_clear_cache,
            video::stabilization::video_stabilize,
            video::reframe::video_reframe_analyze,
            video::reframe::video_reframe_status,
            video::reframe::video_reframe_path,
            video::reverse::video_reverse,
            video::reverse::video_reverse_status,
            video::timelapse::video_timelapse_prepare,
            video::timelapse::video_timelapse_status,
            video::tracking::video_track,
            video::tracking::video_track_corners,
            video::geometry::video_geometry,
            video::tracking::video_cancel_track,
            video::ai_masks::video_ai_mask_sequence,
            video::ai_masks::video_ai_masks_ready,
            video::ai_maps::video_clip_maps,
            video::ai_maps::video_clip_maps_stop,
            video::ai_maps::video_prepare_scene,
            video::ai_maps::video_depth_preview,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(#[allow(unused_variables)] |app_handle, event| {
            match event {
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Opened { urls } => open_paths(
                    app_handle,
                    urls.iter()
                        .filter_map(|url| match url.scheme() {
                            "file" => url.to_file_path().ok()?.to_str().map(str::to_string),
                            _ => Some(url.to_string()),
                        })
                        .collect(),
                ),
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    if code == Some(tauri::RESTART_EXIT_CODE) {
                        set_process_exit_code(tauri::RESTART_EXIT_CODE);
                        return;
                    }
                    api.prevent_exit();
                    video::export::cancel_for_exit(app_handle);
                    video::project_files::finish_writes();
                    metadata::xmp::flush_pending();
                    catalog::index::flush();
                    metadata::exif_cache::flush_all_dirty_caches();
                    let code = resolve_exit_code(code, process_exit_code());
                    render::gpu::fallback::abandon_attempt();

                    #[cfg(target_os = "macos")]
                    unsafe { libc::_exit(code); }

                    #[cfg(not(target_os = "macos"))]
                    std::process::exit(code);
                }
                tauri::RunEvent::Exit => {
                    video::export::cancel_for_exit(app_handle);
                    video::project_files::finish_writes();
                    metadata::xmp::flush_pending();
                    catalog::index::flush();
                    metadata::exif_cache::flush_all_dirty_caches();
                    let code = process_exit_code();
                    render::gpu::fallback::abandon_attempt();
                    if code == tauri::RESTART_EXIT_CODE {
                        return;
                    }

                    #[cfg(target_os = "macos")]
                    unsafe { libc::_exit(code); }

                    #[cfg(not(target_os = "macos"))]
                    std::process::exit(code);
                }
                _ => {}
            }
        });
}
