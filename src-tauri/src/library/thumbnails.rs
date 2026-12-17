use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, ThumbnailSource};
use crate::decode::as_shot::as_shot;
use crate::decode::formats::{is_raw_file, is_video_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped};
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::{parse_virtual_path, run_batch_workers};
use crate::masks::generation::MaskDefinition;
use crate::metadata::exif_processing;
use crate::metadata::sidecar::{ImageMetadata, is_image_edited};
use crate::render::adjustment_utils::{effective_baseline_exposure, is_default_adjustments};
use crate::render::geometry::{
    Crop, apply_coarse_rotation, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image;
use crate::render::gpu::processor::RenderRequest;
use crate::render::image_processing::{
    apply_cpu_default_raw_processing, apply_exposure, fitted_size,
};
use crate::render::options::{resolve_render_options, resolve_tonemapper_override};
use crate::render::preview::cached_base_image;
use crate::render::source::{Frame, RenderSource, SourceTransform};
use crate::render::uniforms::get_all_adjustments_from_json;
use crate::video::engine::transparency::transparent_still;
use anyhow::Result;
use image::{DynamicImage, GenericImageView, Rgb32FImage, Rgba32FImage};
use imgref::ImgRef;
use rayon::prelude::*;
use rgb::FromSlice;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager};

pub fn resolve_thumbnail_cache_dir(app_handle: &AppHandle) -> std::result::Result<PathBuf, String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    let thumb_cache_dir = cache_dir.join("thumbnails");
    if !thumb_cache_dir.exists() {
        fs::create_dir_all(&thumb_cache_dir).map_err(|e| e.to_string())?;
    }
    Ok(thumb_cache_dir)
}

pub fn emit_thumbnail_cache_setup_error(app_handle: &AppHandle, path: &str, reason: &str) {
    let _ = app_handle.emit(
        "thumbnail-generation-error",
        serde_json::json!({ "path": path, "reason": reason }),
    );
}

pub fn thumbnail_render_key(settings: &AppSettings, is_raw: bool) -> String {
    let render = resolve_render_options(settings, is_raw);
    format!(
        "RenderOptions {{ tonemapper_override: {:?}, non_raw_tonemapper_override: {:?}, \
         baseline: {:?} }}{:?}",
        render.tonemapper_override,
        render.non_raw_tonemapper_override,
        render.baseline,
        settings.always_decode_raw_thumbnails
    )
}

pub fn thumbnail_adjustments(metadata: Option<&ImageMetadata>, source_path: &Path) -> Vec<u8> {
    match metadata {
        Some(metadata) => serde_json::to_vec(&crate::adjustments::develop_defaults::resolve(
            &metadata.adjustments,
            source_path,
        ))
        .unwrap_or_default(),
        None if crate::adjustments::develop_defaults::is_customized(source_path) => {
            serde_json::to_vec(&crate::render::adjustment_utils::default_adjustments(
                source_path,
            ))
            .unwrap_or_default()
        }
        None => Vec::new(),
    }
}

pub fn thumbnail_cache_key(
    path_str: &str,
    modified_secs: u64,
    adjustments_bytes: &[u8],
    render_key: &str,
) -> String {
    let (source_path, _) = parse_virtual_path(path_str);
    let mut hasher = blake3::Hasher::new();
    hasher.update(path_str.as_bytes());
    hasher.update(&modified_secs.to_le_bytes());
    hasher.update(adjustments_bytes);
    hasher.update(render_key.as_bytes());
    if may_have_alpha(&source_path) {
        hasher.update(CHECKERBOARD_KEY);
    }
    hasher.finalize().to_hex().to_string()
}

fn compute_thumbnail_cache_hash(
    path_str: &str,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<String> {
    let (source_path, _) = parse_virtual_path(path_str);
    let img_mod_time = fs::metadata(&source_path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(thumbnail_cache_key(
        path_str,
        img_mod_time,
        adjustments_bytes,
        &thumbnail_render_key(settings, is_raw_file(&source_path)),
    ))
}

const CHECKERBOARD_KEY: &[u8] = b"checkerboard";

const CHECKERBOARD_TILES: usize = 32;

const CHECKERBOARD_SHADES: [f32; 2] = [0.6, 0.4];

fn over_checkerboard(image: &DynamicImage) -> DynamicImage {
    let rgba = image.to_rgba32f();
    let (width, height) = rgba.dimensions();
    let row = width.max(1) as usize;
    let tile = (row.max(height as usize) / CHECKERBOARD_TILES).max(1);
    let mut rgb = Rgb32FImage::new(width, height);
    rgb.par_chunks_exact_mut(row * 3)
        .zip(rgba.par_chunks_exact(row * 4))
        .enumerate()
        .for_each(|(y, (out, pixels))| {
            for (x, (out, pixel)) in out
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(pixels.as_chunks::<4>().0)
                .enumerate()
            {
                let shade = CHECKERBOARD_SHADES[(x / tile + y / tile) % 2];
                let alpha = pixel[3];
                *out = [0, 1, 2].map(|c| pixel[c] * alpha + shade * (1.0 - alpha));
            }
        });
    DynamicImage::ImageRgb32F(rgb)
}

fn with_alpha(image: &DynamicImage, source_path: &Path, longest: u32) -> Option<Rgba32FImage> {
    let size = fitted_size(image.dimensions(), (longest, longest)).unwrap_or(image.dimensions());
    may_have_alpha(source_path)
        .then(|| transparent_still(image, source_path, size))
        .flatten()
}

fn checkered(image: DynamicImage, source_path: &Path, longest: u32) -> DynamicImage {
    match with_alpha(&image, source_path, longest) {
        Some(rgba) => over_checkerboard(&DynamicImage::ImageRgba32F(rgba)),
        None => image,
    }
}

const THUMBNAIL_SOURCE_CACHE_ENTRIES: usize = 8;

const THUMBNAIL_SOURCE_CACHE_BYTES: usize = 256 << 20;

fn find_embedded_jpeg<'a>(
    exif: &'a exif::Exif,
    file_bytes: &'a [u8],
    ifd: exif::In,
) -> Option<&'a [u8]> {
    let offset = exif
        .get_field(exif::Tag::JPEGInterchangeFormat, ifd)?
        .value
        .get_uint(0)? as usize;
    let len = exif
        .get_field(exif::Tag::JPEGInterchangeFormatLength, ifd)?
        .value
        .get_uint(0)? as usize;
    let tiff = if exif_processing::is_tiff(file_bytes) {
        file_bytes
    } else {
        exif.buf()
    };
    tiff.get(offset..offset + len)
}

