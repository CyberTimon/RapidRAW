//! Android: hands the image to the system print UI through androidx PrintHelper
//! (`MainActivity.printImage`). Android owns printer, paper, orientation and
//! copies. PrintHelper only offers fit or fill, so Actual size and the extra
//! margin are not available here (the frontend hides them), and it does not
//! report whether the job was printed or cancelled: once the dialog is shown
//! we return `Printed`.

use image::RgbImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use jni::objects::JValue;
use tauri::{AppHandle, Manager};

use super::{PrintFit, PrintLayout, PrintOutcome, TempFile, print_pixel_size, temp_print_path};
use crate::platform::android::map_android_jni_error;

/// Long-edge bound (points) for the bitmap handed to Android: 8 inches at
/// `MAX_PRINT_PPI` = 4800 px, enough for A4/Letter at ~400 ppi while keeping
/// the decoded bitmap (4 bytes per pixel) within the app's Java heap.
const MAX_BITMAP_EDGE_PT: f64 = 8.0 * 72.0;

pub(super) async fn print(
    app_handle: &AppHandle,
    image: RgbImage,
    layout: PrintLayout,
    _dpi: Option<u16>,
    job_name: String,
) -> Result<PrintOutcome, String> {
    let fill = match layout.fit {
        PrintFit::Fill => true,
        PrintFit::Fit | PrintFit::ActualSize => false,
    };

    let file = TempFile(temp_print_path(app_handle));
    let path = file.0.clone();
    tokio::task::spawn_blocking(move || write_png(image, &path))
        .await
        .map_err(|e| format!("Print task failed: {}", e))??;

    let window = app_handle
        .get_webview_window("main")
        .ok_or("Main window not found.")?;
    let path = file.0.to_string_lossy().into_owned();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

    // `exec` runs on the UI thread with the activity, which PrintManager needs.
    window
        .with_webview(move |webview| {
            webview.jni_handle().exec(move |env, activity, _webview| {
                let result = (|| {
                    let path = env
                        .new_string(&path)
                        .map_err(|e| map_android_jni_error(env, e))?;
                    let job_name = env
                        .new_string(&job_name)
                        .map_err(|e| map_android_jni_error(env, e))?;
                    env.call_method(
                        activity,
                        "printImage",
                        "(Ljava/lang/String;Ljava/lang/String;Z)V",
                        &[
                            JValue::Object(&path),
                            JValue::Object(&job_name),
                            JValue::Bool(fill.into()),
                        ],
                    )
                    .map_err(|e| map_android_jni_error(env, e))?;
                    Ok(())
                })();
                let _ = tx.send(result);
            });
        })
        .map_err(|e| format!("Could not reach the app window: {}", e))?;

    // The bitmap is decoded before `printImage` returns, so the file can go.
    rx.await
        .map_err(|_| "The print dialog could not be opened.".to_string())??;
    drop(file);
    Ok(PrintOutcome::Printed)
}

fn write_png(image: RgbImage, path: &std::path::Path) -> Result<(), String> {
    let (w, h) = print_pixel_size(
        image.width(),
        image.height(),
        MAX_BITMAP_EDGE_PT,
        MAX_BITMAP_EDGE_PT,
    );
    let image = if (w, h) == image.dimensions() {
        image
    } else {
        image::imageops::resize(&image, w, h, image::imageops::FilterType::Lanczos3)
    };
    let out =
        std::fs::File::create(path).map_err(|e| format!("Could not create print file: {}", e))?;
    let encoder = PngEncoder::new_with_quality(
        std::io::BufWriter::new(out),
        CompressionType::Fast,
        FilterType::Adaptive,
    );
    image
        .write_with_encoder(encoder)
        .map_err(|e| format!("Could not write print file: {}", e))
}
