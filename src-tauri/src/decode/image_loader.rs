use crate::adjustments::capture_sharpening::Capture;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, LoadedImage};
use crate::decode::as_shot;
use crate::decode::avif::ContainerColor;
use crate::decode::baseline_exposure::is_nikon_adobe_rgb;
use crate::decode::formats::{is_raw_file, is_video_file};
use crate::decode::hdr_source::{self, GainMap, HdrTransfer};
use crate::decode::white_balance::WhiteBalance;

use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::{exif_processing, sidecar};
use crate::render::adjustment_utils::{CAMERA_MATCH_KEY, base_look};
use crate::render::cache_utils::{
    DecodeFingerprint, FlightRole, SharedDecode, clear_source_caches,
};
use crate::render::color_space::{
    OutputColorSpace, fit_gamut, srgb_decode, srgb_encode, srgb_to_working, srgb_transfer,
    working_profile,
};
use crate::render::geometry::apply_orientation;
use crate::render::hdr::Headroom;
use crate::render::image_processing::{
    apply_working_display_to_srgb, downscale_f32_image_if_needed,
};
use crate::render::options::resolve_render_options;
use anyhow::{Context, Result, anyhow};
use exif::{Reader as ExifReader, Tag};
use glam::{DMat3, Mat3, Vec3};
use image::{
    DynamicImage, GenericImageView, ImageBuffer, ImageDecoder, ImageReader, Luma, Rgb32FImage,
};
use moxcms::{
    CicpColorPrimaries, CmsError, ColorProfile, DataColorSpace, Layout, RenderingIntent,
    ToneReprCurve, TransformF32Executor, TransformOptions,
};
use rawler::Orientation;
use rayon::prelude::*;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use tauri::Manager;

pub const UNCALIBRATED: u16 = 0xFFFF;

#[derive(serde::Serialize)]
pub struct LoadImageResult {
    pub width: u32,
    pub height: u32,
    pub metadata: ImageMetadata,
    pub exif: HashMap<String, String>,
    pub is_raw: bool,
    pub as_shot_white_balance: WhiteBalance,
    pub has_camera_match: bool,
    pub is_embedded_preview: bool,
}

pub fn load_and_prepare(
    bytes: &[u8],
    path: &str,
    adjustments: &Value,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, f32)> {
    let base_image = if is_video_file(path) {
        crate::video::poster_frame(Path::new(path), adjustments["video"]["thumbnail"].as_f64())
            .map_err(|e| anyhow!(e))?
    } else {
        let match_camera = adjustments[CAMERA_MATCH_KEY] == true;
        load_base_image(
            bytes,
            path,
            use_fast_raw_dev,
            match_camera,
            settings,
            cancel_token,
        )?
    };
    let (base_w, base_h) = base_image.dimensions();
    let decode_scale = if use_fast_raw_dev && is_raw_file(path) {
        crate::decode::raw_processing::get_fast_demosaic_scale_factor(bytes, base_w, base_h)
    } else {
        1.0
    };
    let prepared = match prepare_base_image(&base_image, path, adjustments) {
        Cow::Owned(img) => Some(img),
        Cow::Borrowed(_) => None,
    };
    let scale = prepared.as_ref().map_or(1.0, |img| {
        crate::ai::upscale::scale_between(&base_image, img)
    });
    Ok((prepared.unwrap_or(base_image), scale * decode_scale))
}

pub fn prepare_base_image<'a>(
    base_image: &'a DynamicImage,
    path: &str,
    adjustments: &Value,
) -> Cow<'a, DynamicImage> {
    let staged = if is_video_file(path) {
        Cow::Borrowed(base_image)
    } else {
        let (input, steadied) = match crate::ai::shake_reduction::apply_shake_reduction(
            base_image,
            path,
            adjustments,
        ) {
            Cow::Borrowed(base) => (Cow::Borrowed(base), false),
            steadied => (steadied, true),
        };
        match crate::adjustments::capture_sharpening::apply(input, path, steadied) {
            Cow::Borrowed(base) => apply_ai_bases(base, path, adjustments, steadied),
            Cow::Owned(sharpened) => {
                let staged = match apply_ai_bases(&sharpened, path, adjustments, steadied) {
                    Cow::Owned(image) => Some(image),
                    Cow::Borrowed(_) => None,
                };
                Cow::Owned(staged.unwrap_or(sharpened))
            }
        }
    };
    crate::adjustments::negative_conversion::apply_negative_conversion(
        staged,
        is_raw_file(path),
        adjustments,
    )
}

fn apply_ai_bases<'a>(
    base: &'a DynamicImage,
    path: &str,
    adjustments: &Value,
    steady: bool,
) -> Cow<'a, DynamicImage> {
    let denoised = crate::ai::denoise::apply_ai_denoise(base, path, adjustments, steady);
    crate::ai::upscale::apply_ai_upscale(base, denoised, path, adjustments, steady)
}

