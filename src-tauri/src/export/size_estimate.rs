use crate::adjustments::lut_processing::get_or_load_lut;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::{gain_layer_for, load_base_image_from_bytes};
use crate::export::encode::encode_image_to_bytes;
use crate::export::gain_map;
use crate::export::geometry::{compute_export_output_size, upscale_factor};
use crate::export::settings::{ExportSettings, render_output_precision};
use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{MaskDefinition, get_cached_or_generate_masks};
use crate::masks::source::MaskBase;
use crate::render::adjustment_utils::{hydrate_adjustments, transformed_dimensions};
use crate::render::cache_utils::calculate_transform_hash;
use crate::render::geometry::Crop;
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::gpu::output::process_and_get_dynamic_image_with_precision;
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::options::RenderOptions;
use crate::render::preview::prepare_preview_source;
use crate::render::source::{RenderSource, fit_to_gpu, source_id};
use crate::render::uniforms::get_all_adjustments_from_json;
use image::{DynamicImage, GenericImageView};
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;

fn render_with_gain<T>(
    path: &str,
    settings: &AppSettings,
    options: RenderOptions,
    source: &RenderSource,
    render: impl FnOnce(&RenderSource) -> T,
) -> T {
    let gained = gain_layer_for(path, settings, options.headroom)
        .and_then(|(layer, weight)| Some((layer.apply(source.image()?, weight)?, weight)));
    match &gained {
        Some((image, weight)) => {
            let mut hasher = DefaultHasher::new();
            (source.id, weight.to_bits()).hash(&mut hasher);
            render(&RenderSource {
                pixels: crate::render::source::SourcePixels::Cpu(image),
                id: hasher.finish(),
                adjustments: source.adjustments,
                transform: source.transform.clone(),
                retouch: source.retouch.clone(),
                patches: source.patches,
                footage: source.footage,
                noise_key: source.noise_key,
            })
        }
        None => render(source),
    }
}

fn encoded_preview(
    render: impl Fn(RenderOptions, RenderOutputPrecision) -> Result<DynamicImage, String>,
    output_format: &str,
    export_settings: &ExportSettings,
    settings: &AppSettings,
    is_raw: bool,
) -> Result<(usize, (u32, u32)), String> {
    let preview = render(
        export_settings.render_options(output_format, settings, is_raw),
        render_output_precision(output_format, export_settings),
    )?;
    let mut bytes = encode_image_to_bytes(&preview, output_format, export_settings, None, None)?;
    if let Some(options) = export_settings.gain_map_render_options(output_format, settings, is_raw)
    {
        bytes = gain_map::attach(
            &bytes,
            &preview,
            &render(options, RenderOutputPrecision::Float)?,
            export_settings.color_space_for(output_format),
            export_settings.jpeg_quality,
        )?;
    }
    Ok((bytes.len(), preview.dimensions()))
}

