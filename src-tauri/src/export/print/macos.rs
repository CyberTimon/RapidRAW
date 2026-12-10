//! AppKit print panel (NSPrintOperation); it also offers preview and Save as PDF.

use std::cell::RefCell;
use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbImage, imageops};
use objc2::rc::Retained;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSBezierPath, NSCompositingOperation, NSGraphicsContext, NSImage, NSImageInterpolation,
    NSPaperOrientation, NSPrintInfo, NSPrintOperation, NSPrintPanelOptions,
    NSPrintingPaginationMode, NSView,
};
use objc2_foundation::{NSCopying, NSData, NSInteger, NSPoint, NSRange, NSRect, NSSize, NSString};
use tauri::AppHandle;

use super::{PrintLayout, PrintOutcome, Rect, place_on_page, print_pixel_size};

pub(super) async fn print(
    app_handle: &AppHandle,
    image: RgbImage,
    layout: PrintLayout,
    dpi: Option<u16>,
    job_name: String,
) -> Result<PrintOutcome, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();

    app_handle
        .run_on_main_thread(move || {
            let result = match MainThreadMarker::new() {
                Some(mtm) => run_dialog(mtm, image, layout, dpi, &job_name),
                None => Err("Print dialog must run on the main thread".to_string()),
            };
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;

    rx.await
        .map_err(|_| "Print dialog closed unexpectedly".to_string())?
}

fn run_dialog(
    mtm: MainThreadMarker,
    image: RgbImage,
    layout: PrintLayout,
    dpi: Option<u16>,
    job_name: &str,
) -> Result<PrintOutcome, String> {
    // A copy keeps the user's last printer and paper without changing the app-wide default.
    let info: Retained<NSPrintInfo> = NSPrintInfo::sharedPrintInfo().copy();
    info.setOrientation(if image.width() > image.height() {
        NSPaperOrientation::Landscape
    } else {
        NSPaperOrientation::Portrait
    });
    // The view covers the whole sheet; placement inside the printable area is ours.
    info.setLeftMargin(0.0);
    info.setRightMargin(0.0);
    info.setTopMargin(0.0);
    info.setBottomMargin(0.0);
    info.setHorizontalPagination(NSPrintingPaginationMode::Clip);
    info.setVerticalPagination(NSPrintingPaginationMode::Clip);
    info.setHorizontallyCentered(false);
    info.setVerticallyCentered(false);

    let view = PrintView::new(mtm, image, layout, dpi, info.paperSize());
    let operation = NSPrintOperation::printOperationWithView_printInfo(&view, &info);
    operation.setJobTitle(Some(&NSString::from_str(job_name)));
    operation.setShowsPrintPanel(true);
    operation.setShowsProgressPanel(true);
    operation.printPanel().setOptions(
        NSPrintPanelOptions::ShowsCopies
            | NSPrintPanelOptions::ShowsPaperSize
            | NSPrintPanelOptions::ShowsOrientation
            | NSPrintPanelOptions::ShowsPreview,
    );

    let printed = operation.runOperation();

    if let Some(e) = view.ivars().error.borrow_mut().take() {
        return Err(e);
    }
    Ok(if printed {
        PrintOutcome::Printed
    } else {
        PrintOutcome::Cancelled
    })
}

/// Pixel size it was rendered at, and the image.
type CachedImage = ((u32, u32), Retained<NSImage>);

struct Ivars {
    image: RgbImage,
    layout: PrintLayout,
    dpi: Option<u16>,
    /// The preview and the real job draw at the same size, so encode once.
    cache: RefCell<Option<CachedImage>>,
    error: RefCell<Option<String>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "RapidRAWPrintView"]
    #[ivars = Ivars]
    struct PrintView;

    impl PrintView {
        /// One page, sized to the paper chosen in the panel.
        #[unsafe(method(knowsPageRange:))]
        fn knows_page_range(&self, range: *mut NSRange) -> bool {
            if let Some(operation) = NSPrintOperation::currentOperation(self.mtm()) {
                self.setFrameSize(operation.printInfo().paperSize());
            }
            if !range.is_null() {
                // SAFETY: AppKit passes a valid NSRange out-pointer.
                unsafe { *range = NSRange::new(1, 1) };
            }
            true
        }

        #[unsafe(method(rectForPage:))]
        fn rect_for_page(&self, _page: NSInteger) -> NSRect {
            self.bounds()
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            if let Err(e) = self.draw_page() {
                log::error!("Print: {}", e);
                *self.ivars().error.borrow_mut() = Some(e);
            }
        }
    }
);

impl PrintView {
    fn new(
        mtm: MainThreadMarker,
        image: RgbImage,
        layout: PrintLayout,
        dpi: Option<u16>,
        paper: NSSize,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            image,
            layout,
            dpi,
            cache: RefCell::new(None),
            error: RefCell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: NSRect::new(NSPoint::ZERO, paper)] }
    }

    fn draw_page(&self) -> Result<(), String> {
        let operation =
            NSPrintOperation::currentOperation(self.mtm()).ok_or("No print operation running")?;
        // In view coordinates: the view is the sheet, origin bottom-left.
        let area = operation.printInfo().imageablePageBounds();
        let ivars = self.ivars();
        let (img_w, img_h) = ivars.image.dimensions();

        let placement = place_on_page(
            img_w,
            img_h,
            area.size.width,
            area.size.height,
            &ivars.layout,
            ivars.dpi,
        )
        .ok_or("The margins are larger than the paper.")?;

        let size = print_pixel_size(img_w, img_h, placement.image.w, placement.image.h);
        let ns_image = self.image_at(size)?;

        // place_on_page measures from the top-left of the printable area.
        let to_view = |r: Rect| {
            NSRect::new(
                NSPoint::new(
                    area.origin.x + r.x,
                    area.origin.y + area.size.height - r.y - r.h,
                ),
                NSSize::new(r.w, r.h),
            )
        };

        if let Some(context) = NSGraphicsContext::currentContext() {
            context.setImageInterpolation(NSImageInterpolation::High);
        }
        NSBezierPath::clipRect(to_view(placement.clip));
        ns_image.drawInRect_fromRect_operation_fraction(
            to_view(placement.image),
            NSRect::ZERO,
            NSCompositingOperation::Copy,
            1.0,
        );
        Ok(())
    }

    fn image_at(&self, size: (u32, u32)) -> Result<Retained<NSImage>, String> {
        let ivars = self.ivars();
        if let Some((cached_size, image)) = ivars.cache.borrow().as_ref()
            && *cached_size == size
        {
            return Ok(image.clone());
        }

        let resized;
        let pixels = if size == ivars.image.dimensions() {
            &ivars.image
        } else {
            resized =
                imageops::resize(&ivars.image, size.0, size.1, imageops::FilterType::Lanczos3);
            &resized
        };
        let mut tiff = Vec::new();
        DynamicImage::ImageRgb8(pixels.clone())
            .write_to(&mut Cursor::new(&mut tiff), ImageFormat::Tiff)
            .map_err(|e| format!("Could not prepare the image for printing: {}", e))?;
        let data = NSData::with_bytes(&tiff);
        let image = NSImage::initWithData(NSImage::alloc(), &data)
            .ok_or("Could not prepare the image for printing")?;

        *ivars.cache.borrow_mut() = Some((size, image.clone()));
        Ok(image)
    }
}
