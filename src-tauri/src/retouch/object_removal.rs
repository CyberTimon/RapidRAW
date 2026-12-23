use std::f32::consts::PI;
use std::sync::LazyLock;

use anyhow::{Result, anyhow, ensure};
use glam::Vec3;
use image::{DynamicImage, GenericImageView, GrayImage, Luma, Rgba, RgbaImage};
use imageproc::region_labelling::{Connectivity, connected_components};
use nalgebra::{Matrix6, Matrix6x3};
use ndarray::Array4;
use ort::session::RunOptions;
use ort::value::TensorRef;
use rayon::prelude::*;

use crate::ai::guided_filter::{box_mean, edt_2d};
use crate::ai::lama::dilate_mask;
use crate::ai::models::{CANCELLED, INVALID_OUTPUT, ModelSession, RemovalModels};
use crate::merge::raster::{Raster, fit_size, gaussian_blur, map_pixels, resize_area};
use crate::render::color_space::{SRGB, srgb_decode, srgb_encode};
use crate::render::image_processing::smoothstep;
use crate::retouch::inpainting::{
    FILL_THRESHOLD, calculate_mask_bounds, context_window, gaussian_noise, mix64,
};
use crate::retouch::membrane::harmonic_fill;

const SIZE: usize = 768;
const HALF: usize = SIZE / 2;
const LATENT: usize = SIZE / 8;
const LATENT_SCALE: f32 = 0.13025;
const TIMESTEP: usize = 400;
const ALPHA_THRESHOLD: f32 = 0.35;
const KEPT_CORRELATION: f32 = 0.6;
const THIN_HALF_WIDTH: f32 = 34.0;
const THIN_LENGTH: f32 = 30.0;
const MAX_LEVEL_SHIFT: f32 = 0.08;
const SURFACE_DEVIATION: f32 = 0.007;
const SURFACE_REACH: usize = 120;
const MAX_SURFACE_SHIFT: f32 = 0.04;
const SURFACE_SAMPLES: usize = 6000;
const DETAIL_SIGMA: f32 = 7.0;
const TILE_RADIUS: usize = 11;
const TILE_COUNT: usize = 26;
const MATCHES_PER_TILE: usize = 2;
const MATCH_MARGIN: usize = 40;
const INVALID_COST: f32 = 1.0;
const MAX_COST: f32 = 0.9;
const FEATURES: usize = 7;
const UNMATCHED: usize = usize::MAX;

pub struct Removal {
    pub patch: RgbaImage,
    pub offset: (u32, u32),
    pub blend_mask: GrayImage,
}

pub struct RemovalWindow {
    frame: (u32, u32),
    origin: (u32, u32),
    gain: f32,
    scale: (f32, f32),
    inside: (usize, usize),
    full: Raster,
    low: Raster,
    hole: Vec<bool>,
    object: Vec<bool>,
}

struct Shifts {
    offsets: Vec<(isize, isize)>,
    labels: Vec<usize>,
    confidence: Raster,
}

fn raster_of(mask: &[bool], size: (usize, usize)) -> Raster {
    let values = mask.iter().map(|set| *set as u8 as f32).collect();
    Raster::from_data(size.0, size.1, 1, values)
}

fn inverted(mask: &[bool]) -> Vec<bool> {
    mask.iter().map(|set| !set).collect()
}

fn dilated(mask: &[bool], radius: usize) -> Vec<bool> {
    dilate_mask(mask, SIZE, SIZE, radius)
}

fn eroded(mask: &[bool], radius: usize) -> Vec<bool> {
    inverted(&dilated(&inverted(mask), radius))
}

fn combined(a: &Raster, b: &Raster, f: impl Fn(f32, f32) -> f32 + Sync) -> Raster {
    let data = a
        .data
        .par_iter()
        .zip(&b.data)
        .map(|(a, b)| f(*a, *b))
        .collect();
    Raster::from_data(a.width, a.height, a.channels, data)
}

fn mixed(a: &Raster, b: &Raster, weight: &Raster) -> Raster {
    let mut out = a.clone();
    out.data
        .par_chunks_mut(a.channels)
        .zip(b.data.par_chunks(a.channels))
        .zip(&weight.data)
        .for_each(|((a, b), w)| a.iter_mut().zip(b).for_each(|(a, b)| *a += (b - *a) * w));
    out
}

fn composited(inner: &Raster, outer: &Raster, area: &[bool]) -> Raster {
    let mut out = outer.clone();
    out.data
        .par_chunks_mut(outer.channels)
        .zip(inner.data.par_chunks(outer.channels))
        .zip(area)
        .filter(|(_, inside)| **inside)
        .for_each(|((out, inner), _)| out.copy_from_slice(inner));
    out
}

fn channel_mean(src: &Raster) -> Raster {
    map_pixels(src, 1, |p, o| o[0] = p.iter().sum::<f32>() / p.len() as f32)
}

fn blur_within(src: &Raster, weight: &Raster, sigma: f32) -> Raster {
    let mut sum = src.clone();
    sum.data
        .par_chunks_mut(src.channels)
        .zip(&weight.data)
        .for_each(|(p, w)| p.iter_mut().for_each(|v| *v *= w));
    let mut sum = gaussian_blur(&sum, sigma);
    let total = gaussian_blur(weight, sigma);
    sum.data
        .par_chunks_mut(src.channels)
        .zip(&total.data)
        .for_each(|(p, w)| p.iter_mut().for_each(|v| *v /= w.max(1e-4)));
    sum
}

