use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use rayon::prelude::*;

use image::{DynamicImage, GenericImageView};
use serde_json::Value;

use crate::masks::generation::build_mask_source;
use crate::render::color_space::OutputTransform;
use crate::render::geometry::{
    Texels, WarpSampler, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::image_processing::{default_raw_tone, working_display_pixel_to_srgb8};

const KNOWN: u32 = 1 << 24;
const BASE_OVERSAMPLE: f32 = 2.0;

#[derive(Clone)]
pub enum MaskSource {
    Image {
        image: Arc<DynamicImage>,
        units: f32,
    },
    Lazy(Arc<LazyMaskSource>),
}

impl MaskSource {
    pub fn full(image: Arc<DynamicImage>) -> Self {
        Self::Image { image, units: 1.0 }
    }

    pub fn units(&self) -> f32 {
        match self {
            Self::Image { units, .. } => *units,
            Self::Lazy(_) => 1.0,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Image { image, .. } => image.dimensions(),
            Self::Lazy(lazy) => lazy.base.dimensions(),
        }
    }

    pub fn rgb8(&self, x: u32, y: u32) -> [u8; 3] {
        match self {
            Self::Image { image, .. } => {
                let [r, g, b, _] = image.get_pixel(x, y).0;
                [r, g, b]
            }
            Self::Lazy(lazy) => lazy.rgb8(x, y),
        }
    }

    pub fn image(&self) -> Option<&DynamicImage> {
        match self {
            Self::Image { image, .. } => Some(image),
            Self::Lazy(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct MaskBase<'a> {
    pub image: &'a DynamicImage,
    pub units: f32,
    pub is_raw: bool,
}

impl MaskBase<'_> {
    pub fn source(self, path: &str, adjustments: &Value, scale: f32) -> MaskSource {
        let shrink = (self.units / (scale * BASE_OVERSAMPLE)).max(1.0);
        let image = build_mask_source(self.image, shrink, self.is_raw, path, adjustments);
        MaskSource::Image {
            units: self.units * image.width() as f32 / self.image.width().max(1) as f32,
            image: Arc::new(image),
        }
    }
}

struct Toned<'a> {
    raw: &'a [f32],
    stride: usize,
    toned: bool,
}

impl Toned<'_> {
    #[inline(always)]
    fn value(&self, index: usize) -> f32 {
        match self.toned {
            true => default_raw_tone(self.raw[index]),
            false => self.raw[index],
        }
    }
}

impl Texels for Toned<'_> {
    #[inline(always)]
    fn rgb(&self, x: usize, y: usize) -> [f32; 3] {
        let index = y * self.stride + x * 3;
        [
            self.value(index),
            self.value(index + 1),
            self.value(index + 2),
        ]
    }

    #[inline(always)]
    fn channel(&self, x: usize, y: usize, c: usize) -> f32 {
        self.value(y * self.stride + x * 3 + c)
    }
}

pub struct LazyMaskSource {
    base: Arc<DynamicImage>,
    toned: bool,
    sampler: Option<WarpSampler>,
    output: OutputTransform,
    known: Vec<AtomicU32>,
}

impl LazyMaskSource {
    pub fn new(base: Arc<DynamicImage>, is_raw: bool, path: &str, adjustments: &Value) -> Self {
        let base = match base.as_rgb32f() {
            Some(_) => base,
            None => Arc::new(DynamicImage::ImageRgb32F(base.to_rgb32f())),
        };
        let (width, height) = base.dimensions();
        let params = get_geometry_params_from_json(path, adjustments);
        Self {
            sampler: (!is_geometry_identity(&params))
                .then(|| WarpSampler::new(&params, width, height)),
            toned: crate::adjustments::negative_conversion::effective_is_raw(is_raw, adjustments),
            output: OutputTransform::srgb(false),
            known: (0..width as usize * height as usize)
                .into_par_iter()
                .map(|_| AtomicU32::new(0))
                .collect(),
            base,
        }
    }

    fn rgb8(&self, x: u32, y: u32) -> [u8; 3] {
        let index = y as usize * self.base.width() as usize + x as usize;
        let known = self.known[index].load(Ordering::Relaxed);
        if known & KNOWN != 0 {
            return [(known >> 16) as u8, (known >> 8) as u8, known as u8];
        }
        let rgb = self.compute(x, y);
        let packed = KNOWN | (rgb[0] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[2] as u32;
        self.known[index].store(packed, Ordering::Relaxed);
        rgb
    }

    fn compute(&self, x: u32, y: u32) -> [u8; 3] {
        let Some(image) = self.base.as_rgb32f() else {
            return [0; 3];
        };
        let texels = Toned {
            raw: image.as_raw(),
            stride: image.width() as usize * 3,
            toned: self.toned,
        };
        let (x, y) = (x as usize, y as usize);
        let pixel = match &self.sampler {
            Some(sampler) => {
                let mut pixel = [0.0f32; 3];
                sampler.pixel(sampler.row(y), x, &texels, &mut pixel);
                pixel
            }
            None => texels.rgb(x, y),
        };
        working_display_pixel_to_srgb8(&self.output, pixel)
    }
}
