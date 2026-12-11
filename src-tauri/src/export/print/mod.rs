//! Printing = a normal export to a temporary file, handed to the system print
//! dialog (which owns printer, paper, orientation and copies).

// Each platform module provides:
// `pub(super) async fn print(&AppHandle, RgbImage, PrintLayout, Option<u16>, String) -> Result<PrintOutcome, String>`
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

// Page layout helpers are unused on Android, where PrintHelper places the image.
#[cfg_attr(target_os = "android", allow(dead_code))]
const POINTS_PER_MM: f64 = 72.0 / 25.4;

/// Downsample above this; printers can't resolve more and it keeps jobs small.
pub(crate) const MAX_PRINT_PPI: f64 = 600.0;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum PrintFit {
    #[default]
    Fit,
    Fill,
    /// Size from the export DPI, shrunk to fit if needed.
    ActualSize,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct PrintLayout {
    pub fit: PrintFit,
    /// On top of the printer's own minimum margin.
    #[serde(default)]
    pub margin_mm: f32,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PrintOutcome {
    Printed,
    /// Android cannot tell; it always reports `Printed`.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Cancelled,
}

/// In points, relative to the printable area.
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

/// The user's export settings minus everything about files or that the paper decides.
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
    // Android has no usable system temp dir for apps; use the app's cache.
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

#[cfg(test)]
mod tests {
    use super::*;

    const A4: (f64, f64) = (595.0, 842.0);

    fn layout(fit: PrintFit, margin_mm: f32) -> PrintLayout {
        PrintLayout { fit, margin_mm }
    }

    #[test]
    fn fit_shows_whole_image_centered() {
        let p = place_on_page(3000, 2000, A4.0, A4.1, &layout(PrintFit::Fit, 0.0), None).unwrap();
        assert!((p.image.w - A4.0).abs() < 1e-9);
        assert!((p.image.h - A4.0 * 2.0 / 3.0).abs() < 1e-9);
        assert!((p.image.x).abs() < 1e-9);
        assert!((p.image.y - (A4.1 - p.image.h) / 2.0).abs() < 1e-9);
    }

    #[test]
    fn fill_covers_the_area() {
        let p = place_on_page(3000, 2000, A4.0, A4.1, &layout(PrintFit::Fill, 0.0), None).unwrap();
        assert!((p.image.h - A4.1).abs() < 1e-9);
        assert!(p.image.w > A4.0);
        assert_eq!(
            p.clip,
            Rect {
                x: 0.0,
                y: 0.0,
                w: A4.0,
                h: A4.1
            }
        );
    }

    #[test]
    fn actual_size_uses_dpi() {
        // 1500 px at 300 dpi = 5 inches = 360 pt.
        let p = place_on_page(
            1500,
            1500,
            A4.0,
            A4.1,
            &layout(PrintFit::ActualSize, 0.0),
            Some(300),
        )
        .unwrap();
        assert!((p.image.w - 360.0).abs() < 1e-9);
    }

    #[test]
    fn actual_size_shrinks_when_too_big() {
        let p = place_on_page(
            6000,
            4000,
            A4.0,
            A4.1,
            &layout(PrintFit::ActualSize, 0.0),
            Some(96),
        )
        .unwrap();
        assert!((p.image.w - A4.0).abs() < 1e-9);
    }

    #[test]
    fn margins_shrink_the_area() {
        let p = place_on_page(1000, 1000, A4.0, A4.1, &layout(PrintFit::Fit, 10.0), None).unwrap();
        let m = 10.0 * POINTS_PER_MM;
        assert!((p.clip.x - m).abs() < 1e-9);
        assert!((p.image.w - (A4.0 - 2.0 * m)).abs() < 1e-9);
    }

    #[test]
    fn margins_too_big_fail() {
        assert!(
            place_on_page(1000, 1000, A4.0, A4.1, &layout(PrintFit::Fit, 500.0), None).is_none()
        );
    }

    #[test]
    fn pixels_capped_at_max_ppi() {
        // 4 x 6 inch print of a 45 MP image.
        assert_eq!(print_pixel_size(8256, 5504, 432.0, 288.0), (3600, 2400));
        // Small images are never enlarged.
        assert_eq!(print_pixel_size(1200, 800, 432.0, 288.0), (1200, 800));
    }
}