fn raster_from(
    size: (usize, usize),
    channels: usize,
    fill: impl Fn(usize, usize, &mut [f32]) + Sync,
) -> Raster {
    let mut out = Raster::new(size.0, size.1, channels);
    out.data
        .par_chunks_mut(size.0 * channels)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, pixel) in row.chunks_mut(channels).enumerate() {
                fill(x, y, pixel);
            }
        });
    out
}

fn brightened(linear: f32, gain: f32) -> f32 {
    gain * linear / (1.0 + (gain - 1.0) * linear)
}

fn reflected(position: usize, size: usize) -> usize {
    let period = (2 * size - 2).max(1);
    let position = position % period;
    position.min(period - position).min(size - 1)
}

fn bounds_of(mask: &[bool], size: usize) -> Option<(usize, usize, usize, usize)> {
    let first = mask.iter().position(|set| *set)?;
    let last = mask.iter().rposition(|set| *set)?;
    let column = |x: &usize| (0..size).any(|y| mask[y * size + x]);
    Some((
        (0..size).find(column)?,
        (0..size).rev().find(column)?,
        first / size,
        last / size,
    ))
}

fn components(mask: &[bool]) -> (Vec<usize>, usize) {
    let image = GrayImage::from_fn(SIZE as u32, SIZE as u32, |x, y| {
        Luma([mask[y as usize * SIZE + x as usize] as u8])
    });
    let labels: Vec<usize> = connected_components(&image, Connectivity::Eight, Luma([0u8]))
        .iter()
        .map(|label| *label as usize)
        .collect();
    let count = labels.iter().copied().max().unwrap_or(0);
    (labels, count)
}

fn keeps_object(fill: &Raster, photo: &Raster, object: &[bool]) -> bool {
    let structure = |image: &Raster| -> Vec<f32> {
        let luma = channel_mean(image);
        let (fine, coarse) = (gaussian_blur(&luma, 1.0), gaussian_blur(&luma, 9.0));
        let values: Vec<f32> = (0..object.len())
            .filter(|i| object[*i])
            .map(|i| fine.data[i] - coarse.data[i])
            .collect();
        let mean = values.iter().sum::<f32>() / values.len().max(1) as f32;
        values.into_iter().map(|v| v - mean).collect()
    };
    let (a, b) = (structure(fill), structure(photo));
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    dot(&a, &b) / (dot(&a, &a) * dot(&b, &b) + 1e-9).sqrt() > KEPT_CORRELATION
}

fn grown_area(alpha: &Raster, hole: &[bool]) -> Vec<bool> {
    let removed: Vec<bool> = alpha
        .data
        .iter()
        .zip(hole)
        .map(|(alpha, hole)| *alpha > ALPHA_THRESHOLD || *hole)
        .collect();
    let (labels, count) = components(&removed);
    let mut touching = vec![false; count + 1];
    for (label, _) in labels.iter().zip(hole).filter(|(_, hole)| **hole) {
        touching[*label] = true;
    }
    let grown: Vec<bool> = labels.iter().map(|label| touching[*label]).collect();
    dilated(&grown, 4)
}

fn leveled(fill: &Raster, photo: &Raster, area: &[bool]) -> Raster {
    let rim: Vec<bool> = dilated(area, 12)
        .iter()
        .zip(area)
        .map(|(near, inside)| *near && !inside)
        .collect();
    let shift = combined(
        &gaussian_blur(photo, 3.0),
        &gaussian_blur(fill, 3.0),
        |photo, fill| (photo - fill).clamp(-MAX_LEVEL_SHIFT, MAX_LEVEL_SHIFT),
    );
    let mut shift = composited(&shift, &Raster::new(SIZE, SIZE, 3), &rim);
    harmonic_fill(&mut shift.data, 3, &rim, (SIZE, SIZE));
    let shifted = combined(fill, &shift, |fill, shift| (fill + shift).clamp(0.0, 1.0));
    composited(&shifted, fill, area)
}

fn quadratic(i: usize) -> [f64; 6] {
    let x = (i % SIZE) as f64 / SIZE as f64 - 0.5;
    let y = (i / SIZE) as f64 / SIZE as f64 - 0.5;
    [1.0, x, y, x * x, x * y, y * y]
}

fn surface_color(fit: &Matrix6x3<f64>, basis: &[f64; 6]) -> [f64; 3] {
    std::array::from_fn(|c| (0..6).map(|r| basis[r] * fit[(r, c)]).sum())
}

