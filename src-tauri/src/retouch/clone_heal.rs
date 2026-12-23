use std::sync::Arc;

use image::{DynamicImage, GenericImageView, GrayImage};
use rayon::prelude::*;
use serde_json::Value;

use crate::render::color_space::srgb_transfer;

pub type Bounds = (usize, usize, usize, usize);

pub struct SearchImage {
    pixels: Arc<DynamicImage>,
    size: (u32, u32),
    scale: (f64, f64),
    linear: bool,
}

impl SearchImage {
    pub fn new(pixels: Arc<DynamicImage>, size: (u32, u32), linear: bool) -> Self {
        let pixels = match &*pixels {
            DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => pixels,
            other => Arc::new(DynamicImage::ImageRgb32F(other.to_rgb32f())),
        };
        let (width, height) = pixels.dimensions();
        Self {
            scale: (
                width as f64 / size.0.max(1) as f64,
                height as f64 / size.1.max(1) as f64,
            ),
            pixels,
            size,
            linear,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    fn sample(&self, x: i64, y: i64) -> [f32; 3] {
        let (width, height) = self.pixels.dimensions();
        let at = |value: i64, limit: u32, scale: f64, size: u32| {
            let value = value.clamp(0, limit as i64 - 1) as f64;
            (((value + 0.5) * scale) as u32).min(size - 1)
        };
        let px = at(x, self.size.0, self.scale.0, width);
        let py = at(y, self.size.1, self.scale.1, height);
        let rgb = match &*self.pixels {
            DynamicImage::ImageRgba32F(image) => {
                let [r, g, b, _] = image.get_pixel(px, py).0;
                [r, g, b]
            }
            image => image
                .as_rgb32f()
                .map_or([0.0; 3], |image| image.get_pixel(px, py).0),
        };
        let transfer = srgb_transfer();
        rgb.map(|c| match self.linear {
            true => transfer.encode(c.max(0.0)) * 255.0,
            false => c * 255.0,
        })
    }
}

fn distance_to(grid: &[bool], width: usize, height: usize) -> Vec<f32> {
    let mut dist: Vec<f32> = grid
        .iter()
        .map(|&inside| if inside { 0.0 } else { f32::INFINITY })
        .collect();
    let diagonal = std::f32::consts::SQRT_2;
    for y in 0..height {
        for x in 0..width {
            let i = y * width + x;
            let mut d = dist[i];
            if x > 0 {
                d = d.min(dist[i - 1] + 1.0);
            }
            if y > 0 {
                d = d.min(dist[i - width] + 1.0);
                if x > 0 {
                    d = d.min(dist[i - width - 1] + diagonal);
                }
                if x + 1 < width {
                    d = d.min(dist[i - width + 1] + diagonal);
                }
            }
            dist[i] = d;
        }
    }
    for y in (0..height).rev() {
        for x in (0..width).rev() {
            let i = y * width + x;
            let mut d = dist[i];
            if x + 1 < width {
                d = d.min(dist[i + 1] + 1.0);
            }
            if y + 1 < height {
                d = d.min(dist[i + width] + 1.0);
                if x + 1 < width {
                    d = d.min(dist[i + width + 1] + diagonal);
                }
                if x > 0 {
                    d = d.min(dist[i + width - 1] + diagonal);
                }
            }
            dist[i] = d;
        }
    }
    dist
}

fn subsample<T: Copy>(items: &[T], cap: usize) -> Vec<T> {
    let step = items.len().div_ceil(cap.max(1)).max(1);
    items.iter().step_by(step).copied().collect()
}

struct Region {
    band: Vec<(i64, i64, f32)>,
    interior: Vec<(i64, i64)>,
    distance: Vec<f32>,
}

fn split_region(
    dest: &[bool],
    width: usize,
    height: usize,
    origin: (i64, i64),
    band_width: f32,
) -> Region {
    let distance = distance_to(dest, width, height);
    let mut band = Vec::new();
    let mut interior = Vec::new();
    for i in 0..width * height {
        let point = (origin.0 + (i % width) as i64, origin.1 + (i / width) as i64);
        if dest[i] {
            interior.push(point);
        } else if distance[i] <= band_width {
            band.push((point.0, point.1, distance[i]));
        }
    }
    Region {
        band,
        interior,
        distance,
    }
}

struct BandPoint {
    x: i64,
    y: i64,
    weight: f32,
    color: [f32; 3],
}

struct SearchSet {
    band: Vec<BandPoint>,
    interior: Vec<(i64, i64)>,
    band_mean: [f32; 3],
    band_variance: f32,
    reach: (i64, i64, i64, i64),
}

impl SearchSet {
    fn new(
        band: &[(i64, i64, f32)],
        interior: Vec<(i64, i64)>,
        band_width: f32,
        sample: &impl Fn(i64, i64) -> [f32; 3],
    ) -> Self {
        let mut reach = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        for (x, y) in band
            .iter()
            .map(|b| (b.0, b.1))
            .chain(interior.iter().copied())
        {
            reach = (
                reach.0.min(x),
                reach.1.max(x),
                reach.2.min(y),
                reach.3.max(y),
            );
        }
        let falloff = band_width * 0.25;
        let mut band: Vec<BandPoint> = band
            .iter()
            .map(|&(x, y, distance)| BandPoint {
                x,
                y,
                weight: 1.0 / (1.0 + (distance - 1.0).max(0.0) / falloff),
                color: sample(x, y),
            })
            .collect();
        let total = band.iter().map(|b| b.weight).sum::<f32>().max(1e-6);
        band.iter_mut().for_each(|b| b.weight /= total);

        let mut band_mean = [0.0f32; 3];
        for b in &band {
            for (mean, value) in band_mean.iter_mut().zip(b.color) {
                *mean += b.weight * value;
            }
        }
        let band_variance = band
            .iter()
            .map(|b| {
                b.weight
                    * (0..3)
                        .map(|c| (b.color[c] - band_mean[c]).powi(2))
                        .sum::<f32>()
            })
            .sum::<f32>();
        Self {
            band,
            interior,
            band_mean,
            band_variance,
            reach,
        }
    }

    fn cost(
        &self,
        offset: (i64, i64),
        is_heal: bool,
        sample: &impl Fn(i64, i64) -> [f32; 3],
    ) -> f32 {
        let (ox, oy) = offset;
        let mut mean_diff = [0.0f32; 3];
        let mut src_sq = 0.0f32;
        for b in &self.band {
            let src = sample(b.x + ox, b.y + oy);
            for c in 0..3 {
                mean_diff[c] += b.weight * (b.color[c] - src[c]);
                src_sq += b.weight * src[c] * src[c];
            }
        }
        let shift = if is_heal { 0.75 } else { 0.0 };
        let mut deviation = 0.0f32;
        for b in &self.band {
            let src = sample(b.x + ox, b.y + oy);
            for c in 0..3 {
                deviation += b.weight * (b.color[c] - src[c] - shift * mean_diff[c]).abs();
            }
        }

        let src_band_mean = [0, 1, 2].map(|c| self.band_mean[c] - mean_diff[c]);
        let src_band_variance = src_sq - src_band_mean.iter().map(|m| m * m).sum::<f32>();
        let mut interior_variance = 0.0f32;
        for &(x, y) in &self.interior {
            let src = sample(x + ox, y + oy);
            for c in 0..3 {
                interior_variance += (src[c] - src_band_mean[c]).powi(2);
            }
        }
        interior_variance /= self.interior.len().max(1) as f32;

        deviation * deviation
            + 0.1
                * ((src_band_variance - self.band_variance).abs()
                    + (interior_variance - self.band_variance).abs())
    }

    fn fits(&self, offset: (i64, i64), area: (i64, i64, i64, i64)) -> bool {
        let (min_x, max_x, min_y, max_y) = self.reach;
        min_x + offset.0 >= area.0
            && max_x + offset.0 < area.2
            && min_y + offset.1 >= area.1
            && max_y + offset.1 < area.3
    }
}

pub fn find_source_offset(
    image: &SearchImage,
    mask: &GrayImage,
    bounds: Bounds,
    area: (i64, i64, i64, i64),
    is_heal: bool,
    variant: usize,
) -> Option<(i32, i32)> {
    let (min_x, max_x, min_y, max_y) = (
        bounds.0 as i64,
        bounds.1 as i64,
        bounds.2 as i64,
        bounds.3 as i64,
    );
    let size = (max_x - min_x + 1).max(max_y - min_y + 1) as f64;
    let radius = (size * 3.0).max((area.2 - area.0).min(area.3 - area.1) as f64 * 0.06);
    let factor = (size / 32.0).max(radius / 96.0).ceil().max(1.0) as i64;
    let band_ds = ((size / factor as f64) * 0.25).clamp(2.0, 16.0) as f32;
    let margin = radius.ceil() as i64 + (band_ds as i64 + 2) * factor;

    let win_x0 = (min_x - margin).max(area.0);
    let win_y0 = (min_y - margin).max(area.1);
    let win_x1 = (max_x + margin + 1).min(area.2);
    let win_y1 = (max_y + margin + 1).min(area.3);
    if win_x1 <= win_x0 || win_y1 <= win_y0 {
        return None;
    }
    let dw = ((win_x1 - win_x0) as usize).div_ceil(factor as usize);
    let dh = ((win_y1 - win_y0) as usize).div_ceil(factor as usize);

    let cells: Vec<([f32; 3], bool)> = (0..dw * dh)
        .into_par_iter()
        .map(|i| {
            let x0 = win_x0 + (i % dw) as i64 * factor;
            let y0 = win_y0 + (i / dw) as i64 * factor;
            let x1 = (x0 + factor).min(win_x1);
            let y1 = (y0 + factor).min(win_y1);
            let mut sum = [0.0f32; 3];
            let mut covered = false;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = image.sample(x, y);
                    sum[0] += p[0];
                    sum[1] += p[1];
                    sum[2] += p[2];
                    covered |= mask.get_pixel(x as u32, y as u32)[0] > 0;
                }
            }
            let n = ((x1 - x0) * (y1 - y0)).max(1) as f32;
            (sum.map(|s| s / n), covered)
        })
        .collect();