pub fn load_base_image_from_bytes(
    bytes: &[u8],
    path: &str,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<DynamicImage> {
    load_base_image(bytes, path, use_fast_raw_dev, true, settings, cancel_token)
}

fn load_base_image(
    bytes: &[u8],
    path_for_ext_check: &str,
    use_fast_raw_dev: bool,
    match_camera: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<DynamicImage> {
    let (image, capture) = decode_base_image(
        bytes,
        path_for_ext_check,
        use_fast_raw_dev,
        match_camera,
        settings,
        cancel_token,
    )?;
    if !use_fast_raw_dev {
        crate::adjustments::capture_sharpening::remember(
            path_for_ext_check,
            image.dimensions(),
            capture,
            settings,
        );
    }
    Ok(image)
}

fn decode_base_image(
    bytes: &[u8],
    path_for_ext_check: &str,
    use_fast_raw_dev: bool,
    match_camera: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, Option<Capture>)> {
    let highlight_compression = settings.raw_highlight_compression.unwrap_or(2.5);
    let color_nr_amount = settings
        .raw_preprocessing_color_nr
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    let apply_to_non_raws = settings.apply_preprocessing_to_non_raws.unwrap_or(false);
    let remove_hot_pixels = settings.remove_hot_pixels.unwrap_or(true);

    if is_video_file(path_for_ext_check) {
        return crate::video::poster_frame(Path::new(path_for_ext_check), None)
            .map(|image| (image, None))
            .map_err(|e| anyhow!(e));
    }

    crate::metadata::sidecar::persist_exif_if_missing(
        Path::new(path_for_ext_check),
        path_for_ext_check,
        bytes,
    );

    let record_embedded_preview = |used: bool| {
        if !use_fast_raw_dev {
            set_embedded_preview(path_for_ext_check, used);
        }
    };

    if is_raw_file(path_for_ext_check)
        && !use_fast_raw_dev
        && settings.use_apple_raw9.unwrap_or(false)
    {
        if let Some((tracker, generation)) = &cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }

        match crate::decode::apple_raw::develop_raw9(bytes, path_for_ext_check) {
            Ok(image) => {
                record_embedded_preview(false);
                if match_camera && !as_shot::has_camera_match(path_for_ext_check) {
                    let camera_match = crate::decode::raw_processing::read_camera_match(bytes);
                    as_shot::record_camera_match(path_for_ext_check, bytes, camera_match);
                }
                return Ok((image, None));
            }
            Err(e) => log::warn!(
                "Apple RAW 9 unavailable for '{}', falling back to rawler: {}",
                path_for_ext_check,
                e
            ),
        }
    }

    if is_raw_file(path_for_ext_check) {
        let is_matched = as_shot::has_camera_match(path_for_ext_check);
        let embedded_preview = || {
            let preview = embedded_preview_instead(bytes, path_for_ext_check)?;
            record_embedded_preview(true);
            as_shot::record_camera_match(path_for_ext_check, bytes, None);
            Some((preview, None))
        };
        match panic::catch_unwind(move || {
            crate::decode::raw_processing::develop_raw_image(
                bytes,
                use_fast_raw_dev,
                highlight_compression,
                color_nr_amount,
                remove_hot_pixels,
                match_camera && !is_matched,
                cancel_token,
            )
        }) {
            Ok(Ok(developed)) => {
                record_embedded_preview(false);
                if !is_matched {
                    as_shot::record_camera_match(path_for_ext_check, bytes, developed.camera_match);
                }
                Ok((developed.image, Some(developed.capture)))
            }
            Ok(Err(e)) => {
                let classified = classify_raw_develop_error(path_for_ext_check, e);

                if classified.to_string().contains("Load cancelled") {
                    return Err(classified);
                }

                log::warn!(
                    "Error developing RAW file '{}': {}",
                    path_for_ext_check,
                    classified
                );
                embedded_preview().ok_or(classified)
            }
            Err(_) => {
                log::error!("Panic while processing RAW file: {}", path_for_ext_check);
                embedded_preview()
                    .ok_or_else(|| anyhow!("Failed to process RAW file: {}", path_for_ext_check))
            }
        }
    } else {
        let (image, linear_peak) = load_image_with_orientation(bytes, cancel_token)?;
        if let Some(peak) = linear_peak {
            crate::decode::as_shot::record_source_peak(path_for_ext_check, peak);
        }
        let image = if apply_to_non_raws && !use_fast_raw_dev {
            crate::decode::develop::enhance(image, color_nr_amount)
        } else {
            image
        };
        Ok((image, None))
    }
}

fn classify_raw_develop_error(path: &str, err: anyhow::Error) -> anyhow::Error {
    let error_text = err.to_string();
    let lowered = error_text.to_ascii_lowercase();
    let unsupported_compression =
        lowered.contains("nef compression") && lowered.contains("not supported");

    if unsupported_compression {
        return anyhow!(
            "Unsupported RAW compression format for '{}'. Original error: {}",
            path,
            error_text
        );
    }

    err
}

fn largest_tiff_jpeg_preview(buf: &[u8]) -> Option<DynamicImage> {
    let le = match buf.get(..4)? {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u64> {
        let b: [u8; 2] = buf.get(o..o + 2)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        } as u64)
    };
    let rd32 = |o: usize| -> Option<u64> {
        let b: [u8; 4] = buf.get(o..o + 4)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as u64)
    };

    let mut candidates: Vec<(u64, u64)> = Vec::new();
    let mut queue: Vec<u64> = vec![rd32(4)?];
    let mut seen = HashMap::new();

    while let Some(ifd) = queue.pop() {
        if seen.insert(ifd, ()).is_some() || seen.len() > 64 {
            continue;
        }
        let Some(n) = rd16(ifd as usize) else {
            continue;
        };

        let mut compression: u64 = 0;
        let mut strip: Option<(u64, u64)> = None;
        let mut old_jpeg: Option<(u64, u64)> = None;

        for i in 0..n {
            let e = ifd as usize + 2 + (i as usize) * 12;
            let (Some(tag), Some(count), Some(val)) = (rd16(e), rd32(e + 4), rd32(e + 8)) else {
                continue;
            };
            match tag {
                259 => compression = val,
                273 if count == 1 => strip = Some((val, strip.map_or(0, |s| s.1))),
                279 if count == 1 => strip = strip.map(|s| (s.0, val)).or(Some((0, val))),
                513 => old_jpeg = Some((val, old_jpeg.map_or(0, |s| s.1))),
                514 => old_jpeg = old_jpeg.map(|s| (s.0, val)).or(Some((0, val))),
                330 => {
                    if count == 1 {
                        queue.push(val);
                    } else {
                        for j in 0..count.min(8) {
                            if let Some(p) = rd32(val as usize + (j as usize) * 4) {
                                queue.push(p);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if matches!(compression, 6 | 7)
            && let Some(s) = strip
        {
            candidates.push(s);
        }
        if let Some(oj) = old_jpeg {
            candidates.push(oj);
        }
        if let Some(next) = rd32(ifd as usize + 2 + (n as usize) * 12)
            && next != 0
        {
            queue.push(next);
        }
    }

    candidates.sort_by_key(|&(_, len)| std::cmp::Reverse(len));

    for (off, len) in candidates {
        if let Some(bytes) = buf.get(off as usize..(off + len) as usize)
            && let Ok(img) = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        {
            return Some(img);
        }
    }

    None
}

fn tiff_embedded_preview(bytes: &[u8]) -> Option<DynamicImage> {
    let img = largest_tiff_jpeg_preview(bytes)?;
    let Some(exif) = exif_processing::read_exif(bytes) else {
        return Some(img);
    };
    let img = preview_to_srgb(img, &exif, bytes);
    Some(match exif_orientation(Some(&exif)) {
        Some(orientation) => apply_orientation(img, orientation),
        None => img,
    })
}

fn preview_to_srgb(preview: DynamicImage, exif: &exif::Exif, file_bytes: &[u8]) -> DynamicImage {
    const DNG_VERSION: Tag = Tag(exif::Context::Tiff, 50706);
    let is_dng = exif.get_field(DNG_VERSION, exif::In::PRIMARY).is_some();
    let is_nikon = exif
        .get_field(Tag::Make, exif::In::PRIMARY)
        .is_some_and(|make| make.display_value().to_string().contains("NIKON"));
    let is_adobe_rgb = is_uncalibrated(exif) || is_nikon && is_nikon_adobe_rgb(file_bytes);
    if is_dng || !is_adobe_rgb {
        return preview;
    }
    adobe_rgb_to_srgb(preview)
}

pub fn adobe_rgb_to_srgb(image: DynamicImage) -> DynamicImage {
    let to_linear_srgb = OutputColorSpace::AdobeRgb.linear_srgb_decoder();
    let mut rgb = image.into_rgb8();
    rgb.as_chunks_mut::<3>().0.par_iter_mut().for_each(|pixel| {
        *pixel =
            to_linear_srgb(*pixel).map(|c| (srgb_encode(c.clamp(0.0, 1.0)) * 255.0).round() as u8);
    });
    DynamicImage::ImageRgb8(rgb)
}

fn find_embedded_jpeg<'a>(
    exif: &'a exif::Exif,
    file_bytes: &'a [u8],
    ifd: exif::In,
) -> Option<&'a [u8]> {
    let offset = exif
        .get_field(Tag::JPEGInterchangeFormat, ifd)?
        .value
        .get_uint(0)? as usize;
    let len = exif
        .get_field(Tag::JPEGInterchangeFormatLength, ifd)?
        .value
        .get_uint(0)? as usize;
    let tiff = if exif_processing::is_tiff(file_bytes) {
        file_bytes
    } else {
        exif.buf()
    };
    tiff.get(offset..offset + len)
}

fn exif_embedded_preview(exif: &exif::Exif, file_bytes: &[u8]) -> Option<DynamicImage> {
    let (jpeg_bytes, ifd) = find_embedded_jpeg(exif, file_bytes, exif::In::PRIMARY)
        .map(|b| (b, exif::In::PRIMARY))
        .or_else(|| {
            find_embedded_jpeg(exif, file_bytes, exif::In::THUMBNAIL)
                .map(|b| (b, exif::In::THUMBNAIL))
        })?;

    let img = image::load_from_memory_with_format(jpeg_bytes, image::ImageFormat::Jpeg).ok()?;

    let orientation = exif
        .get_field(Tag::Orientation, ifd)
        .and_then(|f| f.value.get_uint(0))
        .and_then(|orientation| Orientation::from_u16(orientation as u16))
        .unwrap_or(Orientation::Normal);

    Some(apply_orientation(
        preview_to_srgb(img, exif, file_bytes),
        orientation,
    ))
}

pub fn embedded_raw_preview(bytes: &[u8], path: &str, min_size: u32) -> Option<DynamicImage> {
    let large_enough = |preview: &DynamicImage| preview.width().max(preview.height()) >= min_size;

    match exif_processing::read_exif(bytes) {
        Some(exif) => exif_embedded_preview(&exif, bytes)
            .filter(large_enough)
            .or_else(|| tiff_embedded_preview(bytes).filter(large_enough)),
        None => safe_embedded_preview_fallback(bytes, path, min_size).filter(large_enough),
    }
}

fn embedded_preview_fallback(bytes: &[u8], min_size: u32) -> Option<DynamicImage> {
    tiff_embedded_preview(bytes)
        .or_else(|| crate::decode::raw_processing::extract_embedded_preview(bytes, min_size))
}

fn safe_embedded_preview_fallback(bytes: &[u8], path: &str, min_size: u32) -> Option<DynamicImage> {
    match panic::catch_unwind(panic::AssertUnwindSafe(|| {
        embedded_preview_fallback(bytes, min_size)
    })) {
        Ok(preview) => preview,
        Err(_) => {
            log::warn!("Embedded RAW preview extraction panicked for '{}'", path);
            None
        }
    }
}

fn embedded_preview_paths() -> &'static Mutex<HashSet<String>> {
    static PATHS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn set_embedded_preview(path: &str, used: bool) {
    let mut paths = embedded_preview_paths()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if used {
        paths.insert(path.to_string());
    } else {
        paths.remove(path);
    }
}

pub fn is_embedded_preview(path: &str) -> bool {
    embedded_preview_paths()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(path)
}

fn embedded_preview_instead(bytes: &[u8], path: &str) -> Option<DynamicImage> {
    let preview = safe_embedded_preview_fallback(bytes, path, u32::MAX)?;
    log::warn!(
        "Using embedded preview fallback for '{}' ({}x{})",
        path,
        preview.width(),
        preview.height()
    );
    Some(linearize_embedded_preview(preview))
}

fn linearize_embedded_preview(preview: DynamicImage) -> DynamicImage {
    const PREVIEW_GAIN: f32 = 0.4;
    let mut linear_preview = preview.to_rgb32f();
    let matrix = srgb_to_working() * PREVIEW_GAIN;
    for pixel in linear_preview.pixels_mut() {
        pixel.0 = (matrix * Vec3::from_array(pixel.0.map(|c| srgb_decode(c.max(0.0))))).to_array();
    }
    DynamicImage::ImageRgb32F(linear_preview)
}

enum HdrSource {
    Transfer {
        transfer: HdrTransfer,
        to_working: Mat3,
    },
    Linear {
        to_working: Mat3,
    },
}

struct Decoded {
    rgb: Rgb32FImage,
    profile: Option<ProfileToWorking>,
    hdr: Option<HdrSource>,
}

fn hdr_to_working(profile: &ColorProfile) -> Mat3 {
    match profile.cicp.as_ref().map(|cicp| cicp.color_primaries) {
        Some(CicpColorPrimaries::Bt709) => srgb_to_working(),
        Some(CicpColorPrimaries::Smpte432) => {
            OutputColorSpace::DisplayP3.working_matrix().inverse()
        }
        Some(CicpColorPrimaries::Bt2020) => OutputColorSpace::Rec2020.working_matrix().inverse(),
        _ if profile.is_matrix_shaper() => {
            (colorants(&working_profile()).inverse() * colorants(profile)).as_mat3()
        }
        _ => OutputColorSpace::Rec2020.working_matrix().inverse(),
    }
}

fn primaries_profile(primaries: zenavif::ColorPrimaries) -> Option<ColorProfile> {
    match primaries {
        zenavif::ColorPrimaries::SMPTE432 => Some(ColorProfile::new_display_p3()),
        zenavif::ColorPrimaries::BT2020 => Some(ColorProfile::new_bt2020()),
        _ => None,
    }
}

pub(crate) fn primaries_to_working(primaries: zenavif::ColorPrimaries) -> Mat3 {
    match primaries {
        zenavif::ColorPrimaries::SMPTE432 => OutputColorSpace::DisplayP3.working_matrix().inverse(),
        zenavif::ColorPrimaries::BT2020 => OutputColorSpace::Rec2020.working_matrix().inverse(),
        _ => srgb_to_working(),
    }
}

fn decode_container(rgb: Rgb32FImage, color: ContainerColor) -> Decoded {
    let (profile, transfer) = match color {
        ContainerColor::Icc {
            icc,
            transfer: container_transfer,
        } => {
            let profile = ColorProfile::new_from_slice(&icc).ok();
            let transfer = profile
                .as_ref()
                .and_then(hdr_source::hdr_transfer)
                .or(container_transfer);
            let to_working = profile.as_ref().map(hdr_to_working);
            (
                profile.as_ref().and_then(ProfileToWorking::new),
                transfer.zip(to_working),
            )
        }
        ContainerColor::Cicp {
            primaries,
            transfer,
        } => (
            primaries_profile(primaries)
                .as_ref()
                .and_then(ProfileToWorking::new),
            transfer.map(|transfer| (transfer, primaries_to_working(primaries))),
        ),
    };
    match transfer {
        Some((transfer, to_working)) => Decoded {
            rgb,
            profile: None,
            hdr: Some(HdrSource::Transfer {
                transfer,
                to_working,
            }),
        },
        None => Decoded {
            rgb,
            profile,
            hdr: None,
        },
    }
}

fn exif_orientation(exif: Option<&exif::Exif>) -> Option<Orientation> {
    exif.and_then(|exif| {
        exif.get_field(Tag::Orientation, exif::In::PRIMARY)?
            .value
            .get_uint(0)
    })
    .and_then(|orientation| Orientation::from_u16(orientation as u16))
}

pub fn still_frame(source_path: &Path, settings: &AppSettings) -> Option<((u32, u32), u16)> {
    if crate::library::file_ops::is_cloud_placeholder(source_path) {
        return None;
    }
    let bytes = read_file_mapped(source_path).ok()?;
    if is_raw_file(source_path) {
        if settings.use_apple_raw9.unwrap_or(false) {
            return None;
        }
        return panic::catch_unwind(|| crate::decode::raw_processing::developed_frame(&bytes))
            .ok()
            .flatten()
            .map(|(size, orientation)| (size, orientation.to_u16()));
    }
    if crate::decode::avif::is_avif(&bytes) || crate::decode::heic::is_heif(&bytes) {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(&bytes[..]))
        .with_guessed_format()
        .ok()?;
    reader.no_limits();
    let (width, height) = reader.into_dimensions().ok()?;
    let exif = ExifReader::new()
        .read_from_container(&mut Cursor::new(&bytes[..]))
        .ok();
    let orientation = exif_orientation(exif.as_ref()).unwrap_or(Orientation::Normal);
    let size = if crate::decode::develop::swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    Some((size, orientation.to_u16()))
}

fn source_profile(icc: Option<Vec<u8>>, exif: Option<&exif::Exif>) -> Option<ColorProfile> {
    match icc {
        Some(icc) => ColorProfile::new_from_slice(&icc).ok(),
        None => exif
            .is_some_and(is_exif_adobe_rgb)
            .then(ColorProfile::new_adobe_rgb),
    }
}

fn decode_with_orientation(
    bytes: &[u8],
    cancel_token: &Option<(Arc<AtomicUsize>, usize)>,
    fit: Option<u32>,
) -> Result<Decoded> {
    let check_cancel = || -> Result<()> {
        if let Some((tracker, generation)) = cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }
        Ok(())
    };

    if crate::decode::avif::is_avif(bytes) {
        check_cancel()?;
        let avif = crate::decode::avif::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(avif.rgb, avif.color));
    }

    if crate::decode::heic::is_heif(bytes) {
        check_cancel()?;
        let heif = crate::decode::heic::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(heif.rgb, heif.color));
    }

    let cursor = Cursor::new(bytes);
    let mut reader = ImageReader::new(cursor.clone())
        .with_guessed_format()
        .context("Failed to guess image format")?;

    reader.no_limits();

    check_cancel()?;

    let mut decoder = reader.into_decoder().context("Failed to decode image")?;
    let icc_profile = decoder.icc_profile().ok().flatten();
    let source_color = decoder.color_type();
    let image = DynamicImage::from_decoder(decoder).context("Failed to decode image")?;
    check_cancel()?;

    let exif = ExifReader::new()
        .read_from_container(&mut cursor.clone())
        .ok();
    let oriented_image = match exif_orientation(exif.as_ref()) {
        Some(orientation) => apply_orientation(image, orientation),
        None => image,
    };

    let source_profile = source_profile(icc_profile, exif.as_ref());
    check_cancel()?;

    let transfer = source_profile.as_ref().and_then(hdr_source::hdr_transfer);
    let hdr = if let (Some(transfer), Some(profile)) = (transfer, &source_profile) {
        Some(HdrSource::Transfer {
            transfer,
            to_working: hdr_to_working(profile),
        })
    } else if hdr_source::is_linear_float(source_color, source_profile.as_ref()) {
        Some(HdrSource::Linear {
            to_working: source_profile
                .as_ref()
                .map_or_else(srgb_to_working, hdr_to_working),
        })
    } else {
        None
    };
    let profile = match hdr {
        Some(_) => None,
        None => source_profile.as_ref().and_then(ProfileToWorking::new),
    };
    let rgb = fit
        .filter(|_| hdr.is_none())
        .and_then(|size| downscale_f32_image_if_needed(&oriented_image, size, size))
        .map(DynamicImage::into_rgb32f)
        .unwrap_or_else(|| oriented_image.to_rgb32f());

    Ok(Decoded { rgb, profile, hdr })
}