fn apply_exif_orientation(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

fn reserve_thumbnail_decode(
    state: &AppState,
    source_path: &Path,
    file_bytes: &[u8],
    is_raw: bool,
) -> Option<crate::app::memory_budget::MemoryReservation> {
    let pixels = if is_raw {
        crate::app::memory_budget::raw_pixel_count(file_bytes)?
    } else {
        crate::app::memory_budget::image_pixel_count(source_path, false)?
    };
    state
        .memory_budget
        .reserve(pixels * if is_raw { 10 } else { 20 }, None)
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
        .get_field(exif::Tag::Orientation, ifd)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(1);

    Some(apply_exif_orientation(img, orientation))
}

pub(crate) fn try_load_embedded_raw_preview(
    source_path: &Path,
    target_res: u32,
) -> Option<DynamicImage> {
    let mmap = read_file_mapped(source_path).ok()?;
    let min_size = (target_res as f32 * 0.95) as u32;
    let large_enough = |preview: &DynamicImage| preview.width().max(preview.height()) >= min_size;

    match exif_processing::read_exif(&mmap) {
        Some(exif) => exif_embedded_preview(&exif, &mmap)
            .filter(large_enough)
            .or_else(|| image_loader::tiff_embedded_preview(&mmap).filter(large_enough)),
        None => image_loader::safe_embedded_preview_fallback(&mmap, &source_path.to_string_lossy())
            .filter(large_enough),
    }
}

pub fn generate_thumbnail_data(
    path_str: &str,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    app_handle: &AppHandle,
) -> anyhow::Result<DynamicImage> {
    let metadata = read_thumbnail_metadata(path_str, app_handle);
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        &settings,
        None,
    )
}

pub(crate) fn read_thumbnail_metadata(
    path_str: &str,
    app_handle: &AppHandle,
) -> Option<ImageMetadata> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    if is_cloud_placeholder(&sidecar_path) {
        enqueue_metadata(
            app_handle,
            path_str.to_string(),
            source_path.clone(),
            sidecar_path.clone(),
        );
        None
    } else {
        let mut metadata = fs::read_to_string(&sidecar_path)
            .ok()
            .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
        resolve_unedited_metadata(&mut metadata, path_str);
        metadata
    }
}

fn resolve_unedited_metadata(metadata: &mut Option<ImageMetadata>, path_str: &str) {
    let (source_path, _) = parse_virtual_path(path_str);
    if !crate::adjustments::develop_defaults::is_customized(&source_path) {
        return;
    }
    let meta = metadata.get_or_insert_with(ImageMetadata::default);
    if crate::render::adjustment_utils::is_unedited(&meta.adjustments) {
        crate::adjustments::develop_defaults::resolve_in_place(&mut meta.adjustments, &source_path);
    }
}

