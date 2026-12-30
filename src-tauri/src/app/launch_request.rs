use crate::app::state::AppState;
use crate::decode::formats::is_supported_media_file;
use crate::export::settings::{ConflictAction, OriginalExportOptions, TiffBitDepth};
use crate::render::color_space::OutputColorSpace;
use serde::{Deserialize, Serialize};
use std::cell::LazyCell;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;
use tauri::{Emitter, Manager};

const OPEN_MERGE: Duration = Duration::from_millis(300);
const IMMICH_ASSET_LINK: &str = "rapidraw://immich/asset/";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEditSession {
    pub source: String,
    pub output: String,
    pub format: String,
    pub jpeg_quality: u8,
}

#[derive(Clone, Debug)]
pub struct HeadlessExportSession {
    pub source: String,
    pub output: String,
    pub format: String,
    pub quality: u8,
    pub tiff_bit_depth: TiffBitDepth,
    pub color_space: OutputColorSpace,
    pub hdr: bool,
    pub hdr_headroom: f32,
    pub keep_metadata: bool,
    pub adjustments_override: Option<String>,
    pub export_original: Option<OriginalExportOptions>,
    pub on_conflict: Option<ConflictAction>,
}

#[derive(Clone, Debug)]
pub enum LaunchRequest {
    None,
    OpenFiles(Vec<String>),
    EditSession(ExternalEditSession),
    HeadlessExport(HeadlessExportSession),
    InvalidHeadless(String),
}

static PROCESS_EXIT_CODE: AtomicI32 = AtomicI32::new(0);

pub fn set_process_exit_code(code: i32) {
    PROCESS_EXIT_CODE.store(code, Ordering::SeqCst);
}

pub fn process_exit_code() -> i32 {
    PROCESS_EXIT_CODE.load(Ordering::SeqCst)
}

