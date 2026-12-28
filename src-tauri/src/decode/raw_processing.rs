use crate::adjustments::capture_sharpening::Capture;
use crate::decode::as_shot::AsShot;
use crate::decode::camera_match::{self, CameraMatch};
use crate::decode::demosaic::{Mosaic, black_levels, mosaic_domain};
use crate::decode::develop::{self, Camera, Finish};
use crate::decode::hot_pixels::repair_hot_pixels;
use crate::decode::image_loader::{
    UNCALIBRATED, adobe_rgb_to_srgb, embedded_raw_preview, is_exif_adobe_rgb,
};
use crate::decode::white_balance::WhiteBalance;
use crate::metadata::exif_processing::read_exif;
use crate::render::color_space::{GamutCompression, fit_gamut, gamut_limits, srgb_to_working};
use crate::render::geometry::apply_orientation;
use crate::render::image_processing::smoothstep;
use anyhow::{Result, anyhow};
use glam::Vec3;
use image::{DynamicImage, ImageBuffer, Rgb};
use rawler::{
    decoders::{
        Decoder, Orientation, RawDecodeParams, RawMetadata, WellKnownIFD, rw2::PanasonicTag,
    },
    dng::opcodes::{Opcode, OpcodeStage},
    imgop::{
        Dim2, Point, Rect, matrix::FlatMatrix, raw::apply_linearization_table, xyz::Illuminant,
    },
    rawimage::{RawImage, RawImageData, RawPhotometricInterpretation},
    rawsource::RawSource,
};
use rayon::prelude::*;
use std::borrow::Cow;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn exif_orientation(metadata: &RawMetadata) -> Orientation {
    metadata
        .exif
        .orientation
        .and_then(Orientation::from_u16)
        .unwrap_or(Orientation::Normal)
}

fn metadata_orientation(decoder: &dyn Decoder, source: &RawSource) -> Result<Orientation> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    Ok(exif_orientation(&metadata))
}

const HIGHLIGHT_HEADROOM: f32 = 1000.0;
const MATCH_PREVIEW_SIZE: u32 = 480;

thread_local! {
    static READING_PREFIX: Cell<bool> = const { Cell::new(false) };
    static PREFIX_WARNED: Cell<bool> = const { Cell::new(false) };
}

pub fn is_reading_prefix() -> bool {
    READING_PREFIX.with(Cell::get)
}

pub fn swallow_prefix_log(metadata: &log::Metadata) -> bool {
    if !metadata.target().starts_with("rawler") || !is_reading_prefix() {
        return false;
    }
    if metadata.level() <= log::Level::Warn {
        PREFIX_WARNED.with(|warned| warned.set(true));
    }
    true
}

pub fn read_from_prefix<T>(
    file_bytes: &[u8],
    read: impl Fn(&[u8], bool) -> Option<T>,
) -> Option<T> {
    let mut len = 256 * 1024;
    while len < file_bytes.len() && len <= 16 * 1024 * 1024 {
        READING_PREFIX.with(|reading| reading.set(true));
        PREFIX_WARNED.with(|warned| warned.set(false));
        let found = catch_unwind(AssertUnwindSafe(|| read(&file_bytes[..len], false)));
        READING_PREFIX.with(|reading| reading.set(false));
        if let Ok(Some(found)) = found
            && !PREFIX_WARNED.with(Cell::get)
        {
            return Some(found);
        }
        len *= 4;
    }
    catch_unwind(AssertUnwindSafe(|| read(file_bytes, true)))
        .ok()
        .flatten()
}

fn panasonic_preview_exif(decoder: &dyn Decoder, source: &RawSource) -> Option<exif::Exif> {
    let root = decoder
        .ifd(source, &RawDecodeParams::default(), WellKnownIFD::Root)
        .ok()??;
    read_exif(
        root.get_entry(PanasonicTag::JpegData)?
            .value
            .get_data()
            .ok()?,
    )
}