fn generate_thumbnail_data_with_metadata(
    path_str: &str,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    app_handle: &AppHandle,
    metadata: Option<&ImageMetadata>,
    settings: &AppSettings,
    before_decode: Option<&dyn Fn()>,
) -> anyhow::Result<DynamicImage> {
    let (source_path, _) = parse_virtual_path(path_str);
    let source_path_str = source_path.to_string_lossy().to_string();
    let is_raw = is_raw_file(&source_path_str);

    let null_adjustments = serde_json::Value::Null;
    let adjustments = metadata.map_or(&null_adjustments, |m| &m.adjustments);
    let prepared_base = preloaded_image
        .and_then(|img| cached_base_image(&app_handle.state::<AppState>(), img, adjustments));

    let always_decode_raw = settings.always_decode_raw_thumbnails.unwrap_or(false);
    let thumbnail_size = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let untouched = || {
        adjustments.is_null()
            || (crate::adjustments::develop_defaults::keeps_embedded_preview(&source_path)
                && is_default_adjustments(adjustments, &source_path))
    };

    if is_raw
        && preloaded_image.is_none()
        && !always_decode_raw
        && untouched()
        && let Some(preview) = try_load_embedded_raw_preview(&source_path, thumbnail_size)
    {
        return Ok(preview);
    }

    if let (Some(context), Some(meta)) = (gpu_context, metadata)
        && !meta.adjustments.is_null()
    {
        let state = app_handle.state::<AppState>();

        let base_cache_hash = crate::render::cache_utils::calculate_thumbnail_source_hash(
            path_str,
            &meta.adjustments,
        );

        let crop_data: Option<Crop> = serde_json::from_value(meta.adjustments["crop"].clone()).ok();

        let thumbnail_transform = |base: &ThumbnailSource| {
            let geometry = get_geometry_params_from_json(path_str, &meta.adjustments);
            let warp = (!is_geometry_identity(&geometry)).then_some(geometry);
            let mut transform = SourceTransform {
                warp,
                working_fit: Some((base.processing_dim, base.processing_dim)),
                effects: true,
                ..Default::default()
            };
            let (w, h) = transform.working_size(base.image.dimensions());
            let scale = if base.full_max_dim > 0 {
                w.max(h) as f32 / base.full_max_dim as f32
            } else {
                1.0
            } * base.raw_scale_factor;
            transform.frame = Frame::from_adjustments(&meta.adjustments).scale_crop(scale as f64);
            (transform, scale)
        };

        let cached_base: Option<Arc<ThumbnailSource>> = {
            let cache = state.thumbnail_source_cache.lock().unwrap();
            cache
                .get(path_str)
                .filter(|base| {
                    let (_, scale) = thumbnail_transform(base);
                    let sufficient_resolution = crop_data
                        .as_ref()
                        .filter(|c| c.width > 0.0 && c.height > 0.0)
                        .is_none_or(|c| {
                            (c.width as f32 * scale).max(c.height as f32 * scale)
                                >= thumbnail_size as f32 * 0.95
                        });
                    base.hash == base_cache_hash && sufficient_resolution
                })
                .cloned()
        };

        let base = if let Some(base) = cached_base {
            base
        } else {
            let mut raw_scale_factor = 1.0f32;

            let _decode_reservation;
            let composite_image: Cow<DynamicImage> = if let Some(cached) = &prepared_base {
                if let Some(img) = preloaded_image {
                    raw_scale_factor = crate::ai::upscale::scale_between(img, cached);
                }
                Cow::Borrowed(cached)
            } else if let Some(img) = preloaded_image {
                let prepared = image_loader::prepare_base_image(img, &source_path_str, adjustments);
                raw_scale_factor = crate::ai::upscale::scale_between(img, &prepared);
                prepared
            } else {
                if let Some(before_decode) = before_decode.filter(|_| !is_video_file(&source_path))
                {
                    before_decode();
                }
                let mmap_guard;
                let vec_guard;

                let file_slice: &[u8] = match read_file_mapped(&source_path) {
                    Ok(mmap) => {
                        mmap_guard = Some(mmap);
                        mmap_guard.as_ref().unwrap()
                    }
                    Err(e) => {
                        if preloaded_image.is_none() {
                            log::warn!("Fallback read for {}: {}", source_path_str, e);
                        }
                        let bytes = fs::read(&source_path).map_err(|io_err| {
                            anyhow::anyhow!(
                                "Fallback read failed for {}: {}",
                                source_path_str,
                                io_err
                            )
                        })?;
                        vec_guard = Some(bytes);
                        vec_guard.as_ref().unwrap()
                    }
                };

                _decode_reservation =
                    reserve_thumbnail_decode(&state, &source_path, file_slice, is_raw);
                crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
                let (img, upscale) = image_loader::load_and_prepare(
                    file_slice,
                    &source_path_str,
                    adjustments,
                    true,
                    settings,
                    None,
                )?;

                raw_scale_factor = upscale;
                Cow::Owned(img)
            };

            let full_max_dim = composite_image.width().max(composite_image.height());
            let original_dims =
                crate::masks::anchor::original_dims(&composite_image, raw_scale_factor);
            let texture_limit = context.limits.max_texture_dimension_2d;

            let mut processing_dim = thumbnail_size;
            if let Some(c) = &crop_data
                && c.width > 0.0
                && c.height > 0.0
            {
                let crop_max_dim_loaded = c.width.max(c.height) * raw_scale_factor as f64;
                if crop_max_dim_loaded > 0.0 {
                    processing_dim = ((thumbnail_size as f64 * full_max_dim as f64
                        / crop_max_dim_loaded)
                        .round() as u32)
                        .min(full_max_dim);
                }
            }

            let has_geometry =
                !is_geometry_identity(&get_geometry_params_from_json(path_str, &meta.adjustments));
            let processing_dim = processing_dim.min(texture_limit);
            let working_image = match with_alpha(&composite_image, &source_path, processing_dim) {
                Some(rgba) => DynamicImage::ImageRgba32F(rgba),
                None => {
                    let working_dim = if has_geometry {
                        processing_dim.saturating_mul(2).min(full_max_dim)
                    } else {
                        processing_dim
                    }
                    .min(texture_limit);
                    if full_max_dim > working_dim {
                        crate::render::image_processing::downscale_f32_image(
                            &composite_image,
                            working_dim,
                            working_dim,
                        )
                    } else {
                        composite_image.into_owned()
                    }
                }
            };

            let base = Arc::new(ThumbnailSource {
                hash: base_cache_hash,
                image: Arc::new(working_image),
                original_dims,
                full_max_dim,
                processing_dim,
                raw_scale_factor,
            });
            let mut cache = state.thumbnail_source_cache.lock().unwrap();
            cache.remove(path_str);
            let bytes = |entry: &ThumbnailSource| entry.image.as_bytes().len();
            let mut total: usize = cache.values().map(|entry| bytes(entry)).sum();
            while !cache.is_empty()
                && (cache.len() >= THUMBNAIL_SOURCE_CACHE_ENTRIES
                    || total + bytes(&base) > THUMBNAIL_SOURCE_CACHE_BYTES)
            {
                let key = cache.keys().next().cloned().unwrap();
                total -= cache.remove(&key).map_or(0, |entry| bytes(&entry));
            }
            cache.insert(path_str.to_string(), Arc::clone(&base));
            base
        };

        let adjustments =
            crate::masks::anchor::anchored(&meta.adjustments, path_str, base.original_dims);
        let (transform, total_scale) = thumbnail_transform(&base);
        let source_id = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&(path_str, base.hash), &mut hasher);
            std::hash::Hasher::finish(&hasher)
        };
        let unscaled_crop_offset = crop_data.map_or((0.0, 0.0), |c| (c.x as f32, c.y as f32));
        let source = RenderSource::new(&base.image, source_id, &adjustments, transform).retouched(
            total_scale,
            (
                unscaled_crop_offset.0 * total_scale,
                unscaled_crop_offset.1 * total_scale,
            ),
            is_raw,
        );
        let (preview_w, preview_h) = source.size();

        let mask_definitions: Vec<MaskDefinition> = adjustments
            .get("masks")
            .and_then(|m| serde_json::from_value(m.clone()).ok())
            .unwrap_or_default();

        let mask_bitmaps = crate::masks::generation::get_cached_or_generate_masks(
            &state,
            path_str,
            &mask_definitions,
            preview_w,
            preview_h,
            total_scale,
            (
                unscaled_crop_offset.0 * total_scale,
                unscaled_crop_offset.1 * total_scale,
            ),
            &adjustments,
            Some(crate::masks::source::MaskBase {
                image: &base.image,
                units: base.image.width() as f32 / base.original_dims.0.max(1) as f32,
                is_raw,
            }),
        )
        .bitmaps;

        let gpu_adjustments = get_all_adjustments_from_json(
            &meta.adjustments,
            is_raw,
            as_shot(&source_path_str),
            resolve_render_options(settings, is_raw),
        );
        let lut_path = meta.adjustments["lutPath"].as_str();
        let lut = lut_path
            .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());

        let processed_image = process_and_get_dynamic_image(
            context,
            &state,
            &source,
            RenderRequest {
                adjustments: gpu_adjustments,
                mask_bitmaps: &mask_bitmaps,
                mask_cache_key: None,
                lut,
                roi: None,
                hsl_probe: false,
                motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                    &source,
                    (preview_w, preview_h),
                    (
                        unscaled_crop_offset.0 * total_scale,
                        unscaled_crop_offset.1 * total_scale,
                    ),
                    {
                        let (w, h) = source.transform.working_size(base.image.dimensions());
                        w.max(h) as f32
                    },
                ),
            },
            "generate_thumbnail_data",
        );
        let transparent = base.image.color().has_alpha();
        return processed_image
            .map(|image| {
                if transparent {
                    over_checkerboard(&image)
                } else {
                    image
                }
            })
            .map_err(|e| anyhow::anyhow!(e));
    }

    let _decode_reservation;
    let final_image: Cow<DynamicImage> = if let Some(cached) = &prepared_base {
        Cow::Borrowed(cached)
    } else if let Some(img) = preloaded_image {
        image_loader::prepare_base_image(img, &source_path_str, adjustments)
    } else {
        let is_video = is_video_file(&source_path);
        let display_only = adjustments.is_null()
            && resolve_render_options(settings, is_raw).tonemapper_override != Some(1);
        if is_video && display_only {
            return crate::video::thumbnail_frame(&source_path, thumbnail_size)
                .map_err(|e| anyhow::anyhow!(e));
        }
        if let Some(before_decode) = before_decode.filter(|_| !is_video) {
            before_decode();
        }
        let mmap_guard;
        let vec_guard;
        let file_slice: &[u8] = match read_file_mapped(&source_path) {
            Ok(mmap) => {
                mmap_guard = mmap;
                &mmap_guard
            }
            Err(e) => {
                log::warn!("Fallback read for {}: {}", source_path_str, e);
                vec_guard = fs::read(&source_path)?;
                &vec_guard
            }
        };
        _decode_reservation = reserve_thumbnail_decode(
            &app_handle.state::<AppState>(),
            &source_path,
            file_slice,
            is_raw,
        );
        if adjustments.is_null() {
            crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
        }
        if !is_raw && display_only {
            return image_loader::load_display_image(
                file_slice,
                &source_path_str,
                Some(thumbnail_size),
            )
            .map(|image| checkered(image, &source_path, thumbnail_size));
        }
        Cow::Owned(
            image_loader::load_and_prepare(
                file_slice,
                &source_path_str,
                adjustments,
                true,
                settings,
                None,
            )?
            .0,
        )
    };

    let mut owned_image = final_image.into_owned();
    if adjustments.is_null() {
        owned_image = render_unedited(owned_image, &source_path_str, settings, is_raw);
    }
    crate::render::image_processing::apply_working_display_to_srgb(&mut owned_image, is_raw);
    let owned_image = checkered(owned_image, &source_path, thumbnail_size);

    let fallback_orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    Ok(apply_coarse_rotation(Cow::Owned(owned_image), fallback_orientation_steps).into_owned())
}

