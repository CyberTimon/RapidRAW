use glam::Vec3;
use image::{DynamicImage, Rgb32FImage};
use rayon::prelude::*;
use serde_json::Value;
use std::borrow::Cow;
use std::cmp::Ordering;

use crate::render::adjustment_utils::is_effect_enabled;
use crate::render::color_space::{SRGB, srgb_to_working, srgb_transfer, working_to_srgb};
use crate::render::image_processing::downscale_f32_image_if_needed;

pub const PARAM_KEYS: &[&str] = &[
    "negativeRedWeight",
    "negativeGreenWeight",
    "negativeBlueWeight",
    "negativeExposure",
    "negativeContrast",
    "negativeAnalysisRegion",
];

const BOUNDS_REFERENCE_DIM: u32 = 1080;
const PIXEL_CHUNK: usize = 3 * 4096;

#[derive(Debug, Clone, Copy)]
struct NegativeConversionParams {
    red_weight: f32,
    green_weight: f32,
    blue_weight: f32,

    exposure: f32,
    contrast: f32,
    region: Option<[f32; 4]>,
}

impl NegativeConversionParams {
    fn from_adjustments(adjustments: &Value) -> Self {
        let get = |key: &str, default: f32| adjustments[key].as_f64().map_or(default, |v| v as f32);
        Self {
            red_weight: get("negativeRedWeight", 1.0),
            green_weight: get("negativeGreenWeight", 1.0),
            blue_weight: get("negativeBlueWeight", 1.0),
            exposure: get("negativeExposure", 0.0),
            contrast: get("negativeContrast", 1.0),
            region: adjustments
                .get("negativeAnalysisRegion")
                .and_then(|region| {
                    let values = ["x", "y", "width", "height"]
                        .map(|key| region[key].as_f64().unwrap_or(f64::NAN) as f32);
                    (values.iter().all(|v| v.is_finite()) && values[2] > 0.0 && values[3] > 0.0)
                        .then_some(values)
                }),
        }
    }
}

pub fn is_enabled(adjustments: &Value) -> bool {
    is_effect_enabled(
        adjustments,
        "negativeConversion",
        "negativeConversionEnabled",
    )
}

pub fn effective_is_raw(is_raw: bool, adjustments: &Value) -> bool {
    is_raw && !is_enabled(adjustments)
}

pub fn apply_negative_conversion<'a>(
    image: Cow<'a, DynamicImage>,
    is_raw: bool,
    adjustments: &Value,
) -> Cow<'a, DynamicImage> {
    if !is_enabled(adjustments) {
        return image;
    }
    let params = NegativeConversionParams::from_adjustments(adjustments);
    Cow::Owned(convert(image.into_owned(), is_raw, &params))
}

#[derive(Debug, Clone, Copy)]
struct ChannelBounds {
    min: f32,
    max: f32,
}

fn analyze_bounds(
    log_data: &[f32],
    width: usize,
    height: usize,
    region: Option<[f32; 4]>,
) -> [ChannelBounds; 3] {
    let margin_x = (width as f32 * 0.12) as usize;
    let margin_y = (height as f32 * 0.12) as usize;

    let default = (margin_x, margin_y, width - margin_x, height - margin_y);
    let (left, top, right, bottom) = region
        .map(|[x, y, w, h]| {
            (
                (x.clamp(0.0, 1.0) * width as f32).floor() as usize,
                (y.clamp(0.0, 1.0) * height as f32).floor() as usize,
                ((x + w).clamp(0.0, 1.0) * width as f32).ceil() as usize,
                ((y + h).clamp(0.0, 1.0) * height as f32).ceil() as usize,
            )
        })
        .filter(|&(l, t, r, b)| r > l && b > t)
        .unwrap_or(default);
    let est_pixels = (right - left) * (bottom - top);
    let step = (est_pixels / 40_000).max(1);

    let mut r_vals = Vec::with_capacity(est_pixels / step);
    let mut g_vals = Vec::with_capacity(est_pixels / step);
    let mut b_vals = Vec::with_capacity(est_pixels / step);

    for y in (top..bottom).step_by(3) {
        let row_offset = y * width * 3;

        for x in (left..right).step_by(step) {
            let idx = row_offset + (x * 3);

            if idx + 2 < log_data.len() {
                let r = log_data[idx];
                let g = log_data[idx + 1];
                let b = log_data[idx + 2];

                if r.is_finite() {
                    r_vals.push(r);
                }
                if g.is_finite() {
                    g_vals.push(g);
                }
                if b.is_finite() {
                    b_vals.push(b);
                }
            }
        }
    }

    let get_bounds = |mut vals: Vec<f32>| -> ChannelBounds {
        if vals.is_empty() {
            return ChannelBounds { min: 0.0, max: 1.0 };
        }

        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

        let len = vals.len() as f32;

        let min_idx = (len * 0.001) as usize;
        let max_idx = (len * 0.999) as usize;

        let min = vals[min_idx.min(vals.len().saturating_sub(1))];
        let max = vals[max_idx.min(vals.len().saturating_sub(1))];

        let safe_max = if max <= min + 0.0001 { min + 1.0 } else { max };

        ChannelBounds { min, max: safe_max }
    };

    [get_bounds(r_vals), get_bounds(g_vals), get_bounds(b_vals)]
}

