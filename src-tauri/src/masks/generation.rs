use image::{DynamicImage, GenericImageView, GrayImage, Luma};
use rayon::prelude::*;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use tauri::ipc::Response;

use crate::app::state::AppState;
use crate::masks::ai::{
    generate_ai_depth_bitmap, generate_ai_foreground_bitmap, generate_ai_sky_bitmap,
    generate_ai_subject_bitmap,
};
use crate::masks::match_brush::generate_match_brush_bitmap;
use crate::masks::parametric::{generate_color_bitmap, generate_luminance_bitmap};
use crate::masks::shapes::{
    generate_brush_bitmap, generate_flow_bitmap, generate_linear_bitmap, generate_pen_bitmap,
    generate_radial_bitmap, generate_rectangle_bitmap,
};
use crate::masks::source::{MaskBase, MaskSource};
use crate::masks::transform::{TransformParams, output_to_source};
use crate::render::geometry::apply_geometry_warp;
use crate::render::image_processing::{
    apply_cpu_default_raw_processing, working_display_image_to_srgb8,
};
use crate::render::preview::mask_source;
use crate::retouch::live::{LiveSpace, live_key, live_retouch, patches_of};

const MASK_CACHE_LIMIT_BYTES: usize = 128 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(crate = "serde")]
#[serde(rename_all = "camelCase")]
pub enum SubMaskMode {
    Additive,
    Subtractive,
    Intersect,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(crate = "serde")]
#[serde(rename_all = "camelCase")]
pub struct SubMask {
    pub id: String,
    #[serde(rename = "type")]
    pub mask_type: String,
    pub visible: bool,
    #[serde(default)]
    pub invert: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    pub mode: SubMaskMode,
    pub parameters: Value,
}

fn default_opacity() -> f32 {
    100.0
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(crate = "serde")]
#[serde(rename_all = "camelCase")]
pub struct MaskDefinition {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub invert: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    pub adjustments: Value,
    pub sub_masks: Vec<SubMask>,
}

impl MaskDefinition {
    pub fn requires_warped_image(&self) -> bool {
        self.sub_masks
            .iter()
            .any(|sm| matches!(sm.mask_type.as_str(), "color" | "luminance" | "match-brush"))
    }

    pub fn analyses_warped_image(&self) -> bool {
        self.sub_masks
            .iter()
            .any(|sm| sm.mask_type == "match-brush")
    }

    pub fn follows_content(&self) -> bool {
        self.sub_masks
            .iter()
            .any(|sm| sm.visible && follows_content(&sm.mask_type))
    }
}

fn follows_content(mask_type: &str) -> bool {
    matches!(mask_type, "color" | "luminance" | "match-brush") || mask_type.starts_with("ai-")
}

#[derive(Clone, Copy, Debug)]
pub struct MaskSpace {
    pub size: (u32, u32),
    pub scale: f32,
    pub crop_offset: (f32, f32),
}

#[derive(Clone, Copy, Default)]
pub struct MaskContent<'a> {
    pub image: Option<&'a MaskSource>,
    pub patches: &'a [Value],
}