fn convert_hdr_to_working(image: &mut Rgb32FImage, hdr: &HdrSource) {
    let row_len = image.width() as usize * 3;
    if row_len == 0 {
        return;
    }
    let transfer = srgb_transfer();
    let (HdrSource::Transfer { to_working, .. } | HdrSource::Linear { to_working }) = hdr;

    image.par_chunks_mut(row_len).for_each_init(
        || vec![0.0f32; row_len],
        |linear, row| {
            match hdr {
                HdrSource::Transfer { transfer, .. } => {
                    for (linear, encoded) in linear
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(row.as_chunks::<3>().0)
                    {
                        *linear = transfer.to_relative(*encoded);
                    }
                }
                HdrSource::Linear { .. } => {
                    for (linear, value) in linear.iter_mut().zip(row.iter()) {
                        *linear = if value.is_finite() {
                            value.max(0.0)
                        } else {
                            0.0
                        };
                    }
                }
            }
            for (out, rgb) in row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(linear.as_chunks::<3>().0)
            {
                let working = (*to_working * Vec3::from_array(*rgb)).to_array();
                *out = fit_gamut(working, &[None; 3]).map(|c| transfer.encode(c.max(0.0)));
            }
        },
    );
}

fn working_image(
    Decoded {
        mut rgb,
        profile,
        hdr,
    }: Decoded,
) -> (DynamicImage, Option<f32>) {
    let linear_peak = matches!(hdr, Some(HdrSource::Linear { .. }))
        .then(|| hdr_source::linear_peak(rgb.as_raw()));
    match &hdr {
        Some(hdr) => convert_hdr_to_working(&mut rgb, hdr),
        None => convert_to_working(&mut rgb, profile.as_ref()),
    }
    (DynamicImage::ImageRgb32F(rgb), linear_peak)
}

