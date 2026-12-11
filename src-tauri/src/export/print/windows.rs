//! Windows: the common print dialog (PrintDlgEx) and GDI on the printer DC.

use image::{RgbImage, imageops};
use tauri::{AppHandle, Manager};
use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DEVMODEW, DIB_RGB_COLORS, DM_ORIENTATION, DM_OUT_BUFFER,
    DMORIENT_LANDSCAPE, DMORIENT_PORTRAIT, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES,
    IntersectClipRect, LOGPIXELSX, LOGPIXELSY, SRCCOPY, SetBrushOrgEx, SetStretchBltMode,
    StretchDIBits, VERTRES,
};
use windows::Win32::Graphics::Printing::{
    ClosePrinter, DocumentPropertiesW, GetDefaultPrinterW, OpenPrinterW, PRINTER_HANDLE,
};
use windows::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::UI::Controls::Dialogs::{
    PD_NOCURRENTPAGE, PD_NOPAGENUMS, PD_NOSELECTION, PD_RESULT_PRINT, PD_RETURNDC,
    PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGEXW, PrintDlgExW, START_PAGE_GENERAL,
};
use windows::core::{PCWSTR, PWSTR};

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
    // HWND isn't Send; pass the raw handle to the main thread.
    let owner = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    let (tx, rx) = tokio::sync::oneshot::channel();

    app_handle
        .run_on_main_thread(move || {
            let result = run_dialog(HWND(owner as _), &image, &layout, dpi, &job_name);
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;

    rx.await
        .map_err(|_| "Print dialog closed unexpectedly".to_string())?
}

fn run_dialog(
    owner: HWND,
    image: &RgbImage,
    layout: &PrintLayout,
    dpi: Option<u16>,
    job_name: &str,
) -> Result<PrintOutcome, String> {
    let mut dialog = PRINTDLGEXW {
        lStructSize: std::mem::size_of::<PRINTDLGEXW>() as u32,
        hwndOwner: owner,
        hDevMode: default_devmode(image.width() > image.height()),
        Flags: PD_RETURNDC
            | PD_NOPAGENUMS
            | PD_NOSELECTION
            | PD_NOCURRENTPAGE
            | PD_USEDEVMODECOPIESANDCOLLATE,
        nCopies: 1,
        nStartPage: START_PAGE_GENERAL,
        ..Default::default()
    };
    unsafe { PrintDlgExW(&mut dialog) }.map_err(|e| format!("Print dialog failed: {}", e))?;

    unsafe {
        if !dialog.hDevMode.is_invalid() {
            let _ = GlobalFree(Some(dialog.hDevMode));
        }
        if !dialog.hDevNames.is_invalid() {
            let _ = GlobalFree(Some(dialog.hDevNames));
        }
    }

    let hdc = dialog.hDC;
    if dialog.dwResultAction != PD_RESULT_PRINT {
        if !hdc.is_invalid() {
            unsafe {
                let _ = DeleteDC(hdc);
            }
        }
        return Ok(PrintOutcome::Cancelled);
    }
    if hdc.is_invalid() {
        return Err("The printer did not return a drawing context".to_string());
    }

    let result = print_page(hdc, image, layout, dpi, job_name);
    unsafe {
        let _ = DeleteDC(hdc);
    }
    result.map(|_| PrintOutcome::Printed)
}

fn print_page(
    hdc: HDC,
    image: &RgbImage,
    layout: &PrintLayout,
    dpi: Option<u16>,
    job_name: &str,
) -> Result<(), String> {
    // Printable area in device pixels, and the device's resolution.
    let (dev_w, dev_h, dpi_x, dpi_y) = unsafe {
        (
            GetDeviceCaps(Some(hdc), HORZRES),
            GetDeviceCaps(Some(hdc), VERTRES),
            GetDeviceCaps(Some(hdc), LOGPIXELSX),
            GetDeviceCaps(Some(hdc), LOGPIXELSY),
        )
    };
    if dev_w <= 0 || dev_h <= 0 || dpi_x <= 0 || dpi_y <= 0 {
        return Err("The printer reported an empty page".to_string());
    }
    let (sx, sy) = (f64::from(dpi_x) / 72.0, f64::from(dpi_y) / 72.0);

    let placement = place_on_page(
        image.width(),
        image.height(),
        f64::from(dev_w) / sx,
        f64::from(dev_h) / sy,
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
    let bgr = bgr_rows(pixels);

    let name: Vec<u16> = job_name.encode_utf16().chain(Some(0)).collect();
    let doc = DOCINFOW {
        cbSize: std::mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(name.as_ptr()),
        ..Default::default()
    };

    unsafe {
        if StartDocW(hdc, &doc) <= 0 {
            return Err("Could not start the print job".to_string());
        }
        if StartPage(hdc) <= 0 {
            let _ = EndDoc(hdc);
            return Err("Could not start the page".to_string());
        }

        let px = |v: f64, s: f64| (v * s).round() as i32;
        let clip = placement.clip;
        IntersectClipRect(
            hdc,
            px(clip.x, sx),
            px(clip.y, sy),
            px(clip.x + clip.w, sx),
            px(clip.y + clip.h, sy),
        );
        SetStretchBltMode(hdc, HALFTONE);
        let _ = SetBrushOrgEx(hdc, 0, 0, None);

        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: pw as i32,
                // Negative height: rows are stored top-down.
                biHeight: -(ph as i32),
                biPlanes: 1,
                biBitCount: 24,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let img = placement.image;
        let drawn = StretchDIBits(
            hdc,
            px(img.x, sx),
            px(img.y, sy),
            px(img.w, sx),
            px(img.h, sy),
            0,
            0,
            pw as i32,
            ph as i32,
            Some(bgr.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );

        let page_ok = EndPage(hdc) > 0;
        let doc_ok = EndDoc(hdc) > 0;
        if drawn == 0 {
            return Err("Could not draw the image on the page".to_string());
        }
        if !page_ok || !doc_ok {
            return Err("The printer rejected the page".to_string());
        }
    }
    Ok(())
}

/// The default printer's settings with the orientation preset (landscape for wide photos),
/// as a starting point for the dialog. Null on any failure, which leaves the dialog's defaults.
fn default_devmode(landscape: bool) -> HGLOBAL {
    unsafe {
        let mut len = 0u32;
        let _ = GetDefaultPrinterW(None, &mut len);
        if len == 0 {
            return HGLOBAL::default();
        }
        let mut name = vec![0u16; len as usize];
        if !GetDefaultPrinterW(Some(PWSTR(name.as_mut_ptr())), &mut len).as_bool() {
            return HGLOBAL::default();
        }
        let name = PCWSTR(name.as_ptr());
        let mut printer = PRINTER_HANDLE::default();
        if OpenPrinterW(name, &mut printer, None).is_err() {
            return HGLOBAL::default();
        }

        let mut result = HGLOBAL::default();
        let size = DocumentPropertiesW(None, printer, name, None, None, 0);
        if size > 0
            && let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size as usize)
        {
            let devmode = GlobalLock(mem).cast::<DEVMODEW>();
            if !devmode.is_null()
                && DocumentPropertiesW(None, printer, name, Some(devmode), None, DM_OUT_BUFFER.0)
                    >= 0
            {
                (*devmode).dmFields |= DM_ORIENTATION;
                (*devmode).Anonymous1.Anonymous1.dmOrientation = if landscape {
                    DMORIENT_LANDSCAPE
                } else {
                    DMORIENT_PORTRAIT
                } as i16;
                result = mem;
            }
            let _ = GlobalUnlock(mem);
            if result.is_invalid() {
                let _ = GlobalFree(Some(mem));
            }
        }
        let _ = ClosePrinter(printer);
        result
    }
}

/// GDI wants 24-bit BGR rows padded to 4 bytes.
fn bgr_rows(image: &RgbImage) -> Vec<u8> {
    let (w, h) = image.dimensions();
    let stride = (w as usize * 3).div_ceil(4) * 4;
    let mut data = vec![0u8; stride * h as usize];
    for (y, row) in image.rows().enumerate() {
        let out = &mut data[y * stride..y * stride + w as usize * 3];
        for (pixel, dst) in row.zip(out.as_chunks_mut::<3>().0) {
            let [r, g, b] = pixel.0;
            *dst = [b, g, r];
        }
    }
    data
}
