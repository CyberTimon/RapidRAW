use std::path::PathBuf;

use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager, Runtime, UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "applemap";

const MAX_ZOOM: u32 = 20;
const TILE_POINTS: f64 = 256.0;
const WORLD_POINTS: f64 = 268_435_456.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    z: u32,
    x: u32,
    y: u32,
    dark: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Context {
    x: u32,
    y: u32,
    span: u32,
}

impl Context {
    fn around(tile: Tile) -> Self {
        let n = 1u32 << tile.z;
        let span = n.min(3);
        let start = |i: u32| i.saturating_sub(1).min(n - span);
        Context {
            x: start(tile.x),
            y: start(tile.y),
            span,
        }
    }
}

fn parse_tile(path: &str) -> Option<Tile> {
    let mut parts = path.trim_matches('/').split('/');
    let z = parts.next()?.parse().ok()?;
    let x = parts.next()?.parse().ok()?;
    let last = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let last = last.strip_suffix(".png").unwrap_or(last);
    let (y, dark) = match last.strip_suffix("-dark") {
        Some(y) => (y, true),
        None => (last, false),
    };
    let y = y.parse().ok()?;
    let n = 1u64 << z;
    (z <= MAX_ZOOM && u64::from(x) < n && u64::from(y) < n).then_some(Tile { z, x, y, dark })
}

fn cache_path<R: Runtime>(app: &AppHandle<R>, tile: Tile) -> Option<PathBuf> {
    let dir = app
        .path()
        .app_cache_dir()
        .ok()?
        .join("maps")
        .join("apple")
        .join("v2");
    let theme = if tile.dark { "dark" } else { "light" };
    Some(
        dir.join(theme)
            .join(tile.z.to_string())
            .join(format!("{}_{}.png", tile.x, tile.y)),
    )
}

fn png_response(bytes: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(bytes)
        .unwrap_or_default()
}

fn error_response(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Vec::new())
        .unwrap_or_default()
}

pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let Some(tile) = parse_tile(request.uri().path()) else {
        responder.respond(error_response(StatusCode::NOT_FOUND));
        return;
    };
    let app = ctx.app_handle().clone();
    let cached = cache_path(&app, tile);
    if let Some(bytes) = cached.as_ref().and_then(|path| std::fs::read(path).ok()) {
        responder.respond(png_response(bytes));
        return;
    }
    let started = app.run_on_main_thread(move || {
        native::render(tile, move |result| match result {
            Some(bytes) => {
                if let Some(path) = cached {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(path, &bytes);
                }
                responder.respond(png_response(bytes));
            }
            None => responder.respond(error_response(StatusCode::BAD_GATEWAY)),
        })
    });
    if let Err(e) = started {
        log::error!("Failed to schedule Apple map tile: {}", e);
    }
}

pub fn search(
    query: String,
    near: Option<crate::library::geotag::SearchArea>,
    done: impl FnOnce(Vec<crate::library::geotag::Place>) + 'static,
) {
    native::search(&query, near, done)
}