pub fn container_image_to_working(rgb: Rgb32FImage, color: ContainerColor) -> DynamicImage {
    working_image(decode_container(rgb, color)).0
}

pub fn load_image_with_orientation(
    bytes: &[u8],
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, Option<f32>)> {
    Ok(working_image(decode_with_orientation(
        bytes,
        &cancel_token,
        None,
    )?))
}

pub fn decode_alpha(bytes: &[u8]) -> Option<ImageBuffer<Luma<f32>, Vec<f32>>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.no_limits();
    let decoder = reader.into_decoder().ok()?;
    if !decoder.color_type().has_alpha() {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let exif = ExifReader::new()
        .read_from_container(&mut Cursor::new(bytes))
        .ok();
    let image = match exif_orientation(exif.as_ref()) {
        Some(orientation) => apply_orientation(image, orientation),
        None => image,
    };
    let (width, height) = image.dimensions();
    let mut alpha = vec![0.0f32; width as usize * height as usize];
    alpha
        .par_chunks_exact_mut(width.max(1) as usize)
        .enumerate()
        .for_each(|(y, line)| {
            let row = image.crop_imm(0, y as u32, width, 1).to_luma_alpha32f();
            for (value, pixel) in line.iter_mut().zip(row.pixels()) {
                *value = pixel[1].clamp(0.0, 1.0);
            }
        });
    if alpha.iter().all(|value| *value >= 1.0) {
        return None;
    }
    ImageBuffer::from_raw(width, height, alpha)
}

