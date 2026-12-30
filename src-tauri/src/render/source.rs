use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use image::{DynamicImage, GenericImageView};
use serde_json::Value;

use crate::render::geometry::{
    Crop, GeometryParams, WarpModel, crop_rect, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::gpu::compute::{
    Bind, ComputeEncoder, Grid, Group, IMAGE_FORMAT, Out, Slot, Tex,
};
use crate::render::gpu::context::GpuContext;
use crate::render::image_processing::{downscale_f32_image, fitted_size};
use crate::retouch::live::{LiveRetouch, LiveSpace, live_retouch, patches_of};

const FRAME_ROTATE: u32 = 1;
const WARP_LENS: u32 = 1;
const WARP_TCA: u32 = 2;
const WARP_VIGNETTE: u32 = 4;
const WARP_DISTORTION: u32 = 8;
const WARP_GAIN_MAP: u32 = 16;
const IDENTITY_SAMPLES: usize = 4096;
static NO_ADJUSTMENTS: Value = Value::Null;

#[repr(C)]
#[derive(Debug, Default, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct TransformParams {
    grid: Grid,
    inverse_x: [f32; 4],
    inverse_y: [f32; 4],
    inverse_z: [f32; 4],
    center: [f32; 2],
    lens_scale: f32,
    max_radius_sq_inv: f32,
    distortion: f32,
    auto_crop_scale: f32,
    warp_flags: u32,
    orientation: u32,
    lens_k: [f32; 4],
    vignette_k: [f32; 3],
    vignette_amount: f32,
    tca_red: [f32; 3],
    tca_scale: f32,
    tca_blue: [f32; 3],
    vignette_scale: f32,
    rotation: [f32; 4],
    rotation_offset: [f32; 2],
    crop_origin: [u32; 2],
    oriented_size: [u32; 2],
    flip: [u32; 2],
    grain: [u32; 4],
    lens_k_high: [f32; 2],
    gain_size: [u32; 2],
    gain_camera: [[f32; 4]; 3],
    gain_inverse: [[f32; 4]; 3],
}

impl TransformParams {
    pub(crate) fn grain(stride: u32, blocks: (u32, u32), is_raw: bool) -> Self {
        Self {
            grain: [stride, blocks.0, blocks.1, is_raw as u32],
            ..Default::default()
        }
    }
}

pub(crate) type Affine = [[f64; 3]; 2];

pub(crate) const IDENTITY: Affine = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

pub(crate) fn apply(map: &Affine, (x, y): (f64, f64)) -> (f64, f64) {
    (
        map[0][0] * x + map[0][1] * y + map[0][2],
        map[1][0] * x + map[1][1] * y + map[1][2],
    )
}

pub(crate) fn then(first: &Affine, second: &Affine) -> Affine {
    std::array::from_fn(|row| {
        [
            second[row][0] * first[0][0] + second[row][1] * first[1][0],
            second[row][0] * first[0][1] + second[row][1] * first[1][1],
            second[row][0] * first[0][2] + second[row][1] * first[1][2] + second[row][2],
        ]
    })
}

pub(crate) fn inverse(map: &Affine) -> Affine {
    let det = map[0][0] * map[1][1] - map[0][1] * map[1][0];
    let (a, b, c, d) = (
        map[1][1] / det,
        -map[0][1] / det,
        -map[1][0] / det,
        map[0][0] / det,
    );
    [
        [a, b, -(a * map[0][2] + b * map[1][2])],
        [c, d, -(c * map[0][2] + d * map[1][2])],
    ]
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub orientation: u8,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub rotation: f32,
    pub crop: Option<Crop>,
}

impl Frame {
    pub fn from_adjustments(adjustments: &Value) -> Self {
        Self {
            orientation: (adjustments["orientationSteps"].as_u64().unwrap_or(0) % 4) as u8,
            flip_horizontal: adjustments["flipHorizontal"].as_bool().unwrap_or(false),
            flip_vertical: adjustments["flipVertical"].as_bool().unwrap_or(false),
            rotation: adjustments["rotation"].as_f64().unwrap_or(0.0) as f32,
            crop: serde_json::from_value(adjustments["crop"].clone()).ok(),
        }
    }

    pub fn scale_crop(self, scale: f64) -> Self {
        Self {
            crop: self.crop.map(|c| Crop {
                x: c.x * scale,
                y: c.y * scale,
                width: c.width * scale,
                height: c.height * scale,
            }),
            ..self
        }
    }

