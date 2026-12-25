use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::Cursor;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, GenericImageView, GrayImage, Rgb, RgbImage, RgbaImage};
use ort::session::RunOptions;
use serde_json::Value;

use crate::ai::{connector, lama, models};
use crate::app::settings::load_settings;
use crate::app::state::{AiTaskToken, AppState};
use crate::masks::generation::{
    AiPatchDefinition, MaskContent, MaskDefinition, generate_mask_bitmap,
    resolve_warped_image_for_masks,
};
use crate::masks::morphology::{gaussian_blur_mask, grayscale_dilate};
use crate::render::geometry::{Crop, inverse_transform_mask, inverse_transform_point};
use crate::render::gpu::compute::upload_image;
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::image_processing::{apply_linear_to_srgb, apply_working_display_to_srgb};
use crate::render::preview::{base_image, prepared_base};
use crate::render::source::{Frame, RenderSource, fit_to_gpu, source_id};
use crate::retouch::clone_heal::{Bounds, SearchImage, find_source_offset, stroke_anchor};
use crate::retouch::live::patches_of;
use crate::retouch::object_removal::{Removal, RemovalWindow, Stop};
use crate::video::gpu::slot_image;

const CLOUD_API_URL: &str = "https://www.getrapidraw.com/api";
const CLOUD_MAX_SIDE: u32 = 2048;
const CLOUD_MIN_CONTEXT: u32 = 1024;
pub(crate) const FILL_THRESHOLD: u8 = 16;
const CONTEXT_MARGIN: u32 = 16;

fn adjustments_before_patch(patch_id: &str, current_adjustments: &Value) -> Value {
    let mut adjustments = current_adjustments.clone();
    if let Some(patches) = adjustments
        .get_mut("aiPatches")
        .and_then(|v| v.as_array_mut())
        && let Some(index) = patches
            .iter()
            .position(|p| p.get("id").and_then(|id| id.as_str()) == Some(patch_id))
    {
        patches.truncate(index);
    }
    if let Some(obj) = adjustments.as_object_mut() {
        obj.insert("aiUpscaleEnabled".to_string(), Value::Bool(false));
    }
    adjustments
}

fn retouched_base(
    context: &GpuContext,
    base: &DynamicImage,
    path: &str,
    adjustments: &Value,
    is_raw: bool,
) -> Result<Option<DynamicImage>, String> {
    let (fitted, scale) = fit_to_gpu(context, base);
    let mut source = RenderSource::edited(
        &fitted,
        source_id("generative-source", path, adjustments),
        path,
        adjustments,
    )
    .scaled(scale);
    source.transform.effects = false;
    source.transform.frame.crop = None;
    let mut source = source.retouched(scale, (0.0, 0.0), is_raw);
    let Some(retouch) = source.retouch.clone() else {
        return Ok(None);
    };
    source.transform.frame = Frame::default();
    let rendered = source.render(context, &upload_image(context, &fitted))?;
    let mut baked = base.to_rgb32f();
    retouch.bake_into(&*slot_image(context, &rendered)?, &mut baked);
    Ok(Some(DynamicImage::ImageRgb32F(baked)))
}

fn retouched_source(
    patch_id: &str,
    current_adjustments: &Value,
    state: &tauri::State<'_, AppState>,
    app_handle: &tauri::AppHandle,
) -> Result<(Arc<DynamicImage>, bool), String> {
    let mut adjustments = adjustments_before_patch(patch_id, current_adjustments);
    let loaded_image = state
        .original_image
        .lock()
        .unwrap()
        .clone()
        .ok_or("No original image loaded")?;
    crate::masks::anchor::resolve_loaded(&mut adjustments, &loaded_image, None);
    let is_raw = crate::adjustments::negative_conversion::effective_is_raw(
        loaded_image.is_raw,
        &adjustments,
    );
    let base = match crate::ai::upscale::is_enabled(current_adjustments) {
        true => prepared_base(&loaded_image, &adjustments),
        false => base_image(state, &loaded_image, &adjustments),
    };
    if patches_of(&adjustments).is_empty() {
        return Ok((base, is_raw));
    }
    let context = get_or_init_gpu_context(state, app_handle)?;
    let retouched = retouched_base(
        &context,
        &base,
        loaded_image.lens_path(),
        &adjustments,
        loaded_image.is_raw,
    )?;
    Ok((retouched.map_or(base, Arc::new), is_raw))
}

