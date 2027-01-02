use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, GrayImage, Luma, Rgb32FImage, RgbaImage, imageops};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::masks::generation::{
    MaskContent, MaskDefinition, MaskSpace, SubMask, generate_mask_bitmap,
};
use crate::masks::morphology::grayscale_dilate;
use crate::masks::shapes::BrushLine;
use crate::render::color_space::{srgb_decode, srgb_encode};
use crate::render::geometry::{GeometryParams, WarpModel};
use crate::render::gpu::compute::{
    Bind, ComputeEncoder, Grid, Group, IMAGE_FORMAT, Out, Slot, Tex,
};
use crate::render::source::{Affine, IDENTITY, SourceTransform, apply, inverse};
use crate::retouch::clone_heal::stroke_anchor;
use crate::retouch::inpainting::{FILL_THRESHOLD, calculate_mask_bounds, fill_radius};
use crate::retouch::liquify::{Field, displacement_field};
use crate::retouch::membrane::harmonic_fill;

const RING: f64 = 3.0;
const SIZE_STEP: u32 = 32;
const FINE_RELAX: usize = 64;
const COARSE_RELAX: usize = 32;
const CACHE_ENTRIES: usize = 12;
const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const WORK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
const FIELD_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
const FILL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const FILL_CACHE_ENTRIES: usize = 16;
const LOOKUP_SPACING: f64 = 16.0;
const MAX_STRETCH: f32 = 4.0;
const SCALE_PRECISION: f64 = 1e6;
const SEAM_MARGIN: f32 = 64.0;
const SEAM_ALIGN: u32 = 512;
const SAMPLED_STRING: usize = 4096;
const WORKING_PRIMARIES: &str = "rec2020";

fn bilinear(at: (f64, f64), texel: impl Fn(i64, i64) -> f32) -> f32 {
    let (fx, fy) = (at.0.floor(), at.1.floor());
    let (tx, ty) = ((at.0 - fx) as f32, (at.1 - fy) as f32);
    let (x, y) = (fx as i64, fy as i64);
    let top = texel(x, y) + (texel(x + 1, y) - texel(x, y)) * tx;
    let bottom = texel(x, y + 1) + (texel(x + 1, y + 1) - texel(x, y + 1)) * tx;
    top + (bottom - top) * ty
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pixels {
    Linear,
    Encoded,
    Mask,
}

#[derive(Clone, Debug)]
pub struct LiveSpace {
    size: (u32, u32),
    extent: (u32, u32),
    scale: f64,
    origin: (f64, f64),
    to_working: Affine,
    pixels: Pixels,
    source: (u32, u32),
    warp: Option<GeometryParams>,
}

impl LiveSpace {
    pub fn new(
        transform: &SourceTransform,
        source: (u32, u32),
        mask_scale: f32,
        crop_offset: (f32, f32),
        linear: bool,
    ) -> Self {
        let size = transform.working_size(source);
        let frame = &transform.frame;
        let extent = frame.oriented_size(size);
        let framed = frame.size(size);
        let ratio = framed.0 as f64 / transform.output_size(source).0.max(1) as f64;
        let (crop_x, crop_y, _, _) = frame.crop_rect(extent);
        Self {
            size,
            extent,
            scale: mask_scale as f64 * ratio,
            origin: (
                crop_offset.0 as f64 * ratio - crop_x as f64,
                crop_offset.1 as f64 * ratio - crop_y as f64,
            ),
            to_working: frame.to_working(size),
            pixels: if linear {
                Pixels::Linear
            } else {
                Pixels::Encoded
            },
            source,
            warp: transform.warp.clone(),
        }
    }

    pub fn following(&self) -> Self {
        Self {
            pixels: Pixels::Mask,
            ..self.clone()
        }
    }

    pub fn mask(space: MaskSpace) -> Self {
        Self {
            size: space.size,
            extent: space.size,
            scale: space.scale as f64,
            origin: (space.crop_offset.0 as f64, space.crop_offset.1 as f64),
            to_working: IDENTITY,
            pixels: Pixels::Mask,
            source: space.size,
            warp: None,
        }
    }

    fn frame_point(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            x * self.scale - self.origin.0,
            y * self.scale - self.origin.1,
        )
    }

    fn reduction(&self) -> f64 {
        let long = |size: (u32, u32)| size.0.max(size.1).max(1) as f64;
        long(self.source) / long(self.size)
    }

    fn unscaled(&self) -> Self {
        Self {
            size: self.source,
            scale: (self.scale * self.reduction() * SCALE_PRECISION).round() / SCALE_PRECISION,
            ..self.clone()
        }
    }

    fn raw_mapping(&self) -> RawMapping {
        let step = (
            self.source.0 as f64 / self.size.0.max(1) as f64,
            self.source.1 as f64 / self.size.1.max(1) as f64,
        );
        RawMapping {
            step,
            per_raw: self.scale * self.reduction(),
            model: self
                .warp
                .as_ref()
                .map(|params| WarpModel::new(params, self.source.0, self.source.1)),
        }
    }
}

struct RawMapping {
    step: (f64, f64),
    per_raw: f64,
    model: Option<WarpModel>,
}

impl RawMapping {
    fn raw(&self, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let source = ((x + 0.5) * self.step.0 - 0.5, (y + 0.5) * self.step.1 - 0.5);
        let (rx, ry) = match &self.model {
            Some(model) => model.raw_point(source.0, source.1)?,
            None => source,
        };
        Some((
            (rx + 0.5) / self.per_raw - 0.5,
            (ry + 0.5) / self.per_raw - 0.5,
        ))
    }

    fn working(&self, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let source = (
            (x + 0.5) * self.per_raw - 0.5,
            (y + 0.5) * self.per_raw - 0.5,
        );
        let (wx, wy) = match &self.model {
            Some(model) => model.warped_point(source.0, source.1)?,
            None => source,
        };
        Some((
            (wx + 0.5) / self.step.0 - 0.5,
            (wy + 0.5) / self.step.1 - 0.5,
        ))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    grid: Grid,
    origin: [i32; 2],
    offset: [f32; 2],
    frame: [u32; 2],
    coarsest: u32,
    linear: u32,
    to_mask: [[f32; 4]; 2],
    to_field: [[f32; 4]; 2],
    turn: [f32; 4],
    tone: [f32; 4],
}

fn rows(map: &Affine) -> [[f32; 4]; 2] {
    map.map(|row| [row[0] as f32, row[1] as f32, row[2] as f32, 0.0])
}

#[derive(Deserialize, Default)]
struct Strokes {
    #[serde(default)]
    lines: Vec<BrushLine>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Clone,
    Heal,
    Retouch,
    Liquify,
}

impl Kind {
    fn of(mask_type: &str) -> Option<Self> {
        match mask_type {
            "clone" => Some(Self::Clone),
            "heal" => Some(Self::Heal),
            "retouch" => Some(Self::Retouch),
            "liquify" => Some(Self::Liquify),
            _ => None,
        }
    }
}

fn kind_of(patch: &Value) -> Option<Kind> {
    patch["subMasks"]
        .as_array()?
        .iter()
        .find_map(|sub| sub["type"].as_str().and_then(Kind::of))
}

fn renders(patch: &Value) -> bool {
    kind_of(patch).is_some()
        || patch["patchData"]["color"]
            .as_str()
            .is_some_and(|color| !color.is_empty())
}

fn hash_value(value: &Value, hasher: &mut DefaultHasher) {
    match value {
        Value::String(text) => hash_text(text, hasher),
        Value::Array(items) => items.iter().for_each(|item| hash_value(item, hasher)),
        Value::Object(fields) => {
            for (key, item) in fields
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "isLoading" | "name"))
            {
                key.hash(hasher);
                hash_value(item, hasher);
            }
        }
        other => other.to_string().hash(hasher),
    }
}