impl<'a> MaskContent<'a> {
    pub fn of(adjustments: &'a Value, image: Option<&'a MaskSource>) -> Self {
        Self {
            image,
            patches: patches_of(adjustments),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(crate = "serde")]
#[serde(rename_all = "camelCase")]
pub struct PatchData {
    pub color: String,
    pub mask: String,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(crate = "serde")]
#[serde(rename_all = "camelCase")]
pub struct AiPatchDefinition {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub invert: bool,
    pub prompt: String,
    #[serde(default)]
    pub patch_data: Option<PatchData>,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    pub sub_masks: Vec<SubMask>,
}

const AI_MASK_TYPES: [&str; 7] = [
    "ai-subject",
    "ai-foreground",
    "ai-sky",
    "ai-text",
    "ai-face",
    "ai-depth",
    "ai-skin",
];

/// The id of the mask the Skin Tone tool renders through. It is not one of the image's masks:
/// it is added after them so the shader can read it, and carries no adjustments of its own.
pub const SKIN_TONE_MASK_ID: &str = "__skinTone";

/// Whether the Skin Tone tool has a skin mask to work through. The mask is rendered even while
/// every slider is at zero, so the vectorscope can show the skin before it is corrected.
pub fn skin_tone_is_active(adjustments: &Value) -> bool {
    let has_mask = adjustments["skinTone"]["subMasks"]
        .as_array()
        .is_some_and(|sub_masks| {
            sub_masks
                .iter()
                .any(|sm| sm["visible"] != false && sm["parameters"]["maskDataBase64"].is_string())
        });
    has_mask && crate::render::adjustment_utils::is_tool_active(adjustments, "skinTone")
}

fn skin_tone_definition(adjustments: &Value) -> Option<MaskDefinition> {
    if !skin_tone_is_active(adjustments) {
        return None;
    }
    let sub_masks: Vec<SubMask> =
        serde_json::from_value(adjustments["skinTone"]["subMasks"].clone()).ok()?;
    Some(MaskDefinition {
        id: SKIN_TONE_MASK_ID.to_string(),
        name: SKIN_TONE_MASK_ID.to_string(),
        visible: true,
        invert: false,
        opacity: 100.0,
        adjustments: Value::Object(Default::default()),
        sub_masks,
    })
}

/// An AI mask is kept in the unrotated image, so it is placed with the image's own rotation
/// and flips, not the ones it was made under: those go stale when the image is straightened
/// or the mask is pasted onto an image with another crop.
pub fn align_ai_sub_masks(sub_masks: &mut [SubMask], adjustments: &Value) {
    let transform = [
        (
            "rotation",
            adjustments
                .get("rotation")
                .cloned()
                .unwrap_or(Value::from(0.0)),
        ),
        (
            "flipHorizontal",
            adjustments
                .get("flipHorizontal")
                .cloned()
                .unwrap_or(Value::from(false)),
        ),
        (
            "flipVertical",
            adjustments
                .get("flipVertical")
                .cloned()
                .unwrap_or(Value::from(false)),
        ),
        (
            "orientationSteps",
            adjustments
                .get("orientationSteps")
                .cloned()
                .unwrap_or(Value::from(0)),
        ),
    ];
    for sub_mask in sub_masks {
        if !AI_MASK_TYPES.contains(&sub_mask.mask_type.as_str()) {
            continue;
        }
        if let Some(params) = sub_mask.parameters.as_object_mut() {
            for (key, value) in &transform {
                params.insert(key.to_string(), value.clone());
            }
        }
    }
}

/// The image's masks, ready to render, followed by the Skin Tone tool's mask when it is on.
pub fn mask_definitions_from(adjustments: &Value) -> Vec<MaskDefinition> {
    let mut definitions: Vec<MaskDefinition> = adjustments
        .get("masks")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default();
    definitions.extend(skin_tone_definition(adjustments));
    for definition in &mut definitions {
        align_ai_sub_masks(&mut definition.sub_masks, adjustments);
    }
    definitions
}

/// The image's own masks, without the one the Skin Tone tool adds.
pub fn image_mask_definitions_from(adjustments: &Value) -> Vec<MaskDefinition> {
    let mut definitions = mask_definitions_from(adjustments);
    definitions.retain(|definition| definition.id != SKIN_TONE_MASK_ID);
    definitions
}

fn generate_all_bitmap(width: u32, height: u32) -> GrayImage {
    GrayImage::from_pixel(width, height, Luma([255]))
}

pub fn generate_sub_mask_bitmap(
    sub_mask: &SubMask,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    content: MaskContent,
) -> Option<GrayImage> {
    if !sub_mask.visible {
        return None;
    }
    let mut bitmap = sub_mask_bitmap(sub_mask, width, height, scale, crop_offset, content.image)?;
    if follows_content(&sub_mask.mask_type) {
        let space = LiveSpace::mask(MaskSpace {
            size: (width, height),
            scale,
            crop_offset,
        });
        if let Some(retouch) = live_retouch(content.patches, &space) {
            let size = bitmap.dimensions();
            retouch.follow(&mut bitmap, 1, size);
        }
    }
    Some(bitmap)
}

fn sub_mask_bitmap(
    sub_mask: &SubMask,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    warped_image: Option<&MaskSource>,
) -> Option<GrayImage> {
    match sub_mask.mask_type.as_str() {
        "radial" => Some(generate_radial_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "linear" => Some(generate_linear_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "rectangle" => Some(generate_rectangle_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "pen" => Some(generate_pen_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "brush" | "clone" | "heal" | "liquify" | "retouch" => Some(generate_brush_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "flow" => Some(generate_flow_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
        )),
        "color" => generate_color_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
            warped_image,
        ),
        "luminance" => generate_luminance_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
            warped_image,
        ),
        "match-brush" => generate_match_brush_bitmap(
            &sub_mask.parameters,
            width,
            height,
            scale,
            crop_offset,
            warped_image,
        ),
        "ai-subject" => {
            generate_ai_subject_bitmap(&sub_mask.parameters, width, height, scale, crop_offset)
        }
        "ai-foreground" | "ai-skin" => {
            generate_ai_foreground_bitmap(&sub_mask.parameters, width, height, scale, crop_offset)
        }
        "ai-sky" | "ai-text" | "ai-face" => {
            generate_ai_sky_bitmap(&sub_mask.parameters, width, height, scale, crop_offset)
        }
        "ai-depth" => {
            generate_ai_depth_bitmap(&sub_mask.parameters, width, height, scale, crop_offset)
        }
        "quick-eraser" => {
            generate_ai_subject_bitmap(&sub_mask.parameters, width, height, scale, crop_offset)
        }
        "all" => Some(generate_all_bitmap(width, height)),
        _ => None,
    }
}

pub fn generate_mask_bitmap(
    mask_def: &MaskDefinition,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    content: MaskContent,
) -> Option<GrayImage> {
    if !mask_def.visible || mask_def.sub_masks.is_empty() {
        return None;
    }

    let mut final_mask = GrayImage::new(width, height);

    for sub_mask in &mask_def.sub_masks {
        if let Some(mut sub_bitmap) =
            generate_sub_mask_bitmap(sub_mask, width, height, scale, crop_offset, content)
        {
            let invert = sub_mask.invert;
            let opacity_multiplier = (sub_mask.opacity / 100.0).clamp(0.0, 1.0);
            let mode = sub_mask.mode;

            final_mask
                .par_iter_mut()
                .zip(sub_bitmap.par_iter_mut())
                .for_each(|(pixel, sub_pixel)| {
                    if invert {
                        *sub_pixel = 255 - *sub_pixel;
                    }
                    if opacity_multiplier < 1.0 {
                        *sub_pixel = (*sub_pixel as f32 * opacity_multiplier) as u8;
                    }
                    *pixel = match mode {
                        SubMaskMode::Additive => (*pixel).max(*sub_pixel),
                        SubMaskMode::Subtractive => pixel.saturating_sub(*sub_pixel),
                        SubMaskMode::Intersect => (*pixel).min(*sub_pixel),
                    };
                });
        }
    }

    let invert = mask_def.invert;
    let opacity_multiplier = (mask_def.opacity / 100.0).clamp(0.0, 1.0);
    if invert || opacity_multiplier < 1.0 {
        final_mask.par_iter_mut().for_each(|pixel| {
            if invert {
                *pixel = 255 - *pixel;
            }
            if opacity_multiplier < 1.0 {
                *pixel = (*pixel as f32 * opacity_multiplier) as u8;
            }
        });
    }

    Some(final_mask)
}

#[derive(serde::Deserialize)]
pub struct MaskFrame {
    time: f64,
    width: u32,
    height: u32,
}

fn mask_at_frame(
    app_handle: &tauri::AppHandle,
    state: &AppState,
    mask_def: Value,
    orientation: Value,
    frame: &MaskFrame,
) -> Value {
    let path = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|loaded| loaded.lens_path().to_string())
        .unwrap_or_default();
    let mut look = serde_json::json!({ "orientationSteps": orientation });
    look["masks"] = Value::Array(vec![mask_def]);
    let size = (frame.width, frame.height);
    match crate::video::engine::look::masks_at(app_handle, &path, &look, frame.time, size) {
        Some(mut masks) => masks[0].take(),
        None => look["masks"][0].take(),
    }
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn generate_mask_overlay(
    mut mask_def: serde_json::Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    mut js_adjustments: Option<serde_json::Value>,
    source_frame: Option<MaskFrame>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    if let Some(ref mut adj) = js_adjustments {
        crate::render::adjustment_utils::hydrate_adjustments(&state, adj);
    }

    if let Some(sub_masks) = mask_def.get_mut("subMasks").and_then(|v| v.as_array_mut()) {
        let mut cache = state.patch_cache.lock().unwrap_or_else(|e| e.into_inner());
        crate::render::adjustment_utils::hydrate_sub_masks(sub_masks, &mut cache);
    }

    let loaded_image = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let (Some(adjustments), Some(loaded_image)) = (js_adjustments.as_mut(), loaded_image) {
        crate::masks::anchor::resolve_loaded_container(&mut mask_def, adjustments, &loaded_image);
        crate::masks::anchor::resolve_loaded(adjustments, &loaded_image, None);
    }

    if let Some(frame) = &source_frame {
        let orientation = js_adjustments.as_ref().map_or(Value::Null, |adjustments| {
            adjustments["orientationSteps"].clone()
        });
        mask_def = mask_at_frame(&app_handle, &state, mask_def, orientation, frame);
    }

    let mut parsed_mask_def: MaskDefinition = serde_json::from_value(mask_def)
        .map_err(|e| format!("Failed to parse hydrated mask_def: {}", e))?;
    if let Some(adj) = &js_adjustments {
        let is_image_mask = adj["masks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|mask| mask["id"].as_str() == Some(parsed_mask_def.id.as_str()));
        if is_image_mask {
            align_ai_sub_masks(&mut parsed_mask_def.sub_masks, adj);
        }
    }

    let scaled_crop_offset = (crop_offset.0 * scale, crop_offset.1 * scale);

    let warped_image = js_adjustments.as_ref().and_then(|adj| {
        resolve_warped_image_for_masks(&state, adj, std::slice::from_ref(&parsed_mask_def))
    });
    let tracked_patches =
        source_frame
            .as_ref()
            .zip(js_adjustments.as_ref())
            .and_then(|(frame, adj)| {
                crate::video::engine::look::patches_at(adj, frame.time, (frame.width, frame.height))
            });
    let patches = match &js_adjustments {
        Some(adj)
            if !patches_of(adj)
                .iter()
                .any(|patch| patch["id"].as_str() == Some(parsed_mask_def.id.as_str())) =>
        {
            tracked_patches
                .as_ref()
                .and_then(Value::as_array)
                .map_or_else(|| patches_of(adj), Vec::as_slice)
        }
        _ => &[],
    };
    let content = MaskContent {
        image: warped_image.as_ref(),
        patches,
    };

    if let Some(gray_mask) = generate_mask_bitmap(
        &parsed_mask_def,
        width,
        height,
        scale,
        scaled_crop_offset,
        content,
    ) {
        let palette = [255u8, 0, 0].repeat(256);
        let transparency: Vec<u8> = (0..=255u8).map(|i| (i as f32 * 0.5) as u8).collect();

        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, width, height);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(palette);
            encoder.set_trns(transparency);
            encoder.set_compression(png::Compression::Fast);
            encoder.set_filter(png::Filter::Adaptive);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer
                .write_image_data(gray_mask.as_raw())
                .map_err(|e| e.to_string())?;
            writer.finish().map_err(|e| e.to_string())?;
        }

        Ok(Response::new(buf))
    } else {
        Ok(Response::new(Vec::new()))
    }
}

#[tauri::command(async)]
pub fn sample_mask_reference(
    mut js_adjustments: Value,
    x: f32,
    y: f32,
    state: tauri::State<'_, AppState>,
) -> Result<Option<[u8; 3]>, String> {
    crate::render::adjustment_utils::hydrate_adjustments(&state, &mut js_adjustments);
    let warped = mask_source(&state, None, &js_adjustments, false)?;
    let (width, height) = warped.dimensions();
    let frame = crate::render::source::Frame::from_adjustments(&js_adjustments);
    let transform = TransformParams {
        rotation: frame.rotation,
        flip_horizontal: frame.flip_horizontal,
        flip_vertical: frame.flip_vertical,
        orientation_steps: frame.orientation,
        width,
        height,
        scale: 1.0,
        crop_offset: (0.0, 0.0),
    };
    let (source_x, source_y) = output_to_source(&transform, width, height)(x, y);
    let inside = source_x >= 0.0
        && source_y >= 0.0
        && (source_x as u32) < width
        && (source_y as u32) < height;
    Ok(inside.then(|| warped.rgb8(source_x as u32, source_y as u32)))
}

pub fn resolve_warped_image_for_masks(
    state: &tauri::State<AppState>,
    adjustments: &serde_json::Value,
    masks: &[MaskDefinition],
) -> Option<MaskSource> {
    masks
        .iter()
        .any(MaskDefinition::requires_warped_image)
        .then(|| {
            let analysis = masks.iter().any(MaskDefinition::analyses_warped_image);
            mask_source(state, None, adjustments, analysis).ok()
        })
        .flatten()
}

fn build_full_source_image(base_image: &DynamicImage, is_raw: bool) -> Cow<'_, DynamicImage> {
    let mut image = Cow::Borrowed(base_image);
    if is_raw {
        apply_cpu_default_raw_processing(image.to_mut());
    }
    image
}

pub fn build_converted_source_image<'a>(
    base_image: &'a DynamicImage,
    is_raw: bool,
    adjustments: &serde_json::Value,
) -> Cow<'a, DynamicImage> {
    let mut image = crate::adjustments::negative_conversion::apply_negative_conversion(
        Cow::Borrowed(base_image),
        is_raw,
        adjustments,
    );
    if crate::adjustments::negative_conversion::effective_is_raw(is_raw, adjustments) {
        apply_cpu_default_raw_processing(image.to_mut());
    }
    image
}