    pub(crate) fn oriented_size(&self, (w, h): (u32, u32)) -> (u32, u32) {
        if self.orientation % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        }
    }

    pub(crate) fn rotates(&self) -> bool {
        self.rotation % 360.0 != 0.0
    }

    pub(crate) fn to_working(&self, size: (u32, u32)) -> Affine {
        let extent = self.oriented_size(size);
        let rotation = if self.rotates() {
            let (sin, cos) = (self.rotation as f64).to_radians().sin_cos();
            let center = (extent.0 as f64 / 2.0, extent.1 as f64 / 2.0);
            [
                [cos, sin, center.0 - (cos * center.0 + sin * center.1)],
                [-sin, cos, center.1 - (-sin * center.0 + cos * center.1)],
            ]
        } else {
            IDENTITY
        };
        let last = (extent.0 as f64 - 1.0, extent.1 as f64 - 1.0);
        let flip = [
            if self.flip_horizontal {
                [-1.0, 0.0, last.0]
            } else {
                [1.0, 0.0, 0.0]
            },
            if self.flip_vertical {
                [0.0, -1.0, last.1]
            } else {
                [0.0, 1.0, 0.0]
            },
        ];
        let bottom = (size.0 as f64 - 1.0, size.1 as f64 - 1.0);
        let orientation = match self.orientation {
            1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, bottom.1]],
            2 => [[-1.0, 0.0, bottom.0], [0.0, -1.0, bottom.1]],
            3 => [[0.0, -1.0, bottom.0], [1.0, 0.0, 0.0]],
            _ => IDENTITY,
        };
        then(&then(&rotation, &flip), &orientation)
    }

    pub(crate) fn crop_rect(&self, size: (u32, u32)) -> (u32, u32, u32, u32) {
        self.crop
            .as_ref()
            .and_then(|crop| crop_rect(crop, size))
            .unwrap_or((0, 0, size.0, size.1))
    }

    pub(crate) fn size(&self, size: (u32, u32)) -> (u32, u32) {
        let (_, _, w, h) = self.crop_rect(self.oriented_size(size));
        (w, h)
    }

    fn is_identity(&self, size: (u32, u32)) -> bool {
        self.orientation == 0
            && !self.flip_horizontal
            && !self.flip_vertical
            && !self.rotates()
            && self.crop_rect(size) == (0, 0, size.0, size.1)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceTransform {
    pub warp: Option<GeometryParams>,
    pub working_fit: Option<(u32, u32)>,
    pub effects: bool,
    pub frame: Frame,
    pub output_fit: Option<(u32, u32)>,
}

fn fit(size: (u32, u32), target: Option<(u32, u32)>) -> (u32, u32) {
    target
        .and_then(|target| fitted_size(size, target))
        .unwrap_or(size)
}

impl SourceTransform {
    pub fn from_adjustments(path: &str, adjustments: &Value) -> Self {
        let geometry = get_geometry_params_from_json(path, adjustments);
        Self {
            warp: (!is_geometry_identity(&geometry)).then_some(geometry),
            effects: true,
            frame: Frame::from_adjustments(adjustments),
            ..Default::default()
        }
    }

    pub fn keeps(&self, size: (u32, u32)) -> bool {
        self.warp.is_none() && self.frame.is_identity(size) && self.output_size(size) == size
    }

    pub fn working_size(&self, source: (u32, u32)) -> (u32, u32) {
        fit(source, self.working_fit)
    }

    pub fn output_size(&self, source: (u32, u32)) -> (u32, u32) {
        fit(self.frame.size(self.working_size(source)), self.output_fit)
    }

    pub fn texel_scale(&self, source: (u32, u32)) -> f32 {
        let long = |size: (u32, u32)| size.0.max(size.1).max(1) as f32;
        let working = self.working_size(source);
        let frame = self.frame.size(working);
        long(source) / long(working) * long(frame) / long(fit(frame, self.output_fit))
    }
}

#[derive(Clone, Copy)]
pub enum SourcePixels<'a> {
    Cpu(&'a DynamicImage),
    Gpu(&'a Slot),
}

impl SourcePixels<'_> {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Cpu(image) => image.dimensions(),
            Self::Gpu(slot) => slot.size,
        }
    }
}