#[tauri::command]
pub async fn estimate_export_sizes(
    paths: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Option<usize>, String> {
    if output_format.to_lowercase() == "cube" {
        return Ok(Some(1_050_000 * paths.len()));
    }

    if paths.is_empty() {
        return Ok(Some(0));
    }

    let first_path = &paths[0];
    let (source_path, sidecar_path) = parse_virtual_path(first_path);
    let source_path_str = source_path.to_string_lossy().to_string();

    let current_edit = match current_edit_adjustments {
        Some(adjustments) if Some(first_path) == current_edit_path.as_ref() => {
            let loaded_image = state
                .original_image
                .lock()
                .unwrap()
                .clone()
                .filter(|image| image.path == *first_path);
            match loaded_image {
                Some(loaded_image) => Some((loaded_image, adjustments)),
                None => return Ok(None),
            }
        }
        _ => None,
    };

    let context = get_or_init_gpu_context(&state, &app_handle)?;
    let is_raw = is_raw_file(&source_path_str);
    let settings = load_settings(app_handle.clone()).unwrap_or_default();

    let single_image_extrapolated_size: usize = if let Some((loaded_image, mut adjustments_clone)) =
        current_edit
    {
        hydrate_adjustments(&state, &mut adjustments_clone);
        crate::masks::anchor::resolve_loaded(&mut adjustments_clone, &loaded_image, None);

        const ESTIMATE_DIM: u32 = 1920;

        let new_transform_hash = calculate_transform_hash(&adjustments_clone);
        let cached_preview_lock = state.cached_preview.lock().unwrap();
        let cached = cached_preview_lock
            .as_ref()
            .filter(|c| c.transform_hash == new_transform_hash && c.gain_weight == 0)
            .map(|c| c.preview.clone());
        drop(cached_preview_lock);
        let preview = match cached {
            Some(preview) => preview,
            None => prepare_preview_source(
                &state,
                &context,
                &loaded_image,
                &adjustments_clone,
                ESTIMATE_DIM,
                None,
            )?,
        };
        let unscaled_crop_offset = preview.unscaled_crop_offset;
        let mut source = preview.render_source(&adjustments_clone);
        let (source_w, _) = source.size();
        source.transform.output_fit = Some((ESTIMATE_DIM, ESTIMATE_DIM));
        let (img_w, img_h) = source.size();
        let scale = preview.scale * img_w as f32 / source_w.max(1) as f32;
        let mask_definitions: Vec<MaskDefinition> = adjustments_clone
            .get("masks")
            .and_then(|m| serde_json::from_value(m.clone()).ok())
            .unwrap_or_default();

        let scaled_crop_offset = (
            unscaled_crop_offset.0 * scale,
            unscaled_crop_offset.1 * scale,
        );
        let source = source.retouched(scale, scaled_crop_offset, is_raw);

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &loaded_image.path,
            &mask_definitions,
            img_w,
            img_h,
            scale,
            scaled_crop_offset,
            &adjustments_clone,
            None,
        )
        .bitmaps;

        let lut = adjustments_clone["lutPath"]
            .as_str()
            .and_then(|p| get_or_load_lut(&state, p).ok());
        let render = |render: RenderOptions, precision: RenderOutputPrecision| {
            let mut all_adjustments = get_all_adjustments_from_json(
                &adjustments_clone,
                is_raw,
                loaded_image.as_shot,
                render,
            );
            all_adjustments.global.show_clipping = 0;
            render_with_gain(&loaded_image.path, &settings, render, &source, |source| {
                process_and_get_dynamic_image_with_precision(
                    &context,
                    &state,
                    source,
                    RenderRequest {
                        adjustments: all_adjustments,
                        mask_bitmaps: &mask_bitmaps,
                        mask_cache_key: None,
                        lut: lut.clone(),
                        roi: None,
                        hsl_probe: false,
                        motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                            source,
                            (img_w, img_h),
                            scaled_crop_offset,
                            loaded_image.image.width().max(loaded_image.image.height()) as f32
                                * scale,
                        ),
                    },
                    "estimate_export_size",
                    precision,
                )
            })
        };
        let (preview_byte_size, (processed_preview_w, processed_preview_h)) =
            encoded_preview(render, &output_format, &export_settings, &settings, is_raw)?;

        let (full_w, full_h) = transformed_dimensions(
            loaded_image.image.width(),
            loaded_image.image.height(),
            &adjustments_clone,
        );
        let upscale = upscale_factor(&adjustments_clone);
        let (full_w, full_h) = (full_w * upscale, full_h * upscale);

        let (final_full_w, final_full_h) =
            compute_export_output_size(full_w, full_h, &export_settings);

        let pixel_ratio = if processed_preview_w > 0 && processed_preview_h > 0 {
            (final_full_w as f64 * final_full_h as f64)
                / (processed_preview_w as f64 * processed_preview_h as f64)
        } else {
            1.0
        };

        (preview_byte_size as f64 * pixel_ratio) as usize
    } else {
        let metadata = crate::metadata::sidecar::load_sidecar(&sidecar_path);
        let mut js_adjustments = crate::adjustments::develop_defaults::resolve(
            &metadata.adjustments,
            Path::new(&source_path_str),
        )
        .into_owned();

        const ESTIMATE_DIM: u32 = 1280;

        let file_slice: Vec<u8>;
        let mmap_guard;
        let file_data: &[u8] = match read_file_mapped(Path::new(&source_path_str)) {
            Ok(mmap) => {
                mmap_guard = Some(mmap);
                mmap_guard.as_ref().unwrap()
            }
            Err(_) => {
                file_slice = fs::read(&source_path_str).map_err(|io_err| io_err.to_string())?;
                &file_slice
            }
        };

        let original_image =
            load_base_image_from_bytes(file_data, &source_path_str, true, &settings, None)
                .map_err(|e| e.to_string())?;

        let raw_scale_factor = if is_raw {
            crate::decode::raw_processing::get_fast_demosaic_scale_factor(
                file_data,
                original_image.width(),
                original_image.height(),
            )
        } else {
            1.0
        };

        crate::masks::anchor::resolve_anchors(
            &mut js_adjustments,
            None,
            &source_path_str,
            crate::masks::anchor::original_dims(&original_image, raw_scale_factor),
        );

        if let Some(crop_val) = js_adjustments.get_mut("crop")
            && let Ok(c) = serde_json::from_value::<Crop>(crop_val.clone())
        {
            *crop_val = serde_json::to_value(Crop {
                x: c.x * raw_scale_factor as f64,
                y: c.y * raw_scale_factor as f64,
                width: c.width * raw_scale_factor as f64,
                height: c.height * raw_scale_factor as f64,
            })
            .unwrap_or(serde_json::Value::Null);
        }

        let (fitted, fit_scale) = fit_to_gpu(&context, &original_image);
        let source = RenderSource::edited(
            &fitted,
            source_id("batch-estimate", &source_path_str, &js_adjustments),
            &source_path_str,
            &js_adjustments,
        );
        let unscaled_crop_offset = source.crop_offset();
        let mut source = source.scaled(fit_scale);
        let (fitted_w, fitted_h) = source.size();
        let (shrunk_w, shrunk_h) = (
            (fitted_w as f32 / fit_scale).round() as u32,
            (fitted_h as f32 / fit_scale).round() as u32,
        );
        source.transform.output_fit = Some((ESTIMATE_DIM, ESTIMATE_DIM));
        let (preview_w, preview_h) = source.size();
        let gpu_scale = if shrunk_w > 0 {
            preview_w as f32 / shrunk_w as f32
        } else {
            1.0
        };
        let total_scale = gpu_scale * raw_scale_factor;

        let mask_definitions: Vec<MaskDefinition> = js_adjustments
            .get("masks")
            .and_then(|m| serde_json::from_value(m.clone()).ok())
            .unwrap_or_default();
        let scaled_crop_offset = (
            unscaled_crop_offset.0 * gpu_scale,
            unscaled_crop_offset.1 * gpu_scale,
        );
        let source = source.retouched(total_scale, scaled_crop_offset, is_raw);

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &source_path_str,
            &mask_definitions,
            preview_w,
            preview_h,
            total_scale,
            scaled_crop_offset,
            &js_adjustments,
            Some(MaskBase {
                image: &original_image,
                units: raw_scale_factor,
                is_raw,
            }),
        )
        .bitmaps;

        let lut = js_adjustments["lutPath"]
            .as_str()
            .and_then(|p| get_or_load_lut(&state, p).ok());
        let source_as_shot = as_shot(&source_path_str);
        let render = |render: RenderOptions, precision: RenderOutputPrecision| {
            let mut all_adjustments =
                get_all_adjustments_from_json(&js_adjustments, is_raw, source_as_shot, render);
            all_adjustments.global.show_clipping = 0;
            render_with_gain(&source_path_str, &settings, render, &source, |source| {
                process_and_get_dynamic_image_with_precision(
                    &context,
                    &state,
                    source,
                    RenderRequest {
                        adjustments: all_adjustments,
                        mask_bitmaps: &mask_bitmaps,
                        mask_cache_key: None,
                        lut: lut.clone(),
                        roi: None,
                        hsl_probe: false,
                        motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                            source,
                            (preview_w, preview_h),
                            scaled_crop_offset,
                            original_image.width().max(original_image.height()) as f32 * gpu_scale,
                        ),
                    },
                    "estimate_batch_export_size",
                    precision,
                )
            })
        };
        let (single_image_estimated_size, (processed_preview_w, processed_preview_h)) =
            encoded_preview(render, &output_format, &export_settings, &settings, is_raw)?;

        let upscale = upscale_factor(&js_adjustments) as f32;
        let full_w = (shrunk_w as f32 / raw_scale_factor * upscale).round() as u32;
        let full_h = (shrunk_h as f32 / raw_scale_factor * upscale).round() as u32;

        let (final_full_w, final_full_h) =
            compute_export_output_size(full_w, full_h, &export_settings);

        let pixel_ratio = if processed_preview_w > 0 && processed_preview_h > 0 {
            (final_full_w as f64 * final_full_h as f64)
                / (processed_preview_w as f64 * processed_preview_h as f64)
        } else {
            1.0
        };

        (single_image_estimated_size as f64 * pixel_ratio) as usize
    };

    Ok(Some(single_image_extrapolated_size * paths.len()))
}