fn hash_text(text: &str, hasher: &mut DefaultHasher) {
    text.len().hash(hasher);
    match text.len() > SAMPLED_STRING {
        true => text
            .as_bytes()
            .iter()
            .step_by(text.len() / 256)
            .for_each(|byte| byte.hash(hasher)),
        false => text.hash(hasher),
    }
}

fn cached<T: Clone>(
    cache: &Mutex<Vec<(u64, T)>>,
    key: u64,
    limit: usize,
    build: impl FnOnce() -> T,
) -> T {
    let entries = || cache.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut entries = entries();
        if let Some(index) = entries.iter().position(|(cached, _)| *cached == key) {
            let entry = entries.remove(index);
            let value = entry.1.clone();
            entries.push(entry);
            return value;
        }
    }
    let value = build();
    let mut entries = entries();
    entries.retain(|(cached, _)| *cached != key);
    entries.push((key, value.clone()));
    if entries.len() > limit {
        entries.remove(0);
    }
    value
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LivePatch {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "shown")]
    visible: bool,
    #[serde(default)]
    invert: bool,
    #[serde(default)]
    sub_masks: Vec<SubMask>,
}

fn shown() -> bool {
    true
}

impl LivePatch {
    fn definition(&self) -> MaskDefinition {
        MaskDefinition {
            id: self.id.clone(),
            name: self.name.clone(),
            visible: true,
            invert: self.invert,
            opacity: 100.0,
            adjustments: Value::Null,
            sub_masks: self.sub_masks.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FillData<'a> {
    #[serde(borrow, default)]
    color: &'a str,
    #[serde(borrow, default)]
    mask: &'a str,
    offset_x: Option<f64>,
    offset_y: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
    removal: Option<bool>,
    #[serde(borrow, default)]
    primaries: Option<&'a str>,
    #[serde(default)]
    is_srgb_encoded: bool,
}

struct FillContent {
    pixels: RgbaImage,
    masked: bool,
    bounds: Option<(usize, usize, usize, usize)>,
}

type FillCache = Vec<(u64, Option<Arc<FillContent>>)>;

static FILL_CACHE: Mutex<FillCache> = Mutex::new(Vec::new());

fn fill_content(data: &FillData) -> Option<Arc<FillContent>> {
    let mut hasher = DefaultHasher::new();
    hash_text(data.color, &mut hasher);
    hash_text(data.mask, &mut hasher);
    cached(&FILL_CACHE, hasher.finish(), FILL_CACHE_ENTRIES, || {
        let decode = |text: &str| {
            general_purpose::STANDARD
                .decode(text)
                .ok()
                .and_then(|bytes| image::load_from_memory(&bytes).ok())
        };
        let color = decode(data.color)?.into_rgb8();
        let (width, height) = color.dimensions();
        let mask = decode(data.mask).map(|mask| {
            let mask = mask.into_luma8();
            match mask.dimensions() == (width, height) {
                true => mask,
                false => imageops::resize(&mask, width, height, imageops::FilterType::Triangle),
            }
        });
        let pixels = RgbaImage::from_fn(width, height, |x, y| {
            let [r, g, b] = color.get_pixel(x, y).0;
            let a = mask.as_ref().map_or(255, |mask| mask.get_pixel(x, y)[0]);
            image::Rgba([r, g, b, a])
        });
        Some(Arc::new(FillContent {
            pixels,
            masked: mask.is_some(),
            bounds: mask.and_then(|mask| calculate_mask_bounds(&mask).ok()),
        }))
    })
}

fn averaged_pixels(placement: &Placement, (origin, size): Rect) -> RgbaImage {
    let (pixels, lookup) = (&placement.content.pixels, &placement.lookup);
    let lookup_width = placement.lookup_size.0 as usize;
    let levels: [f32; 256] = std::array::from_fn(|level| {
        let value = level as f32 / 255.0;
        if placement.is_srgb_encoded {
            srgb_decode(value)
        } else {
            value
        }
    });
    let (width, height) = pixels.dimensions();
    let span = |center: f32, footprint: f32, limit: u32| {
        let center = (center + 0.5).clamp(0.0, limit as f32);
        let low = (center - footprint * 0.5).max(0.0);
        let high = (center + footprint * 0.5).min(limit as f32);
        (low, high)
    };
    let overlap = |texel: usize, (low, high): (f32, f32)| {
        (high.min(texel as f32 + 1.0) - low.max(texel as f32)).max(0.0)
    };
    let mut averaged = RgbaImage::new(size.0, size.1);
    averaged
        .par_chunks_mut(size.0 as usize * 4)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, out) in row.chunks_mut(4).enumerate() {
                let at = ((origin.0 + x as u32) as f64, (origin.1 + y as u32) as f64);
                let node = apply(&placement.to_lookup, at);
                let cell = node.1 as usize * lookup_width + node.0 as usize;
                let [u, v] = [0, 1].map(|axis| {
                    bilinear(node, |nx, ny| {
                        lookup[ny as usize * lookup_width + nx as usize][axis]
                    })
                });
                let [across, down] = [0, 1].map(|axis| {
                    let step = |next: usize| lookup[cell + next][axis] - lookup[cell][axis];
                    (step(1).hypot(step(lookup_width)) / LOOKUP_SPACING as f32)
                        .min(placement.density[axis] * MAX_STRETCH)
                        .max(1.0)
                });
                let columns = span(u, across, width);
                let rows = span(v, down, height);
                let mut sum = [0.0f32; 4];
                for ty in rows.0 as usize..rows.1.ceil() as usize {
                    let start = ty * width as usize * 4;
                    let texels = &pixels.as_raw()[start..start + width as usize * 4];
                    let mut line = [0.0f32; 4];
                    for tx in columns.0 as usize..columns.1.ceil() as usize {
                        let weight = overlap(tx, columns);
                        let texel = &texels[tx * 4..tx * 4 + 4];
                        for c in 0..3 {
                            line[c] += levels[texel[c] as usize] * weight;
                        }
                        line[3] += texel[3] as f32 / 255.0 * weight;
                    }
                    let weight = overlap(ty, rows);
                    sum.iter_mut()
                        .zip(line)
                        .for_each(|(sum, line)| *sum += line * weight);
                }
                let area = (columns.1 - columns.0) * (rows.1 - rows.0);
                for (c, (out, sum)) in out.iter_mut().zip(sum).enumerate() {
                    let value = sum / area;
                    let value = if placement.is_srgb_encoded && c < 3 {
                        srgb_encode(value)
                    } else {
                        value
                    };
                    *out = (value * 255.0).round() as u8;
                }
            }
        });
    averaged
}