mod native {
    use super::{Context, TILE_POINTS, Tile, WORLD_POINTS};
    use block2::RcBlock;
    use objc2::AllocAnyThread;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameDarkAqua, NSBitmapImageFileType, NSBitmapImageRep,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSDictionary, NSError, NSSize};
    use objc2_map_kit::{
        MKCoordinateForMapPoint, MKMapPoint, MKMapRect, MKMapSize, MKMapSnapshot,
        MKMapSnapshotOptions, MKMapSnapshotter,
    };

    pub fn render(tile: Tile, done: impl FnOnce(Option<Vec<u8>>) + 'static) {
        let size = WORLD_POINTS / f64::from(1u32 << tile.z);
        let context = Context::around(tile);
        let span = f64::from(context.span);
        let options = unsafe { MKMapSnapshotOptions::new() };
        unsafe {
            options.setMapRect(MKMapRect {
                origin: MKMapPoint {
                    x: f64::from(context.x) * size,
                    y: f64::from(context.y) * size,
                },
                size: MKMapSize {
                    width: size * span,
                    height: size * span,
                },
            });
            options.setSize(NSSize::new(TILE_POINTS * span, TILE_POINTS * span));
            if tile.dark {
                options.setAppearance(
                    NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua).as_deref(),
                );
            }
        }
        let snapshotter =
            unsafe { MKMapSnapshotter::initWithOptions(MKMapSnapshotter::alloc(), &options) };
        let done = std::cell::Cell::new(Some(done));
        let running = std::cell::Cell::new(Some(snapshotter.clone()));
        let handler = RcBlock::new(move |snapshot: *mut MKMapSnapshot, error: *mut NSError| {
            running.take();
            let Some(done) = done.take() else { return };
            if !error.is_null() {
                let message = unsafe { (*error).localizedDescription() };
                log::warn!("Apple map tile failed: {}", message);
            }
            let bytes = unsafe { snapshot.as_ref() }.and_then(|s| crop_png(s, tile));
            done(bytes);
        });
        unsafe { snapshotter.startWithCompletionHandler(RcBlock::as_ptr(&handler)) };
    }

    pub fn search(
        query: &str,
        near: Option<crate::library::geotag::SearchArea>,
        done: impl FnOnce(Vec<crate::library::geotag::Place>) + 'static,
    ) {
        use crate::library::geotag::Place;
        use objc2_core_location::CLLocationCoordinate2D;
        use objc2_foundation::NSString;
        use objc2_map_kit::{
            MKAnnotation, MKCoordinateRegion, MKCoordinateSpan, MKLocalSearch,
            MKLocalSearchRequest, MKLocalSearchResponse,
        };

        let request = unsafe { MKLocalSearchRequest::new() };
        unsafe {
            request.setNaturalLanguageQuery(Some(&NSString::from_str(query)));
            if let Some(area) = near {
                request.setRegion(MKCoordinateRegion {
                    center: CLLocationCoordinate2D {
                        latitude: area.lat,
                        longitude: area.lon,
                    },
                    span: MKCoordinateSpan {
                        latitudeDelta: area.lat_span,
                        longitudeDelta: area.lon_span,
                    },
                });
            }
        }
        let search = unsafe { MKLocalSearch::initWithRequest(MKLocalSearch::alloc(), &request) };
        let done = std::cell::Cell::new(Some(done));
        let running = std::cell::Cell::new(Some(search.clone()));
        let handler = RcBlock::new(
            move |response: *mut MKLocalSearchResponse, _error: *mut NSError| {
                running.take();
                let Some(done) = done.take() else { return };
                let places = unsafe { response.as_ref() }
                    .map(|response| {
                        unsafe { response.mapItems() }
                            .iter()
                            .map(|item| {
                                #[allow(deprecated)]
                                let placemark = unsafe { item.placemark() };
                                let coordinate = unsafe { placemark.coordinate() };
                                let name = unsafe { item.name() }
                                    .map(|n| n.to_string())
                                    .unwrap_or_default();
                                let address = unsafe { placemark.title() }
                                    .map(|t| t.to_string())
                                    .unwrap_or_default();
                                let name = if address.is_empty() || address.starts_with(&name) {
                                    if address.is_empty() { name } else { address }
                                } else {
                                    format!("{name}, {address}")
                                };
                                Place {
                                    name,
                                    lat: coordinate.latitude,
                                    lon: coordinate.longitude,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                done(places);
            },
        );
        unsafe { search.startWithCompletionHandler(RcBlock::as_ptr(&handler)) };
    }

    fn crop_png(snapshot: &MKMapSnapshot, tile: Tile) -> Option<Vec<u8>> {
        let image = unsafe { snapshot.image() };
        let full: Retained<CGImage> = unsafe {
            image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None)
        }?;
        let scale = CGImage::width(Some(&full)) as f64 / image.size().width;
        let size = WORLD_POINTS / f64::from(1u32 << tile.z);
        let corner = |x: u32, y: u32| {
            let coordinate = unsafe {
                MKCoordinateForMapPoint(MKMapPoint {
                    x: f64::from(x) * size,
                    y: f64::from(y) * size,
                })
            };
            let point = unsafe { snapshot.pointForCoordinate(coordinate) };
            CGPoint::new(point.x * scale, point.y * scale)
        };
        let top_left = corner(tile.x, tile.y);
        let bottom_right = corner(tile.x + 1, tile.y + 1);
        let rect = CGRect::new(
            top_left,
            CGSize::new(bottom_right.x - top_left.x, bottom_right.y - top_left.y),
        );
        let center = CGImage::with_image_in_rect(Some(&full), rect)?;
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &center);
        let data = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }?;
        Some(data.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_light_and_dark_tiles() {
        assert_eq!(
            parse_tile("/3/2/5"),
            Some(Tile {
                z: 3,
                x: 2,
                y: 5,
                dark: false
            })
        );
        assert_eq!(
            parse_tile("/3/2/5-dark.png"),
            Some(Tile {
                z: 3,
                x: 2,
                y: 5,
                dark: true
            })
        );
    }

    #[test]
    fn context_stays_inside_the_world() {
        let tile = |z, x, y| Tile {
            z,
            x,
            y,
            dark: false,
        };
        let context = |x, y, span| Context { x, y, span };
        assert_eq!(Context::around(tile(0, 0, 0)), context(0, 0, 1));
        assert_eq!(Context::around(tile(1, 1, 0)), context(0, 0, 2));
        assert_eq!(Context::around(tile(3, 0, 7)), context(0, 5, 3));
        assert_eq!(Context::around(tile(3, 4, 2)), context(3, 1, 3));
    }

    #[test]
    fn rejects_tiles_outside_the_world() {
        assert_eq!(parse_tile("/2/4/0"), None);
        assert_eq!(parse_tile("/21/0/0"), None);
        assert_eq!(parse_tile("/2/1"), None);
        assert_eq!(parse_tile("/2/1/1/1"), None);
    }
}