pub(crate) fn render_unedited(
    image: DynamicImage,
    source_path: &str,
    settings: &AppSettings,
    is_raw: bool,
) -> DynamicImage {
    let render = resolve_render_options(settings, is_raw);
    let mut image = apply_exposure(
        image,
        effective_baseline_exposure(
            &serde_json::Value::Null,
            as_shot(source_path),
            render.baseline,
        ),
    );
    if render.tonemapper_override == Some(1) {
        if !is_raw {
            image = crate::render::image_processing::apply_srgb_to_linear(image);
        }
        crate::render::image_processing::apply_cpu_agx_tonemap(&mut image);
    } else if is_raw {
        apply_cpu_default_raw_processing(&mut image);
    } else {
        crate::decode::hdr_source::roll_off_encoded(&mut image, as_shot(source_path).source_peak);
    }
    image
}

fn encode_thumbnail(image: &DynamicImage, target_width: u32) -> Result<Vec<u8>> {
    let downscaled = crate::render::image_processing::downscale_f32_image_if_needed(
        image,
        target_width,
        target_width,
    );
    let thumbnail = downscaled.as_ref().unwrap_or(image).to_rgba8();
    let (width, height) = thumbnail.dimensions();
    let pixels = ImgRef::new(
        thumbnail.as_raw().as_rgba(),
        width as usize,
        height as usize,
    );
    crate::render::preview_jpeg::encode_rgba(pixels, 75, false)
        .map_err(|e| anyhow::anyhow!("Failed to encode thumbnail: {}", e))
}