pub fn patches_of(adjustments: &Value) -> &[Value] {
    adjustments["aiPatches"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

pub fn is_tracked(patch: &Value) -> bool {
    ["track", "sourceTrack"]
        .iter()
        .any(|key| patch.get(*key).is_some_and(|track| !track.is_null()))
}

fn source_point(parameters: &Value) -> Option<(f64, f64)> {
    Some((
        parameters["sourceX"].as_f64()?,
        parameters["sourceY"].as_f64()?,
    ))
}

fn lines_of(patch: &LivePatch) -> Vec<BrushLine> {
    patch
        .sub_masks
        .iter()
        .filter(|sub| sub.visible)
        .flat_map(|sub| {
            serde_json::from_value::<Strokes>(sub.parameters.clone())
                .unwrap_or_default()
                .lines
        })
        .collect()
}

fn clamped_span(low: f64, high: f64, limit: u32) -> Option<(u32, u32)> {
    let low = low.floor().clamp(0.0, limit as f64) as u32;
    let high = high.ceil().clamp(0.0, limit as f64) as u32;
    (high > low).then(|| (low, high - low))
}

fn stepped_span(low: f64, high: f64, limit: u32) -> Option<(u32, u32)> {
    let (low, span) = clamped_span(low, high, limit)?;
    let span = span.next_multiple_of(SIZE_STEP).min(limit);
    Some((low.min(limit - span), span))
}

type Rect = ((u32, u32), (u32, u32));

fn frame_rect(space: &LiveSpace, low: (f64, f64), high: (f64, f64)) -> Option<Rect> {
    let (x, width) = clamped_span(low.0, high.0, space.extent.0)?;
    let (y, height) = clamped_span(low.1, high.1, space.extent.1)?;
    Some(((x, y), (width, height)))
}

fn frame_rect_of(space: &LiveSpace, ((x, y), (width, height)): Rect) -> Option<Rect> {
    let frame = inverse(&space.to_working);
    let corners = [(0, 0), (width, 0), (0, height), (width, height)]
        .map(|(dx, dy)| apply(&frame, ((x + dx) as f64, (y + dy) as f64)));
    let low = corners
        .iter()
        .fold((f64::INFINITY, f64::INFINITY), |low, c| {
            (low.0.min(c.0), low.1.min(c.1))
        });
    let high = corners
        .iter()
        .fold((f64::NEG_INFINITY, f64::NEG_INFINITY), |high, c| {
            (high.0.max(c.0), high.1.max(c.1))
        });
    frame_rect(
        space,
        (low.0 - 1.0, low.1 - 1.0),
        (high.0 + 1.0, high.1 + 1.0),
    )
}

fn brush_rect(lines: &[BrushLine], space: &LiveSpace) -> Option<Rect> {
    let mut low = (f64::INFINITY, f64::INFINITY);
    let mut high = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for line in lines.iter().filter(|line| line.tool != "eraser") {
        let reach = (line.brush_size as f64 * space.scale / 2.0).max(0.0).ceil() + RING;
        for point in &line.points {
            let (x, y) = space.frame_point((point.x, point.y));
            low = (low.0.min(x - reach), low.1.min(y - reach));
            high = (high.0.max(x + reach), high.1.max(y + reach));
        }
    }
    frame_rect(space, low, high)
}

fn working_rect(space: &LiveSpace, ((x, y), (width, height)): Rect, pad: f64) -> Option<Rect> {
    let corners = [(0, 0), (width, 0), (0, height), (width, height)]
        .map(|(dx, dy)| apply(&space.to_working, ((x + dx) as f64, (y + dy) as f64)));
    let low = |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::INFINITY, f64::min);
    let high =
        |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::NEG_INFINITY, f64::max);
    let reach = pad + 1.0;
    let x = stepped_span(low(|c| c.0) - reach, high(|c| c.0) + reach, space.size.0)?;
    let y = stepped_span(low(|c| c.1) - reach, high(|c| c.1) + reach, space.size.1)?;
    Some(((x.0, y.0), (x.1, y.1)))
}

struct Brush {
    to_mask: Affine,
    size: (u32, u32),
    alpha: Vec<f32>,
}

impl Brush {
    fn new(patch: &LivePatch, lines: &[BrushLine], space: &LiveSpace) -> Option<(Self, Rect)> {
        Self::over(patch, brush_rect(lines, space)?, space)
    }

    fn over(
        patch: &LivePatch,
        (mask_origin, mask_size): Rect,
        space: &LiveSpace,
    ) -> Option<(Self, Rect)> {
        let bitmap = generate_mask_bitmap(
            &patch.definition(),
            mask_size.0,
            mask_size.1,
            space.scale as f32,
            (
                (space.origin.0 + mask_origin.0 as f64) as f32,
                (space.origin.1 + mask_origin.1 as f64) as f32,
            ),
            MaskContent::default(),
        )?;
        if bitmap.iter().all(|value| *value == 0) {
            return None;
        }
        let mut to_mask = inverse(&space.to_working);
        to_mask[0][2] -= mask_origin.0 as f64;
        to_mask[1][2] -= mask_origin.1 as f64;
        Some((
            Self {
                to_mask,
                size: mask_size,
                alpha: bitmap.iter().map(|value| *value as f32 / 255.0).collect(),
            },
            (mask_origin, mask_size),
        ))
    }

    fn alpha_at(&self, at: (f64, f64)) -> f32 {
        let (width, height) = (self.size.0 as i64, self.size.1 as i64);
        bilinear(apply(&self.to_mask, at), |x, y| {
            if x < 0 || y < 0 || x >= width || y >= height {
                0.0
            } else {
                self.alpha[(y * width + x) as usize]
            }
        })
    }
}

struct Tone {
    radius: u32,
    sigma: f32,
    eps: f32,
    texture: f32,
    amount: f32,
}

struct Flow {
    field: Field,
    to_field: Affine,
    turn: [[f64; 2]; 2],
}

impl Flow {
    fn shift(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let (gx, gy) = apply(&self.to_field, at);
        let [dx, dy] = self.field.at_node(gx as f32, gy as f32);
        let (dx, dy) = (dx as f64, dy as f64);
        (dx * dx + dy * dy > 1e-6).then(|| {
            (
                self.turn[0][0] * dx + self.turn[0][1] * dy,
                self.turn[1][0] * dx + self.turn[1][1] * dy,
            )
        })
    }
}

struct Placement {
    content: Arc<FillContent>,
    size: (f32, f32),
    density: [f32; 2],
    averaged: bool,
    lookup: Vec<[f32; 2]>,
    lookup_size: (u32, u32),
    to_lookup: Affine,
    brush: Option<Brush>,
    working: bool,
    is_srgb_encoded: bool,
    seam: Option<Seam>,
}

struct Seam {
    op: Box<Op>,
    level: usize,
}