fn fit_surface(smooth: &Raster, known: &[usize]) -> Option<Matrix6x3<f64>> {
    let count = known.len().min(SURFACE_SAMPLES);
    let samples: Vec<([f64; 6], [f64; 3])> = (0..count)
        .map(|k| {
            let i = known[k * (known.len() - 1) / (count - 1)];
            let p = smooth.pixel_at(i);
            (quadratic(i), [0, 1, 2].map(|c| p[c] as f64))
        })
        .collect();
    let mut weights = vec![1.0f64; count];
    let mut fit = Matrix6x3::zeros();
    let mut typical = 0.0;
    for _ in 0..5 {
        let mut normal = Matrix6::<f64>::zeros();
        let mut target = Matrix6x3::<f64>::zeros();
        for ((basis, color), weight) in samples.iter().zip(&weights) {
            for r in 0..6 {
                for c in 0..6 {
                    normal[(r, c)] += weight * basis[r] * basis[c];
                }
                for c in 0..3 {
                    target[(r, c)] += weight * basis[r] * color[c];
                }
            }
        }
        fit = normal.lu().solve(&target)?;
        let errors: Vec<f64> = samples
            .iter()
            .map(|(basis, color)| {
                let value = surface_color(&fit, basis);
                (0..3).fold(0.0, |max, c| (value[c] - color[c]).abs().max(max))
            })
            .collect();
        typical = *errors
            .clone()
            .select_nth_unstable_by(count / 2, f64::total_cmp)
            .1;
        let limit = 4.0 * (typical + 1e-5);
        for (weight, error) in weights.iter_mut().zip(&errors) {
            *weight = (1.0 - (error / limit).powi(2)).max(0.0);
        }
    }
    let inliers = weights.iter().filter(|w| **w > 0.0).count();
    (typical <= SURFACE_DEVIATION as f64 && inliers * 5 >= count * 3).then_some(fit)
}

fn angular_span(known: &[usize], inside: &[usize]) -> f32 {
    let position = |i: &usize| ((i % SIZE) as f32, (i / SIZE) as f32);
    let (sx, sy) = inside
        .iter()
        .map(position)
        .fold((0.0, 0.0), |sum, p| (sum.0 + p.0, sum.1 + p.1));
    let (cx, cy) = (sx / inside.len() as f32, sy / inside.len() as f32);
    let offsets = || known.iter().map(position).map(|(x, y)| (x - cx, y - cy));
    let (ax, ay) = offsets().fold((0.0, 0.0), |sum, p| (sum.0 + p.0, sum.1 + p.1));
    let (low, high) = offsets()
        .map(|(x, y)| (ax * y - ay * x).atan2(ax * x + ay * y))
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), angle| {
            (low.min(angle), high.max(angle))
        });
    high - low
}

fn smooth_surfaces(fill: Raster, photo: &Raster, area: &[bool]) -> Raster {
    let image = composited(&fill, photo, area);
    let smooth = gaussian_blur(&image, 2.5);
    let coarse = gaussian_blur(&image, 16.0);
    let deviation = combined(&smooth, &coarse, |a, b| (a - b).abs());
    let deviation = map_pixels(&deviation, 1, |p, o| {
        o[0] = p.iter().copied().fold(0.0, f32::max)
    });
    let flat: Vec<bool> = gaussian_blur(&deviation, 6.0)
        .data
        .iter()
        .zip(area)
        .map(|(d, inside)| *d < SURFACE_DEVIATION * if *inside { 2.0 } else { 1.0 })
        .collect();
    let (labels, count) = components(&dilated(&eroded(&flat, 7), 7));
    let near = dilated(area, SURFACE_REACH);
    let beside = dilated(area, 6);
    let hole_size = area.iter().filter(|inside| **inside).count();

    let mut inside = vec![Vec::new(); count + 1];
    let mut known = vec![Vec::new(); count + 1];
    for (i, label) in labels.iter().enumerate() {
        if area[i] {
            inside[*label].push(i);
        } else if near[i] && !beside[i] {
            known[*label].push(i);
        }
    }

    let mut surface = smooth.clone();
    let mut replaced = vec![false; area.len()];
    for label in 1..=count {
        let (inside, known) = (&inside[label], &known[label]);
        if inside.len() * 100 < hole_size * 3 || known.len() < 1500 {
            continue;
        }
        let Some(fit) = fit_surface(&smooth, known).filter(|_| angular_span(known, inside) >= PI)
        else {
            continue;
        };
        let color = |i: usize| surface_color(&fit, &quadratic(i)).map(|v| v as f32);
        let strays = |i: &usize| {
            let (color, smooth) = (color(*i), smooth.pixel_at(*i));
            (0..3).any(|c| (color[c] - smooth[c]).abs() > MAX_SURFACE_SHIFT)
        };
        if inside.iter().any(strays) {
            continue;
        }
        let usable: Vec<bool> = labels
            .iter()
            .zip(&beside)
            .map(|(other, beside)| *other == label && !beside)
            .collect();
        let residual = raster_from((SIZE, SIZE), 3, |x, y, out| {
            let i = y * SIZE + x;
            if usable[i] {
                let (color, smooth) = (color(i), smooth.pixel_at(i));
                for c in 0..3 {
                    out[c] = smooth[c] - color[c];
                }
            }
        });
        let usable = raster_of(&usable, (SIZE, SIZE));
        let residual = blur_within(&residual, &usable, 14.0);
        let support = gaussian_blur(&usable, 14.0);
        for &i in inside {
            replaced[i] = true;
            let strength = (support.data[i] * 4.0).min(1.0);
            let color = color(i);
            for c in 0..3 {
                surface.data[i * 3 + c] = color[c] + residual.data[i * 3 + c] * strength;
            }
        }
    }
    if !replaced.contains(&true) {
        return fill;
    }
    let keep: Vec<bool> = replaced
        .iter()
        .zip(area)
        .map(|(replaced, inside)| *replaced || !inside)
        .collect();
    let weight = gaussian_blur(&raster_of(&keep, (SIZE, SIZE)), 3.0);
    let weight = combined(&weight, &raster_of(area, (SIZE, SIZE)), |w, inside| {
        w * inside
    });
    mixed(&fill, &surface, &weight)
}