fn generate_project_thumbnail(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    let cover = crate::video::project_files::project_cover(Path::new(path_str))
        .filter(|cover| !is_video_project_file(cover))?;
    let cover_hash = get_cache_key_hash(&cover, settings)?;
    let cache_hash = compute_thumbnail_cache_hash(path_str, cover_hash.as_bytes(), settings)?;
    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate && small_path.exists() && medium_path.exists() {
        crate::app::storage::mark_used(&small_path);
    } else {
        let (cover_small, cover_medium, _, _) = generate_single_thumbnail_and_cache(
            &cover,
            thumb_cache_dir,
            gpu_context,
            None,
            false,
            app_handle,
            settings,
            None,
        )?;
        let written =
            fs::copy(cover_small, &small_path).ok()? + fs::copy(cover_medium, &medium_path).ok()?;
        crate::app::storage::record_thumbnail_write(written);
    }
    Some((
        small_path.to_string_lossy().into_owned(),
        medium_path.to_string_lossy().into_owned(),
        0,
        false,
    ))
}

fn read_thumbnail_sidecar(
    path_str: &str,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> (Option<ImageMetadata>, u8, bool, Vec<u8>) {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    if is_cloud_placeholder(&sidecar_path) {
        enqueue_metadata(app_handle, path_str.to_string(), source_path, sidecar_path);
        return (None, 0, false, Vec::new());
    }
    let mut metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let adjustments_bytes = thumbnail_adjustments(metadata.as_ref(), &source_path);
    let (rating, is_edited) = match &metadata {
        Some(meta) => {
            let is_raw = crate::decode::formats::is_raw_file(path_str);
            let tm = resolve_tonemapper_override(settings, is_raw);
            (
                meta.meta.rating,
                is_image_edited(&meta.adjustments, &source_path, is_raw, tm),
            )
        }
        None => (0, false),
    };
    resolve_unedited_metadata(&mut metadata, path_str);
    (metadata, rating, is_edited, adjustments_bytes)
}

fn thumbnail_cache_paths(
    path_str: &str,
    thumb_cache_dir: &Path,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<(PathBuf, PathBuf)> {
    let cache_hash = compute_thumbnail_cache_hash(path_str, adjustments_bytes, settings)?;
    Some(cache_files(thumb_cache_dir, &cache_hash))
}

fn cache_files(thumb_cache_dir: &Path, cache_hash: &str) -> (PathBuf, PathBuf) {
    (
        thumb_cache_dir.join(format!("{}_small.jpg", cache_hash)),
        thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash)),
    )
}