pub struct GainLayer {
    gain_map: GainMap,
    to_working: Mat3,
}

impl GainLayer {
    pub fn weight(&self, headroom: Headroom) -> f32 {
        self.gain_map.weight(headroom.ratio())
    }

    pub fn apply(&self, image: &DynamicImage, weight: f32) -> Option<DynamicImage> {
        if weight <= 0.0 {
            return None;
        }
        if !self.gain_map.fits(image.dimensions()) {
            log::warn!("Ignoring a gain map whose shape does not match the image");
            return None;
        }
        let mut rgb = image.to_rgb32f();
        let (width, height) = rgb.dimensions();
        let row_len = width as usize * 3;
        let transfer = srgb_transfer();
        let from_working = self.to_working.inverse();
        let apply_gain = self.gain_map.row_applier(width, height, weight);
        rgb.par_chunks_mut(row_len.max(1))
            .enumerate()
            .for_each_init(
                || vec![0.0f32; row_len],
                |linear, (y, row)| {
                    for (linear, encoded) in linear
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(row.as_chunks::<3>().0)
                    {
                        let decoded = encoded.map(|c| transfer.decode(c.max(0.0)));
                        *linear = (from_working * Vec3::from_array(decoded)).to_array();
                    }
                    apply_gain(y as u32, linear);
                    for (out, linear) in row
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(linear.as_chunks::<3>().0)
                    {
                        let working = (self.to_working * Vec3::from_array(*linear)).to_array();
                        *out = fit_gamut(working, &[None; 3]).map(|c| transfer.encode(c.max(0.0)));
                    }
                },
            );
        Some(DynamicImage::ImageRgb32F(rgb))
    }
}