fn match_features(image: &Raster, known: &Raster) -> Raster {
    let fine = blur_within(image, known, 1.6);
    let coarse = blur_within(image, known, 12.0);
    let tone = blur_within(image, known, 3.0);
    raster_from((HALF, HALF), FEATURES, |x, y, out| {
        let i = (y * HALF + x) * 3;
        for c in 0..3 {
            out[c] = fine.data[i + c] - coarse.data[i + c];
            out[3 + c] = 0.35 * tone.data[i + c];
        }
    })
}

fn texture_energy(photo: &Raster, known: &Raster, hole: &[bool]) -> Raster {
    let smooth = blur_within(photo, known, 1.5);
    let detail = channel_mean(&combined(photo, &smooth, |a, b| (a - b) * (a - b)));
    let energy = map_pixels(&blur_within(&detail, known, 6.0), 1, |p, o| {
        o[0] = (p[0] + 1e-8).sqrt()
    });
    composited(&blur_within(&energy, known, 20.0), &energy, hole)
}

fn tile_centers(hole: &[usize], variation: u64) -> Vec<usize> {
    let mut state = variation;
    let mut random = || {
        state = mix64(state);
        (state >> 40) as f32 / (1u32 << 24) as f32
    };
    let mut centers = vec![hole[(random() * hole.len() as f32) as usize]];
    let mut distance = vec![f32::INFINITY; hole.len()];
    for step in 1..TILE_COUNT {
        let last = centers[step - 1];
        for (d, &i) in distance.iter_mut().zip(hole) {
            let dx = (i % HALF) as f32 - (last % HALF) as f32;
            let dy = (i / HALF) as f32 - (last / HALF) as f32;
            *d = d.min(dx * dx + dy * dy);
        }
        let next = if step % 2 == 0 {
            (0..hole.len()).max_by(|a, b| distance[*a].total_cmp(&distance[*b]))
        } else {
            let mut target = random() * distance.iter().sum::<f32>();
            distance.iter().position(|d| {
                target -= d;
                target < 0.0
            })
        };
        centers.push(hole[next.unwrap_or(hole.len() - 1)]);
    }
    centers
}

fn matching_offsets(
    target: &Raster,
    source: &Raster,
    usable: &[bool],
    center: usize,
) -> Vec<(isize, isize)> {
    const SIDE: usize = 2 * TILE_RADIUS + 1;
    let limit = HALF - TILE_RADIUS - 1;
    let (cx, cy) = (
        (center % HALF).clamp(TILE_RADIUS, limit),
        (center / HALF).clamp(TILE_RADIUS, limit),
    );
    let tile_row = |raster: &Raster, x: usize, y: usize| {
        let start = raster.index(x - TILE_RADIUS, y - TILE_RADIUS);
        start..start + SIDE * FEATURES
    };
    let mut cost: Vec<f32> = (0..HALF * HALF)
        .into_par_iter()
        .map(|i| {
            if !usable[i] {
                return f32::INFINITY;
            }
            let (x, y) = (i % HALF, i / HALF);
            let half = HALF as f32;
            let (dx, dy) = (x as f32 - cx as f32, y as f32 - cy as f32);
            let prior = (dy / (0.15 * half)).powi(2) + (dy * dy + dx * dx) / (0.5 * half).powi(2);
            let mut lanes = [0.0f32; FEATURES];
            for row in 0..SIDE {
                let a = &target.data[tile_row(target, cx, cy + row)];
                let b = &source.data[tile_row(source, x, y + row)];
                for (a, b) in a
                    .as_chunks::<FEATURES>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<FEATURES>().0)
                {
                    for c in 0..FEATURES {
                        lanes[c] += (a[c] - b[c]) * (a[c] - b[c]);
                    }
                }
            }
            lanes.iter().sum::<f32>() + 2e-4 * (SIDE * SIDE) as f32 * prior
        })
        .collect();
    let mut found = Vec::new();
    for _ in 0..MATCHES_PER_TILE {
        let Some(best) = (0..cost.len())
            .min_by(|a, b| cost[*a].total_cmp(&cost[*b]))
            .filter(|i| cost[*i].is_finite())
        else {
            break;
        };
        let (x, y) = (best % HALF, best / HALF);
        found.push((x as isize - cx as isize, y as isize - cy as isize));
        for row in y.saturating_sub(12)..(y + 13).min(HALF) {
            cost[row * HALF + x.saturating_sub(12)..row * HALF + (x + 13).min(HALF)]
                .fill(f32::INFINITY);
        }
    }
    found
}