fn cached_payload(
    path_str: &str,
    (small_path, medium_path): (PathBuf, PathBuf),
    rating: u8,
    is_edited: bool,
) -> Option<serde_json::Value> {
    if !(small_path.exists() && medium_path.exists()) {
        return None;
    }
    crate::app::storage::mark_used(&small_path);
    Some(thumbnail_payload(
        path_str,
        &small_path.to_string_lossy(),
        &medium_path.to_string_lossy(),
        rating,
        is_edited,
    ))
}

fn cached_thumbnail(
    path_str: &str,
    thumb_cache_dir: &Path,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<serde_json::Value> {
    let processing = &app_handle
        .state::<AppState>()
        .thumbnail_manager
        .processing_now;
    if is_video_project_file(path_str) || processing.lock().unwrap().contains(path_str) {
        return None;
    }
    let (_, rating, is_edited, adjustments_bytes) =
        read_thumbnail_sidecar(path_str, app_handle, settings);
    let files = thumbnail_cache_paths(path_str, thumb_cache_dir, &adjustments_bytes, settings)?;
    cached_payload(path_str, files, rating, is_edited)
}

fn offline_thumbnails(paths: &[String], thumb_cache_dir: &Path) -> Vec<serde_json::Value> {
    let Some(index) = crate::catalog::index::get() else {
        return Vec::new();
    };
    let stored = index
        .read(|conn| {
            paths
                .iter()
                .map(|path| crate::catalog::query::stored_thumbnail(conn, path))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    paths
        .iter()
        .zip(stored)
        .filter_map(|(path, stored)| {
            let (key, rating, is_edited) = stored?;
            cached_payload(path, cache_files(thumb_cache_dir, &key), rating, is_edited)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn generate_single_thumbnail_and_cache(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
    before_decode: Option<&dyn Fn()>,
) -> Option<(String, String, u8, bool)> {
    if is_video_project_file(path_str) {
        return generate_project_thumbnail(
            path_str,
            thumb_cache_dir,
            gpu_context,
            force_regenerate,
            app_handle,
            settings,
        );
    }

    let (source_path, _) = parse_virtual_path(path_str);
    let (metadata, rating, is_edited, adjustments_bytes) =
        read_thumbnail_sidecar(path_str, app_handle, settings);

    if let Some(remote) =
        crate::integrations::immich::placeholder_thumbnail(app_handle, path_str, thumb_cache_dir)
    {
        return remote.map(|(small, medium)| (small, medium, rating, is_edited));
    }

    let (small_path, medium_path) =
        thumbnail_cache_paths(path_str, thumb_cache_dir, &adjustments_bytes, settings)?;

    if !force_regenerate && small_path.exists() && medium_path.exists() {
        crate::app::storage::mark_used(&small_path);
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }

    if is_cloud_placeholder(&source_path) {
        return None;
    }

    let target_width_small = settings.small_thumbnail_resolution.unwrap_or(480);
    let target_width_medium = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let current_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let thumb_result = generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        &current_settings,
        before_decode,
    );

    if let Ok(thumb_image) = thumb_result
        && let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        )
    {
        let _ = fs::write(&small_path, &small_data);
        let _ = fs::write(&medium_path, &medium_data);
        crate::app::storage::record_thumbnail_write((small_data.len() + medium_data.len()) as u64);
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }
    None
}

fn prefetch_source_file(path_str: &str) {
    let (source_path, _) = parse_virtual_path(path_str);
    if let Ok(mut file) = std::fs::File::open(&source_path) {
        let _ = std::io::copy(&mut file, &mut std::io::sink());
    }
}

pub fn start_thumbnail_workers(app_handle: tauri::AppHandle) {
    let state = app_handle.state::<AppState>();
    let manager = state.thumbnail_manager.clone();
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let thread_count = settings.thumbnail_worker_threads.unwrap_or(4).clamp(1, 16);

    for worker in 0..thread_count {
        let app_clone = app_handle.clone();
        let manager_clone = manager.clone();

        std::thread::spawn(move || {
            loop {
                let path_to_process: String = {
                    let mut queue = manager_clone.queue.lock().unwrap();
                    while queue.is_empty() {
                        queue = manager_clone.cvar.wait(queue).unwrap();
                    }
                    let path = queue.pop_back().unwrap();

                    let mut processing = manager_clone.processing_now.lock().unwrap();
                    if processing.contains(&path) {
                        let state = app_clone.state::<AppState>();
                        increment_thumbnail_progress(&state, &app_clone);
                        continue;
                    }
                    processing.insert(path.clone());
                    path
                };
                if worker > 0 {
                    crate::video::wait_while_busy();
                }

                let state = app_clone.state::<AppState>();
                let gpu_context = get_or_init_gpu_context(&state, &app_clone).ok();

                let current_settings = load_settings(app_clone.clone()).unwrap_or_default();

                if let Ok(cache_dir) = resolve_thumbnail_cache_dir(&app_clone) {
                    let prefetch = || {
                        if manager_clone.rotational_disk.load(Ordering::Relaxed) {
                            let _io_permit = manager_clone.io_gate.lock().unwrap();
                            prefetch_source_file(&path_to_process);
                        }
                    };

                    let result = generate_single_thumbnail_and_cache(
                        &path_to_process,
                        &cache_dir,
                        gpu_context.as_ref(),
                        None,
                        false,
                        &app_clone,
                        &current_settings,
                        Some(&prefetch),
                    );

                    if let Some((small_path, medium_path, rating, is_edited)) = result {
                        emit_thumbnail_generated(
                            &app_clone,
                            &path_to_process,
                            &small_path,
                            &medium_path,
                            rating,
                            is_edited,
                        );
                    }
                    increment_thumbnail_progress(&state, &app_clone);
                }
                manager_clone
                    .processing_now
                    .lock()
                    .unwrap()
                    .remove(&path_to_process);
            }
        });
    }
}

const MAX_QUEUED_THUMBNAILS: usize = 500;

#[tauri::command]
pub async fn update_thumbnail_queue(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    let manager = &state.thumbnail_manager;

    if paths.is_empty() {
        manager.cleared.fetch_add(1, Ordering::SeqCst);
        manager.queue.lock().unwrap().clear();
        let mut tracker = state.thumbnail_progress.lock().unwrap();
        tracker.total = 0;
        tracker.completed = 0;
        drop(tracker);

        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": 0, "total": 0 }),
        );
        manager.cvar.notify_all();
        return Ok(());
    }

    let cleared = manager.cleared.load(Ordering::SeqCst);
    let request = manager.requests.fetch_add(1, Ordering::SeqCst) + 1;
    let rotational = manager.rotational_disk.load(Ordering::Relaxed);
    let lookup_handle = app_handle.clone();
    let (cached, mut missing) = tauri::async_runtime::spawn_blocking(move || {
        let mut seen = std::collections::HashSet::new();
        let (offline, unique_paths): (Vec<String>, Vec<String>) = paths
            .into_iter()
            .filter(|path| seen.insert(path.clone()))
            .take(MAX_QUEUED_THUMBNAILS)
            .partition(|path| {
                crate::catalog::index::roots::unavailable_source(&parse_virtual_path(path).0)
                    .is_some()
            });
        let settings = load_settings(lookup_handle.clone()).unwrap_or_default();
        let Ok(cache_dir) = resolve_thumbnail_cache_dir(&lookup_handle) else {
            return (Vec::new(), unique_paths);
        };
        let queued: std::collections::HashSet<String> = lookup_handle
            .state::<AppState>()
            .thumbnail_manager
            .queue
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let lookup_one = |path: &String| {
            if queued.contains(path) {
                return None;
            }
            cached_thumbnail(path, &cache_dir, &lookup_handle, &settings)
        };
        let lookup = || -> Vec<Option<serde_json::Value>> {
            unique_paths.par_iter().map(lookup_one).collect()
        };
        let found = if rotational {
            unique_paths.iter().map(lookup_one).collect()
        } else {
            match crate::library::listing::io_pool() {
                Some(pool) => pool.install(lookup),
                None => lookup(),
            }
        };
        let mut cached = offline_thumbnails(&offline, &cache_dir);
        let mut missing = Vec::new();
        for (path, hit) in unique_paths.into_iter().zip(found) {
            match hit {
                Some(hit) => cached.push(hit),
                None => missing.push(path),
            }
        }
        (cached, missing)
    })
    .await
    .map_err(|e| e.to_string())?;

    if manager.cleared.load(Ordering::SeqCst) != cleared {
        return Ok(());
    }
    if !cached.is_empty() {
        let _ = app_handle.emit("thumbnails-cached", cached);
    }
    if missing.is_empty() {
        return Ok(());
    }

    if rotational {
        missing.sort();
    }
    let mut queue = manager.queue.lock().unwrap();
    if manager.cleared.load(Ordering::SeqCst) != cleared {
        return Ok(());
    }
    if manager.newest_queued.load(Ordering::SeqCst) > request {
        let queued: std::collections::HashSet<&String> = queue.iter().collect();
        missing.retain(|path| !queued.contains(path));
        drop(queued);
        missing.truncate(MAX_QUEUED_THUMBNAILS.saturating_sub(queue.len()));
        for path in missing {
            queue.push_front(path);
        }
    } else {
        manager.newest_queued.store(request, Ordering::SeqCst);
        let requested: std::collections::HashSet<&String> = missing.iter().collect();
        queue.retain(|p| !requested.contains(p));
        drop(requested);
        while queue.len() + missing.len() > MAX_QUEUED_THUMBNAILS && queue.pop_front().is_some() {}
        for path in missing.into_iter().rev() {
            queue.push_back(path);
        }
    }

    let queue_len = queue.len();
    drop(queue);

    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.total = tracker.completed + queue_len;

    let current = tracker.completed;
    let total = tracker.total;
    drop(tracker);

    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": current, "total": total }),
    );

    manager.cvar.notify_all();
    Ok(())
}

pub fn add_to_thumbnail_queue(state: &AppState, count: usize, app_handle: &AppHandle) {
    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.total += count;
    let current = tracker.completed;
    let total = tracker.total;
    drop(tracker);

    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": current, "total": total }),
    );
}

pub fn increment_thumbnail_progress(state: &AppState, app_handle: &AppHandle) {
    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.completed += 1;
    let current = tracker.completed;
    let total = tracker.total;

    if current >= total {
        tracker.total = 0;
        tracker.completed = 0;
        drop(tracker);

        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": 0, "total": 0 }),
        );
        let _ = app_handle.emit("thumbnail-generation-complete", true);
    } else {
        drop(tracker);
        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": current, "total": total }),
        );
    }
}