pub fn extract_embedded_preview(file_bytes: &[u8], min_size: u32) -> Option<DynamicImage> {
    read_from_prefix(file_bytes, |bytes, whole_file| {
        let source = RawSource::new_from_slice(bytes);
        let decoder = rawler::get_decoder(&source).ok()?;
        let params = RawDecodeParams::default();
        let metadata = decoder.raw_metadata(&source, &params).ok();
        if metadata.is_none() && !whole_file {
            return None;
        }
        let preview = decoder.preview_image(&source, &params).ok().flatten();
        let preview = match preview {
            Some(preview) if preview.width().max(preview.height()) >= min_size => preview,
            small => decoder
                .full_image(&source, &params)
                .ok()
                .flatten()
                .or(small)?,
        };
        let is_adobe_rgb = metadata
            .as_ref()
            .is_some_and(|metadata| metadata.exif.color_space == Some(UNCALIBRATED))
            || panasonic_preview_exif(decoder.as_ref(), &source)
                .is_some_and(|exif| is_exif_adobe_rgb(&exif));
        let preview = if is_adobe_rgb {
            adobe_rgb_to_srgb(preview)
        } else {
            preview
        };
        let orientation = metadata
            .as_ref()
            .map_or(Orientation::Normal, exif_orientation);
        Some(apply_orientation(preview, orientation))
    })
}

#[inline]
fn smootherstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn recover_clipped_pixel(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max_c = r.max(g).max(b);

    if max_c <= 0.50 {
        return (r, g, b);
    }

    let mut cur_r = r;
    let mut cur_g = g;
    let mut cur_b = b;

    let outer_blend = smootherstep(0.50, 1.5, max_c);

    let magenta = (cur_r.min(cur_b) - cur_g).max(0.0);
    if magenta > 0.0 {
        let target_g = cur_r.min(cur_b) * 0.80 + ((cur_r + cur_b) * 0.5) * 0.20;
        let correction = (target_g - cur_g).max(0.0);
        let magenta_weight = smoothstep(0.0, 0.25, magenta / max_c);
        cur_g += correction * outer_blend * magenta_weight;
    }

    let residual = (cur_r.min(cur_b) - cur_g).max(0.0);
    if residual > 0.0 {
        cur_g += residual * outer_blend;
    }

    let new_max = cur_r.max(cur_g).max(cur_b);
    let min_c = cur_r.min(cur_g).min(cur_b);

    let knee = smoothstep(0.50, 1.5, new_max);

    if knee > 0.0 {
        let neutrality = (min_c / new_max.max(1e-5)).clamp(0.0, 1.0);

        let core_burn = smoothstep(0.60, 3.0, new_max);

        let desat = (knee * (neutrality * 0.85 + core_burn * 0.15)).clamp(0.0, 1.0);
        let smooth_desat = desat * desat * (3.0 - 2.0 * desat);

        let neutral_value = min_c + (new_max - min_c) * 1.0;

        cur_r = cur_r * (1.0 - smooth_desat) + neutral_value * smooth_desat;
        cur_g = cur_g * (1.0 - smooth_desat) + neutral_value * smooth_desat;
        cur_b = cur_b * (1.0 - smooth_desat) + neutral_value * smooth_desat;
    }

    (cur_r, cur_g, cur_b)
}

fn primary_color_matrix(raw_image: &RawImage) -> Option<&FlatMatrix> {
    raw_image.best_color_matrix().map(|(_, matrix)| matrix)
}

fn illuminant_color_matrix(raw_image: &RawImage, illuminant: Illuminant) -> Option<&FlatMatrix> {
    let profile = raw_image.as_shot_camera_profile()?;
    profile.color_matrix[profile.slot_of(illuminant)?].as_ref()
}

struct CameraToWorking {
    matrix: [[f32; 4]; 3],
    compression: [Option<GamutCompression>; 3],
}

impl CameraToWorking {
    fn new(raw_image: &RawImage) -> Option<Self> {
        let color_matrix = as_shot_color(raw_image)
            .map(|(_, color_matrix)| color_matrix)
            .or_else(|| primary_color_matrix(raw_image).cloned())?;
        if color_matrix.len() % 3 != 0 || color_matrix.len() > 12 {
            return None;
        }
        let primaries = crate::decode::white_balance::camera_to_working(
            &color_matrix,
            &camera_neutral(raw_image),
        )?;

        let mut matrix = [[0.0f32; 4]; 3];
        for (channel, primary) in primaries.iter().enumerate() {
            for (row, value) in matrix.iter_mut().zip(primary) {
                row[channel] = *value;
            }
        }

        Some(Self {
            matrix,
            compression: gamut_limits(&primaries).map(GamutCompression::new),
        })
    }

    #[inline]
    fn pixel(&self, camera: &[f32]) -> [f32; 3] {
        let rgb = self
            .matrix
            .map(|row| row.iter().zip(camera).map(|(m, c)| m * c).sum::<f32>());
        fit_gamut(rgb, &self.compression)
    }