fn profile_to_working(profile: Option<&ColorProfile>) -> Mat3 {
    profile
        .and_then(ProfileToWorking::new)
        .map_or_else(srgb_to_working, |profile| profile.matrix)
}

fn container_to_working(color: &ContainerColor) -> Mat3 {
    match color {
        ContainerColor::Icc { icc, .. } => {
            profile_to_working(ColorProfile::new_from_slice(icc).ok().as_ref())
        }
        ContainerColor::Cicp { primaries, .. } => {
            profile_to_working(primaries_profile(*primaries).as_ref())
        }
    }
}

fn read_gain_layer(bytes: &[u8]) -> Option<GainLayer> {
    let (gain_map, to_working) = if crate::decode::avif::is_avif(bytes) {
        let (gain_map, color) = crate::decode::avif::gain_map(bytes)?;
        (gain_map, container_to_working(&color))
    } else if crate::decode::heic::is_heif(bytes) {
        let (gain_map, color) = crate::decode::heic::gain_map(bytes)?;
        (gain_map, container_to_working(&color))
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut decoder = ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
            .into_decoder()
            .ok()?;
        let base_size = decoder.dimensions();
        let icc = decoder.icc_profile().ok().flatten();
        let exif = ExifReader::new()
            .read_from_container(&mut Cursor::new(bytes))
            .ok();
        let profile = source_profile(icc, exif.as_ref());
        if profile
            .as_ref()
            .and_then(hdr_source::hdr_transfer)
            .is_some()
        {
            return None;
        }
        let gain_map =
            hdr_source::read_gain_map(bytes, base_size)?.oriented(exif_orientation(exif.as_ref()));
        (gain_map, profile_to_working(profile.as_ref()))
    } else {
        return None;
    };
    Some(GainLayer {
        gain_map,
        to_working,
    })
}

fn gain_layer(source_path: &Path) -> Option<Arc<GainLayer>> {
    type Key = (PathBuf, u64, Option<std::time::SystemTime>);
    type Entries = Vec<(Key, Option<Arc<GainLayer>>)>;
    const CAPACITY: usize = 4;
    static CACHE: OnceLock<Mutex<Entries>> = OnceLock::new();
    if is_raw_file(source_path) {
        return None;
    }
    let metadata = fs::metadata(source_path).ok()?;
    let key = (
        source_path.to_path_buf(),
        metadata.len(),
        metadata.modified().ok(),
    );
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Some((_, layer)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(cached, _)| *cached == key)
    {
        return layer.clone();
    }
    let layer = read_file_mapped(source_path)
        .ok()
        .and_then(|bytes| read_gain_layer(&bytes))
        .map(Arc::new);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(cached, _)| cached.0 != key.0);
    cache.push((key, layer.clone()));
    if cache.len() > CAPACITY {
        cache.remove(0);
    }
    layer
}

pub fn gain_layer_for(
    path: &str,
    settings: &AppSettings,
    headroom: Headroom,
) -> Option<(Arc<GainLayer>, f32)> {
    if !settings.use_gain_maps() || !headroom.is_hdr() {
        return None;
    }
    let layer = gain_layer(&parse_virtual_path(path).0)?;
    let weight = layer.weight(headroom);
    (weight > 0.0).then_some((layer, weight))
}

pub fn load_display_image(bytes: &[u8], path: &str, fit: Option<u32>) -> Result<DynamicImage> {
    if is_video_file(path) {
        let mut image =
            crate::video::poster_frame(Path::new(path), None).map_err(|e| anyhow!(e))?;
        apply_working_display_to_srgb(&mut image, false);
        return Ok(image);
    }
    crate::metadata::sidecar::persist_exif_if_missing(Path::new(path), path, bytes);
    let Decoded {
        mut rgb,
        profile,
        hdr,
    } = decode_with_orientation(bytes, &None, fit)?;
    let mut image = match &hdr {
        Some(hdr) => {
            let peak = match hdr {
                HdrSource::Linear { .. } => {
                    let peak = hdr_source::linear_peak(rgb.as_raw());
                    crate::decode::as_shot::record_source_peak(path, peak);
                    peak
                }
                _ => hdr_source::source_peak(bytes),
            };
            convert_hdr_to_working(&mut rgb, hdr);
            let mut image = DynamicImage::ImageRgb32F(rgb);
            hdr_source::roll_off_encoded(&mut image, peak);
            image
        }
        None if profile.is_none() => return Ok(DynamicImage::ImageRgb32F(rgb)),
        None => {
            convert_to_working(&mut rgb, profile.as_ref());
            DynamicImage::ImageRgb32F(rgb)
        }
    };
    apply_working_display_to_srgb(&mut image, false);
    Ok(image)
}

fn is_uncalibrated(exif: &exif::Exif) -> bool {
    exif.get_field(Tag::ColorSpace, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        == Some(UNCALIBRATED as u32)
}

pub fn is_exif_adobe_rgb(exif: &exif::Exif) -> bool {
    let interop_r03 = exif
        .get_field(Tag::InteroperabilityIndex, exif::In::PRIMARY)
        .is_some_and(|f| f.display_value().to_string().contains("R03"));
    is_uncalibrated(exif) && interop_r03
}

fn with_linear_trc(mut profile: ColorProfile) -> ColorProfile {
    let identity = ToneReprCurve::Lut(Vec::new());
    profile.red_trc = Some(identity.clone());
    profile.green_trc = Some(identity.clone());
    profile.blue_trc = Some(identity);
    profile.cicp = None;
    profile
}

fn colorants(profile: &ColorProfile) -> DMat3 {
    DMat3::from_cols_array_2d(&profile.colorant_matrix().v).transpose()
}

fn srgb_to_linear_working(src: &[f32], dst: &mut [f32]) {
    let transfer = srgb_transfer();
    let matrix = srgb_to_working();
    for (out, rgb) in dst
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<3>().0)
    {
        *out = (matrix * Vec3::from_array(rgb.map(|c| transfer.decode(c.max(0.0))))).to_array();
    }
}