    let colors: Vec<[f32; 3]> = cells.iter().map(|c| c.0).collect();
    let dest: Vec<bool> = cells.iter().map(|c| c.1).collect();
    let Region {
        band,
        interior,
        distance,
    } = split_region(&dest, dw, dh, (0, 0), band_ds);
    if interior.is_empty() {
        return None;
    }

    let ds_sample = |x: i64, y: i64| colors[y as usize * dw + x as usize];
    let ds_set = SearchSet::new(
        &subsample(&band, 900),
        subsample(&interior, 700),
        band_ds,
        &ds_sample,
    );
    let interior_guard = subsample(&interior, 1500);
    let interior_reach = interior_guard
        .iter()
        .fold((i64::MAX, i64::MIN, i64::MAX, i64::MIN), |r, &(x, y)| {
            (r.0.min(x), r.1.max(x), r.2.min(y), r.3.max(y))
        });
    let guard_reach = (0..dw * dh).filter(|&i| distance[i] <= 1.5).fold(
        (i64::MAX, i64::MIN, i64::MAX, i64::MIN),
        |r, i| {
            let (x, y) = ((i % dw) as i64, (i / dw) as i64);
            (r.0.min(x), r.1.max(x), r.2.min(y), r.3.max(y))
        },
    );

    let reach = (radius / factor as f64).ceil() as i64;
    let max_distance = (reach * factor) as f32;
    let mut candidates: Vec<(f32, i64, i64)> = (-reach..=reach)
        .into_par_iter()
        .flat_map_iter(|oy| {
            let ds_set = &ds_set;
            let interior_guard = &interior_guard;
            let distance = &distance;
            let ds_sample = &ds_sample;
            (-reach..=reach).filter_map(move |ox| {
                if ox * ox + oy * oy > reach * reach
                    || !ds_set.fits((ox, oy), (0, 0, dw as i64, dh as i64))
                {
                    return None;
                }
                let disjoint = interior_reach.1 + ox < guard_reach.0
                    || interior_reach.0 + ox > guard_reach.1
                    || interior_reach.3 + oy < guard_reach.2
                    || interior_reach.2 + oy > guard_reach.3;
                if !disjoint
                    && interior_guard
                        .iter()
                        .any(|&(x, y)| distance[(y + oy) as usize * dw + (x + ox) as usize] <= 1.5)
                {
                    return None;
                }
                let offset_distance = ((ox * ox + oy * oy) as f32).sqrt() * factor as f32;
                let cost = ds_set.cost((ox, oy), is_heal, ds_sample)
                    * (1.0 + 0.3 * offset_distance / max_distance);
                Some((cost, ox, oy))
            })
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.par_sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

    let spacing = ((size / factor as f64) * 0.5).max(2.0) as i64;
    let mut picks: Vec<(i64, i64)> = Vec::new();
    for &(_, ox, oy) in &candidates {
        if picks
            .iter()
            .all(|&(px, py)| (px - ox).pow(2) + (py - oy).pow(2) >= spacing * spacing)
        {
            picks.push((ox, oy));
            if picks.len() > variant {
                break;
            }
        }
    }
    let (ox, oy) = picks[variant % picks.len()];
    let coarse = (ox * factor, oy * factor);
    if factor == 1 {
        return Some((coarse.0 as i32, coarse.1 as i32));
    }

    let band_full = (band_ds * factor as f32).max(3.0);
    let pad = band_full.ceil() as i64;
    let gx0 = (min_x - pad).max(area.0);
    let gy0 = (min_y - pad).max(area.1);
    let gx1 = (max_x + pad + 1).min(area.2);
    let gy1 = (max_y + pad + 1).min(area.3);
    let gw = (gx1 - gx0) as usize;
    let gh = (gy1 - gy0) as usize;
    let full_dest: Vec<bool> = (0..gw * gh)
        .into_par_iter()
        .map(|i| {
            mask.get_pixel(
                (gx0 + (i % gw) as i64) as u32,
                (gy0 + (i / gw) as i64) as u32,
            )[0] > 0
        })
        .collect();
    let full_region = split_region(&full_dest, gw, gh, (gx0, gy0), band_full);
    let full_sample = |x: i64, y: i64| image.sample(x, y);
    let full_set = SearchSet::new(
        &subsample(&full_region.band, 3000),
        subsample(&full_region.interior, 2000),
        band_full,
        &full_sample,
    );
    let full_guard = subsample(&full_region.interior, 1500);

    let refined = (-factor..=factor)
        .into_par_iter()
        .flat_map_iter(|dy| (-factor..=factor).map(move |dx| (dx, dy)))
        .filter_map(|(dx, dy)| {
            let offset = (coarse.0 + dx, coarse.1 + dy);
            if !full_set.fits(offset, area)
                || full_guard.iter().any(|&(x, y)| {
                    mask.get_pixel((x + offset.0) as u32, (y + offset.1) as u32)[0] > 0
                })
            {
                return None;
            }
            Some((full_set.cost(offset, is_heal, &full_sample), offset))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));

    let (ox, oy) = refined.map_or(coarse, |(_, offset)| offset);
    Some((ox as i32, oy as i32))
}

pub fn stroke_anchor<'a>(parameters: impl IntoIterator<Item = &'a Value>) -> Option<(f64, f64)> {
    let mut bounds = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    let points = parameters
        .into_iter()
        .filter_map(|parameters| parameters.get("lines").and_then(|v| v.as_array()))
        .flatten()
        .filter_map(|line| line.get("points").and_then(|v| v.as_array()))
        .flatten();
    for point in points {
        if let (Some(x), Some(y)) = (
            point.get("x").and_then(|v| v.as_f64()),
            point.get("y").and_then(|v| v.as_f64()),
        ) {
            bounds = (
                bounds.0.min(x),
                bounds.1.max(x),
                bounds.2.min(y),
                bounds.3.max(y),
            );
        }
    }
    bounds
        .0
        .is_finite()
        .then(|| ((bounds.0 + bounds.1) / 2.0, (bounds.2 + bounds.3) / 2.0))
}