    fn camera(&self, wb: [f32; 3], clamp_limit: f32) -> Camera {
        Camera {
            wb,
            matrix: self.matrix.map(|row| [row[0], row[1], row[2]]),
            compression: self.compression,
            clamp_limit,
        }
    }
}

pub struct Developed {
    pub image: DynamicImage,
    pub capture: Capture,
    pub camera_match: Option<CameraMatch>,
}

pub fn develop_raw_image(
    file_bytes: &[u8],
    fast_demosaic: bool,
    _highlight_compression: f32,
    denoise: f32,
    remove_hot_pixels: bool,
    match_camera: bool,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Developed> {
    let check_cancel = || -> Result<()> {
        if let Some((tracker, generation)) = &cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }
        Ok(())
    };

    check_cancel()?;

    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source)?;

    check_cancel()?;
    let mut raw_image: RawImage = decoder.raw_image(&source, &RawDecodeParams::default(), false)?;
    let is_floating_point = matches!(raw_image.data, RawImageData::Float(_));
    apply_opcodes(&mut raw_image, OpcodeStage::List1);
    linearize_samples(&mut raw_image);
    if remove_hot_pixels {
        check_cancel()?;
        repair_hot_pixels(&mut raw_image);
    }

    let orientation = metadata_orientation(decoder.as_ref(), &source)?;

    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );

    let camera_to_working = CameraToWorking::new(&raw_image);
    let cfa_balance = camera_to_working
        .is_some()
        .then(|| cfa_white_balance(&raw_image))
        .flatten();
    let (clamp_limit, denoise) = if fast_demosaic {
        (1.0, 0.0)
    } else {
        (HIGHLIGHT_HEADROOM, denoise)
    };
    let finish = |camera: Option<Camera>, floor: [f32; 3]| Finish {
        camera,
        orientation,
        denoise,
        floor,
    };
    let fit_camera = |size: Dim2, camera: &(dyn Fn(usize, usize) -> [f32; 3] + Sync)| {
        let to_working = camera_to_working.as_ref().filter(|_| match_camera)?;
        catch_unwind(AssertUnwindSafe(|| {
            let preview = embedded_raw_preview(file_bytes, "", MATCH_PREVIEW_SIZE)?;
            let scene =
                camera_match::scene_proxy((size.w, size.h), camera, |p| to_working.pixel(&p));
            camera_match::fit(&scene, &preview)
        }))
        .ok()
        .flatten()
    };

    if cfa_balance.is_some() {
        check_cancel()?;
        scale_mosaic(&mut raw_image)?;
    }
    if let (Some(wb), Some(camera_to_working)) = (cfa_balance, &camera_to_working)
        && let Some(mosaic) = Mosaic::new(&raw_image, wb)
    {
        check_cancel()?;
        let camera = camera_to_working.camera(wb, clamp_limit);
        let finish = finish(Some(camera), mosaic.floor());
        let binned = || {
            let (data, dim) = mosaic.bin();
            let crop = default_crop(
                raw_image.crop_area,
                raw_image.active_area,
                raw_image.dim(),
                dim,
            );
            (data, dim.w, crop)
        };
        let fit_binned = |data: &[[f32; 3]], stride: usize, crop: Rect| {
            fit_camera(crop.d, &|x, y| {
                let p = data[(crop.p.y + y) * stride + crop.p.x + x];
                std::array::from_fn(|c| p[c] / wb[c])
            })
        };
        let mut camera_match = None;
        let (radius, image) = if fast_demosaic {
            let (data, stride, crop) = binned();
            check_cancel()?;
            let image = rayon::in_place_scope(|scope| {
                scope.spawn(|_| camera_match = fit_binned(&data, stride, crop));
                develop::finish_rgb(
                    &crop_rows(&data, stride, crop),
                    crop.d.w as u32,
                    crop.d.h as u32,
                    &finish,
                )
            });
            (None, image)
        } else {
            let mut radius = None;
            let image = rayon::in_place_scope(|scope| {
                scope.spawn(|_| radius = mosaic.blur_radius());
                if match_camera {
                    scope.spawn(|_| {
                        let (data, stride, crop) = binned();
                        camera_match = fit_binned(&data, stride, crop);
                    });
                }
                mosaic.develop(
                    mosaic_crop(&raw_image, mosaic.domain()),
                    &finish,
                    check_cancel,
                )
            });
            (radius, image?)
        };
        let capture = Capture {
            radius,
            camera: Some(camera.matrix),
        };
        return Ok(Developed {
            image: DynamicImage::ImageRgb32F(image),
            capture,
            camera_match,
        });
    }

    check_cancel()?;
    if matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_)) {
        raw_image = raw_image.linearize()?;
    } else {
        scale_linear(&mut raw_image)?;
    }
    check_cancel()?;

    let RawImageData::Float(data) = &raw_image.data else {
        return Err(anyhow!("Raw image data was not scaled"));
    };
    let (width, channels) = (raw_image.width, raw_image.cpp);
    let crop = linear_crop(&raw_image);
    let camera_match = (channels == 3)
        .then(|| {
            fit_camera(crop.d, &|x, y| {
                let at = ((crop.p.y + y) * width + crop.p.x + x) * channels;
                std::array::from_fn(|c| data[at + c])
            })
        })
        .flatten();

    if let (Some(wb), Some(camera_to_working), 3) = (cfa_balance, &camera_to_working, channels) {
        let camera = camera_to_working.camera(wb, clamp_limit);
        let data = map_crop(data, width, channels, crop, |p| {
            std::array::from_fn(|c| p[c].max(0.0) * wb[c])
        });
        check_cancel()?;
        let capture = Capture {
            radius: None,
            camera: Some(camera.matrix),
        };
        let image = develop::finish_rgb(
            &data,
            crop.d.w as u32,
            crop.d.h as u32,
            &finish(Some(camera), [0.0; 3]),
        );
        return Ok(Developed {
            image: DynamicImage::ImageRgb32F(image),
            capture,
            camera_match,
        });
    }

    let data = match (channels, &camera_to_working) {
        (1, _) => map_crop(data, width, channels, crop, |p| {
            [p[0].clamp(0.0, clamp_limit); 3]
        }),
        (3, _) | (4, Some(_)) => {
            let uncalibrated_to_working = camera_to_working.is_none().then(srgb_to_working);
            map_crop(data, width, channels, crop, |p| {
                let camera = camera_to_working
                    .as_ref()
                    .map_or([p[0], p[1], p[2]], |camera_to_working| {
                        camera_to_working.pixel(p)
                    });
                let [r, g, b] = camera.map(|c| c.max(0.0));
                let (r, g, b) = if is_floating_point {
                    (r, g, b)
                } else {
                    recover_clipped_pixel(r, g, b)
                };
                let recovered = Vec3::new(r, g, b);
                let rgb = uncalibrated_to_working.map_or(recovered, |matrix| matrix * recovered);
                rgb.clamp(Vec3::ZERO, Vec3::splat(clamp_limit)).to_array()
            })
        }
        _ => return Err(anyhow!("Unsupported raw image with {} channels", channels)),
    };
    drop(raw_image);
    check_cancel()?;

    let image = rgb_pixels_to_rgb(data, crop.d.w as u32, crop.d.h as u32)?;
    Ok(Developed {
        image: develop::enhance(
            apply_orientation(DynamicImage::ImageRgb32F(image), orientation),
            denoise,
        ),
        capture: Capture::default(),
        camera_match,
    })
}