fn thumbnail_payload(
    path: &str,
    small_thumbnail_path: &str,
    medium_thumbnail_path: &str,
    rating: u8,
    is_edited: bool,
) -> serde_json::Value {
    let ratio = image::image_dimensions(small_thumbnail_path)
        .ok()
        .filter(|(width, height)| *width > 0 && *height > 0)
        .map(|(width, height)| width as f64 / height as f64);
    serde_json::json!({
        "path": path,
        "thumbnailPath": small_thumbnail_path,
        "previewPath": medium_thumbnail_path,
        "rating": rating,
        "is_edited": is_edited,
        "ratio": ratio
    })
}

pub fn emit_thumbnail_generated(
    app_handle: &AppHandle,
    path: &str,
    small_thumbnail_path: &str,
    medium_thumbnail_path: &str,
    rating: u8,
    is_edited: bool,
) {
    let _ = app_handle.emit(
        "thumbnail-generated",
        thumbnail_payload(
            path,
            small_thumbnail_path,
            medium_thumbnail_path,
            rating,
            is_edited,
        ),
    );
}

#[tauri::command]
pub fn clear_thumbnail_cache(app_handle: AppHandle) -> Result<(), String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    let thumb_cache_dir = cache_dir.join("thumbnails");

    if thumb_cache_dir.exists() {
        fs::remove_dir_all(&thumb_cache_dir)
            .map_err(|e| format!("Failed to remove thumbnail cache: {}", e))?;
    }

    fs::create_dir_all(&thumb_cache_dir)
        .map_err(|e| format!("Failed to recreate thumbnail cache directory: {}", e))?;
    crate::app::storage::reset_thumbnail_estimate();

    Ok(())
}