pub fn resolve_exit_code(requested: Option<i32>, recorded: i32) -> i32 {
    match requested {
        Some(code) if code != 0 => code,
        _ => recorded,
    }
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OpenedFiles {
    pub paths: Vec<String>,
    pub skipped: usize,
    pub immich_asset: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LaunchPayload {
    pub open_with_files: OpenedFiles,
    pub edit_session: Option<ExternalEditSession>,
}

pub fn parse_launch_args(args: &[String]) -> LaunchRequest {
    if args.first().map(|s| s.as_str()) == Some("export") {
        let mut iter = args.iter().skip(1);

        let mut source = String::new();
        let mut output = String::new();
        let mut format = String::from("jpeg");
        let mut quality = 90;
        let mut tiff_bit_depth = TiffBitDepth::default();
        let mut color_space = OutputColorSpace::default();
        let mut hdr = false;
        let mut hdr_headroom = crate::render::hdr::Headroom::DEFAULT_STOPS;
        let mut keep_metadata = false;
        let mut adjustments_override = None;
        let mut export_original = false;
        let mut original_crop = true;
        let mut original_keep_exposure = false;
        let mut on_conflict = None;

        if let Some(src) = iter.next()
            && !src.starts_with('-')
        {
            source = src.clone();
        }

        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--output" => {
                    if let Some(out) = iter.next() {
                        output = out.clone();
                    }
                }
                "--format" => {
                    if let Some(fmt) = iter.next() {
                        format = fmt.clone();
                    }
                }
                "--quality" => {
                    if let Some(q) = iter.next() {
                        quality = q.parse().unwrap_or(90);
                    }
                }
                "--tiff-bit-depth" => {
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --tiff-bit-depth; expected 8 or 16.".to_string(),
                        );
                    };
                    let Ok(value) = value.parse::<u8>() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                            value
                        ));
                    };
                    let Ok(value) = TiffBitDepth::try_from(value) else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                            value
                        ));
                    };
                    tiff_bit_depth = value;
                }
                "--color-space" => {
                    const EXPECTED: &str = "srgb, display-p3, adobe-rgb, prophoto-rgb or rec2020";
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Missing value for --color-space; expected {}.",
                            EXPECTED
                        ));
                    };
                    color_space = match value.to_ascii_lowercase().replace(['-', '_'], "").as_str()
                    {
                        "srgb" => OutputColorSpace::Srgb,
                        "displayp3" | "p3" => OutputColorSpace::DisplayP3,
                        "adobergb" => OutputColorSpace::AdobeRgb,
                        "prophotorgb" | "prophoto" => OutputColorSpace::ProPhotoRgb,
                        "rec2020" => OutputColorSpace::Rec2020,
                        _ => {
                            return LaunchRequest::InvalidHeadless(format!(
                                "Invalid color space '{}'; expected {}.",
                                value, EXPECTED
                            ));
                        }
                    };
                }
                "--hdr" => hdr = true,
                "--hdr-headroom" => {
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(
                            "Missing value for --hdr-headroom; expected stops from 1 to 4."
                                .to_string(),
                        );
                    };
                    let Some(stops) = value
                        .parse::<f32>()
                        .ok()
                        .filter(|stops| (1.0..=4.0).contains(stops))
                    else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Invalid HDR headroom '{}'; expected stops from 1 to 4.",
                            value
                        ));
                    };
                    hdr_headroom = stops;
                }
                "--keep-metadata" => keep_metadata = true,
                "--export-original" => export_original = true,
                "--original-no-crop" => original_crop = false,
                "--original-keep-exposure" => original_keep_exposure = true,
                "--adjustments" => {
                    if let Some(adj) = iter.next() {
                        adjustments_override = Some(adj.clone());
                    }
                }
                "--on-conflict" => {
                    const EXPECTED: &str = "keep-both, overwrite, overwrite-if-changed or skip";
                    let Some(value) = iter.next() else {
                        return LaunchRequest::InvalidHeadless(format!(
                            "Missing value for --on-conflict; expected {}.",
                            EXPECTED
                        ));
                    };
                    on_conflict = Some(
                        match value.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
                            "keepboth" => ConflictAction::CreateUnique,
                            "overwrite" => ConflictAction::Overwrite,
                            "overwriteifchanged" => ConflictAction::OverwriteIfChanged,
                            "skip" => ConflictAction::Skip,
                            _ => {
                                return LaunchRequest::InvalidHeadless(format!(
                                    "Invalid conflict action '{}'; expected {}.",
                                    value, EXPECTED
                                ));
                            }
                        },
                    );
                }
                _ => {}
            }
        }

        return LaunchRequest::HeadlessExport(HeadlessExportSession {
            source,
            output,
            format,
            quality,
            tiff_bit_depth,
            color_space,
            hdr,
            hdr_headroom,
            keep_metadata,
            adjustments_override,
            export_original: export_original.then_some(OriginalExportOptions {
                crop: original_crop,
                keep_exposure: original_keep_exposure,
            }),
            on_conflict,
        });
    }

    let mut edit: Option<String> = None;
    let mut output: Option<String> = None;
    let mut format: Option<String> = None;
    let mut quality: Option<u8> = None;
    let mut plain: Vec<String> = Vec::new();

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--edit" => edit = iter.next().cloned(),
            "--output" => output = iter.next().cloned(),
            "--format" => format = iter.next().cloned(),
            "--quality" => quality = iter.next().and_then(|q| q.parse().ok()),
            s if !s.starts_with('-') => plain.push(s.to_string()),
            _ => {}
        }
    }

    match (edit, output) {
        (Some(source), Some(output)) => {
            let format = format.unwrap_or_else(|| {
                std::path::Path::new(&output)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_else(|| "jpg".to_string())
            });
            let format = match format.as_str() {
                "tif" => "tiff".to_string(),
                _ => format,
            };
            LaunchRequest::EditSession(ExternalEditSession {
                source,
                output,
                format,
                jpeg_quality: quality.unwrap_or(90),
            })
        }
        (Some(source), None) => LaunchRequest::OpenFiles(vec![source]),
        _ if plain.is_empty() => LaunchRequest::None,
        _ => LaunchRequest::OpenFiles(plain),
    }
}

