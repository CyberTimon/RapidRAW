//! GTK print dialog (CUPS); inside Flatpak GTK uses the print portal itself.

use gtk::cairo;
use gtk::prelude::*;
use image::{RgbImage, imageops};
use tauri::{AppHandle, Manager};

use super::{PrintLayout, PrintOutcome, place_on_page, print_pixel_size};

pub(super) async fn print(
    app_handle: &AppHandle,
    image: RgbImage,
    layout: PrintLayout,
    dpi: Option<u16>,
    job_name: String,
) -> Result<PrintOutcome, String> {
    let window = app_handle
        .get_webview_window("main")
        .ok_or_else(|| "Main window not found".to_string())?;
    let (tx, rx) = tokio::sync::oneshot::channel();

    app_handle
        .run_on_main_thread(move || {
            let result = window
                .gtk_window()
                .map_err(|e| e.to_string())
                .and_then(|parent| run_dialog(&parent, image, layout, dpi, &job_name));
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;

    rx.await
        .map_err(|_| "Print dialog closed unexpectedly".to_string())?
}

fn run_dialog(
    parent: &impl IsA<gtk::Window>,
    image: RgbImage,
    layout: PrintLayout,
    dpi: Option<u16>,
    job_name: &str,
) -> Result<PrintOutcome, String> {
    let operation = gtk::PrintOperation::new();
    operation.set_job_name(job_name);
    operation.set_n_pages(1);
    operation.set_unit(gtk::Unit::Points);
    operation.set_use_full_page(false);
    operation.set_embed_page_setup(true);

    let page_setup = gtk::PageSetup::new();
    page_setup.set_orientation(if image.width() > image.height() {
        gtk::PageOrientation::Landscape
    } else {
        gtk::PageOrientation::Portrait
    });
    operation.set_default_page_setup(Some(&page_setup));

    let draw_error = std::rc::Rc::new(std::cell::RefCell::new(None));
    let draw_error_in_callback = std::rc::Rc::clone(&draw_error);
    operation.connect_draw_page(move |_, context, _| {
        if let Err(e) = draw_page(context, &image, &layout, dpi) {
            log::error!("Print: {}", e);
            *draw_error_in_callback.borrow_mut() = Some(e);
        }
    });

    let result = operation
        .run(gtk::PrintOperationAction::PrintDialog, Some(parent))
        .map_err(|e| format!("Printing failed: {}", e))?;

    if let Some(e) = draw_error.borrow_mut().take() {
        return Err(e);
    }
    match result {
        gtk::PrintOperationResult::Apply => Ok(PrintOutcome::Printed),
        gtk::PrintOperationResult::Cancel => Ok(PrintOutcome::Cancelled),
        gtk::PrintOperationResult::Error => Err("Printing failed".to_string()),
        _ => Ok(PrintOutcome::Printed),
    }
}

fn draw_page(
    context: &gtk::PrintContext,
    image: &RgbImage,
    layout: &PrintLayout,
    dpi: Option<u16>,
) -> Result<(), String> {
    let placement = place_on_page(
        image.width(),
        image.height(),
        context.width(),
        context.height(),
        layout,
        dpi,
    )
    .ok_or("The margins are larger than the paper.")?;

    let (pw, ph) = print_pixel_size(
        image.width(),
        image.height(),
        placement.image.w,
        placement.image.h,
    );
    let resized;
    let pixels = if (pw, ph) == image.dimensions() {
        image
    } else {
        resized = imageops::resize(image, pw, ph, imageops::FilterType::Lanczos3);
        &resized
    };
    let surface = rgb_surface(pixels)?;

    let cr = context
        .cairo_context()
        .ok_or("Printer has no drawing context")?;
    let clip = placement.clip;
    cr.rectangle(clip.x, clip.y, clip.w, clip.h);
    cr.clip();
    cr.translate(placement.image.x, placement.image.y);
    cr.scale(
        placement.image.w / f64::from(pw),
        placement.image.h / f64::from(ph),
    );
    cr.set_source_surface(&surface, 0.0, 0.0)
        .map_err(|e| e.to_string())?;
    cr.source().set_filter(cairo::Filter::Good);
    cr.paint().map_err(|e| e.to_string())
}

/// Cairo's Rgb24 is native-endian xRGB.
fn rgb_surface(image: &RgbImage) -> Result<cairo::ImageSurface, String> {
    let (w, h) = image.dimensions();
    let stride = cairo::Format::Rgb24
        .stride_for_width(w)
        .map_err(|e| e.to_string())? as usize;
    let mut data = vec![0u8; stride * h as usize];
    for (y, row) in image.rows().enumerate() {
        let out = &mut data[y * stride..y * stride + w as usize * 4];
        for (pixel, dst) in row.zip(out.as_chunks_mut::<4>().0) {
            let [r, g, b] = pixel.0;
            let xrgb = 0xff00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            *dst = xrgb.to_ne_bytes();
        }
    }
    cairo::ImageSurface::create_for_data(
        data,
        cairo::Format::Rgb24,
        w as i32,
        h as i32,
        stride as i32,
    )
    .map_err(|e| e.to_string())
}