struct ProfileToWorking {
    linearize: Arc<TransformF32Executor>,
    matrix: Mat3,
}

impl ProfileToWorking {
    fn new(source: &ColorProfile) -> Option<Self> {
        if source.color_space != DataColorSpace::Rgb {
            return None;
        }
        let working = working_profile();
        let (target, matrix) = if source.is_matrix_shaper() {
            let matrix = (colorants(&working).inverse() * colorants(source)).as_mat3();
            (with_linear_trc(source.clone()), matrix)
        } else {
            (with_linear_trc(working), Mat3::IDENTITY)
        };

        let options = TransformOptions {
            rendering_intent: RenderingIntent::RelativeColorimetric,
            ..TransformOptions::default()
        };
        let Ok(linearize) = source.create_transform_f32(Layout::Rgb, &target, Layout::Rgb, options)
        else {
            log::warn!("Unsupported embedded color profile, assuming sRGB");
            return None;
        };
        let transform = Self { linearize, matrix };

        const STEPS: usize = 16;
        let probe: Vec<f32> = (0..(STEPS + 1).pow(3))
            .flat_map(|i| {
                [
                    i % (STEPS + 1),
                    i / (STEPS + 1) % (STEPS + 1),
                    i / (STEPS + 1).pow(2),
                ]
                .map(|c| c as f32 / STEPS as f32)
            })
            .collect();
        let mut from_profile = vec![0.0f32; probe.len()];
        if transform.apply(&probe, &mut from_profile).is_err() {
            log::warn!("Failed to apply embedded color profile, assuming sRGB");
            return None;
        }
        let mut from_srgb = vec![0.0f32; probe.len()];
        srgb_to_linear_working(&probe, &mut from_srgb);
        let is_srgb = from_profile
            .iter()
            .zip(&from_srgb)
            .all(|(a, b)| (srgb_encode(*a) - srgb_encode(*b)).abs() < 2.0 / 255.0);
        (!is_srgb).then_some(transform)
    }

    fn apply(&self, src: &[f32], dst: &mut [f32]) -> Result<(), CmsError> {
        self.linearize.transform(src, dst)?;
        for rgb in dst.as_chunks_mut::<3>().0 {
            *rgb = (self.matrix * Vec3::from_array(*rgb)).to_array();
        }
        Ok(())
    }
}

fn convert_to_working(image: &mut Rgb32FImage, from_profile: Option<&ProfileToWorking>) {
    let row_len = image.width() as usize * 3;
    if row_len == 0 {
        return;
    }
    let transfer = srgb_transfer();

    image.par_chunks_mut(row_len).for_each_init(
        || vec![0.0f32; row_len],
        |linear, row| {
            let converted =
                from_profile.is_some_and(|transform| transform.apply(row, linear).is_ok());
            if !converted {
                srgb_to_linear_working(row, linear);
            }
            for (out, rgb) in row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(linear.as_chunks::<3>().0)
            {
                let fitted = fit_gamut(*rgb, &[None; 3]);
                let scale = fitted[0].max(fitted[1]).max(fitted[2]).max(1.0);
                *out = fitted.map(|c| transfer.encode(c / scale));
            }
        },
    );
}

fn is_cancelled(cancel_token: &Option<(Arc<AtomicUsize>, usize)>) -> bool {
    cancel_token
        .as_ref()
        .is_some_and(|(tracker, generation)| tracker.load(Ordering::SeqCst) != *generation)
}

pub fn decode_pristine(
    source_path: &Path,
    path_str: &str,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, HashMap<String, String>), String> {
    if crate::library::file_ops::is_cloud_placeholder(source_path) {
        return Err(format!(
            "'{}' is stored in iCloud and hasn't been downloaded yet. Download it in Finder, then try again.",
            path_str
        ));
    }
    if is_video_file(source_path) {
        return crate::video::decode_pristine(source_path);
    }
    let decode = |bytes: &[u8]| -> Result<(DynamicImage, HashMap<String, String>), String> {
        if is_cancelled(&cancel_token) {
            return Err("Load cancelled".to_string());
        }
        let image =
            load_base_image_from_bytes(bytes, path_str, false, settings, cancel_token.clone())
                .map_err(|e| e.to_string())?;
        crate::decode::as_shot::as_shot_from_bytes(path_str, bytes);
        Ok((image, sidecar::read_exif_data(path_str, bytes)))
    };
    match read_file_mapped(source_path) {
        Ok(mmap) => decode(&mmap),
        Err(e) => {
            log::warn!(
                "Failed to memory-map file '{}': {}. Falling back to standard read.",
                path_str,
                e
            );
            let bytes = fs::read(source_path)
                .map_err(|io_err| format!("Fallback read failed for {}: {}", path_str, io_err))?;
            decode(&bytes)
        }
    }
}