fn directed_lines(image: &Raster, area: &[bool]) -> Raster {
    let weight = raster_of(area, (SIZE, SIZE));
    let luma = channel_mean(&blur_within(image, &weight, 1.5));
    let interior = eroded(area, 3);
    let tensor = raster_from((SIZE, SIZE), 3, |x, y, out| {
        if !interior[y * SIZE + x] {
            return;
        }
        let at = |dx: isize, dy: isize| luma.get_clamped(x as isize + dx, y as isize + dy, 0);
        let column = |dx: isize| at(dx, -1) + 2.0 * at(dx, 0) + at(dx, 1);
        let row = |dy: isize| at(-1, dy) + 2.0 * at(0, dy) + at(1, dy);
        let (gx, gy) = ((column(1) - column(-1)) / 8.0, (row(1) - row(-1)) / 8.0);
        out.copy_from_slice(&[gx * gx, gy * gy, gx * gy]);
    });
    map_pixels(&blur_within(&tensor, &weight, 5.0), 1, |p, o| {
        let total = p[0] + p[1];
        let directed = ((p[0] - p[1]).powi(2) + 4.0 * p[2] * p[2]).sqrt();
        o[0] = smoothstep(0.008, 0.018, total.sqrt())
            * smoothstep(0.4, 0.65, directed / (total + 2e-6));
    })
}

pub struct Stop<'a> {
    pub options: &'a RunOptions,
    pub requested: &'a (dyn Fn() -> bool + Sync),
}

fn infer(session: &mut ModelSession, input: &Array4<f32>, stop: &Stop) -> Result<Array4<f32>> {
    session.run(|session| {
        let inputs = ort::inputs!["input" => TensorRef::from_array_view(input)?];
        let outputs = session
            .run_with_options(inputs, stop.options)
            .map_err(|e| match (stop.requested)() {
                true => anyhow!(CANCELLED),
                false => e.into(),
            })?;
        let output = outputs[0].try_extract_array::<f32>()?;
        ensure!(output.iter().all(|v| v.is_finite()), INVALID_OUTPUT);
        Ok(output.into_dimensionality()?.to_owned())
    })
}