fn apply_opcodes(raw_image: &mut RawImage, stage: OpcodeStage) {
    if let Err(e) = raw_image.apply_opcode_list(stage) {
        log::warn!("DNG {} was not applied: {}", stage, e);
    }
}

fn linearize_samples(raw_image: &mut RawImage) {
    let row = raw_image.width * raw_image.cpp;
    if let Some(table) = raw_image.linearization_table.take()
        && let RawImageData::Integer(samples) = &mut raw_image.data
    {
        apply_linearization_table(samples, row, &table);
    }
}

fn scale_linear(raw_image: &mut RawImage) -> Result<()> {
    raw_image.apply_scaling()?;
    apply_opcodes(raw_image, OpcodeStage::List2);
    Ok(())
}

fn scale_mosaic(raw_image: &mut RawImage) -> Result<()> {
    let stored = matches!(raw_image.data, RawImageData::Integer(_))
        && black_levels(raw_image).is_some()
        && raw_image.dng_opcodes_2.is_none();
    if stored {
        return Ok(());
    }
    scale_linear(raw_image)
}

fn linear_crop(raw_image: &RawImage) -> Rect {
    let full = Rect::new(Point::zero(), raw_image.dim());
    raw_image
        .crop_area
        .or(raw_image.active_area)
        .filter(|crop| !crop.is_empty())
        .and_then(|crop| crop.intersect(&full))
        .unwrap_or(full)
}