pub fn get_cache_key_hash(path_str: &str, settings: &AppSettings) -> Option<String> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);

    let metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let adjustments_bytes = thumbnail_adjustments(metadata.as_ref(), &source_path);

    compute_thumbnail_cache_hash(path_str, &adjustments_bytes, settings)
}

pub fn get_cached_or_generate_thumbnail_image(
    path_str: &str,
    app_handle: &AppHandle,
    gpu_context: Option<&GpuContext>,
) -> Result<DynamicImage> {
    let thumb_cache_dir =
        resolve_thumbnail_cache_dir(app_handle).map_err(|e| anyhow::anyhow!(e))?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let target_width_small = settings.small_thumbnail_resolution.unwrap_or(480);
    let target_width_medium = settings.medium_thumbnail_resolution.unwrap_or(1280);

    if let Some(cache_hash) = get_cache_key_hash(path_str, &settings) {
        let cache_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

        if cache_path.exists() {
            if let Ok(image) = image::open(&cache_path) {
                crate::app::storage::mark_used(&cache_path);
                return Ok(image);
            }
            eprintln!(
                "Could not open cached thumbnail, regenerating: {:?}",
                cache_path
            );
        }

        let thumb_image = generate_thumbnail_data(path_str, gpu_context, None, app_handle)?;
        if let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        ) {
            let _ = fs::write(
                thumb_cache_dir.join(format!("{}_small.jpg", cache_hash)),
                &small_data,
            );
            let _ = fs::write(
                thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash)),
                &medium_data,
            );
            crate::app::storage::record_thumbnail_write(
                (small_data.len() + medium_data.len()) as u64,
            );
        }

        Ok(thumb_image)
    } else {
        generate_thumbnail_data(path_str, gpu_context, None, app_handle)
    }
}

pub(crate) fn regenerate_thumbnails(
    paths: impl Iterator<Item = String> + Send,
    app_handle: &AppHandle,
    settings: &AppSettings,
    force_regenerate: bool,
) {
    let state = app_handle.state::<AppState>();
    let thumb_cache_dir = match resolve_thumbnail_cache_dir(app_handle) {
        Ok(dir) => dir,
        Err(e) => {
            log::warn!("Unable to initialize thumbnail cache directory: {}", e);
            for path in paths {
                emit_thumbnail_cache_setup_error(app_handle, &path, &e);
                increment_thumbnail_progress(&state, app_handle);
            }
            return;
        }
    };

    let gpu_context = get_or_init_gpu_context(&state, app_handle).ok();

    run_batch_workers(paths, |path| {
        let path_str = path.as_str();
        let result = generate_single_thumbnail_and_cache(
            path_str,
            &thumb_cache_dir,
            gpu_context.as_ref(),
            None,
            force_regenerate,
            app_handle,
            settings,
            None,
        );

        if let Some((small_path, medium_path, rating, is_edited)) = result {
            emit_thumbnail_generated(
                app_handle,
                path_str,
                &small_path,
                &medium_path,
                rating,
                is_edited,
            );
        }

        increment_thumbnail_progress(&state, app_handle);
    });
}