fn linked_immich_asset(link: &str) -> Option<String> {
    let id = link.strip_prefix(IMMICH_ASSET_LINK)?.trim_end_matches('/');
    uuid::Uuid::parse_str(id).ok().map(|id| id.to_string())
}

pub fn resolve_gui_launch_paths(request: LaunchRequest, cwd: &Path) -> LaunchRequest {
    let resolve = |path: String| {
        if path.is_empty()
            || linked_immich_asset(&path).is_some()
            || Path::new(&path).is_absolute()
            || !cwd.is_absolute()
        {
            return path;
        }
        let joined = cwd.join(&path);
        std::path::absolute(&joined)
            .unwrap_or(joined)
            .to_string_lossy()
            .into_owned()
    };
    match request {
        LaunchRequest::OpenFiles(paths) => {
            LaunchRequest::OpenFiles(paths.into_iter().map(resolve).collect())
        }
        LaunchRequest::EditSession(mut session) => {
            session.source = resolve(session.source);
            LaunchRequest::EditSession(session)
        }
        other => other,
    }
}

pub fn emit_launch_request(app_handle: &tauri::AppHandle, request: LaunchRequest) {
    match request {
        LaunchRequest::EditSession(session) => {
            if let Err(e) = app_handle.emit("external-edit-session", &session) {
                log::error!("Failed to emit external-edit-session event: {}", e);
            }
        }
        LaunchRequest::OpenFiles(paths) => open_paths(app_handle, paths),
        LaunchRequest::HeadlessExport(_) => {
            cli_println!(
                "Error: Headless export cannot be attached to an already running GUI instance."
            );
        }
        LaunchRequest::InvalidHeadless(error) => {
            log::error!("Invalid headless export request: {}", error);
        }
        LaunchRequest::None => {}
    }
}

pub fn open_paths(app_handle: &tauri::AppHandle, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let state = app_handle.state::<AppState>();
    let mut pending = state.pending_open_paths.lock().unwrap();
    pending.extend(paths);
    let generation = state.open_generation.fetch_add(1, Ordering::Relaxed) + 1;
    let ready = state.window_setup_complete.load(Ordering::Relaxed);
    drop(pending);
    if ready {
        let app_handle = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(OPEN_MERGE).await;
            let state = app_handle.state::<AppState>();
            if state.open_generation.load(Ordering::Relaxed) != generation {
                return;
            }
            let opened = take_opened(&state);
            if opened.paths.is_empty() && opened.skipped == 0 && opened.immich_asset.is_none() {
                return;
            }
            if let Some(window) = app_handle.get_webview_window("main") {
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
            if let Err(e) = app_handle.emit("open-with-files", &opened) {
                log::error!("Failed to emit open-with-files event: {}", e);
            }
        });
    }
}

pub fn take_opened(state: &AppState) -> OpenedFiles {
    let mut requested = std::mem::take(&mut *state.pending_open_paths.lock().unwrap());
    let immich_asset = requested
        .iter()
        .rev()
        .find_map(|path| linked_immich_asset(path));
    requested.retain(|path| linked_immich_asset(path).is_none());
    let videos_supported = LazyCell::new(|| crate::video::libav::get().is_some());
    let mut seen = HashSet::new();
    let unique: Vec<String> = requested
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect();
    let total = unique.len();
    let paths: Vec<String> = unique
        .into_iter()
        .filter(|path| {
            Path::new(path).is_file() && is_supported_media_file(path, || *videos_supported)
        })
        .collect();
    OpenedFiles {
        skipped: total - paths.len(),
        paths,
        immich_asset,
    }
}