impl Placement {
    fn maps(&self, enc: &mut ComputeEncoder) -> [Slot; 3] {
        let pixels = enc.map_bytes(
            "Live Fill Pixels",
            self.content.pixels.dimensions(),
            FILL_FORMAT,
            &self.content.pixels,
        );
        let lookup = enc.map(
            "Live Fill Lookup",
            self.lookup_size,
            FIELD_FORMAT,
            bytemuck::cast_slice(&self.lookup),
        );
        let brush = match &self.brush {
            Some(brush) => enc.map("Live Brush", brush.size, MASK_FORMAT, &brush.alpha),
            None => enc.map("Live Brush", (1, 1), MASK_FORMAT, &[1.0]),
        };
        [pixels, lookup, brush]
    }
}

enum Effect {
    Clone { brush: Brush, offset: (f32, f32) },
    Heal { brush: Brush, offset: (f32, f32) },
    Retouch { brush: Brush, tone: Tone },
    Liquify(Flow),
    Fill(Placement),
    Clear(Vec<bool>),
}

struct Op {
    origin: (u32, u32),
    size: (u32, u32),
    effect: Effect,
}

impl Op {
    fn new(json: &Value, space: &LiveSpace) -> Option<Self> {
        let patch = LivePatch::deserialize(json).ok()?;
        if !patch.visible {
            return None;
        }
        match kind_of(json) {
            Some(Kind::Clone | Kind::Heal) => Self::stamp(&patch, space, is_tracked(json)),
            Some(Kind::Retouch) if space.pixels == Pixels::Mask => None,
            Some(Kind::Retouch) => Self::retouch(&patch, space),
            Some(Kind::Liquify) => Self::liquify(&patch, space),
            None => Self::fill(json, &patch, space),
        }
    }

    fn fill(json: &Value, patch: &LivePatch, space: &LiveSpace) -> Option<Self> {
        let data = FillData::deserialize(&json["patchData"]).ok()?;
        if data.color.is_empty() {
            return None;
        }
        if space.pixels == Pixels::Mask {
            let removal = data.removal.unwrap_or_else(|| {
                json["prompt"]
                    .as_str()
                    .is_none_or(|prompt| prompt.trim().is_empty())
            });
            return removal.then(|| Self::clear(patch, space)).flatten();
        }
        let mut op = Self::placed(&data, patch, space)?;
        if let Effect::Fill(placement) = &mut op.effect
            && placement.content.masked
            && space.size != space.source
        {
            placement.seam = Self::placed(&data, patch, &space.unscaled())
                .and_then(Self::around_mask)
                .map(|op| Seam {
                    op: Box::new(op.averaged()),
                    level: space.reduction().log2() as usize,
                });
        }
        Some(op.averaged())
    }

    fn placed(data: &FillData, patch: &LivePatch, space: &LiveSpace) -> Option<Self> {
        let content = fill_content(data)?;
        let mapping = space.raw_mapping();
        let size = (
            content.pixels.width() as f64,
            content.pixels.height() as f64,
        );
        let (origin, extent) = match (data.offset_x, data.offset_y) {
            (Some(x), Some(y)) => (
                (x, y),
                (data.width.unwrap_or(size.0), data.height.unwrap_or(size.1)),
            ),
            _ => (
                (0.0, 0.0),
                (
                    space.source.0 as f64 / mapping.per_raw,
                    space.source.1 as f64 / mapping.per_raw,
                ),
            ),
        };
        let texels = (size.0 / extent.0, size.1 / extent.1);
        let border = (0..=32)
            .flat_map(|step| {
                let t = step as f64 / 32.0;
                let (x, y) = (origin.0 + extent.0 * t, origin.1 + extent.1 * t);
                [
                    (x, origin.1),
                    (x, origin.1 + extent.1),
                    (origin.0, y),
                    (origin.0 + extent.0, y),
                ]
            })
            .map(|point| mapping.working(point))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_else(|| vec![(0.0, 0.0), (space.size.0 as f64, space.size.1 as f64)]);
        let low = border
            .iter()
            .fold((f64::INFINITY, f64::INFINITY), |low, p| {
                (low.0.min(p.0), low.1.min(p.1))
            });
        let high = border
            .iter()
            .fold((f64::NEG_INFINITY, f64::NEG_INFINITY), |high, p| {
                (high.0.max(p.0), high.1.max(p.1))
            });
        let x = stepped_span(low.0 - 2.0, high.0 + 2.0, space.size.0)?;
        let y = stepped_span(low.1 - 2.0, high.1 + 2.0, space.size.1)?;
        let lookup_size = (
            (x.1 as f64 / LOOKUP_SPACING).ceil() as u32 + 1,
            (y.1 as f64 / LOOKUP_SPACING).ceil() as u32 + 1,
        );
        let center = ((texels.0 - 1.0) * 0.5, (texels.1 - 1.0) * 0.5);
        let lookup: Vec<[f32; 2]> = (0..lookup_size.0 * lookup_size.1)
            .into_par_iter()
            .map(|index| {
                let node = (
                    x.0 as f64 + (index % lookup_size.0) as f64 * LOOKUP_SPACING,
                    y.0 as f64 + (index / lookup_size.0) as f64 * LOOKUP_SPACING,
                );
                mapping.raw(node).map_or([f32::MIN; 2], |(rx, ry)| {
                    [
                        ((rx - origin.0) * texels.0 + center.0) as f32,
                        ((ry - origin.1) * texels.1 + center.1) as f32,
                    ]
                })
            })
            .collect();
        let brush = match content.masked {
            true => None,
            false => Some(
                Brush::over(
                    patch,
                    frame_rect_of(space, ((x.0, y.0), (x.1, y.1)))?,
                    space,
                )?
                .0,
            ),
        };
        Some(Self {
            origin: (x.0, y.0),
            size: (x.1, y.1),
            effect: Effect::Fill(Placement {
                content,
                size: (size.0 as f32, size.1 as f32),
                density: [
                    (texels.0 / space.scale) as f32,
                    (texels.1 / space.scale) as f32,
                ],
                averaged: false,
                lookup,
                lookup_size,
                to_lookup: [
                    [1.0 / LOOKUP_SPACING, 0.0, -(x.0 as f64) / LOOKUP_SPACING],
                    [0.0, 1.0 / LOOKUP_SPACING, -(y.0 as f64) / LOOKUP_SPACING],
                ],
                brush,
                working: data.primaries == Some(WORKING_PRIMARIES),
                is_srgb_encoded: data.is_srgb_encoded,
                seam: None,
            }),
        })
    }

    fn averaged(mut self) -> Self {
        if let Effect::Fill(placement) = &mut self.effect
            && placement.density.iter().any(|density| *density > 1.0)
        {
            placement.averaged = true;
            placement.content = Arc::new(FillContent {
                pixels: averaged_pixels(placement, (self.origin, self.size)),
                masked: placement.content.masked,
                bounds: None,
            });
        }
        self
    }

