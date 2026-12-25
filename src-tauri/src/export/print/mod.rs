#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows as platform;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as platform;

const PRINT_SUPPORTED: bool = cfg!(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
));

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager, State};

use crate::app::state::AppState;
use crate::export::export_images_and_wait;
use crate::export::settings::{
    ConflictAction, DESTINATION_APP_FILE, ExportAdjustmentsMode, ExportSettings,
};
use crate::render::color_space::OutputColorSpace;

#[cfg_attr(target_os = "android", allow(dead_code))]
const POINTS_PER_MM: f64 = 72.0 / 25.4;

pub(crate) const MAX_PRINT_PPI: f64 = 600.0;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum PrintFit {
    #[default]
    Fit,
    Fill,
    ActualSize,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct PrintLayout {
    pub fit: PrintFit,
    #[serde(default)]
    pub margin_mm: f32,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PrintOutcome {
    Printed,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Cancelled,
}

#[cfg_attr(target_os = "android", allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) struct Placement {
    pub image: Rect,
    pub clip: Rect,
}

#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn place_on_page(
    img_w: u32,
    img_h: u32,
    area_w: f64,
    area_h: f64,
    layout: &PrintLayout,
    dpi: Option<u16>,
) -> Option<Placement> {
    let margin = f64::from(layout.margin_mm.max(0.0)) * POINTS_PER_MM;
    let clip = Rect {
        x: margin,
        y: margin,
        w: area_w - 2.0 * margin,
        h: area_h - 2.0 * margin,
    };
    if img_w == 0 || img_h == 0 || clip.w <= 0.0 || clip.h <= 0.0 {
        return None;
    }

    let (iw, ih) = (f64::from(img_w), f64::from(img_h));
    let fit_scale = (clip.w / iw).min(clip.h / ih);
    let scale = match layout.fit {
        PrintFit::Fit => fit_scale,
        PrintFit::Fill => (clip.w / iw).max(clip.h / ih),
        PrintFit::ActualSize => {
            let dpi = f64::from(dpi.filter(|d| *d > 0).unwrap_or(300));
            (72.0 / dpi).min(fit_scale)
        }
    };

    let (w, h) = (iw * scale, ih * scale);
    Some(Placement {
        image: Rect {
            x: clip.x + (clip.w - w) / 2.0,
            y: clip.y + (clip.h - h) / 2.0,
            w,
            h,
        },
        clip,
    })
}

pub(crate) fn print_pixel_size(img_w: u32, img_h: u32, w: f64, h: f64) -> (u32, u32) {
    let max_w = (w / 72.0 * MAX_PRINT_PPI).ceil();
    let max_h = (h / 72.0 * MAX_PRINT_PPI).ceil();
    if f64::from(img_w) <= max_w && f64::from(img_h) <= max_h {
        return (img_w, img_h);
    }
    let factor = (max_w / f64::from(img_w)).min(max_h / f64::from(img_h));
    (
        ((f64::from(img_w) * factor).round() as u32).max(1),
        ((f64::from(img_h) * factor).round() as u32).max(1),
    )
}

fn print_export_settings(mut settings: ExportSettings) -> ExportSettings {
    settings.resize = None;
    settings.pad = None;
    settings.color_space = OutputColorSpace::Srgb;
    settings.hdr = false;
    settings.keep_metadata = false;
    settings.preserve_timestamps = false;
    settings.strip_gps = false;
    settings.filename_template = None;
    settings.export_masks = false;
    settings.preserve_folders = false;
    settings.destination_type = Some(DESTINATION_APP_FILE.to_string());
    settings.subfolder = None;
    settings.on_conflict = Some(ConflictAction::Overwrite);
    settings.export_original = None;
    settings
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.0.exists()
            && let Err(e) = std::fs::remove_file(&self.0)
        {
            log::warn!("Could not delete print file '{}': {}", self.0.display(), e);
        }
    }
}

fn temp_print_path(app_handle: &AppHandle) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let dir = if cfg!(target_os = "android") {
        app_handle
            .path()
            .app_cache_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
    } else {
        std::env::temp_dir()
    };
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!(
        "rapidraw-print-{}-{}.png",
        std::process::id(),
        nanos
    ))
}

#[tauri::command]
pub async fn print_image(
    path: String,
    export_settings: ExportSettings,
    layout: PrintLayout,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<PrintOutcome, String> {
    if !PRINT_SUPPORTED {
        return Err("Printing is not supported on this platform yet.".to_string());
    }

    let dpi = export_settings.dpi;
    let job_name = std::path::Path::new(&crate::library::sidecars::parse_virtual_path(&path).0)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "RapidRAW".to_string());

    let temp = TempFile(temp_print_path(&app_handle));
    export_images_and_wait(
        vec![path],
        temp.0.to_string_lossy().into_owned(),
        true,
        Vec::new(),
        print_export_settings(export_settings),
        "png".to_string(),
        ExportAdjustmentsMode::UseSidecars {
            active_path: current_edit_path,
            active_adjustments: current_edit_adjustments,
        },
        state,
        app_handle.clone(),
    )
    .await?;

    let file = temp.0.clone();
    let image = tokio::task::spawn_blocking(move || {
        image::open(&file)
            .map(|image| image.to_rgb8())
            .map_err(|e| format!("Could not read the rendered image: {}", e))
    })
    .await
    .map_err(|e| format!("Print task failed: {}", e))??;
    drop(temp);

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    ))]
    {
        platform::print(&app_handle, image, layout, dpi, job_name).await
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        let _ = (image, layout, dpi, job_name);
        Err("Printing is not supported on this platform yet.".to_string())
    }
}