pub struct RenderSource<'a> {
    pub pixels: SourcePixels<'a>,
    pub id: u64,
    pub adjustments: &'a Value,
    pub transform: SourceTransform,
    pub retouch: Option<Arc<LiveRetouch>>,
    pub patches: &'a [Value],
    pub footage: bool,
    pub noise_key: u64,
}

impl<'a> RenderSource<'a> {
    pub fn new(
        image: &'a DynamicImage,
        id: u64,
        adjustments: &'a Value,
        transform: SourceTransform,
    ) -> Self {
        Self {
            pixels: SourcePixels::Cpu(image),
            id,
            adjustments,
            transform,
            retouch: None,
            patches: &[],
            footage: false,
            noise_key: 0,
        }
    }

    pub fn gpu(
        slot: &'a Slot,
        id: u64,
        adjustments: &'a Value,
        transform: SourceTransform,
    ) -> Self {
        Self {
            pixels: SourcePixels::Gpu(slot),
            id,
            adjustments,
            transform,
            retouch: None,
            patches: &[],
            footage: false,
            noise_key: 0,
        }
    }

    pub fn image(&self) -> Option<&'a DynamicImage> {
        match self.pixels {
            SourcePixels::Cpu(image) => Some(image),
            SourcePixels::Gpu(_) => None,
        }
    }

    pub fn plain(image: &'a DynamicImage) -> Self {
        let mut hasher = DefaultHasher::new();
        image.as_bytes().hash(&mut hasher);
        Self::new(
            image,
            hasher.finish(),
            &NO_ADJUSTMENTS,
            SourceTransform::default(),
        )
    }

    pub fn edited(image: &'a DynamicImage, id: u64, path: &str, adjustments: &'a Value) -> Self {
        Self::new(
            image,
            id,
            adjustments,
            SourceTransform::from_adjustments(path, adjustments),
        )
    }

    pub fn with_retouch(self, patches: &'a [Value], space: &LiveSpace) -> Self {
        Self {
            retouch: live_retouch(patches, space),
            patches,
            ..self
        }
    }

    pub fn retouched(self, scale: f32, crop_offset: (f32, f32), is_raw: bool) -> Self {
        let space = LiveSpace::new(
            &self.transform,
            self.pixels.dimensions(),
            scale,
            crop_offset,
            crate::adjustments::negative_conversion::effective_is_raw(is_raw, self.adjustments),
        );
        let patches = patches_of(self.adjustments);
        self.with_retouch(patches, &space)
    }

    pub fn follow(&self) -> Option<Arc<LiveRetouch>> {
        self.retouch.as_ref()?.following(self.patches)
    }

    pub fn with_footage(self, footage: bool) -> Self {
        Self { footage, ..self }
    }

    pub fn with_noise_key(self, noise_key: u64) -> Self {
        Self { noise_key, ..self }
    }

    pub fn scaled(mut self, scale: f32) -> Self {
        self.transform.frame = std::mem::take(&mut self.transform.frame).scale_crop(scale as f64);
        self
    }

    pub fn crop_offset(&self) -> (f32, f32) {
        self.transform
            .frame
            .crop
            .map_or((0.0, 0.0), |c| (c.x as f32, c.y as f32))
    }

    pub fn size(&self) -> (u32, u32) {
        self.transform.output_size(self.pixels.dimensions())
    }

    pub fn texel_scale(&self) -> f32 {
        self.transform.texel_scale(self.pixels.dimensions())
    }

    pub fn identity(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.id, self.pixels.dimensions()).hash(&mut hasher);
        let SourcePixels::Cpu(image) = self.pixels else {
            return hasher.finish();
        };
        let bytes = image.as_bytes();
        let words = bytes.len() / 8;
        for index in (0..words).step_by((words / IDENTITY_SAMPLES).max(1)) {
            bytes[index * 8..index * 8 + 8].hash(&mut hasher);
        }
        hasher.finish()
    }

    pub fn key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        format!("{:?}", self.transform).hash(&mut hasher);
        if self.transform.effects {
            crate::render::cache_utils::calculate_effects_hash(self.adjustments).hash(&mut hasher);
        }
        if let Some(retouch) = &self.retouch {
            retouch.key().hash(&mut hasher);
        }
        hasher.finish()
    }

    pub fn render(&self, context: &GpuContext, source: &Slot) -> Result<Slot, String> {
        self.render_with_lens_blur(context, source, true)
    }

    pub fn render_with_lens_blur(
        &self,
        context: &GpuContext,
        source: &Slot,
        lens_blur: bool,
    ) -> Result<Slot, String> {
        let output = crate::render::gpu::compute::encode(context, |enc| {
            self.encode(enc, source, lens_blur)
        })?;
        Ok(output.unwrap_or_else(|| source.clone()))
    }

    fn encode(&self, enc: &mut ComputeEncoder, source: &Slot, lens_blur: bool) -> Option<Slot> {
        let transform = &self.transform;
        let mut current: Option<Tex> = None;
        let stage = |enc: &mut ComputeEncoder,
                     current: &mut Option<Tex>,
                     size: (u32, u32),
                     run: &dyn Fn(&mut ComputeEncoder, &Slot, &Slot)| {
            let output = enc.texture("Source Stage", size, IMAGE_FORMAT);
            run(enc, current.as_deref().unwrap_or(source), &output);
            *current = Some(output);
        };

        if let Some(geometry) = &transform.warp {
            let size = source.size;
            stage(enc, &mut current, size, &|enc, src, dst| {
                warp(enc, geometry, src, dst)
            });
        }
        let working_size = transform.working_size(source.size);
        let mut unscaled = None;
        if working_size != source.size {
            let output = enc.texture("Source Stage", working_size, IMAGE_FORMAT);
            downscale(enc, current.as_deref().unwrap_or(source), &output);
            unscaled = current.replace(output);
        }
        if let Some(retouch) = &self.retouch {
            stage(enc, &mut current, working_size, &|enc, src, dst| {
                retouch.encode(enc, unscaled.as_deref().unwrap_or(source), src, dst)
            });
        }
        drop(unscaled);
        if transform.effects {
            let adjustments = self.adjustments;
            let follow = crate::effects::maps::uses_maps(adjustments)
                .then(|| self.follow())
                .flatten();
            let follow = follow.as_deref();
            if let Some(job) = crate::effects::relight::prepare(
                adjustments,
                transform.warp.as_ref(),
                working_size,
                follow,
            ) {
                stage(enc, &mut current, working_size, &|enc, src, dst| {
                    crate::effects::relight::encode(enc, &job, src, dst)
                });
            }
            if let Some(job) = crate::effects::fog::prepare(
                adjustments,
                transform.warp.as_ref(),
                working_size,
                follow,
            ) {
                stage(enc, &mut current, working_size, &|enc, src, dst| {
                    crate::effects::fog::encode(enc, &job, src, dst)
                });
            }
            if lens_blur
                && let Some(job) = crate::effects::lens_blur::prepare(
                    adjustments,
                    transform.warp.as_ref(),
                    working_size,
                    follow,
                )
            {
                stage(enc, &mut current, working_size, &|enc, src, dst| {
                    crate::effects::lens_blur::encode(enc, &job, src, dst)
                });
            }
        }
        if !transform.frame.is_identity(working_size) {
            let frame = &transform.frame;
            stage(
                enc,
                &mut current,
                frame.size(working_size),
                &|enc, src, dst| reframe(enc, frame, src, dst),
            );
        }
        let output_size = transform.output_size(source.size);
        if output_size != transform.frame.size(working_size) {
            stage(enc, &mut current, output_size, &downscale);
        }
        current.map(Tex::detach)
    }
}