    fn around_mask(mut self) -> Option<Self> {
        let Effect::Fill(placement) = &mut self.effect else {
            return None;
        };
        let pixels = &placement.content.pixels;
        let (left, right, top, bottom) = placement.content.bounds?;
        let around = |first: usize, last: usize, limit: u32, density: f32| {
            let margin = (SEAM_MARGIN * density.max(1.0)) as u32;
            let start = (first as u32).saturating_sub(margin);
            (start, (last as u32 + 1 + margin).min(limit) - start)
        };
        let [density_x, density_y] = placement.density;
        let (left, width) = around(left, right, pixels.width(), density_x);
        let (top, height) = around(top, bottom, pixels.height(), density_y);
        if (width, height) != pixels.dimensions() {
            placement.content = Arc::new(FillContent {
                pixels: imageops::crop_imm(pixels, left, top, width, height).to_image(),
                masked: true,
                bounds: None,
            });
        }
        placement.size = (width as f32, height as f32);
        let spacing = LOOKUP_SPACING as u32;
        let (mut low, mut high) = ((u32::MAX, u32::MAX), (0, 0));
        for (index, [u, v]) in (0..).zip(&mut placement.lookup) {
            *u -= left as f32;
            *v -= top as f32;
            let (x, y) = (
                index % placement.lookup_size.0 * spacing,
                index / placement.lookup_size.0 * spacing,
            );
            if (0.0..placement.size.0).contains(u)
                && (0.0..placement.size.1).contains(v)
                && x < self.size.0
                && y < self.size.1
            {
                low = (low.0.min(x), low.1.min(y));
                high = (high.0.max(x + spacing), high.1.max(y + spacing));
            }
        }
        if low.0 > high.0 {
            return None;
        }
        let start = (
            low.0 / SEAM_ALIGN * SEAM_ALIGN,
            low.1 / SEAM_ALIGN * SEAM_ALIGN,
        );
        self.origin = (self.origin.0 + start.0, self.origin.1 + start.1);
        self.size = (
            high.0.min(self.size.0) - start.0,
            high.1.min(self.size.1) - start.1,
        );
        Some(self)
    }