fn map_crop(
    data: &[f32],
    width: usize,
    channels: usize,
    crop: Rect,
    map: impl Fn(&[f32]) -> [f32; 3] + Sync,
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; crop.d.w * crop.d.h];
    out.par_chunks_exact_mut(crop.d.w)
        .enumerate()
        .for_each(|(y, row)| {
            let start = ((crop.p.y + y) * width + crop.p.x) * channels;
            for (pixel, samples) in row.iter_mut().zip(data[start..].chunks_exact(channels)) {
                *pixel = map(samples);
            }
        });
    out
}

fn crop_rows(data: &[[f32; 3]], stride: usize, crop: Rect) -> Cow<'_, [[f32; 3]]> {
    let rows = &data[crop.p.y * stride..(crop.p.y + crop.d.h) * stride];
    if crop.d.w == stride {
        return Cow::Borrowed(rows);
    }
    Cow::Owned(
        rows.par_chunks_exact(stride)
            .flat_map_iter(|row| row[crop.p.x..crop.p.x + crop.d.w].iter().copied())
            .collect(),
    )
}

fn mosaic_crop(raw_image: &RawImage, domain: Rect) -> Rect {
    let crop = default_crop(
        raw_image.crop_area,
        raw_image.active_area,
        raw_image.dim(),
        domain.d,
    );
    Rect::new(
        Point::new(domain.p.x + crop.p.x, domain.p.y + crop.p.y),
        crop.d,
    )
}

fn developed_crop(raw_image: &RawImage) -> Option<Rect> {
    Some(match raw_image.photometric {
        RawPhotometricInterpretation::Cfa(_) => mosaic_crop(raw_image, mosaic_domain(raw_image)?),
        _ => linear_crop(raw_image),
    })
}

pub struct EmbeddedLens {
    pub opcodes: Vec<Opcode>,
    pub stage: Dim2,
    pub crop: Rect,
    pub orientation: Orientation,
    pub camera: [[f32; 3]; 3],
}

pub fn embedded_lens(file_bytes: &[u8]) -> Option<EmbeddedLens> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    let opcodes = raw_image
        .take_opcode_list(OpcodeStage::List3)?
        .opcodes()
        .to_vec();
    let stage = raw_image
        .active_area
        .unwrap_or(Rect::new(Point::zero(), raw_image.dim()));
    let crop = developed_crop(&raw_image)?;
    Some(EmbeddedLens {
        opcodes,
        stage: stage.d,
        crop: Rect::new(
            Point::new(
                crop.p.x.saturating_sub(stage.p.x),
                crop.p.y.saturating_sub(stage.p.y),
            ),
            crop.d,
        ),
        orientation: metadata_orientation(decoder.as_ref(), &source).ok()?,
        camera: CameraToWorking::new(&raw_image)?
            .matrix
            .map(|row| [row[0], row[1], row[2]]),
    })
}

pub fn developed_frame(file_bytes: &[u8]) -> Option<((u32, u32), Orientation)> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    let crop = developed_crop(&raw_image)?;
    let (width, height) = (crop.d.w as u32, crop.d.h as u32);
    let orientation = metadata_orientation(decoder.as_ref(), &source).ok()?;
    Some((
        if develop::swaps_axes(orientation) {
            (height, width)
        } else {
            (width, height)
        },
        orientation,
    ))
}

fn default_crop(
    crop_area: Option<Rect>,
    active_area: Option<Rect>,
    raw_dim: Dim2,
    dim: Dim2,
) -> Rect {
    let full = Rect::new(Point::zero(), dim);
    let Some(mut crop) = crop_area else {
        return full;
    };
    if let Some(active_area) = active_area {
        let Some(inside) = crop.intersect(&active_area) else {
            return full;
        };
        crop = inside.adapt(&active_area);
    }
    let original_width = active_area.map(|area| area.d.w).unwrap_or(raw_dim.w);
    if original_width > 0 {
        let scale_factor = dim.w as f32 / original_width as f32;
        if (scale_factor - 1.0).abs() > 1e-6 {
            crop.scale(scale_factor);
        }
    }
    let in_bounds = crop.p.x + crop.d.w <= dim.w && crop.p.y + crop.d.h <= dim.h;
    if crop.is_empty() || crop.d == dim || !in_bounds {
        full
    } else {
        crop
    }
}