fn anchored_definition(
    definition: AiPatchDefinition,
    adjustments: &Value,
    state: &tauri::State<'_, AppState>,
) -> AiPatchDefinition {
    let loaded_image = state.original_image.lock().unwrap().clone();
    let (Some(loaded_image), Ok(mut value)) = (loaded_image, serde_json::to_value(&definition))
    else {
        return definition;
    };
    crate::masks::anchor::resolve_loaded_container(&mut value, adjustments, &loaded_image);
    serde_json::from_value(value).unwrap_or(definition)
}

fn prepare_source_image(
    patch_id: &str,
    current_adjustments: &Value,
    state: &tauri::State<'_, AppState>,
    app_handle: &tauri::AppHandle,
) -> Result<(DynamicImage, bool), String> {
    let (source, is_raw) = retouched_source(patch_id, current_adjustments, state, app_handle)?;
    let source = Arc::unwrap_or_clone(source);
    Ok(match is_raw {
        true => (apply_linear_to_srgb(source), is_raw),
        false => (source, is_raw),
    })
}

fn transformed_dimensions(img_w: u32, img_h: u32, adjustments: &Value) -> (u32, u32) {
    let orientation_steps = adjustments
        .get("orientationSteps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if orientation_steps % 2 == 1 {
        (img_h, img_w)
    } else {
        (img_w, img_h)
    }
}

fn raw_patch_mask(
    patch_definition: &AiPatchDefinition,
    path: &str,
    current_adjustments: &Value,
    state: &tauri::State<'_, AppState>,
    (trans_w, trans_h): (u32, u32),
) -> Result<image::GrayImage, String> {
    let mask_def = MaskDefinition {
        id: patch_definition.id.clone(),
        name: patch_definition.name.clone(),
        visible: patch_definition.visible,
        invert: patch_definition.invert,
        opacity: 100.0,
        adjustments: Value::Null,
        sub_masks: patch_definition.sub_masks.clone(),
    };

    let warped_image =
        resolve_warped_image_for_masks(state, current_adjustments, std::slice::from_ref(&mask_def));

    let mask_bitmap = generate_mask_bitmap(
        &mask_def,
        trans_w,
        trans_h,
        1.0,
        (0.0, 0.0),
        MaskContent {
            image: warped_image.as_ref(),
            ..Default::default()
        },
    )
    .ok_or("Failed to generate mask bitmap for this patch")?;

    Ok(inverse_transform_mask(
        mask_bitmap,
        path,
        current_adjustments,
    ))
}

pub(crate) fn calculate_mask_bounds(
    mask_bitmap: &image::GrayImage,
) -> Result<(usize, usize, usize, usize), String> {
    let (img_w, img_h) = mask_bitmap.dimensions();
    let mask_raw = mask_bitmap.as_raw();
    let img_w_usize = img_w as usize;
    let img_h_usize = img_h as usize;

    let mut min_y = img_h_usize;
    let mut max_y = 0;

    for y in 0..img_h_usize {
        let row_start = y * img_w_usize;
        if mask_raw[row_start..row_start + img_w_usize]
            .iter()
            .any(|&p| p > 0)
        {
            min_y = y;
            break;
        }
    }

    if min_y == img_h_usize {
        return Err("Mask is empty.".to_string());
    }

    for y in (min_y..img_h_usize).rev() {
        let row_start = y * img_w_usize;
        if mask_raw[row_start..row_start + img_w_usize]
            .iter()
            .any(|&p| p > 0)
        {
            max_y = y;
            break;
        }
    }

    let mut min_x = img_w_usize;
    let mut max_x = 0;
    for y in min_y..=max_y {
        let row_start = y * img_w_usize;
        let row = &mask_raw[row_start..row_start + img_w_usize];
        if let Some(first) = row.iter().position(|&p| p > 0)
            && first < min_x
        {
            min_x = first;
        }
        if let Some(last) = row.iter().rposition(|&p| p > 0)
            && last > max_x
        {
            max_x = last;
        }
    }

    Ok((min_x, max_x, min_y, max_y))
}