    fn clear(patch: &LivePatch, space: &LiveSpace) -> Option<Self> {
        let (width, height) = space.extent;
        let bitmap = generate_mask_bitmap(
            &patch.definition(),
            width,
            height,
            space.scale as f32,
            (space.origin.0 as f32, space.origin.1 as f32),
            MaskContent::default(),
        )?;
        let (mut low, mut high) = ((u32::MAX, u32::MAX), (0, 0));
        for (x, y, value) in bitmap.enumerate_pixels() {
            if value[0] >= FILL_THRESHOLD {
                low = (low.0.min(x), low.1.min(y));
                high = (high.0.max(x), high.1.max(y));
            }
        }
        if low.0 > high.0 {
            return None;
        }
        let diagonal = ((high.0 - low.0 + 1) as f64).hypot((high.1 - low.1 + 1) as f64);
        let reach = (2.0 * fill_radius(diagonal / space.scale) as f64 * space.scale)
            .ceil()
            .clamp(1.0, 255.0);
        let corners = [
            (low.0, low.1),
            (high.0, low.1),
            (low.0, high.1),
            (high.0, high.1),
        ]
        .map(|(x, y)| apply(&space.to_working, (x as f64, y as f64)));
        let least =
            |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::INFINITY, f64::min);
        let most = |pick: fn(&(f64, f64)) -> f64| {
            corners.iter().map(pick).fold(f64::NEG_INFINITY, f64::max)
        };
        let x = clamped_span(
            least(|c| c.0) - reach - 1.0,
            most(|c| c.0) + reach + 2.0,
            space.size.0,
        )?;
        let y = clamped_span(
            least(|c| c.1) - reach - 1.0,
            most(|c| c.1) + reach + 2.0,
            space.size.1,
        )?;
        let to_frame = inverse(&space.to_working);
        let core = GrayImage::from_fn(x.1, y.1, |dx, dy| {
            let (fx, fy) = apply(&to_frame, ((x.0 + dx) as f64, (y.0 + dy) as f64));
            let (fx, fy) = (fx.round(), fy.round());
            let inside = fx >= 0.0
                && fy >= 0.0
                && fx < width as f64
                && fy < height as f64
                && bitmap.get_pixel(fx as u32, fy as u32)[0] >= FILL_THRESHOLD;
            Luma([inside as u8 * 255])
        });
        let region = grayscale_dilate(&core, reach as u8)
            .iter()
            .map(|value| *value > 0)
            .collect();
        Some(Self {
            origin: (x.0, y.0),
            size: (x.1, y.1),
            effect: Effect::Clear(region),
        })
    }

    fn stamp(patch: &LivePatch, space: &LiveSpace, tracked: bool) -> Option<Self> {
        let source = patch
            .sub_masks
            .iter()
            .find_map(|sub| source_point(&sub.parameters))?;
        let anchor = stroke_anchor(patch.sub_masks.iter().map(|sub| &sub.parameters))?;
        let (brush, rect) = Brush::new(patch, &lines_of(patch), space)?;
        let (origin, size) = working_rect(space, rect, 0.0)?;
        let snap = |value: f64| if tracked { value } else { value.round() };
        let shift = (
            snap((source.0 - anchor.0) * space.scale),
            snap((source.1 - anchor.1) * space.scale),
        );
        let turn = &space.to_working;
        let offset = (
            (turn[0][0] * shift.0 + turn[0][1] * shift.1) as f32,
            (turn[1][0] * shift.0 + turn[1][1] * shift.1) as f32,
        );
        let effect = match patch.sub_masks.iter().any(|sub| sub.mask_type == "heal") {
            true => Effect::Heal { brush, offset },
            false => Effect::Clone { brush, offset },
        };
        Some(Self {
            origin,
            size,
            effect,
        })
    }

    fn retouch(patch: &LivePatch, space: &LiveSpace) -> Option<Self> {
        if space.pixels == Pixels::Mask {
            return None;
        }
        let sub = patch
            .sub_masks
            .iter()
            .find(|sub| sub.mask_type == "retouch")?;
        let strength =
            (sub.parameters["intensity"].as_f64().unwrap_or(50.0) as f32 / 100.0).clamp(0.0, 1.0);
        let amount = 1.0 - (1.0 - strength).powi(3);
        if amount <= 0.0 {
            return None;
        }
        let brush_radius = serde_json::from_value::<Strokes>(sub.parameters.clone())
            .unwrap_or_default()
            .lines
            .iter()
            .filter(|line| line.tool != "eraser")
            .map(|line| line.brush_size / 2.0)
            .fold(0.0_f32, f32::max);
        let radius = (brush_radius * (0.03 + 0.08 * strength))
            .clamp(2.0, 48.0)
            .round();
        let scale = space.scale as f32;
        let tone = Tone {
            radius: (radius * scale).round().max(1.0) as u32,
            sigma: (radius * 0.15).clamp(0.8, 3.0) * scale,
            eps: (0.008 + 0.032 * strength).powi(2),
            texture: 1.0 - 0.3 * strength,
            amount,
        };
        let pad = 2.0 * tone.radius as f64 + (3.0 * tone.sigma as f64).ceil() + 1.0;
        let (brush, rect) = Brush::new(patch, &lines_of(patch), space)?;
        let (origin, size) = working_rect(space, rect, pad)?;
        Some(Self {
            origin,
            size,
            effect: Effect::Retouch { brush, tone },
        })
    }

    fn liquify(patch: &LivePatch, space: &LiveSpace) -> Option<Self> {
        let field = displacement_field(&patch.sub_masks)?;
        let (x0, y0, x1, y1) = field.extent();
        let low = space.frame_point((x0 as f64, y0 as f64));
        let high = space.frame_point((x1 as f64, y1 as f64));
        let (origin, size) = working_rect(space, frame_rect(space, low, high)?, 0.0)?;
        let frame = inverse(&space.to_working);
        let step = space.scale * field.spacing as f64;
        let field_origin = (field.origin.0 as f64, field.origin.1 as f64);
        let to_field = [
            [
                frame[0][0] / step,
                frame[0][1] / step,
                (frame[0][2] + space.origin.0) / step - field_origin.0 / field.spacing as f64,
            ],
            [
                frame[1][0] / step,
                frame[1][1] / step,
                (frame[1][2] + space.origin.1) / step - field_origin.1 / field.spacing as f64,
            ],
        ];
        let turn = std::array::from_fn(|row| {
            [
                space.to_working[row][0] * space.scale,
                space.to_working[row][1] * space.scale,
            ]
        });
        Some(Self {
            origin,
            size,
            effect: Effect::Liquify(Flow {
                field,
                to_field,
                turn,
            }),
        })
    }

    fn params(&self, frame: (u32, u32), linear: bool) -> Params {
        let mut params = Params {
            grid: Grid::new(self.size),
            origin: [self.origin.0 as i32, self.origin.1 as i32],
            frame: [frame.0, frame.1],
            linear: linear as u32,
            ..Default::default()
        };
        match &self.effect {
            Effect::Clone { brush, offset } | Effect::Heal { brush, offset } => {
                params.offset = [offset.0, offset.1];
                params.to_mask = rows(&brush.to_mask);
            }
            Effect::Retouch { brush, tone } => {
                params.to_mask = rows(&brush.to_mask);
                params.tone = [tone.texture, tone.amount, tone.sigma, 0.0];
            }
            Effect::Liquify(flow) => {
                params.to_field = rows(&flow.to_field);
                let [[a, b], [c, d]] = flow.turn;
                params.turn = [a as f32, b as f32, c as f32, d as f32];
            }
            Effect::Fill(placement) => {
                params.to_field = rows(&placement.to_lookup);
                params.to_mask = placement
                    .brush
                    .as_ref()
                    .map_or([[0.0; 4]; 2], |brush| rows(&brush.to_mask));
                params.tone = [
                    placement.working as u32 as f32,
                    placement.averaged as u32 as f32,
                    placement.size.0,
                    placement.size.1,
                ];
                params.turn = [1.0, 1.0, 0.0, 0.0];
                params.linear = placement.is_srgb_encoded as u32;
            }
            Effect::Clear(_) => {}
        }
        params
    }

    fn window(&self, layer: &Layer) -> Option<((u32, u32), (u32, u32))> {
        let span = |origin: u32, length: u32, scale: f64, limit: u32| {
            let low = (origin as f64 * scale).floor().max(0.0) as u32;
            let high = (((origin + length) as f64 * scale).ceil() as u32).min(limit);
            (low < high).then_some((low, high))
        };
        Some((
            span(self.origin.0, self.size.0, layer.scale.0, layer.size.0)?,
            span(self.origin.1, self.size.1, layer.scale.1, layer.size.1)?,
        ))
    }

    fn remap(
        &self,
        layer: &mut Layer,
        source: impl Fn((f64, f64)) -> Option<((f64, f64), f32)> + Sync,
    ) {
        let Some(((x0, x1), (y0, y1))) = self.window(layer) else {
            return;
        };
        let (width, height) = (layer.size.0 as i64, layer.size.1 as i64);
        let (channels, scale) = (layer.channels, layer.scale);
        let span = (x1 - x0) as usize * channels;
        let data = &*layer.data;
        let texel = |x: i64, y: i64, c: usize| {
            data[((y.clamp(0, height - 1) * width + x.clamp(0, width - 1)) as usize) * channels + c]
                as f32
        };
        let mut remapped = vec![0u8; span * (y1 - y0) as usize];
        remapped
            .par_chunks_mut(span)
            .zip(y0..y1)
            .for_each(|(row, y)| {
                for (out, x) in row.chunks_mut(channels).zip(x0..x1) {
                    let at = (
                        (x as f64 + 0.5) / scale.0 - 0.5,
                        (y as f64 + 0.5) / scale.1 - 0.5,
                    );
                    let moved = source(at).map(|(from, weight)| {
                        let to_layer = (
                            (from.0 + 0.5) * scale.0 - 0.5,
                            (from.1 + 0.5) * scale.1 - 0.5,
                        );
                        (to_layer, weight)
                    });
                    for (c, value) in out.iter_mut().enumerate() {
                        let dest = texel(x as i64, y as i64, c);
                        let result = moved.map_or(dest, |(from, weight)| {
                            dest + (bilinear(from, |x, y| texel(x, y, c)) - dest) * weight
                        });
                        *value = result.round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        for (row, y) in remapped.chunks(span).zip(y0..y1) {
            let start = (y as usize * layer.size.0 as usize + x0 as usize) * channels;
            layer.data[start..start + span].copy_from_slice(row);
        }
    }

    fn clear_layer(&self, layer: &mut Layer, region: &[bool]) {
        let Some(((x0, x1), (y0, y1))) = self.window(layer) else {
            return;
        };
        let (span, rows, channels) = ((x1 - x0) as usize, (y1 - y0) as usize, layer.channels);
        let inside = |x: u32, y: u32| {
            let at = (
                ((x as f64 + 0.5) / layer.scale.0 - 0.5).round() - self.origin.0 as f64,
                ((y as f64 + 0.5) / layer.scale.1 - 0.5).round() - self.origin.1 as f64,
            );
            at.0 >= 0.0
                && at.1 >= 0.0
                && at.0 < self.size.0 as f64
                && at.1 < self.size.1 as f64
                && region[at.1 as usize * self.size.0 as usize + at.0 as usize]
        };
        let known: Vec<bool> = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| !inside(x, y))
            .collect();
        let row_start = |y: u32| (y as usize * layer.size.0 as usize + x0 as usize) * channels;
        let mut values: Vec<f32> = (y0..y1)
            .flat_map(|y| layer.data[row_start(y)..row_start(y) + span * channels].iter())
            .map(|value| *value as f32)
            .collect();
        harmonic_fill(&mut values, channels, &known, (span, rows));
        for (row, y) in values.chunks(span * channels).zip(y0..y1) {
            let start = row_start(y);
            for (out, value) in layer.data[start..start + span * channels]
                .iter_mut()
                .zip(row)
            {
                *out = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    fn follow(&self, layer: &mut Layer) {
        match &self.effect {
            Effect::Clone { brush, offset } | Effect::Heal { brush, offset } => {
                self.remap(layer, |at| {
                    let alpha = brush.alpha_at(at);
                    (alpha > 0.0)
                        .then_some(((at.0 + offset.0 as f64, at.1 + offset.1 as f64), alpha))
                })
            }
            Effect::Liquify(flow) => self.remap(layer, |at| {
                flow.shift(at).map(|(dx, dy)| ((at.0 + dx, at.1 + dy), 1.0))
            }),
            Effect::Clear(region) => self.clear_layer(layer, region),
            Effect::Retouch { .. } | Effect::Fill(_) => {}
        }
    }

    fn seam_ratio(
        &self,
        seam: &Seam,
        enc: &mut ComputeEncoder,
        (unscaled, src): (&Slot, &Slot),
        frame: &Slot,
        linear: bool,
    ) -> Option<(Tex, [f32; 4])> {
        let Effect::Fill(placement) = &seam.op.effect else {
            return None;
        };
        let [pixels, lookup, brush] = placement.maps(enc);
        let shrink = [
            frame.size.0 as f64 / unscaled.size.0 as f64,
            frame.size.1 as f64 / unscaled.size.1 as f64,
        ];
        let params = Params {
            turn: [
                shrink[0] as f32,
                shrink[1] as f32,
                (0.5 * shrink[0] - 0.5) as f32,
                (0.5 * shrink[1] - 0.5) as f32,
            ],
            ..seam.op.params(unscaled.size, linear)
        };
        let ratio = seam.op.membrane(
            enc,
            "lv_fill_seed",
            &[
                &unscaled.view,
                &pixels.view,
                &lookup.view,
                &frame.view,
                &brush.view,
                &src.view,
            ],
            &params,
            seam.level,
        );
        let cell = (1u32 << seam.level) as f64;
        let start = |origin: u32, shrink: f64, seam_origin: u32| {
            (((origin as f64 + 0.5) / shrink - seam_origin as f64) / cell - 0.5) as f32
        };
        Some((
            ratio,
            [
                (1.0 / (shrink[0] * cell)) as f32,
                (1.0 / (shrink[1] * cell)) as f32,
                start(self.origin.0, shrink[0], seam.op.origin.0),
                start(self.origin.1, shrink[1], seam.op.origin.1),
            ],
        ))
    }

    fn encode(
        &self,
        enc: &mut ComputeEncoder,
        sources: (&Slot, &Slot),
        frame: &Slot,
        linear: bool,
    ) {
        if let Effect::Clear(_) = self.effect {
            return;
        }
        let params = self.params(frame.size, linear);
        let patch = enc.texture("Live Retouch", self.size, IMAGE_FORMAT);
        let brush_map = |enc: &mut ComputeEncoder, brush: &Brush| {
            enc.map("Live Brush", brush.size, MASK_FORMAT, &brush.alpha)
        };
        match &self.effect {
            Effect::Clone { brush, .. } => {
                let mask = brush_map(enc, brush);
                enc.run(
                    Group::Live,
                    "lv_clone",
                    &params,
                    self.size,
                    &[&frame.view, &mask.view],
                    Out::F16(&patch.view),
                    Bind::default(),
                );
            }
            Effect::Heal { brush, .. } => {
                let mask = brush_map(enc, brush);
                let ratio = self.membrane(enc, "lv_seed", &[&frame.view, &mask.view], &params, 0);
                enc.run(
                    Group::Live,
                    "lv_heal",
                    &params,
                    self.size,
                    &[&frame.view, &mask.view, &ratio.view],
                    Out::F16(&patch.view),
                    Bind::default(),
                );
            }
            Effect::Retouch { brush, tone } => {
                let mask = brush_map(enc, brush);
                let across = enc.texture("Live Blur", self.size, WORK_FORMAT);
                enc.run(
                    Group::Live,
                    "lv_gauss_h",
                    &params,
                    self.size,
                    &[&frame.view],
                    Out::F32(&across.view),
                    Bind::default(),
                );
                let low = enc.texture("Live Blur", self.size, WORK_FORMAT);
                enc.run(
                    Group::Live,
                    "lv_gauss_v",
                    &params,
                    self.size,
                    &[&across.view],
                    Out::F32(&low.view),
                    Bind::default(),
                );
                let models = [0, 1, 2]
                    .map(|channel| enc.self_guided_model(&low, channel, tone.radius, tone.eps));
                enc.run(
                    Group::Live,
                    "lv_retouch",
                    &params,
                    self.size,
                    &[
                        &frame.view,
                        &mask.view,
                        &low.view,
                        &models[0].view,
                        &models[1].view,
                        &models[2].view,
                    ],
                    Out::F16(&patch.view),
                    Bind::default(),
                );
            }
            Effect::Fill(placement) => {
                let [pixels, lookup, brush] = placement.maps(enc);
                let seam = placement
                    .seam
                    .as_ref()
                    .and_then(|seam| self.seam_ratio(seam, enc, sources, frame, linear));
                let (ratio, turn) = seam.unwrap_or_else(|| {
                    let inputs = [
                        &frame.view,
                        &pixels.view,
                        &lookup.view,
                        &frame.view,
                        &brush.view,
                        &frame.view,
                    ];
                    let ratio = self.membrane(enc, "lv_fill_seed", &inputs, &params, 0);
                    (ratio, params.turn)
                });
                enc.run(
                    Group::Live,
                    "lv_fill",
                    &Params { turn, ..params },
                    self.size,
                    &[
                        &frame.view,
                        &pixels.view,
                        &lookup.view,
                        &ratio.view,
                        &brush.view,
                    ],
                    Out::F16(&patch.view),
                    Bind::default(),
                );
            }
            Effect::Clear(_) => {}
            Effect::Liquify(flow) => {
                let field = enc.map(
                    "Live Flow",
                    (flow.field.size.0 as u32, flow.field.size.1 as u32),
                    FIELD_FORMAT,
                    bytemuck::cast_slice(&flow.field.data),
                );
                enc.run(
                    Group::Live,
                    "lv_liquify",
                    &params,
                    self.size,
                    &[&frame.view, &field.view],
                    Out::F16(&patch.view),
                    Bind::default(),
                );
            }
        }
        enc.encoder.copy_texture_to_texture(
            patch.texture.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                texture: &frame.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: self.origin.0,
                    y: self.origin.1,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: self.size.0,
                height: self.size.1,
                depth_or_array_layers: 1,
            },
        );
    }

    fn membrane(
        &self,
        enc: &mut ComputeEncoder,
        seed_entry: &str,
        inputs: &[&wgpu::TextureView],
        params: &Params,
        level: usize,
    ) -> Tex {
        let mut sizes = vec![self.size];
        while let Some(&(width, height)) = sizes.last().filter(|size| **size != (1, 1)) {
            sizes.push((width.div_ceil(2), height.div_ceil(2)));
        }
        let seed = enc.texture("Live Level", self.size, WORK_FORMAT);
        enc.run(
            Group::Live,
            seed_entry,
            params,
            self.size,
            inputs,
            Out::F32(&seed.view),
            Bind::default(),
        );
        let mut pushed = vec![seed];
        for pair in sizes.windows(2) {
            let sums = enc.texture("Live Level", pair[1], WORK_FORMAT);
            enc.run(
                Group::Live,
                "lv_push",
                &Params {
                    grid: Grid::new(pair[1]).with_src(pair[0]),
                    ..Default::default()
                },
                pair[1],
                &[&pushed.last().unwrap().view],
                Out::F32(&sums.view),
                Bind::default(),
            );
            pushed.push(sums);
        }
        let mut filled: Option<Tex> = None;
        let level = level.min(pushed.len() - 1);
        for (index, sums) in pushed.iter().enumerate().skip(level).rev() {
            let size = sizes[index];
            let grid = Grid::new(size).with_src(sizes.get(index + 1).copied().unwrap_or(size));
            let mut current = enc.texture("Live Fill", size, WORK_FORMAT);
            let coarse = filled.as_ref().map(|coarse| &coarse.view);
            enc.run(
                Group::Live,
                "lv_pull",
                &Params {
                    grid,
                    coarsest: coarse.is_none() as u32,
                    ..Default::default()
                },
                size,
                &[&sums.view, coarse.unwrap_or(&sums.view)],
                Out::F32(&current.view),
                Bind::default(),
            );
            let relax = if index == 0 { FINE_RELAX } else { COARSE_RELAX };
            let spare = enc.texture("Live Fill", size, WORK_FORMAT);
            let settled = enc.iterate(
                Group::Live,
                "lv_relax",
                &Params {
                    grid: Grid::new(size),
                    ..Default::default()
                },
                size,
                [&current, &spare],
                relax,
            );
            if settled == 1 {
                current = spare;
            }
            filled = Some(current);
        }
        filled.unwrap()
    }
}

struct Layer<'a> {
    data: &'a mut [u8],
    channels: usize,
    size: (u32, u32),
    scale: (f64, f64),
}

pub struct LiveRetouch {
    list: Vec<Op>,
    space: LiveSpace,
    key: u64,
}

impl LiveRetouch {
    fn key_of(patches: &[Value], space: &LiveSpace) -> u64 {
        let mut hasher = DefaultHasher::new();
        for patch in patches.iter().filter(|patch| renders(patch)) {
            hash_value(patch, &mut hasher);
        }
        format!("{:?}", space).hash(&mut hasher);
        hasher.finish()
    }

    fn new(patches: &[Value], space: &LiveSpace, key: u64) -> Option<Self> {
        let list: Vec<Op> = patches
            .iter()
            .filter(|patch| renders(patch))
            .filter_map(|patch| Op::new(patch, space))
            .collect();
        (!list.is_empty()).then(|| Self {
            list,
            space: space.clone(),
            key,
        })
    }

    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn bake_into(&self, retouched: &DynamicImage, base: &mut Rgb32FImage) {
        let Some(working) = retouched.as_rgb32f() else {
            return;
        };
        let mapping = self.space.raw_mapping();
        let (width, height) = working.dimensions();
        let sample = |at: (f64, f64), channel: usize| {
            bilinear(at, |x, y| {
                working.get_pixel(
                    x.clamp(0, width as i64 - 1) as u32,
                    y.clamp(0, height as i64 - 1) as u32,
                )[channel]
            })
        };
        for op in &self.list {
            let ((x, y), (span_x, span_y)) = (op.origin, op.size);
            let border: Vec<(f64, f64)> = (0..=32)
                .flat_map(|step| {
                    let t = step as f64 / 32.0;
                    let (bx, by) = (x as f64 + span_x as f64 * t, y as f64 + span_y as f64 * t);
                    [
                        (bx, y as f64),
                        (bx, (y + span_y) as f64),
                        (x as f64, by),
                        ((x + span_x) as f64, by),
                    ]
                })
                .filter_map(|point| mapping.raw(point))
                .collect();
            let low = border
                .iter()
                .fold((f64::INFINITY, f64::INFINITY), |low, p| {
                    (low.0.min(p.0), low.1.min(p.1))
                });
            let high = border
                .iter()
                .fold((f64::NEG_INFINITY, f64::NEG_INFINITY), |high, p| {
                    (high.0.max(p.0), high.1.max(p.1))
                });
            let (Some(columns), Some(rows)) = (
                clamped_span(low.0 - 1.0, high.0 + 2.0, base.width()),
                clamped_span(low.1 - 1.0, high.1 + 2.0, base.height()),
            ) else {
                continue;
            };
            let inside = |(wx, wy): (f64, f64)| {
                wx >= x as f64
                    && wy >= y as f64
                    && wx <= (x + span_x - 1) as f64
                    && wy <= (y + span_y - 1) as f64
            };
            let stride = base.width() as usize * 3;
            base.par_chunks_mut(stride)
                .skip(rows.0 as usize)
                .take(rows.1 as usize)
                .zip(rows.0..rows.0 + rows.1)
                .for_each(|(row, ry)| {
                    for rx in columns.0..columns.0 + columns.1 {
                        if let Some(at) = mapping
                            .working((rx as f64, ry as f64))
                            .filter(|at| inside(*at))
                        {
                            let pixel = &mut row[rx as usize * 3..rx as usize * 3 + 3];
                            pixel.copy_from_slice(&[0, 1, 2].map(|channel| sample(at, channel)));
                        }
                    }
                });
        }
    }

    pub fn follow(&self, data: &mut [u8], channels: usize, size: (u32, u32)) {
        let mut layer = Layer {
            data,
            channels,
            size,
            scale: (
                size.0 as f64 / self.space.size.0.max(1) as f64,
                size.1 as f64 / self.space.size.1.max(1) as f64,
            ),
        };
        for op in &self.list {
            op.follow(&mut layer);
        }
    }

    pub fn following(&self, patches: &[Value]) -> Option<Arc<LiveRetouch>> {
        live_retouch(patches, &self.space.following())
    }

    pub fn encode(&self, enc: &mut ComputeEncoder, unscaled: &Slot, src: &Slot, dst: &Slot) {
        enc.run(
            Group::Live,
            "lv_copy",
            &Params {
                grid: Grid::new(dst.size),
                ..Default::default()
            },
            dst.size,
            &[&src.view],
            Out::F16(&dst.view),
            Bind::default(),
        );
        let linear = self.space.pixels == Pixels::Linear;
        for op in &self.list {
            op.encode(enc, (unscaled, src), dst, linear);
        }
    }
}

type LiveCache = Vec<(u64, Option<Arc<LiveRetouch>>)>;

static LIVE_CACHE: Mutex<LiveCache> = Mutex::new(Vec::new());

pub fn live_key(patches: &[Value], space: &LiveSpace) -> u64 {
    LiveRetouch::key_of(patches, space)
}

pub fn following_image(
    adjustments: &Value,
    path: &str,
    dims: (u32, u32),
    fit: (u32, u32),
) -> Option<Arc<LiveRetouch>> {
    let patches = patches_of(adjustments);
    if crate::decode::formats::is_video_file(path) || !patches.iter().any(renders) {
        return None;
    }
    let mut transform = SourceTransform::from_adjustments(path, adjustments);
    transform.frame.crop = None;
    transform.working_fit = Some(fit);
    let working = transform.working_size(dims);
    let scale = working.0 as f32 / dims.0.max(1) as f32;
    live_retouch(
        patches,
        &LiveSpace::new(&transform, dims, scale, (0.0, 0.0), false).following(),
    )
}

pub fn live_retouch(patches: &[Value], space: &LiveSpace) -> Option<Arc<LiveRetouch>> {
    if !patches.iter().any(renders) {
        return None;
    }
    let key = LiveRetouch::key_of(patches, space);
    cached(&LIVE_CACHE, key, CACHE_ENTRIES, || {
        LiveRetouch::new(patches, space, key).map(Arc::new)
    })
}