fn density(v: f32) -> f32 {
    -v.clamp(1e-6, 1.0).log10()
}

fn channel_bounds(image: &DynamicImage, region: Option<[f32; 4]>) -> [ChannelBounds; 3] {
    let downscaled =
        downscale_f32_image_if_needed(image, BOUNDS_REFERENCE_DIM, BOUNDS_REFERENCE_DIM);
    let reference = downscaled.as_ref().unwrap_or(image);
    let converted;
    let rgb = match reference.as_rgb32f() {
        Some(buf) => buf,
        None => {
            converted = reference.to_rgb32f();
            &converted
        }
    };
    let (width, height) = rgb.dimensions();
    let log_pixels: Vec<f32> = rgb.as_raw().par_iter().map(|&v| density(v)).collect();
    analyze_bounds(&log_pixels, width as usize, height as usize, region)
}

fn working_to_srgb_primaries(image: &mut Rgb32FImage, is_linear: bool) {
    let transfer = srgb_transfer();
    let to_srgb = working_to_srgb();
    image.par_chunks_mut(PIXEL_CHUNK).for_each(|chunk| {
        for px in chunk.as_chunks_mut::<3>().0 {
            *px = if is_linear {
                (to_srgb * Vec3::from_array(*px)).to_array()
            } else {
                (to_srgb * Vec3::from_array(px.map(|c| transfer.decode(c.max(0.0)))))
                    .to_array()
                    .map(|c| transfer.encode(c))
            };
        }
    });
}

fn convert(input: DynamicImage, is_raw: bool, params: &NegativeConversionParams) -> DynamicImage {
    let mut negative = input.into_rgb32f();
    working_to_srgb_primaries(&mut negative, is_raw);
    let negative = DynamicImage::ImageRgb32F(negative);
    let bounds = channel_bounds(&negative, params.region);
    let mut rgb = negative.into_rgb32f();
    let transfer = srgb_transfer();
    let from_srgb = srgb_to_working();
    let luma_weights = SRGB.luma().as_vec3();

    let k = 4.0 * params.contrast.max(0.1);
    let x0 = 0.6 - (params.exposure * 0.25);
    let gamma_inv = 1.0 / 2.2;

    let y0 = 1.0 / (1.0 + (k * x0).exp());
    let y1 = 1.0 / (1.0 + (-k * (1.0 - x0)).exp());
    let scale = 1.0 / (y1 - y0);

    let apply_curve = |x: f32| -> f32 {
        let sigmoid = 1.0 / (1.0 + (-k * (x - x0)).exp());
        let s_norm = (sigmoid - y0) * scale;
        s_norm.clamp(0.0, 1.0)
    };
    let weights = [params.red_weight, params.green_weight, params.blue_weight];

    rgb.par_chunks_mut(PIXEL_CHUNK).for_each(|chunk| {
        for px in chunk.as_chunks_mut::<3>().0 {
            let [mut r, mut g, mut b] = [0, 1, 2].map(|c| {
                let n = (density(px[c]) - bounds[c].min) / (bounds[c].max - bounds[c].min);
                apply_curve(n.max(0.0) * weights[c])
            });

            let luma = luma_weights.dot(Vec3::new(r, g, b));
            let max_ch = r.max(g).max(b);

            if max_ch > 0.9 {
                let overflow = ((max_ch - 0.9) * 10.0).clamp(0.0, 1.0);
                let sat_reduction = overflow * overflow;

                r = r + (luma - r) * sat_reduction;
                g = g + (luma - g) * sat_reduction;
                b = b + (luma - b) * sat_reduction;
            }

            let positive = [r, g, b].map(|c| transfer.decode(c.clamp(0.0, 1.0).powf(gamma_inv)));
            *px = (from_srgb * Vec3::from_array(positive))
                .to_array()
                .map(|c| transfer.encode(c));
        }
    });

    DynamicImage::ImageRgb32F(rgb)
}