fn display_point_for(
    target: (f64, f64),
    guess: (f64, f64),
    width: f64,
    height: f64,
    path: &str,
    adjustments: &Value,
) -> (f64, f64) {
    let to_raw =
        |p: (f64, f64)| inverse_transform_point(p.0, p.1, width, height, path, adjustments);
    let mut point = guess;
    for _ in 0..8 {
        let raw = to_raw(point);
        let error = (target.0 - raw.0, target.1 - raw.1);
        if error.0.abs() < 0.01 && error.1.abs() < 0.01 {
            break;
        }
        let dx = to_raw((point.0 + 1.0, point.1));
        let dy = to_raw((point.0, point.1 + 1.0));
        let (j00, j01, j10, j11) = (dx.0 - raw.0, dy.0 - raw.0, dx.1 - raw.1, dy.1 - raw.1);
        let det = j00 * j11 - j01 * j10;
        if det.abs() < 1e-9 {
            break;
        }
        point.0 += (j11 * error.0 - j01 * error.1) / det;
        point.1 += (j00 * error.1 - j10 * error.0) / det;
    }
    point
}

fn visible_area(
    path: &str,
    adjustments: &Value,
    width: f64,
    height: f64,
    full_area: (i64, i64, i64, i64),
) -> (i64, i64, i64, i64) {
    let Ok(Crop {
        x,
        y,
        width: w,
        height: h,
    }) = serde_json::from_value::<Crop>(adjustments["crop"].clone())
    else {
        return full_area;
    };
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (cx, cy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
        let (rx, ry) = inverse_transform_point(cx, cy, width, height, path, adjustments);
        (min_x, max_x) = (min_x.min(rx), max_x.max(rx));
        (min_y, max_y) = (min_y.min(ry), max_y.max(ry));
    }
    (
        (min_x.ceil() as i64).max(full_area.0),
        (min_y.ceil() as i64).max(full_area.1),
        (max_x.floor() as i64).min(full_area.2),
        (max_y.floor() as i64).min(full_area.3),
    )
}

struct CleanupSpot {
    source: SearchImage,
    path: String,
    mask_bitmap: image::GrayImage,
    bounds: Bounds,
    anchor: (f64, f64),
    raw_anchor: (f64, f64),
    transformed: (f64, f64),
    is_heal: bool,
}

impl CleanupSpot {
    fn new(
        patch_definition: &AiPatchDefinition,
        current_adjustments: &Value,
        state: &tauri::State<'_, AppState>,
        app_handle: &tauri::AppHandle,
    ) -> Result<Self, String> {
        let loaded_image = state
            .original_image
            .lock()
            .unwrap()
            .clone()
            .ok_or("No original image loaded")?;
        let (base, linear) =
            retouched_source(&patch_definition.id, current_adjustments, state, app_handle)?;
        let (img_w, img_h) = loaded_image.image.dimensions();
        let (trans_w, trans_h) = transformed_dimensions(img_w, img_h, current_adjustments);
        let path = loaded_image.path.clone();
        let mask_bitmap = raw_patch_mask(
            patch_definition,
            &path,
            current_adjustments,
            state,
            (trans_w, trans_h),
        )?;
        let bounds = calculate_mask_bounds(&mask_bitmap)?;
        let anchor = stroke_anchor(patch_definition.sub_masks.iter().map(|sub| &sub.parameters))
            .ok_or("No brush strokes found for this spot.")?;
        let transformed = (trans_w as f64, trans_h as f64);
        let raw_anchor = inverse_transform_point(
            anchor.0,
            anchor.1,
            transformed.0,
            transformed.1,
            &path,
            current_adjustments,
        );
        let is_heal = patch_definition
            .sub_masks
            .iter()
            .any(|sm| sm.mask_type.eq_ignore_ascii_case("heal"));
        Ok(Self {
            source: SearchImage::new(base, (img_w, img_h), linear),
            path,
            mask_bitmap,
            bounds,
            anchor,
            raw_anchor,
            transformed,
            is_heal,
        })
    }