pub fn source_id(tag: &str, path: &str, adjustments: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        tag,
        path,
        crate::render::cache_utils::calculate_base_hash(adjustments),
    )
        .hash(&mut hasher);
    hasher.finish()
}

pub fn fit_to_gpu<'a>(
    context: &GpuContext,
    image: &'a DynamicImage,
) -> (Cow<'a, DynamicImage>, f32) {
    let limit = context.limits.max_texture_dimension_2d;
    let (width, height) = image.dimensions();
    if fitted_size((width, height), (limit, limit)).is_none() {
        return (Cow::Borrowed(image), 1.0);
    }
    let fitted = downscale_f32_image(image, limit, limit);
    log::warn!(
        "{}x{} exceeds the GPU texture limit ({}); rendering at {}x{}",
        width,
        height,
        limit,
        fitted.width(),
        fitted.height()
    );
    let scale = fitted.width() as f32 / width as f32;
    (Cow::Owned(fitted), scale)
}

fn warp(enc: &mut ComputeEncoder, geometry: &GeometryParams, src: &Slot, dst: &Slot) {
    let model = WarpModel::new(geometry, src.size.0, src.size.1);
    let column = |c: usize| {
        [
            model.inverse[(0, c)],
            model.inverse[(1, c)],
            model.inverse[(2, c)],
            0.0,
        ]
    };
    let flags = [
        (model.has_lens_correction, WARP_LENS),
        (model.has_tca, WARP_TCA),
        (model.has_vignetting, WARP_VIGNETTE),
        (model.k_distortion.abs() > 1e-5, WARP_DISTORTION),
        (model.gain_map.is_some(), WARP_GAIN_MAP),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .fold(0, |acc, (_, flag)| acc | flag);
    let k = model.lens_k.map(|k| k as f32);
    let gains = model.gain_map.as_ref().map(|map| {
        let texels: Vec<[f32; 4]> = map.gains.iter().map(|&[r, g, b]| [r, g, b, 0.0]).collect();
        enc.buffer("Lens Gain Map", bytemuck::cast_slice(&texels))
    });
    let (gain_size, gain_camera, gain_inverse) =
        model.gain_map.as_ref().map_or(Default::default(), |map| {
            let columns = |m: [[f32; 3]; 3]| m.map(|[x, y, z]| [x, y, z, 0.0]);
            (
                map.size.map(|n| n as u32),
                columns(map.camera),
                columns(map.camera_inverse),
            )
        });
    let params = TransformParams {
        grid: Grid::new(dst.size),
        inverse_x: column(0),
        inverse_y: column(1),
        inverse_z: column(2),
        center: [model.cx, model.cy],
        lens_scale: model.lens_scale as f32,
        max_radius_sq_inv: model.max_radius_sq_inv as f32,
        distortion: model.k_distortion as f32,
        auto_crop_scale: model.auto_crop_scale,
        warp_flags: flags,
        lens_k: [k[0], k[1], k[2], k[3]],
        vignette_k: model.vignette_k.map(|k| k as f32),
        vignette_amount: model.vignette_amount as f32,
        tca_red: model.tca_red.map(|k| k as f32),
        tca_scale: model.tca_scale as f32,
        tca_blue: model.tca_blue.map(|k| k as f32),
        vignette_scale: model.vignette_scale as f32,
        lens_k_high: [k[4], k[5]],
        gain_size,
        gain_camera,
        gain_inverse,
        ..Default::default()
    };
    enc.run(
        Group::Transform,
        "tf_warp",
        &params,
        dst.size,
        &[&src.view],
        Out::F16(&dst.view),
        Bind {
            data: gains.as_ref(),
            ..Default::default()
        },
    );
}

fn reframe(enc: &mut ComputeEncoder, frame: &Frame, src: &Slot, dst: &Slot) {
    let oriented = frame.oriented_size(src.size);
    let (x, y, _, _) = frame.crop_rect(oriented);
    let (sin, cos) = (frame.rotation * std::f32::consts::PI / 180.0).sin_cos();
    let center = [oriented.0 as f32 / 2.0, oriented.1 as f32 / 2.0];
    let params = TransformParams {
        grid: Grid {
            flags: if frame.rotates() { FRAME_ROTATE } else { 0 },
            ..Grid::new(dst.size).with_src(src.size)
        },
        orientation: frame.orientation as u32,
        rotation: [cos, sin, -sin, cos],
        rotation_offset: [
            center[0] - (cos * center[0] + sin * center[1]),
            center[1] - (-sin * center[0] + cos * center[1]),
        ],
        crop_origin: [x, y],
        oriented_size: [oriented.0, oriented.1],
        flip: [frame.flip_horizontal as u32, frame.flip_vertical as u32],
        ..Default::default()
    };
    enc.run(
        Group::Transform,
        "tf_frame",
        &params,
        dst.size,
        &[&src.view],
        Out::F16(&dst.view),
        Bind::default(),
    );
}

pub(crate) fn downscale(enc: &mut ComputeEncoder, src: &Slot, dst: &Slot) {
    let params = TransformParams {
        grid: Grid::new(dst.size).with_src(src.size),
        ..Default::default()
    };
    enc.run(
        Group::Transform,
        "tf_downscale",
        &params,
        dst.size,
        &[&src.view],
        Out::F16(&dst.view),
        Bind::default(),
    );
}