pub fn build_full_warped_image<'a>(
    base_image: &'a DynamicImage,
    is_raw: bool,
    path: &str,
    adjustments: &serde_json::Value,
) -> Cow<'a, DynamicImage> {
    apply_geometry_warp(
        build_full_source_image(base_image, is_raw),
        path,
        adjustments,
    )
}

pub fn build_full_warped_image_rgb8(
    base_image: &DynamicImage,
    is_raw: bool,
    path: &str,
    adjustments: &serde_json::Value,
) -> DynamicImage {
    let warped = build_full_warped_image(base_image, is_raw, path, adjustments);
    DynamicImage::ImageRgb8(working_display_image_to_srgb8(&warped))
}

pub fn build_mask_source(
    base_image: &DynamicImage,
    base_scale: f32,
    is_raw: bool,
    path: &str,
    adjustments: &serde_json::Value,
) -> DynamicImage {
    let canonical = (base_scale != 1.0).then(|| {
        let (w, h) = base_image.dimensions();
        crate::render::image_processing::downscale_f32_image(
            base_image,
            (w as f32 / base_scale).round() as u32,
            (h as f32 / base_scale).round() as u32,
        )
    });
    build_full_warped_image_rgb8(
        canonical.as_ref().unwrap_or(base_image),
        crate::adjustments::negative_conversion::effective_is_raw(is_raw, adjustments),
        path,
        adjustments,
    )
}