    fn search(
        &self,
        source_variant: Option<u32>,
        adjustments: &Value,
    ) -> Result<(f64, f64), String> {
        let (img_w, img_h) = self.source.size();
        let (width, height) = self.transformed;
        let search = |area| {
            find_source_offset(
                &self.source,
                &self.mask_bitmap,
                self.bounds,
                area,
                self.is_heal,
                source_variant.unwrap_or(0) as usize,
            )
        };
        let full_area = (0, 0, img_w as i64, img_h as i64);
        let offset = search(visible_area(
            &self.path,
            adjustments,
            width,
            height,
            full_area,
        ))
        .or_else(|| search(full_area))
        .ok_or("Could not find a matching source area for this spot.")?;
        let target = (
            self.raw_anchor.0 + offset.0 as f64,
            self.raw_anchor.1 + offset.1 as f64,
        );
        let guess = (
            self.anchor.0 + offset.0 as f64,
            self.anchor.1 + offset.1 as f64,
        );
        Ok(display_point_for(
            target,
            guess,
            width,
            height,
            &self.path,
            adjustments,
        ))
    }
}

#[tauri::command]
pub async fn find_clone_source(
    patch_definition: AiPatchDefinition,
    current_adjustments: Value,
    source_variant: Option<u32>,
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(f64, f64), String> {
    let patch_definition = anchored_definition(patch_definition, &current_adjustments, &state);
    CleanupSpot::new(&patch_definition, &current_adjustments, &state, &app_handle)?
        .search(source_variant, &current_adjustments)
}

async fn remove_object(
    source_image: &DynamicImage,
    mask: &GrayImage,
    fill_mask: &GrayImage,
    repeated: bool,
    app_handle: &tauri::AppHandle,
    cancel: Option<&Arc<AiTaskToken>>,
) -> Result<Option<Removal>, String> {
    let window = RemovalWindow::new(source_image, mask, fill_mask)?;
    if window.is_thin() {
        return Ok(None);
    }
    let cancelled = || cancel.is_some_and(|t| t.is_cancelled());
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _running = match cancel {
        Some(token) => tokio::select! {
            running = RUNNING.lock() => running,
            _ = token.wait_for_cancel() => return Err(models::CANCELLED.to_string()),
        },
        None => RUNNING.lock().await,
    };
    let dir = models::RemovalModels::download(app_handle, &cancelled)
        .await
        .map_err(|e| e.to_string())?;
    let variation = match repeated {
        true => RandomState::new().build_hasher().finish() as u16,
        false => 0,
    };
    let options = Arc::new(RunOptions::new().map_err(|e| e.to_string())?);
    let token = cancel.cloned();
    let mut removal = tauri::async_runtime::spawn_blocking({
        let options = Arc::clone(&options);
        let app_handle = app_handle.clone();
        move || {
            let mut models = models::RemovalModels::open(&app_handle, &dir)?;
            let requested = || token.as_ref().is_some_and(|t| t.is_cancelled());
            let stop = Stop {
                options: &options,
                requested: &requested,
            };
            let removal = window.remove(&mut models, variation as u32, &stop);
            models.park();
            removal
        }
    });
    let removal = match cancel {
        Some(token) => tokio::select! {
            removal = &mut removal => removal,
            _ = token.wait_for_cancel() => {
                let _ = options.terminate();
                removal.await
            }
        },
        None => removal.await,
    };
    removal
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn invoke_generative_replace_with_mask_def(
    path: String,
    patch_definition: AiPatchDefinition,
    current_adjustments: Value,
    use_fast_inpaint: bool,
    token: Option<String>,
    task_id: Option<String>,
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let _guard = task_id
        .as_ref()
        .map(|id| crate::app::state::AiTaskGuard::new(&state.active_ai_tasks, id.clone()));
    let cancel_flag = _guard.as_ref().map(|g| &g.token);

    if cancel_flag.as_ref().is_some_and(|t| t.is_cancelled()) {
        return Err("Task cancelled".to_string());
    }

    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let patch_definition = anchored_definition(patch_definition, &current_adjustments, &state);

    let (mut source_image, is_raw) = prepare_source_image(
        &patch_definition.id,
        &current_adjustments,
        &state,
        &app_handle,
    )?;
    apply_working_display_to_srgb(&mut source_image, false);
    let (img_w, img_h) = source_image.dimensions();

    let orientation_steps = current_adjustments
        .get("orientationSteps")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u8;
    let (trans_w, trans_h) = if orientation_steps % 2 == 1 {
        (img_h, img_w)
    } else {
        (img_w, img_h)
    };

    let mask_def_for_generation = MaskDefinition {
        id: patch_definition.id.clone(),
        name: patch_definition.name.clone(),
        visible: patch_definition.visible,
        invert: patch_definition.invert,
        opacity: 100.0,
        adjustments: serde_json::Value::Null,
        sub_masks: patch_definition.sub_masks.clone(),
    };

    let warped_image = resolve_warped_image_for_masks(
        &state,
        &current_adjustments,
        std::slice::from_ref(&mask_def_for_generation),
    );

    let mask_bitmap = generate_mask_bitmap(
        &mask_def_for_generation,
        trans_w,
        trans_h,
        1.0,
        (0.0, 0.0),
        MaskContent {
            image: warped_image.as_ref(),
            ..Default::default()
        },
    )
    .ok_or("Failed to generate mask bitmap for AI replace")?;

    let mask_bitmap = inverse_transform_mask(mask_bitmap, &path, &current_adjustments);
    let (fill_mask, mut blend_mask) = generation_masks(&mask_bitmap)?;

    if cancel_flag.as_ref().is_some_and(|t| t.is_cancelled()) {
        return Err("Task cancelled".to_string());
    }

    let removal = use_fast_inpaint || patch_definition.prompt.trim().is_empty();
    let object = if use_fast_inpaint && settings.ai_object_removal && settings.ai_gpu_acceleration {
        remove_object(
            &source_image,
            &mask_bitmap,
            &fill_mask,
            patch_definition.patch_data.is_some(),
            &app_handle,
            cancel_flag,
        )
        .await?
    } else {
        None
    };
    let (final_patch, patch_x, patch_y) = if let Some(object) = object {
        blend_mask = object.blend_mask;
        (object.patch, object.offset.0, object.offset.1)
    } else if use_fast_inpaint {
        models::with_lama(&app_handle, &state.ai_init_lock, |lama| {
            if cancel_flag.as_ref().is_some_and(|t| t.is_cancelled()) {
                return Err("Task cancelled".to_string());
            }
            lama::run_lama_inpainting(&source_image, &fill_mask, lama).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??
    } else if settings.ai_provider.as_deref() == Some("cloud")
        && let Some(auth_token) = token
    {
        let cloud_fut = cloud_inpaint(
            &source_image,
            &fill_mask,
            patch_definition.prompt,
            &auth_token,
        );

        if let Some(token) = cancel_flag.as_ref() {
            tokio::select! {
                res = cloud_fut => res?,
                _ = token.wait_for_cancel() => {
                    return Err("Task cancelled".to_string());
                }
            }
        } else {
            cloud_fut.await?
        }
    } else if settings.ai_provider.as_deref() == Some("ai-connector")
        && let Some(address) = settings.ai_connector_address
    {
        let base_url = format!("http://{}", address);

        let mut rgba_mask = RgbaImage::new(img_w, img_h);
        for (src_val, dst_chunk) in fill_mask.as_raw().iter().zip(rgba_mask.chunks_mut(4)) {
            let intensity = *src_val;
            dst_chunk[0] = intensity;
            dst_chunk[1] = intensity;
            dst_chunk[2] = intensity;
            dst_chunk[3] = 255;
        }
        let mask_image_dynamic = DynamicImage::ImageRgba8(rgba_mask);

        let (real_path_buf, _) = crate::library::sidecars::parse_virtual_path(&path);
        let real_path_str = real_path_buf.to_string_lossy().to_string();

        let inpaint_fut = connector::process_inpainting(
            &base_url,
            &real_path_str,
            &source_image,
            &mask_image_dynamic,
            patch_definition.prompt,
            None,
        );

        let inpainted = if let Some(token) = cancel_flag.as_ref() {
            tokio::select! {
                res = inpaint_fut => res.map_err(|e| e.to_string())?,
                _ = token.wait_for_cancel() => {
                    return Err("Task cancelled".to_string());
                }
            }
        } else {
            inpaint_fut.await.map_err(|e| e.to_string())?
        };
        let inpainted = if inpainted.dimensions() != (img_w, img_h) {
            image::imageops::resize(
                &inpainted,
                img_w,
                img_h,
                image::imageops::FilterType::Lanczos3,
            )
        } else {
            inpainted
        };
        (inpainted, 0, 0)
    } else {
        return Err(
            "No generative backend configured or connection invalid. Please check your AI settings."
                .to_string(),
        );
    };

    if cancel_flag.as_ref().is_some_and(|t| t.is_cancelled()) {
        return Err("Task cancelled".to_string());
    }

    encode_generated_patch(
        &source_image,
        &final_patch,
        (patch_x, patch_y),
        &blend_mask,
        is_raw,
        removal,
    )
    .map(|v| v.to_string())
}

pub(crate) fn fill_radius(diagonal: f64) -> u32 {
    (diagonal * 0.012).round().clamp(4.0, 24.0) as u32
}

fn generation_masks(mask: &GrayImage) -> Result<(GrayImage, GrayImage), String> {
    let (min_x, max_x, min_y, max_y) = calculate_mask_bounds(mask)?;
    let radius = fill_radius(((max_x - min_x + 1) as f64).hypot((max_y - min_y + 1) as f64));

    let (w, h) = mask.dimensions();
    let margin = radius * 2 + 2;
    let x0 = (min_x as u32).saturating_sub(margin);
    let y0 = (min_y as u32).saturating_sub(margin);
    let x1 = (max_x as u32 + margin + 1).min(w);
    let y1 = (max_y as u32 + margin + 1).min(h);

    let mut core = image::imageops::crop_imm(mask, x0, y0, x1 - x0, y1 - y0).to_image();
    let threshold = FILL_THRESHOLD.min(core.iter().copied().max().unwrap_or(1).max(1));
    core.iter_mut()
        .for_each(|v| *v = if *v >= threshold { 255 } else { 0 });

    let fill = grayscale_dilate(&core, (radius * 2) as u8);
    let mut blend = gaussian_blur_mask(&grayscale_dilate(&core, radius as u8), radius as f32 / 2.0);
    blend
        .iter_mut()
        .zip(core.iter())
        .for_each(|(b, c)| *b = (*b).max(*c));

    let mut fill_mask = GrayImage::new(w, h);
    let mut blend_mask = GrayImage::new(w, h);
    image::imageops::replace(&mut fill_mask, &fill, x0 as i64, y0 as i64);
    image::imageops::replace(&mut blend_mask, &blend, x0 as i64, y0 as i64);
    Ok((fill_mask, blend_mask))
}

pub(crate) fn context_window(min: usize, max: usize, min_size: u32, limit: u32) -> (u32, u32) {
    let size = (((max - min + 1) * 2) as u32).max(min_size).min(limit);
    let center = (min + max).div_ceil(2) as u32;
    (center.saturating_sub(size / 2).min(limit - size), size)
}

async fn cloud_inpaint(
    source_image: &DynamicImage,
    fill_mask: &GrayImage,
    prompt: String,
    token: &str,
) -> Result<(RgbaImage, u32, u32), String> {
    let (img_w, img_h) = source_image.dimensions();
    let (min_x, max_x, min_y, max_y) = calculate_mask_bounds(fill_mask)?;
    let (crop_x, crop_w) = context_window(min_x, max_x, CLOUD_MIN_CONTEXT, img_w);
    let (crop_y, crop_h) = context_window(min_y, max_y, CLOUD_MIN_CONTEXT, img_h);

    let src_crop =
        image::imageops::crop_imm(source_image, crop_x, crop_y, crop_w, crop_h).to_image();
    let mask_crop = image::imageops::crop_imm(fill_mask, crop_x, crop_y, crop_w, crop_h).to_image();

    let scale = (CLOUD_MAX_SIDE as f32 / crop_w.max(crop_h) as f32).min(1.0);
    let (model_src, model_mask) = if scale < 1.0 {
        let ai_w = ((crop_w as f32 * scale).round() as u32).max(1);
        let ai_h = ((crop_h as f32 * scale).round() as u32).max(1);
        let mut mask = image::imageops::resize(
            &mask_crop,
            ai_w,
            ai_h,
            image::imageops::FilterType::Triangle,
        );
        mask.iter_mut().filter(|v| **v > 0).for_each(|v| *v = 255);
        (
            image::imageops::resize(&src_crop, ai_w, ai_h, image::imageops::FilterType::Lanczos3),
            mask,
        )
    } else {
        (src_crop.clone(), mask_crop.clone())
    };

    let generated = connector::process_cloud_inpainting(
        CLOUD_API_URL,
        &DynamicImage::ImageRgba8(model_src),
        &DynamicImage::ImageLuma8(model_mask),
        prompt,
        token,
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut patch = generated.to_rgba8();
    if patch.dimensions() != (crop_w, crop_h) {
        patch = image::imageops::resize(
            &patch,
            crop_w,
            crop_h,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let float_crop = source_image
        .crop_imm(crop_x, crop_y, crop_w, crop_h)
        .to_rgb32f();
    match_grain(&mut patch, &float_crop, &mask_crop);

    Ok((patch, crop_x, crop_y))
}

fn luma_noise_sigma(
    (w, h): (u32, u32),
    luma: impl Fn(u32, u32) -> f32,
    include: impl Fn(u32, u32) -> bool,
) -> Option<f32> {
    let mut residuals = Vec::new();
    for y in (1..h.saturating_sub(1)).step_by(2) {
        for x in (1..w.saturating_sub(1)).step_by(2) {
            if !include(x, y) {
                continue;
            }
            let mut sum = 0.0;
            for dy in 0..3 {
                for dx in 0..3 {
                    sum += luma(x + dx - 1, y + dy - 1);
                }
            }
            residuals.push((luma(x, y) - sum / 9.0).abs());
        }
    }
    if residuals.len() < 256 {
        return None;
    }
    let mid = residuals.len() / 2;
    let (_, median, _) = residuals.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    Some(*median * 1.4826 / (8.0f32 / 9.0).sqrt())
}

pub(crate) fn mix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub(crate) fn gaussian_noise(x: u32, y: u32) -> f32 {
    let a = mix64(((y as u64) << 32) | x as u64);
    let b = mix64(a);
    let u1 = ((a >> 40) as f32 + 1.0) / (1u32 << 24) as f32;
    let u2 = (b >> 40) as f32 / (1u32 << 24) as f32;
    (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
}

fn match_grain(patch: &mut RgbaImage, source: &image::Rgb32FImage, fill: &GrayImage) {
    const STEP: u32 = 8;
    const QUANTIZATION_VARIANCE: f32 = 1.0 / 12.0;
    let (w, h) = fill.dimensions();
    let mut coarse = GrayImage::new(w.div_ceil(STEP), h.div_ceil(STEP));
    for (x, y, v) in fill.enumerate_pixels() {
        let c = coarse.get_pixel_mut(x / STEP, y / STEP);
        c[0] = c[0].max(v[0]);
    }
    let ring = grayscale_dilate(&coarse, 6);

    let source_luma = |x: u32, y: u32| {
        let p = source.get_pixel(x, y);
        (p[0].clamp(0.0, 1.0) + p[1].clamp(0.0, 1.0) + p[2].clamp(0.0, 1.0)) * 85.0
    };
    let patch_luma = |x: u32, y: u32| {
        let p = patch.get_pixel(x, y);
        (p[0] as f32 + p[1] as f32 + p[2] as f32) / 3.0
    };
    let Some(source_sigma) = luma_noise_sigma((w, h), source_luma, |x, y| {
        fill.get_pixel(x, y)[0] == 0 && ring.get_pixel(x / STEP, y / STEP)[0] > 0
    }) else {
        return;
    };
    let Some(patch_sigma) =
        luma_noise_sigma((w, h), patch_luma, |x, y| fill.get_pixel(x, y)[0] > 0)
    else {
        return;
    };

    let patch_variance = (patch_sigma * patch_sigma - QUANTIZATION_VARIANCE).max(0.0);
    let missing = (source_sigma * source_sigma - patch_variance)
        .max(0.0)
        .sqrt();
    if missing < 0.1 {
        return;
    }
    for (x, y, pixel) in patch.enumerate_pixels_mut() {
        if fill.get_pixel(x, y)[0] == 0 {
            continue;
        }
        let n = gaussian_noise(x, y) * missing;
        for c in &mut pixel.0[..3] {
            *c = (*c as f32 + n).round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn encode_generated_patch(
    source_image: &DynamicImage,
    final_patch: &RgbaImage,
    (patch_x, patch_y): (u32, u32),
    blend_mask: &GrayImage,
    is_raw: bool,
    removal: bool,
) -> Result<Value, String> {
    let (min_x, max_x, min_y, max_y) = calculate_mask_bounds(blend_mask)?;
    let (width, height) = blend_mask.dimensions();
    let min_x = (min_x as u32).saturating_sub(CONTEXT_MARGIN);
    let min_y = (min_y as u32).saturating_sub(CONTEXT_MARGIN);
    let crop_w = (max_x as u32 + CONTEXT_MARGIN).min(width - 1) - min_x + 1;
    let crop_h = (max_y as u32 + CONTEXT_MARGIN).min(height - 1) - min_y + 1;

    let color_image = RgbImage::from_fn(crop_w, crop_h, |out_x, out_y| {
        let (x, y) = (out_x + min_x, out_y + min_y);
        let px = final_patch
            .get_pixel_checked(x.wrapping_sub(patch_x), y.wrapping_sub(patch_y))
            .copied()
            .unwrap_or_else(|| source_image.get_pixel(x, y));
        Rgb([px[0], px[1], px[2]])
    });

    let output_mask =
        image::imageops::crop_imm(blend_mask, min_x, min_y, crop_w, crop_h).to_image();

    let mut color_buf = Cursor::new(Vec::with_capacity(32768));
    color_image
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut color_buf,
            95,
        ))
        .map_err(|e| e.to_string())?;
    let mut mask_buf = Cursor::new(Vec::with_capacity(32768));
    output_mask
        .write_to(&mut mask_buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;

    Ok(serde_json::json!({
        "color": general_purpose::STANDARD.encode(color_buf.get_ref()),
        "mask": general_purpose::STANDARD.encode(mask_buf.get_ref()),
        "offsetX": min_x,
        "offsetY": min_y,
        "width": crop_w,
        "height": crop_h,
        "isSrgbEncoded": is_raw,
        "removal": removal,
    }))
}