impl RemovalWindow {
    pub fn new(
        image: &DynamicImage,
        mask: &GrayImage,
        fill_mask: &GrayImage,
    ) -> Result<Self, String> {
        let (min_x, max_x, min_y, max_y) = calculate_mask_bounds(fill_mask)?;
        let frame = image.dimensions();
        let side = (2 * (max_x - min_x).max(max_y - min_y) + 2).max(SIZE) as u32;
        let (x0, width) = context_window(min_x, max_x, side, frame.0);
        let (y0, height) = context_window(min_y, max_y, side, frame.1);
        let (w, h) = (width as usize, height as usize);
        let inside = fit_size(w, h, SIZE);
        let scale = (w as f32 / inside.0 as f32, h as f32 / inside.1 as f32);

        let source = image.crop_imm(x0, y0, width, height).to_rgb32f();
        let cropped =
            |mask: &GrayImage| image::imageops::crop_imm(mask, x0, y0, width, height).to_image();
        let fill_crop = cropped(fill_mask);
        let linear = |v: f32| srgb_decode(v.clamp(0.0, 1.0));
        let luma = SRGB.luma().as_vec3();
        let (sum, count) = source
            .as_raw()
            .par_chunks(3)
            .zip(fill_crop.as_raw())
            .filter(|(_, fill)| **fill == 0)
            .map(|(p, _)| {
                let color = Vec3::new(linear(p[0]), linear(p[1]), linear(p[2]));
                (luma.dot(color) as f64, 1usize)
            })
            .reduce(|| (0.0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let gain = match count {
            0 => 1.0,
            _ => (0.18 / (sum / count as f64).max(1e-4)).clamp(0.25, 16.0) as f32,
        };
        let mut full = Raster::from_data(w, h, 3, source.into_raw());
        full.data
            .par_iter_mut()
            .for_each(|v| *v = srgb_encode(brightened(linear(*v), gain)));

        let lowered = |raster: &Raster| {
            let small = resize_area(raster, inside.0, inside.1);
            raster_from((SIZE, SIZE), raster.channels, |x, y, out| {
                out.copy_from_slice(small.pixel(reflected(x, inside.0), reflected(y, inside.1)));
            })
        };
        let covered = |mask: &GrayImage, threshold: u8, share: f32| -> Vec<bool> {
            let set: Vec<bool> = mask.iter().map(|v| *v >= threshold).collect();
            let coverage = lowered(&raster_of(&set, (w, h)));
            coverage.data.iter().map(|v| *v > share).collect()
        };
        let hole = covered(&fill_crop, 1, 0.01);
        let core = eroded(&covered(&cropped(mask), FILL_THRESHOLD, 0.5), 1);
        let object = match core.iter().filter(|set| **set).count() > 50 {
            true => core,
            false => hole.clone(),
        };
        Ok(Self {
            frame,
            origin: (x0, y0),
            gain,
            scale,
            inside,
            low: lowered(&full),
            full,
            hole,
            object,
        })
    }

    pub fn is_thin(&self) -> bool {
        let half_width = edt_2d(&self.hole, SIZE, SIZE)
            .into_iter()
            .fold(1.0, f32::max);
        let area = self
            .hole
            .chunks(SIZE)
            .take(self.inside.1)
            .flat_map(|row| &row[..self.inside.0])
            .filter(|set| **set)
            .count() as f32;
        half_width < THIN_HALF_WIDTH && area / (half_width * half_width) > THIN_LENGTH
    }

    pub fn remove(
        &self,
        models: &mut RemovalModels,
        variation: u32,
        stop: &Stop,
    ) -> Result<Option<Removal>> {
        let (generated, alpha) = self.generate(models, variation, stop)?;
        if keeps_object(&generated, &self.low, &self.object) {
            return Ok(None);
        }
        let area = grown_area(&alpha, &self.hole);
        let fill = leveled(&generated, &self.low, &area);
        let fill = smooth_surfaces(fill, &self.low, &area);
        let shifts = self.shifts(&fill, &area, variation as u64);
        Ok(Some(self.textured(&fill, &area, &shifts)))
    }

    fn generate(
        &self,
        models: &mut RemovalModels,
        variation: u32,
        stop: &Stop,
    ) -> Result<(Raster, Raster)> {
        static SIGNAL: LazyLock<f32> = LazyLock::new(|| {
            let (start, end) = (0.00085f64.sqrt(), 0.012f64.sqrt());
            (0..=TIMESTEP)
                .map(|t| 1.0 - (start + (end - start) * t as f64 / 999.0).powi(2))
                .product::<f64>() as f32
        });
        let image = Array4::from_shape_fn((1, 3, SIZE, SIZE), |(_, c, y, x)| {
            self.low.get(x, y, c) * 2.0 - 1.0
        });
        let latent = infer(&mut models.encoder, &image, stop)? * LATENT_SCALE;
        let (signal, noise) = (SIGNAL.sqrt(), (1.0 - *SIGNAL).sqrt());
        let noisy = Array4::from_shape_fn((1, 4, LATENT, LATENT), |(_, c, y, x)| {
            signal * latent[[0, c, y, x]]
                + noise * gaussian_noise((y * LATENT + x) as u32, variation * 4 + c as u32)
        });
        let input = Array4::from_shape_fn((1, 9, LATENT, LATENT), |(_, c, y, x)| match c {
            0..4 => noisy[[0, c, y, x]],
            4 => (0..64).any(|i| self.hole[(y * 8 + i / 8) * SIZE + x * 8 + i % 8]) as u8 as f32,
            _ => latent[[0, c - 5, y, x]],
        });
        let output = infer(&mut models.unet, &input, stop)?;
        let alpha = raster_from((LATENT, LATENT), 1, |x, y, out| {
            out[0] = 1.0 / (1.0 + (-output[[0, 4, y, x]]).exp());
        });
        let cleaned = Array4::from_shape_fn((1, 4, LATENT, LATENT), |(_, c, y, x)| {
            let predicted = (noisy[[0, c, y, x]] - noise * output[[0, c, y, x]]) / signal;
            let known = latent[[0, c, y, x]];
            (known + (predicted - known) * alpha.get(x, y, 0)) / LATENT_SCALE
        });
        let decoded = infer(&mut models.decoder, &cleaned, stop)?;
        let generated = raster_from((SIZE, SIZE), 3, |x, y, out| {
            for (c, out) in out.iter_mut().enumerate() {
                *out = ((decoded[[0, c, y, x]] + 1.0) * 0.5).clamp(0.0, 1.0);
            }
        });
        let alpha = raster_from((SIZE, SIZE), 1, |x, y, out| {
            let at = |v: usize| (v as f32 + 0.5) / 8.0 - 0.5;
            alpha.bicubic(at(x), at(y), out);
        });
        Ok((generated, alpha))
    }

    fn shifts(&self, fill: &Raster, area: &[bool], variation: u64) -> Shifts {
        let halved = |raster: &Raster| resize_area(raster, HALF, HALF);
        let photo = halved(&self.low);
        let hole: Vec<bool> = halved(&raster_of(area, (SIZE, SIZE)))
            .data
            .iter()
            .map(|v| *v > 0.01)
            .collect();
        let known = raster_of(&inverted(&hole), (HALF, HALF));
        let energy = texture_energy(&photo, &known, &hole);
        let with_energy = |mut features: Raster| {
            features
                .data
                .par_chunks_mut(FEATURES)
                .zip(&energy.data)
                .for_each(|(f, e)| f[FEATURES - 1] = *e);
            features
        };
        let source = with_energy(match_features(&photo, &known));
        let target = match_features(&halved(fill), &raster_of(&hole, (HALF, HALF)));
        let target = composited(&with_energy(target), &source, &hole);

        let blocked: Vec<bool> = (0..HALF * HALF)
            .map(|i| hole[i] || i % HALF >= self.inside.0 / 2 || i / HALF >= self.inside.1 / 2)
            .collect();
        let tile = TILE_RADIUS..HALF - TILE_RADIUS;
        let usable: Vec<bool> = dilate_mask(&blocked, HALF, HALF, TILE_RADIUS + 1)
            .iter()
            .enumerate()
            .map(|(i, blocked)| {
                !blocked && tile.contains(&(i % HALF)) && tile.contains(&(i / HALF))
            })
            .collect();

        let mut shifts = Shifts {
            offsets: Vec::new(),
            labels: vec![UNMATCHED; HALF * HALF],
            confidence: Raster::new(SIZE, SIZE, 1),
        };
        let Some((min_x, max_x, min_y, max_y)) = bounds_of(&hole, HALF) else {
            return shifts;
        };
        let pixels: Vec<usize> = (0..hole.len()).filter(|i| hole[*i]).collect();
        for center in tile_centers(&pixels, variation) {
            for (dx, dy) in matching_offsets(&target, &source, &usable, center) {
                let distinct =
                    |other: &(isize, isize)| (dx - other.0).abs() + (dy - other.1).abs() > 4;
                if shifts.offsets.iter().all(distinct) {
                    shifts.offsets.push((dx, dy));
                }
            }
        }
        if shifts.offsets.is_empty() {
            return shifts;
        }

        let (x0, y0) = (
            min_x.saturating_sub(MATCH_MARGIN),
            min_y.saturating_sub(MATCH_MARGIN),
        );
        let width = (max_x + MATCH_MARGIN + 1).min(HALF) - x0;
        let height = (max_y + MATCH_MARGIN + 1).min(HALF) - y0;
        let position = |i: usize| (y0 + i / width) * HALF + x0 + i % width;
        let costs: Vec<Vec<f32>> = shifts
            .offsets
            .par_iter()
            .map(|&(dx, dy)| {
                let shifted = |i: usize| {
                    let x = (x0 + i % width).checked_add_signed(dx)?;
                    let y = (y0 + i / width).checked_add_signed(dy)?;
                    (x < HALF && y < HALF).then_some(y * HALF + x)
                };
                let distance = (0..width * height)
                    .map(|i| {
                        let target = target.pixel_at(position(i));
                        let source = shifted(i).map(|from| source.pixel_at(from));
                        (0..FEATURES)
                            .map(|c| (source.map_or(0.0, |s| s[c]) - target[c]).powi(2))
                            .sum()
                    })
                    .collect();
                let cost = gaussian_blur(&Raster::from_data(width, height, 1, distance), 5.0);
                cost.data
                    .iter()
                    .enumerate()
                    .map(|(i, cost)| match shifted(i) {
                        Some(from) if !blocked[from] => cost.min(MAX_COST),
                        _ => INVALID_COST,
                    })
                    .collect()
            })
            .collect();

        let cheapest = |cost: &(dyn Fn(usize, usize) -> f32 + Sync)| -> Vec<usize> {
            (0..width * height)
                .into_par_iter()
                .map(|i| {
                    (0..costs.len())
                        .map(|k| (cost(k, i), k))
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map_or(0, |(_, k)| k)
                })
                .collect()
        };
        let mut labels = cheapest(&|k, i| costs[k][i]);
        let mut lowest: Vec<f32> = labels
            .iter()
            .enumerate()
            .map(|(i, k)| costs[*k][i])
            .collect();
        let middle = lowest.len() / 2;
        let bonus = 0.8 * *lowest.select_nth_unstable_by(middle, f32::total_cmp).1 + 2e-4;
        for _ in 0..4 {
            let shares: Vec<Vec<f32>> = (0..costs.len())
                .map(|k| {
                    let chosen: Vec<f32> = labels
                        .iter()
                        .map(|label| (*label == k) as u8 as f32)
                        .collect();
                    box_mean(&chosen, width, height, 8)
                })
                .collect();
            labels = cheapest(&|k, i| costs[k][i] - shares[k][i] * bonus);
        }

        let beside = dilate_mask(&hole, HALF, HALF, 4);
        let matched: Vec<(usize, usize, f32)> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| (position(i), *label, costs[*label][i]))
            .filter(|(.., cost)| *cost < MAX_COST)
            .collect();
        let mut surroundings: Vec<f32> = matched
            .iter()
            .filter(|(position, ..)| !beside[*position])
            .map(|(.., cost)| *cost)
            .collect();
        let typical = if surroundings.len() > 400 {
            let rank = surroundings.len() * 7 / 10;
            *surroundings.select_nth_unstable_by(rank, f32::total_cmp).1
        } else {
            0.002
        };
        let mut confidence = Raster::new(HALF, HALF, 1);
        for (position, label, cost) in matched {
            shifts.labels[position] = label;
            confidence.data[position] = 1.0 - smoothstep(typical, 3.0 * typical + 1e-4, cost);
        }
        let confidence = gaussian_blur(&confidence, 2.0);
        shifts.confidence = raster_from((SIZE, SIZE), 1, |x, y, out| {
            confidence.bilinear(x as f32 / 2.0 - 0.25, y as f32 / 2.0 - 0.25, out);
        });
        shifts
    }

    fn textured(&self, fill: &Raster, area: &[bool], shifts: &Shifts) -> Removal {
        let (min_x, max_x, min_y, max_y) =
            bounds_of(area, SIZE).unwrap_or((0, SIZE - 1, 0, SIZE - 1));
        let span = |min: usize, max: usize, scale: f32, limit: usize| {
            let start = (min.saturating_sub(8) as f32 * scale) as usize;
            let end = ((max + 9).min(SIZE) as f32 * scale) as usize + 1;
            (start.min(limit - 1), end.min(limit))
        };
        let (scale_x, scale_y) = self.scale;
        let (x0, x1) = span(min_x, max_x, scale_x, self.full.width);
        let (y0, y1) = span(min_y, max_y, scale_y, self.full.height);
        let size = (x1 - x0, y1 - y0);
        let low_x = |x: usize| ((x0 + x) as f32 + 0.5) / scale_x - 0.5;
        let low_y = |y: usize| ((y0 + y) as f32 + 0.5) / scale_y - 0.5;

        let inside = raster_of(area, (SIZE, SIZE));
        let edge = (1.5 * scale_x.max(scale_y)).max(2.0);
        let coverage = raster_from(size, 1, |x, y, out| {
            inside.bilinear(low_x(x), low_y(y), out);
        });
        let covered: Vec<bool> = coverage.data.iter().map(|v| *v > 0.5).collect();
        drop(coverage);
        let covered = dilate_mask(&covered, size.0, size.1, edge as usize);
        let blend = gaussian_blur(&raster_of(&covered, size), edge);

        let free = map_pixels(&directed_lines(fill, area), 1, |p, o| o[0] = 1.0 - p[0]);
        let copied = combined(
            &gaussian_blur(&free, 2.0),
            &shifts.confidence,
            |free, confidence| free * confidence,
        );
        let base = mixed(fill, &blur_within(fill, &inside, DETAIL_SIGMA), &copied);
        let known = raster_of(&inverted(area), (SIZE, SIZE));
        let tone = blur_within(&self.low, &known, DETAIL_SIGMA);
        let hole = raster_of(&dilated(area, 1), (SIZE, SIZE));
        let mut detail = Raster::new(size.0, size.1, 5);
        for (k, &(dx, dy)) in shifts.offsets.iter().enumerate() {
            let chosen: Vec<bool> = shifts.labels.iter().map(|label| *label == k).collect();
            if !chosen.contains(&true) {
                continue;
            }
            let chosen = dilate_mask(&chosen, HALF, HALF, 1);
            let weight = gaussian_blur(&raster_of(&chosen, (HALF, HALF)), 1.2);
            let shift = |d: isize, scale: f32| (d as f32 * 2.0 * scale).round() as isize;
            let (shift_x, shift_y) = (shift(dx, scale_x), shift(dy, scale_y));
            detail
                .data
                .par_chunks_mut(size.0 * 5)
                .enumerate()
                .for_each(|(y, row)| {
                    let v = low_y(y);
                    let from_v = v + shift_y as f32 / scale_y;
                    for (x, sum) in row.chunks_mut(5).enumerate() {
                        let u = low_x(x);
                        let from_u = u + shift_x as f32 / scale_x;
                        let (mut w, mut removed) = ([0.0], [0.0]);
                        weight.bilinear(u / 2.0 - 0.25, v / 2.0 - 0.25, &mut w);
                        if w[0] <= 0.01 {
                            continue;
                        }
                        hole.bilinear(from_u, from_v, &mut removed);
                        if removed[0] > 0.02 {
                            continue;
                        }
                        let (mut broad, mut fine, mut wide) = ([0.0; 3], [0.0; 3], [0.0]);
                        tone.bilinear(from_u, from_v, &mut broad);
                        self.low.bicubic(from_u, from_v, &mut fine);
                        copied.bilinear(u, v, &mut wide);
                        for c in 0..3 {
                            let source = self.full.get_clamped(
                                (x0 + x) as isize + shift_x,
                                (y0 + y) as isize + shift_y,
                                c,
                            );
                            let smooth = fine[c] + (broad[c] - fine[c]) * wide[0];
                            sum[c] += w[0] * (source - smooth);
                        }
                        sum[3] += w[0];
                        sum[4] += w[0] * w[0];
                    }
                });
        }

        let to_byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        let mut patch = RgbaImage::new(size.0 as u32, size.1 as u32);
        patch
            .par_chunks_mut(size.0 * 4)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, pixel) in row.chunks_mut(4).enumerate() {
                    let mut color = [0.0; 3];
                    base.bicubic(low_x(x), low_y(y), &mut color);
                    let sum = detail.pixel(x, y);
                    let strength = (2.0 * sum[3]).min(1.0) / sum[4].max(1e-4).sqrt();
                    let [r, g, b] = std::array::from_fn(|c| {
                        let value = (color[c] + sum[c] * strength).clamp(0.0, 1.0);
                        to_byte(srgb_encode(brightened(srgb_decode(value), 1.0 / self.gain)))
                    });
                    pixel.copy_from_slice(&Rgba([r, g, b, 255]).0);
                }
            });
        let offset = (self.origin.0 + x0 as u32, self.origin.1 + y0 as u32);
        let blend = GrayImage::from_fn(size.0 as u32, size.1 as u32, |x, y| {
            Luma([to_byte(blend.get(x as usize, y as usize, 0))])
        });
        let mut blend_mask = GrayImage::new(self.frame.0, self.frame.1);
        image::imageops::replace(&mut blend_mask, &blend, offset.0 as i64, offset.1 as i64);
        Removal {
            patch,
            offset,
            blend_mask,
        }
    }
}