pub fn cache_pristine(
    state: &AppState,
    path_str: String,
    fingerprint: Option<DecodeFingerprint>,
    image: DynamicImage,
    exif: HashMap<String, String>,
) -> (Arc<DynamicImage>, HashMap<String, String>) {
    let image = Arc::new(image);
    if let Some(fp) = fingerprint {
        state.decoded_image_cache.lock().unwrap().insert(
            path_str,
            fp,
            Arc::clone(&image),
            exif.clone(),
        );
    }
    (image, exif)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PristineCachePolicy {
    Store,
    Reuse,
}

pub fn get_or_decode_pristine(
    state: &AppState,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(Arc<DynamicImage>, HashMap<String, String>), String> {
    get_or_decode_pristine_with_policy(
        state,
        source_path,
        settings,
        cancel_token,
        PristineCachePolicy::Store,
    )
}

pub fn get_or_decode_pristine_reusing(
    state: &AppState,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(Arc<DynamicImage>, HashMap<String, String>), String> {
    get_or_decode_pristine_with_policy(
        state,
        source_path,
        settings,
        cancel_token,
        PristineCachePolicy::Reuse,
    )
}

fn get_or_decode_pristine_with_policy(
    state: &AppState,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    policy: PristineCachePolicy,
) -> Result<(Arc<DynamicImage>, HashMap<String, String>), String> {
    let path_str = source_path.to_string_lossy().to_string();
    let cached = |fingerprint: Option<&DecodeFingerprint>| {
        let fp = fingerprint?;
        let mut cache = state.decoded_image_cache.lock().unwrap();
        match policy {
            PristineCachePolicy::Store => cache.get(&path_str, fp),
            PristineCachePolicy::Reuse => cache.peek(&path_str, fp),
        }
    };
    loop {
        let fingerprint = DecodeFingerprint::for_file(source_path, settings);
        if let Some(hit) = cached(fingerprint.as_ref()) {
            return Ok(hit);
        }
        if is_cancelled(&cancel_token) {
            return Err("Load cancelled".to_string());
        }
        let flight = match state.decode_flights.begin(&path_str) {
            FlightRole::Follower(flight) => {
                let shared = flight.wait();
                if is_cancelled(&cancel_token) {
                    return Err("Load cancelled".to_string());
                }
                let current_fp = DecodeFingerprint::for_file(source_path, settings);
                if let Some(hit) = cached(current_fp.as_ref()) {
                    return Ok(hit);
                }
                if let (Some(shared), Some(fp)) = (shared, current_fp)
                    && shared.fingerprint == fp
                {
                    if policy == PristineCachePolicy::Store {
                        state.decoded_image_cache.lock().unwrap().insert(
                            path_str,
                            fp,
                            Arc::clone(&shared.image),
                            shared.exif.clone(),
                        );
                    }
                    return Ok((shared.image, shared.exif));
                }
                continue;
            }
            FlightRole::Leader(guard) => guard,
        };
        if let Some(hit) = cached(fingerprint.as_ref()) {
            return Ok(hit);
        }

        let (image, exif) = decode_pristine(source_path, &path_str, settings, cancel_token)?;
        if policy == PristineCachePolicy::Store {
            return Ok(cache_pristine(state, path_str, fingerprint, image, exif));
        }
        let image = Arc::new(image);
        if let Some(fp) = fingerprint
            && DecodeFingerprint::for_file(source_path, settings).as_ref() == Some(&fp)
        {
            flight.publish(SharedDecode {
                fingerprint: fp,
                image: Arc::clone(&image),
                exif: exif.clone(),
            });
        }
        return Ok((image, exif));
    }
}

#[tauri::command]
pub fn is_image_cached(
    path: String,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> bool {
    let (source_path, _) = parse_virtual_path(&path);
    let settings = load_settings(app_handle).unwrap_or_default();
    let Some(fingerprint) = DecodeFingerprint::for_file(&source_path, &settings) else {
        return false;
    };
    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .contains(&source_path.to_string_lossy(), &fingerprint)
}

fn file_has_gain_map(source_path: &Path) -> bool {
    read_file_mapped(source_path).is_ok_and(|bytes| hdr_source::has_gain_map(&bytes))
}

#[tauri::command]
pub async fn load_image(
    path: String,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<LoadImageResult, String> {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let source_path_str = source_path.to_string_lossy().to_string();
    let _preload_guard = state.image_preloader.begin_load(&source_path_str);

    state.image_load_epoch.fetch_add(1, Ordering::SeqCst);
    let my_generation = state.load_image_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel_token = Some((state.load_image_generation.clone(), my_generation));

    {
        *state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        clear_source_caches(&state);
        state
            .patch_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    crate::integrations::immich::ensure_local(&app_handle, &source_path).await?;

    let metadata = crate::metadata::xmp::load_shown(&source_path, &sidecar_path, false);

    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let is_raw = is_raw_file(&source_path_str);
    let render = resolve_render_options(&settings, is_raw);

    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .promote(&source_path_str);

    let (pristine_arc, exif_data) = {
        let app_handle = app_handle.clone();
        let source_path = source_path.clone();
        tokio::task::spawn_blocking(move || {
            let state = app_handle.state::<AppState>();
            get_or_decode_pristine(&state, &source_path, &settings, cancel_token)
        })
        .await
        .map_err(|e| e.to_string())??
    };

    if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
        return Err("Load cancelled".to_string());
    }

    if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
        return Err("Load cancelled".to_string());
    }

    let (orig_width, orig_height) = pristine_arc.dimensions();
    let as_shot = crate::decode::as_shot::as_shot(&source_path_str);
    if is_raw {
        let adjustments =
            crate::adjustments::develop_defaults::resolve(&metadata.adjustments, &source_path);
        log::info!(
            "Baseline exposure for '{}': {:+.2} EV (DNG baseline {:+.2} EV, highlight preservation {:+.2} EV)",
            source_path_str,
            base_look(&adjustments, is_raw, as_shot, render).exposure,
            as_shot.exposure.dng_baseline.unwrap_or(0.0),
            as_shot.exposure.highlight_preservation
        );
    }

    *state.original_image.lock().unwrap() = Some(LoadedImage {
        path: path.clone(),
        image: pristine_arc,
        is_raw,
        as_shot,
        has_gain_map: !is_raw && file_has_gain_map(&source_path),
        source_time: None,
        footage: false,
        lens_source: None,
    });

    crate::ai::jobs::prioritize(&app_handle, &path);

    Ok(LoadImageResult {
        width: orig_width,
        height: orig_height,
        metadata,
        exif: exif_data,
        is_raw,
        as_shot_white_balance: as_shot.white_balance,
        has_camera_match: as_shot.camera_match.is_some(),
        is_embedded_preview: is_embedded_preview(&source_path_str),
    })
}