pub fn build_warped_image_for_masks(
    base_image: &DynamicImage,
    base_scale: f32,
    is_raw: bool,
    path: &str,
    adjustments: &serde_json::Value,
    masks: &[MaskDefinition],
) -> Option<MaskSource> {
    masks
        .iter()
        .any(MaskDefinition::requires_warped_image)
        .then(|| {
            MaskSource::full(Arc::new(build_mask_source(
                base_image,
                base_scale,
                is_raw,
                path,
                adjustments,
            )))
        })
}

pub struct GeneratedMasks {
    pub bitmaps: Vec<GrayImage>,
    owners: Vec<usize>,
    pub cache_key: u64,
}

impl GeneratedMasks {
    pub fn bitmap_of(&self, index: usize) -> Option<&GrayImage> {
        let at = self.owners.iter().position(|owner| *owner == index)?;
        self.bitmaps.get(at)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn get_cached_or_generate_masks(
    state: &tauri::State<AppState>,
    path: &str,
    definitions: &[MaskDefinition],
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    adjustments: &serde_json::Value,
    base: Option<MaskBase>,
) -> GeneratedMasks {
    let mut combined_hasher = DefaultHasher::new();
    let fallback = std::cell::OnceCell::new();
    let mut bitmaps = Vec::with_capacity(definitions.len());
    let mut owners = Vec::with_capacity(definitions.len());

    for (index, def) in definitions.iter().enumerate() {
        let mut hasher = DefaultHasher::new();
        let def_json = serde_json::to_string(&(
            &def.id,
            &def.name,
            def.visible,
            def.invert,
            def.opacity,
            &def.sub_masks,
        ))
        .unwrap_or_default();
        def_json.hash(&mut hasher);
        path.hash(&mut hasher);
        if def.requires_warped_image() {
            crate::render::cache_utils::calculate_geometry_hash(adjustments).hash(&mut hasher);
            base.map(|base| base.units.to_bits()).hash(&mut hasher);
        }
        if def.follows_content() {
            let space = LiveSpace::mask(MaskSpace {
                size: (width, height),
                scale,
                crop_offset,
            });
            live_key(patches_of(adjustments), &space).hash(&mut hasher);
        }
        width.hash(&mut hasher);
        height.hash(&mut hasher);
        scale.to_bits().hash(&mut hasher);
        crop_offset.0.to_bits().hash(&mut hasher);
        crop_offset.1.to_bits().hash(&mut hasher);
        let key = hasher.finish();

        let cached = state
            .mask_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();

        let bitmap = cached.or_else(|| {
            let warped_image = def
                .requires_warped_image()
                .then(|| {
                    mask_source(state, Some(path), adjustments, def.analyses_warped_image())
                        .ok()
                        .or_else(|| {
                            let base = base?;
                            Some(
                                fallback
                                    .get_or_init(|| base.source(path, adjustments, scale))
                                    .clone(),
                            )
                        })
                })
                .flatten();
            let generated = generate_mask_bitmap(
                def,
                width,
                height,
                scale,
                crop_offset,
                MaskContent::of(adjustments, warped_image.as_ref()),
            )?;

            let mut cache = state.mask_cache.lock().unwrap_or_else(|e| e.into_inner());
            let cached_bytes: usize = cache.values().map(|m| m.as_raw().len()).sum();
            if cache.len() > 50 || cached_bytes > MASK_CACHE_LIMIT_BYTES {
                cache.clear();
            }
            cache.insert(key, generated.clone());
            Some(generated)
        });

        (key, bitmap.is_some()).hash(&mut combined_hasher);
        if let Some(bitmap) = bitmap {
            owners.push(index);
            bitmaps.push(bitmap);
        }
    }

    GeneratedMasks {
        bitmaps,
        owners,
        cache_key: combined_hasher.finish(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ai_masks_follow_the_image_rotation() {
        let adjustments = json!({
            "rotation": 3.5,
            "flipHorizontal": true,
            "orientationSteps": 1,
            "masks": [{
                "id": "m", "name": "Mask", "visible": true, "invert": false, "adjustments": {},
                "subMasks": [
                    { "id": "a", "type": "ai-foreground", "visible": true, "mode": "additive",
                      "parameters": { "maskDataBase64": "x", "rotation": 0.0, "flipHorizontal": false,
                                      "flipVertical": false, "orientationSteps": 0 } },
                    { "id": "b", "type": "radial", "visible": true, "mode": "additive",
                      "parameters": { "rotation": 10.0 } }
                ]
            }]
        });
        let definitions = mask_definitions_from(&adjustments);
        let ai = &definitions[0].sub_masks[0].parameters;
        assert_eq!(ai["rotation"], json!(3.5));
        assert_eq!(ai["flipHorizontal"], json!(true));
        assert_eq!(ai["flipVertical"], json!(false));
        assert_eq!(ai["orientationSteps"], json!(1));
        assert_eq!(
            definitions[0].sub_masks[1].parameters["rotation"],
            json!(10.0)
        );
    }
}