fn cfa_white_balance(raw_image: &RawImage) -> Option<[f32; 3]> {
    let RawPhotometricInterpretation::Cfa(config) = &raw_image.photometric else {
        return None;
    };
    if raw_image.cpp != 1 || !config.cfa.is_rgb() || config.cfa.unique_colors() != 3 {
        return None;
    }
    if raw_image.wb_coeffs[0].is_nan() {
        Some([1.0; 3])
    } else {
        Some([
            raw_image.wb_coeffs[0],
            raw_image.wb_coeffs[1],
            raw_image.wb_coeffs[2],
        ])
    }
}

pub fn read_camera_match(file_bytes: &[u8]) -> Option<CameraMatch> {
    catch_unwind(AssertUnwindSafe(|| {
        develop_raw_image(file_bytes, true, 0.0, 0.0, true, true, None)
    }))
    .ok()?
    .ok()?
    .camera_match
}

pub fn read_as_shot(file_bytes: &[u8]) -> Option<AsShot> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );
    let is_monochrome = raw_image.cpp == 1
        && !matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_));

    Some(AsShot {
        white_balance: (!is_monochrome)
            .then(|| as_shot_white_balance(&raw_image))
            .flatten()
            .unwrap_or_else(WhiteBalance::reference),
        exposure: crate::decode::baseline_exposure::read(
            decoder.as_ref(),
            file_bytes,
            is_monochrome,
        ),
        source_peak: 1.0,
        camera_match: None,
    })
}

fn as_shot_white_balance(raw_image: &RawImage) -> Option<WhiteBalance> {
    // Sony lossless M/S RGB is already balanced; unity gains are not a camera neutral.
    if raw_image.make.eq_ignore_ascii_case("SONY")
        && raw_image.cpp == 3
        && matches!(
            raw_image.photometric,
            RawPhotometricInterpretation::LinearRaw
        )
        && raw_image.wb_coeffs[..3] == [1.0; 3]
    {
        return None;
    }

    as_shot_color(raw_image).map(|(white_balance, _)| white_balance)
}

fn camera_neutral(raw_image: &RawImage) -> [f32; 4] {
    if raw_image.wb_coeffs[0].is_nan() {
        [1.0; 4]
    } else {
        raw_image.wb_coeffs.map(|c| 1.0 / c)
    }
}

fn as_shot_color(raw_image: &RawImage) -> Option<(WhiteBalance, FlatMatrix)> {
    let neutral = camera_neutral(raw_image);

    if let (Some(matrix_a), Some(matrix_d65)) = (
        illuminant_color_matrix(raw_image, Illuminant::A),
        illuminant_color_matrix(raw_image, Illuminant::D65),
    ) {
        return WhiteBalance::from_dual_illuminant_camera_neutral(matrix_a, matrix_d65, &neutral);
    }

    let color_matrix = primary_color_matrix(raw_image)?;
    WhiteBalance::from_camera_neutral(color_matrix, &neutral)
        .map(|white_balance| (white_balance, color_matrix.clone()))
}

fn rgb_pixels_to_rgb(
    data: Vec<[f32; 3]>,
    width: u32,
    height: u32,
) -> Result<ImageBuffer<Rgb<f32>, Vec<f32>>> {
    ImageBuffer::from_raw(width, height, data.into_flattened())
        .ok_or_else(|| anyhow!("Developed image size does not match its dimensions"))
}

pub fn raw_dimensions(file_bytes: &[u8]) -> Option<(usize, usize)> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let raw_img = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    Some((raw_img.width, raw_img.height))
}

pub fn get_fast_demosaic_scale_factor(
    file_bytes: &[u8],
    decoded_width: u32,
    decoded_height: u32,
) -> f32 {
    if let Some((raw_width, raw_height)) = raw_dimensions(file_bytes) {
        let max_orig = (raw_width as f32).max(raw_height as f32);
        let max_comp = (decoded_width as f32).max(decoded_height as f32);
        if max_orig > 0.0 {
            let ratio = max_comp / max_orig;
            if ratio > 0.1 && ratio < 0.29 {
                return 0.25;
            } else if (0.29..0.4).contains(&ratio) {
                return 1.0 / 3.0;
            } else if (0.4..0.75).contains(&ratio) {
                return 0.5;
            }
        }
    }
    1.0
}
