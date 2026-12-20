use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, GrayImage, ImageBuffer, Luma, Rgba, Rgba32FImage};
use rayon::prelude::*;
use serde_json::Value;

use crate::ai::lama::{dilate_mask, lama_patch_match, run_lama_inpainting};
use crate::ai::models::ModelSession;
use crate::masks::generation::build_converted_source_image;
use crate::render::gpu::compute::{
    Bind, ComputeEncoder, Grid, Group, MapKey, Out, Slot, upload_image,
};
use crate::render::gpu::context::GpuContext;
use crate::render::image_processing::downscale_f32_image;
use crate::render::source::{RenderSource, SourceTransform};
use crate::video::gpu::slot_image;

const SCENE_SIZE: u32 = 2048;
const LATERAL: f32 = 0.05;
const DOLLY: f32 = 0.35;
const MAX_REVEAL: f32 = 0.08;
const EDGE: usize = 6;
const WINDOW: usize = 2 * EDGE;
const TEAR: f32 = 12.0;
const MATTE_EPS: f32 = 4e-4;
const WEIGHT_FLOOR: f32 = 1e-8;
const EVIDENCE: f32 = 0.05;
const FAINT: f32 = 0.02;
const COVERED: f32 = 0.1;
const COHERENCE_RADIUS: usize = 3;
const COPY_REACH: f32 = 0.3;
const ANCHOR: f32 = 48.0;
const SHRINK: f32 = 4.0;
const LOCALITY: f32 = 2.0;
const BLOCK: usize = 8;
const LEVELS_STRIDE: usize = 7;
const LEVELS_CLIP: f32 = 0.002;
const LEVELS_FLOOR: f32 = 0.1;
const COVERAGE_SIZE: u32 = 256;
const MAX_ZOOM: f32 = 2.0;
const ZOOM_STEPS: usize = 14;
const FOCUS_STEPS: usize = 64;
const CACHE_ENTRIES: usize = 4;
const KEY_BYTES: u64 = 8;

type Size = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: [f32; 3],
    pub zoom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rig {
    pub focus: f32,
    pub depth: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    dolly: f32,
    shift: [f32; 2],
    scale: f32,
    offset: [f32; 2],
}

impl Camera {
    fn posed((far, near): (f32, f32), focus: f32, depth: f32, pose: Pose) -> Self {
        let [x, y, z] = pose.position;
        let reach = depth * LATERAL / (near - far).max(1e-3);
        let dolly = z * depth * DOLLY / near.max(1e-3);
        let shift = [x * reach, -y * reach];
        let scale = pose.zoom * (1.0 - dolly * focus);
        let aim = scale * focus / (1.0 - dolly * focus);
        Self {
            dolly,
            shift,
            scale,
            offset: shift.map(|a| a * aim),
        }
    }

    fn zoomed(self, zoom: f32) -> Self {
        Self {
            scale: self.scale * zoom,
            offset: self.offset.map(|offset| offset * zoom),
            ..self
        }
    }

    fn project(&self, (x, y): (f32, f32), r: f32, long: f32) -> Option<(f32, f32)> {
        let den = 1.0 - self.dolly * r;
        (den > 1e-3).then(|| {
            let k = self.scale / den;
            (
                (x - self.shift[0] * long * r) * k + self.offset[0] * long,
                (y - self.shift[1] * long * r) * k + self.offset[1] * long,
            )
        })
    }
}

fn box_blur(values: &[f32], (w, _): Size, r: usize) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    out.par_chunks_mut(w)
        .zip(values.par_chunks(w))
        .for_each(|(dst, src)| {
            let mut prefix = vec![0.0f64; w + 1];
            for (x, v) in src.iter().enumerate() {
                prefix[x + 1] = prefix[x] + *v as f64;
            }
            for (x, out) in dst.iter_mut().enumerate() {
                let (lo, hi) = (x.saturating_sub(r), (x + r + 1).min(w));
                *out = ((prefix[hi] - prefix[lo]) / (hi - lo) as f64) as f32;
            }
        });
    out
}

fn transpose(values: &[f32], (w, h): Size) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    out.par_chunks_mut(h).enumerate().for_each(|(x, column)| {
        for (y, out) in column.iter_mut().enumerate() {
            *out = values[y * w + x];
        }
    });
    out
}

fn resized(values: Vec<f32>, (w, h): Size, (nw, nh): Size) -> Vec<f32> {
    let peak = values.iter().copied().fold(1e-6, f32::max);
    let unit = values.into_iter().map(|v| v / peak).collect();
    let image = ImageBuffer::<Luma<f32>, Vec<f32>>::from_raw(w as u32, h as u32, unit).unwrap();
    imageops::resize(&image, nw as u32, nh as u32, FilterType::Triangle)
        .into_raw()
        .into_iter()
        .map(|v| v * peak)
        .collect()
}

fn percentile(values: Vec<f32>, fraction: f32) -> Option<f32> {
    (!values.is_empty()).then(|| crate::merge::raster::percentile(values, fraction as f64))
}

fn mean(values: &[f32], size: Size, radius: usize) -> Vec<f32> {
    let turned = (size.1, size.0);
    let rows = transpose(&box_blur(values, size, radius), size);
    transpose(&box_blur(&rows, turned, radius), turned)
}

fn weighted_mean(
    weight: &[f32],
    total: &[f32],
    size: Size,
    radius: usize,
    value: impl Fn(usize) -> f32 + Sync,
) -> Vec<f32> {
    let values: Vec<f32> = (0..weight.len())
        .into_par_iter()
        .map(|i| weight[i] * value(i))
        .collect();
    mean(&values, size, radius)
        .into_iter()
        .zip(total)
        .map(|(sum, total)| sum / total.max(WEIGHT_FLOOR))
        .collect()
}

fn matte(rgb: &[[f32; 3]], target: &[f32], weight: &[f32], size: Size, radius: usize) -> Vec<f32> {
    const PAIRS: [(usize, usize); 6] = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)];
    let n = rgb.len();
    let total = mean(weight, size, radius);
    let average =
        |value: &(dyn Fn(usize) -> f32 + Sync)| weighted_mean(weight, &total, size, radius, value);
    let colour: [Vec<f32>; 3] = std::array::from_fn(|k| average(&|i| rgb[i][k]));
    let level = average(&|i| target[i]);
    let joint: [Vec<f32>; 3] = std::array::from_fn(|k| average(&|i| rgb[i][k] * target[i]));
    let second: [Vec<f32>; 6] = std::array::from_fn(|p| {
        let (a, b) = PAIRS[p];
        average(&|i| rgb[i][a] * rgb[i][b])
    });
    let coefficients: Vec<[f32; 4]> = (0..n)
        .into_par_iter()
        .map(|i| {
            if total[i] <= WEIGHT_FLOOR {
                return [0.0; 4];
            }
            let m = [colour[0][i], colour[1][i], colour[2][i]];
            let s: [f32; 6] = std::array::from_fn(|p| {
                let (a, b) = PAIRS[p];
                second[p][i] - m[a] * m[b] + if a == b { MATTE_EPS } else { 0.0 }
            });
            let c: [f32; 3] = std::array::from_fn(|k| joint[k][i] - m[k] * level[i]);
            let inverse = [
                s[3] * s[5] - s[4] * s[4],
                s[2] * s[4] - s[1] * s[5],
                s[1] * s[4] - s[2] * s[3],
                s[0] * s[5] - s[2] * s[2],
                s[1] * s[2] - s[0] * s[4],
                s[0] * s[3] - s[1] * s[1],
            ];
            let det = s[0] * inverse[0] + s[1] * inverse[1] + s[2] * inverse[2];
            let a = [
                (inverse[0] * c[0] + inverse[1] * c[1] + inverse[2] * c[2]) / det,
                (inverse[1] * c[0] + inverse[3] * c[1] + inverse[4] * c[2]) / det,
                (inverse[2] * c[0] + inverse[4] * c[1] + inverse[5] * c[2]) / det,
            ];
            let b = level[i] - a[0] * m[0] - a[1] * m[1] - a[2] * m[2];
            [a[0], a[1], a[2], b].map(|v| v * total[i])
        })
        .collect();
    let spread: [Vec<f32>; 4] = std::array::from_fn(|k| {
        mean(
            &coefficients.iter().map(|c| c[k]).collect::<Vec<_>>(),
            size,
            radius,
        )
    });
    let norm = mean(&total, size, radius);
    let fitted: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| match norm[i] > WEIGHT_FLOOR {
            true => {
                let c = rgb[i];
                ((spread[0][i] * c[0] + spread[1][i] * c[1] + spread[2][i] * c[2] + spread[3][i])
                    / norm[i])
                    .clamp(0.0, 1.0)
            }
            false => target[i],
        })
        .collect();
    let power = average(&|i| target[i] * target[i]);
    let error = average(&|i| (fitted[i] - target[i]).powi(2));
    (0..n)
        .into_par_iter()
        .map(|i| {
            let variance = (power[i] - level[i] * level[i]).max(0.0);
            let separated = ((variance - error[i]) / (variance + EVIDENCE)).max(0.0);
            let cut = target[i].round();
            cut + separated * (fitted[i] - cut)
        })
        .collect()
}

pub fn scene_source(
    context: &GpuContext,
    base: &DynamicImage,
    is_raw: bool,
    path: &str,
    geometry: &Value,
) -> Result<DynamicImage, String> {
    let image = build_converted_source_image(base, is_raw, &Value::Null);
    let transform = SourceTransform {
        effects: false,
        ..SourceTransform::from_adjustments(path, geometry)
    };
    let (width, height) = image.dimensions();
    let framed = transform.output_size((width, height));
    let scale = (SCENE_SIZE as f32 / framed.0.max(framed.1) as f32).min(1.0);
    let sized = |side: u32| ((side as f32 * scale).round() as u32).max(2);
    let image = downscale_f32_image(&image, sized(width), sized(height));
    let source = RenderSource::new(&image, 0, geometry, transform).scaled(scale);
    let mut rgb = match source.transform.keeps(image.dimensions()) {
        true => image.to_rgb32f(),
        false => {
            let framed = source.render(context, &upload_image(context, &image))?;
            slot_image(context, &framed)?.to_rgb32f()
        }
    };
    let levels: Vec<f32> = rgb.iter().step_by(LEVELS_STRIDE).copied().collect();
    let black = percentile(levels.clone(), LEVELS_CLIP).unwrap_or(0.0);
    let white = percentile(levels, 1.0 - LEVELS_CLIP).unwrap_or(1.0);
    let range = (white - black).max(LEVELS_FLOOR);
    rgb.iter_mut()
        .for_each(|v| *v = ((*v - black) / range).clamp(0.0, 1.0));
    Ok(DynamicImage::ImageRgb32F(rgb))
}

pub fn scene_size((w, h): (u32, u32)) -> (u32, u32) {
    let scale = (SCENE_SIZE as f32 / w.max(h) as f32).min(1.0);
    (
        ((w as f32 * scale).round() as u32).max(2),
        ((h as f32 * scale).round() as u32).max(2),
    )
}

fn sweep_cells((w, h): Size, mut visit: impl FnMut(usize, usize)) {
    for _ in 0..2 {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if x > 0 {
                    visit(i, i - 1);
                }
                if y > 0 {
                    visit(i, i - w);
                    if x > 0 {
                        visit(i, i - w - 1);
                    }
                    if x + 1 < w {
                        visit(i, i - w + 1);
                    }
                }
            }
        }
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let i = y * w + x;
                if x + 1 < w {
                    visit(i, i + 1);
                }
                if y + 1 < h {
                    visit(i, i + w);
                    if x + 1 < w {
                        visit(i, i + w + 1);
                    }
                    if x > 0 {
                        visit(i, i + w - 1);
                    }
                }
            }
        }
    }
}

fn apart(a: usize, b: usize, w: usize) -> f32 {
    let dx = (a % w) as f32 - (b % w) as f32;
    let dy = (a / w) as f32 - (b / w) as f32;
    dx.hypot(dy)
}

fn closest(size: Size, accepts: impl Fn(usize, usize, f32) -> bool) -> Vec<Option<usize>> {
    let mut found: Vec<Option<usize>> = vec![None; size.0 * size.1];
    let mut best = vec![f32::INFINITY; size.0 * size.1];
    sweep_cells(size, |i, j| {
        for candidate in [Some(j), found[j]].into_iter().flatten() {
            let distance = apart(i, candidate, size.0);
            if distance < best[i] && accepts(i, candidate, distance) {
                best[i] = distance;
                found[i] = Some(candidate);
            }
        }
    });
    found
}

fn parallax_speed(size: Size, (far, near): (f32, f32)) -> Vec<f32> {
    let (w, h) = size;
    let long = w.max(h) as f32;
    let lateral = LATERAL * long / (near - far).max(1e-3);
    let dolly = DOLLY / (near.max(1e-3) * (1.0 - DOLLY));
    (0..w * h)
        .map(|i| {
            let x = (i % w) as f32 + 0.5 - w as f32 * 0.5;
            let y = (i / w) as f32 + 0.5 - h as f32 * 0.5;
            lateral + dolly * x.hypot(y)
        })
        .collect()
}

fn drop_below(depth: &[f32], speed: &[f32], size: Size, reach: f32) -> Vec<f32> {
    let mut cone: Vec<(f32, usize)> = depth.iter().copied().zip(0..).collect();
    sweep_cells(size, |i, j| {
        let source = cone[j].1;
        let distance = apart(i, source, size.0);
        let level = depth[source] + distance / speed[i];
        if level < cone[i].0 && distance <= reach {
            cone[i] = (level, source);
        }
    });
    (0..depth.len())
        .map(|i| (depth[i] - cone[i].0) * speed[i])
        .collect()
}

struct Edges {
    within: Vec<bool>,
    alpha: Vec<f32>,
    high: Vec<f32>,
    low: Vec<f32>,
    beyond: Vec<[f32; 3]>,
    spread: Vec<f32>,
}

fn split_edges(depth: &[f32], rgb: &[[f32; 3]], speed: &[f32], size: Size) -> Edges {
    let n = depth.len();
    let raised: Vec<f32> = depth.iter().map(|d| -d).collect();
    let fall = drop_below(depth, speed, size, WINDOW as f32);
    let rise = drop_below(&raised, speed, size, WINDOW as f32);
    let side = |down: &[f32], up: &[f32]| -> Vec<f32> {
        (0..n)
            .map(|i| {
                let flat = up[i] < (EDGE as f32).min(0.5 * down[i]);
                (down[i] > TEAR && flat) as u8 as f32 * down[i] * down[i]
            })
            .collect()
    };
    let near_side = side(&fall, &rise);
    let far_side = side(&rise, &fall);
    let near_total = mean(&near_side, size, WINDOW);
    let far_total = mean(&far_side, size, WINDOW);
    let high = weighted_mean(&near_side, &near_total, size, WINDOW, |i| depth[i]);
    let low = weighted_mean(&far_side, &far_total, size, WINDOW, |i| depth[i]);
    let within: Vec<bool> = (0..n)
        .map(|i| {
            near_total[i].min(far_total[i]) > WEIGHT_FLOOR && (high[i] - low[i]) * speed[i] > TEAR
        })
        .collect();

    let known: Vec<f32> = (0..n).map(|i| near_side[i] + far_side[i]).collect();
    let position: Vec<f32> = (0..n)
        .map(|i| match within[i] {
            true => ((depth[i] - low[i]) / (high[i] - low[i])).clamp(0.0, 1.0),
            false => 1.0,
        })
        .collect();
    let target = |unknown: &[f32]| -> Vec<f32> {
        (0..n)
            .map(|i| match known[i] > 0.0 {
                true => position[i].round(),
                false => unknown[i],
            })
            .collect()
    };
    let coarse = matte(rgb, &target(&position), &known, size, WINDOW);
    let fine = matte(rgb, &target(&coarse), &known, size, EDGE);
    let alpha = (0..n)
        .map(|i| match within[i] {
            true if fine[i] < FAINT => 0.0,
            true => fine[i],
            false => 1.0,
        })
        .collect();

    let far_mean = |value: &(dyn Fn(usize) -> f32 + Sync)| {
        weighted_mean(&far_side, &far_total, size, WINDOW, value)
    };
    let colour: [Vec<f32>; 3] = std::array::from_fn(|k| far_mean(&|i| rgb[i][k]));
    let power = far_mean(&|i| rgb[i].iter().map(|c| c * c).sum());
    let beyond: Vec<[f32; 3]> = (0..n)
        .map(|i| std::array::from_fn(|k| colour[k][i]))
        .collect();
    let spread = (0..n)
        .map(|i| (power[i] - beyond[i].iter().map(|c| c * c).sum::<f32>()).max(0.0))
        .collect();
    let settled = |level: Vec<f32>, pick: fn(f32, f32) -> f32| -> Vec<f32> {
        level
            .into_iter()
            .enumerate()
            .map(|(i, level)| match within[i] {
                true => pick(depth[i], level),
                false => depth[i],
            })
            .collect()
    };
    let (high, low) = (settled(high, f32::max), settled(low, f32::min));
    Edges {
        within,
        alpha,
        high,
        low,
        beyond,
        spread,
    }
}

struct Layers {
    visible: Vec<f32>,
    behind: Vec<Option<usize>>,
    back: Vec<f32>,
    covered: Vec<f32>,
}

fn separate(edges: &Edges, speed: &[f32], size: Size) -> Layers {
    let n = speed.len();
    let reach = MAX_REVEAL * size.0.max(size.1) as f32;
    let visible: Vec<f32> = (0..n)
        .map(|i| match edges.alpha[i] < 0.5 {
            true => edges.low[i],
            false => edges.high[i],
        })
        .collect();
    let behind = closest(size, |i, j, distance| {
        distance <= reach && (visible[i] - visible[j]) * speed[i] > distance + TEAR
    });
    let back = (0..n)
        .map(|i| match edges.within[i] {
            true => edges.low[i],
            false => visible[behind[i].unwrap_or(i)],
        })
        .collect();
    let touched: Vec<bool> = (0..n)
        .map(|i| edges.within[i] && edges.alpha[i] > COVERED)
        .collect();
    let touched = dilate_mask(&touched, size.0, size.1, 1);
    let covered = (0..n)
        .map(|i| match edges.within[i] {
            true if touched[i] => 1.0,
            true => edges.alpha[i] / COVERED,
            false => behind[i].is_some() as u8 as f32,
        })
        .collect();
    Layers {
        visible,
        behind,
        back,
        covered,
    }
}

fn imagine_hidden(
    image: &DynamicImage,
    rgb: &[[f32; 3]],
    (edges, layers): (&Edges, &Layers),
    size: Size,
    lama: &mut ModelSession,
) -> Result<Vec<[f32; 3]>> {
    let (w, h) = size;
    let n = w * h;
    let reach = MAX_REVEAL * w.max(h) as f32;
    let covered = |i: usize| layers.covered[i] > 0.0;
    let beside = closest(size, |_, j, distance| distance <= reach && covered(j));
    let hidden: Vec<bool> = (0..n)
        .map(|i| {
            let nearer = |j: usize| layers.visible[i] > 0.5 * (edges.high[j] + layers.back[j]);
            covered(i) || beside[i].is_some_and(nearer)
        })
        .collect();
    let hidden = dilate_mask(&hidden, w, h, 2);
    let mask = GrayImage::from_fn(w as u32, h as u32, |x, y| {
        Luma([hidden[y as usize * w + x as usize] as u8 * 255])
    });
    let (patch, px, py) = run_lama_inpainting(image, &mask, lama)?;
    let filled: Vec<[f32; 3]> = (0..n)
        .map(|i| {
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            match patch
                .get_pixel_checked(x.wrapping_sub(px), y.wrapping_sub(py))
                .filter(|_| hidden[i])
            {
                Some(pixel) => std::array::from_fn(|k| pixel[k] as f32 / 255.0),
                None => rgb[i],
            }
        })
        .collect();

    let weight: Vec<f32> = hidden.iter().map(|hidden| *hidden as u8 as f32).collect();
    let total = mean(&weight, size, WINDOW);
    let local: [Vec<f32>; 3] =
        std::array::from_fn(|k| weighted_mean(&weight, &total, size, WINDOW, |i| filled[i][k]));
    let drift = |i: usize| -> [f32; 3] {
        if !edges.within[i] || total[i] <= WEIGHT_FLOOR {
            return [0.0; 3];
        }
        let drift: [f32; 3] = std::array::from_fn(|k| edges.beyond[i][k] - local[k][i]);
        let energy: f32 = drift.iter().map(|d| d * d).sum();
        drift.map(|d| d * energy / (energy + SHRINK * edges.spread[i] + MATTE_EPS))
    };
    Ok((0..n)
        .map(|i| {
            let edge = match layers.behind[i] {
                Some(j) if !edges.within[i] => j,
                _ => i,
            };
            let fade = (1.0 - apart(i, edge, w) / ANCHOR).max(0.0);
            let drift = drift(edge);
            std::array::from_fn(|k| (filled[i][k] + drift[k] * fade).clamp(0.0, 1.0))
        })
        .collect())
}

pub fn build_scene(
    image: &DynamicImage,
    (dw, dh, disparity): (u32, u32, Vec<f32>),
    lama: &mut ModelSession,
) -> Result<DynamicImage> {
    let (sw, sh) = scene_size((image.width(), image.height()));
    let size = (sw as usize, sh as usize);
    let image = image.resize_exact(sw, sh, FilterType::Triangle);
    let rgb: Vec<[f32; 3]> = image.to_rgb32f().pixels().map(|p| p.0).collect();
    let mut depth = resized(disparity, (dw as usize, dh as usize), size);
    let near = percentile(depth.clone(), 0.995).unwrap_or(1.0).max(1e-6);
    depth
        .iter_mut()
        .for_each(|d| *d = (*d / near).clamp(0.0, 1.0));
    let far = percentile(depth.clone(), 0.01).unwrap_or(0.0);

    let speed = parallax_speed(size, (far, 1.0));
    let edges = split_edges(&depth, &rgb, &speed, size);
    let layers = separate(&edges, &speed, size);
    let guide = imagine_hidden(&image, &rgb, (&edges, &layers), size, lama)?;
    let copies = copy_map(&guide, &rgb, (&edges, &layers), size);
    Ok(pack(&edges, &layers, &copies, size))
}

fn pack(
    edges: &Edges,
    layers: &Layers,
    copies: &[Option<(i32, i32)>],
    (w, h): Size,
) -> DynamicImage {
    let (bw, bh) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
    let long = w.max(h) as f32;
    let unit = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let packed = ImageBuffer::from_fn(w as u32, (h + bh) as u32, |x, y| {
        let (x, y) = (x as usize, y as usize);
        if y < h {
            let i = y * w + x;
            return Rgba([
                unit(edges.high[i]),
                unit(layers.back[i]),
                unit(edges.alpha[i]),
                unit(layers.covered[i]),
            ]);
        }
        match (x < bw).then(|| copies[(y - h) * bw + x]).flatten() {
            Some((dx, dy)) => Rgba([
                unit(dx as f32 / long * 0.5 + 0.5),
                unit(dy as f32 / long * 0.5 + 0.5),
                65535,
                65535,
            ]),
            None => Rgba([0; 4]),
        }
    });
    DynamicImage::ImageRgba16(packed)
}

fn copy_map(
    guide: &[[f32; 3]],
    rgb: &[[f32; 3]],
    (edges, layers): (&Edges, &Layers),
    (w, h): Size,
) -> Vec<Option<(i32, i32)>> {
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let corners = |c: usize| {
        let (x, y) = ((c % hw) * 2, (c / hw) * 2);
        [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)]
            .map(|(x, y)| y.min(h - 1) * w + x.min(w - 1))
    };
    let halved = |pixels: &[[f32; 3]]| -> Vec<[f32; 3]> {
        (0..hw * hh)
            .into_par_iter()
            .map(|c| {
                let cells = corners(c);
                std::array::from_fn(|k| cells.iter().map(|&i| pixels[i][k]).sum::<f32>() * 0.25)
            })
            .collect()
    };
    let stride = BLOCK / 2;
    let covered = |c: usize| corners(c).into_iter().find(|&i| layers.covered[i] > 0.0);
    let nearby = closest((hw, hh), |_, j, distance| {
        distance <= BLOCK as f32 && covered(j).is_some()
    });
    let owner: Vec<Option<usize>> = (0..hw * hh)
        .map(|c| covered(c).or_else(|| covered(nearby[c]?)))
        .collect();
    let wanted: Vec<bool> = owner.iter().map(Option::is_some).collect();
    let mixed: Vec<bool> = (0..hw * hh)
        .map(|c| corners(c).iter().any(|&i| edges.within[i]))
        .collect();
    let blocked = dilate_mask(&mixed, hw, hh, stride);
    let usable: Vec<bool> = (0..hw * hh)
        .map(|c| {
            let (x, y) = (c % hw, c / hw);
            let inside = |v: usize, end: usize| v >= stride && v + stride < end;
            !blocked[c] && inside(x, hw) && inside(y, hh)
        })
        .collect();
    let reach = COPY_REACH * w.max(h) as f32;
    let bias = |target: usize, source: usize| {
        let (Some(i), j) = (owner[target], corners(source)[0]) else {
            return f32::INFINITY;
        };
        let distance = apart(i, j, w) / reach;
        let fits = layers.visible[j] <= 0.5 * (edges.high[i] + layers.back[i]);
        match fits && distance <= 1.0 {
            true => LOCALITY * distance * distance,
            false => f32::INFINITY,
        }
    };
    let matches = lama_patch_match(&halved(guide), &halved(rgb), hw, hh, &wanted, &usable, bias)
        .unwrap_or_else(|| vec![None; hw * hh]);
    let (bw, bh) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
    let radius = COHERENCE_RADIUS as i64;
    (0..bw * bh)
        .into_par_iter()
        .map(|b| {
            let (x, y) = (
                (b % bw * stride + stride / 2) as i64,
                (b / bw * stride + stride / 2) as i64,
            );
            let (x, y) = (x.min(hw as i64 - 1), y.min(hh as i64 - 1));
            let centre = y as usize * hw + x as usize;
            let mut votes: Vec<(i32, i32)> = (-radius..=radius)
                .flat_map(|dy| (-radius..=radius).map(move |dx| (x + dx, y + dy)))
                .filter(|&(x, y)| x >= 0 && y >= 0 && x < hw as i64 && y < hh as i64)
                .filter_map(|(x, y)| {
                    let (sx, sy) = matches[y as usize * hw + x as usize]?;
                    Some((sx - x as i32, sy - y as i32))
                })
                .filter(|&(dx, dy)| {
                    let (sx, sy) = (x + dx as i64, y + dy as i64);
                    let within = sx >= 0 && sy >= 0 && sx < hw as i64 && sy < hh as i64;
                    within && {
                        let source = sy as usize * hw + sx as usize;
                        usable[source] && bias(centre, source).is_finite()
                    }
                })
                .collect();
            votes.sort_unstable();
            votes
                .chunk_by(|a, b| a == b)
                .max_by_key(|run| run.len())
                .map(|run| (run[0].0 * 2, run[0].1 * 2))
        })
        .collect()
}

pub struct Scene {
    size: (u32, u32),
    cells: Vec<f32>,
    copies: Vec<f32>,
    span: (f32, f32),
    depths: Vec<f32>,
    key: MapKey,
}

impl Scene {
    fn cell(&self, x: usize, y: usize) -> [f32; 4] {
        let i = (y * self.size.0 as usize + x) * 4;
        [
            self.cells[i],
            self.cells[i + 1],
            self.cells[i + 2],
            self.cells[i + 3],
        ]
    }

    fn sampled(&self, (w, h): Size) -> Vec<[f32; 4]> {
        let (sw, sh) = (self.size.0 as usize, self.size.1 as usize);
        (0..w * h)
            .into_par_iter()
            .map(|i| {
                let x = ((i % w) * sw / w).min(sw - 1);
                let y = ((i / w) * sh / h).min(sh - 1);
                self.cell(x, y)
            })
            .collect()
    }

    fn focus(&self, value: f32) -> f32 {
        let last = self.depths.len().saturating_sub(1);
        let at = value.clamp(0.0, 1.0) * last as f32;
        let (lo, hi) = (at.floor() as usize, (at.ceil() as usize).min(last));
        match self.depths.get(lo) {
            Some(low) => low + (self.depths[hi] - low) * (at - lo as f32),
            None => 1.0,
        }
    }
}

fn decode_scene([cells, copies]: [Rgba32FImage; 2], key: MapKey) -> Option<Scene> {
    let size = cells.dimensions();
    if size.0 < 2 || size.1 < 2 {
        return None;
    }
    let long = size.0.max(size.1) as f32;
    let mut copies = copies.into_raw();
    for copy in copies.as_chunks_mut::<4>().0 {
        copy[0] = ((copy[0] - 0.5) * 2.0 * long).round();
        copy[1] = ((copy[1] - 0.5) * 2.0 * long).round();
    }
    let cells = cells.into_raw();
    let step = (cells.len() / 4 / 65536).max(1);
    let mut sample: Vec<f32> = cells.iter().step_by(4 * step).copied().collect();
    sample.sort_unstable_by(f32::total_cmp);
    let at = |fraction: f32| sample[((sample.len() - 1) as f32 * fraction).round() as usize];
    let span = (at(0.01).max(0.0), at(0.995).max(1e-3));
    let depths = (0..=FOCUS_STEPS)
        .map(|i| at(0.02 + 0.97 * i as f32 / FOCUS_STEPS as f32))
        .collect();
    Some(Scene {
        size,
        cells,
        copies,
        span,
        depths,
        key,
    })
}

pub fn load_scene(path: &Path, key: u64) -> Option<Arc<Scene>> {
    cached(&SCENE_CACHE, key, || {
        let packed = image::open(path).ok()?.into_rgba32f();
        let block = BLOCK as u32;
        let (width, height) = (packed.width(), packed.height() * block / (block + 1));
        let part = |y, w, h| imageops::crop_imm(&packed, 0, y, w, h).to_image();
        let parts = [
            part(0, width, height),
            part(height, width.div_ceil(block), height.div_ceil(block)),
        ];
        decode_scene(
            parts,
            MapKey {
                slot: key,
                version: key,
            },
        )
    })
}

pub fn warm_scene(path: PathBuf, key: u64) -> bool {
    let cached = SCENE_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(k, _)| *k == key);
    let mut loads = SCENE_LOADS.lock().unwrap_or_else(|e| e.into_inner());
    if cached {
        loads.retain(|(k, _)| *k != key);
        return true;
    }
    if let Some((_, done)) = loads.iter().find(|(k, _)| *k == key) {
        return done.load(Ordering::Acquire);
    }
    let done = Arc::new(AtomicBool::new(false));
    loads.push((key, Arc::clone(&done)));
    std::thread::spawn(move || {
        load_scene(&path, key);
        done.store(true, Ordering::Release);
    });
    false
}

fn coverage_zoom(scene: &Scene, camera: Camera) -> f32 {
    let (sw, sh) = scene.size;
    let scale = (COVERAGE_SIZE as f32 / sw.max(sh) as f32).min(1.0);
    let (w, h) = (
        ((sw as f32 * scale).round() as usize).max(2),
        ((sh as f32 * scale).round() as usize).max(2),
    );
    let long = w.max(h) as f32;
    let cells = scene.sampled((w, h));
    let mut covered = vec![false; w * h];
    for (i, cell) in cells.iter().enumerate() {
        let p = (
            (i % w) as f32 + 0.5 - w as f32 * 0.5,
            (i / w) as f32 + 0.5 - h as f32 * 0.5,
        );
        for (r, used) in [(cell[1], true), (cell[0], cell[2] > 0.5)] {
            let Some((tx, ty)) = used.then(|| camera.project(p, r, long)).flatten() else {
                continue;
            };
            let (x0, y0) = (
                (tx + w as f32 * 0.5 - 0.5).floor() as i64,
                (ty + h as f32 * 0.5 - 0.5).floor() as i64,
            );
            for (x, y) in [(x0, y0), (x0 + 1, y0), (x0, y0 + 1), (x0 + 1, y0 + 1)] {
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    covered[y as usize * w + x as usize] = true;
                }
            }
        }
    }
    let covered = dilate_mask(&covered, w, h, 1);
    let mut open = vec![false; w * h];
    let mut queue: VecDeque<usize> = (0..w * h)
        .filter(|&i| {
            let (x, y) = (i % w, i / w);
            (x == 0 || y == 0 || x == w - 1 || y == h - 1) && !covered[i]
        })
        .collect();
    queue.iter().for_each(|&i| open[i] = true);
    while let Some(i) = queue.pop_front() {
        let (x, y) = (i % w, i / w);
        let neighbours = [
            (x > 0).then(|| i - 1),
            (x + 1 < w).then(|| i + 1),
            (y > 0).then(|| i - w),
            (y + 1 < h).then(|| i + w),
        ];
        for j in neighbours.into_iter().flatten() {
            if !covered[j] && !open[j] {
                open[j] = true;
                queue.push_back(j);
            }
        }
    }
    let fits = |zoom: f32| {
        let (hx, hy) = (w as f32 * 0.5 / zoom, h as f32 * 0.5 / zoom);
        let xs = ((w as f32 * 0.5 - hx).floor().max(0.0) as usize)
            ..((w as f32 * 0.5 + hx).ceil() as usize).min(w);
        let ys = ((h as f32 * 0.5 - hy).floor().max(0.0) as usize)
            ..((h as f32 * 0.5 + hy).ceil() as usize).min(h);
        !ys.clone().any(|y| xs.clone().any(|x| open[y * w + x]))
    };
    if fits(1.0) {
        return 1.0;
    }
    if !fits(MAX_ZOOM) {
        return MAX_ZOOM;
    }
    let (mut lo, mut hi) = (1.0f32, MAX_ZOOM);
    for _ in 0..ZOOM_STEPS {
        let mid = 0.5 * (lo + hi);
        match fits(mid) {
            true => hi = mid,
            false => lo = mid,
        }
    }
    hi
}

type Cache<T> = Mutex<Vec<(u64, Arc<T>)>>;

static SCENE_CACHE: Cache<Scene> = Mutex::new(Vec::new());
static SCENE_LOADS: Mutex<Vec<(u64, Arc<AtomicBool>)>> = Mutex::new(Vec::new());
static ZOOM_CACHE: Cache<f32> = Mutex::new(Vec::new());

fn cached<T>(cache: &Cache<T>, key: u64, build: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
    if let Some((_, value)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Some(Arc::clone(value));
    }
    let value = Arc::new(build()?);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_ENTRIES {
        cache.remove(0);
    }
    cache.push((key, Arc::clone(&value)));
    Some(value)
}

pub fn view(scene: &Scene, rig: Rig, path: &[Pose], at: Pose) -> Camera {
    let focus = scene.focus(rig.focus);
    let mut hasher = DefaultHasher::new();
    scene.key.version.hash(&mut hasher);
    [rig.focus, rig.depth].map(f32::to_bits).hash(&mut hasher);
    for pose in path {
        [
            pose.position[0],
            pose.position[1],
            pose.position[2],
            pose.zoom,
        ]
        .map(f32::to_bits)
        .hash(&mut hasher);
    }
    let zoom = cached(&ZOOM_CACHE, hasher.finish(), || {
        Some(
            path.par_iter()
                .map(|pose| {
                    coverage_zoom(scene, Camera::posed(scene.span, focus, rig.depth, *pose))
                })
                .reduce(|| 1.0, f32::max),
        )
    })
    .map_or(1.0, |zoom| *zoom);
    Camera::posed(scene.span, focus, rig.depth, at).zoomed(zoom)
}

pub fn fitting((w, h): (u32, u32), limit: u64) -> (u32, u32) {
    let fit = (limit as f64 / (KEY_BYTES * w as u64 * h as u64) as f64)
        .sqrt()
        .min(1.0);
    (
        ((w as f64 * fit).floor() as u32).max(2),
        ((h as f64 * fit).floor() as u32).max(2),
    )
}

#[repr(C)]
#[derive(Debug, Default, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    grid: Grid,
    camera: [f32; 4],
    offset: [f32; 2],
    frame: [u32; 2],
    scene: [u32; 2],
    tear: f32,
    block: u32,
}

pub fn encode(enc: &mut ComputeEncoder, scene: &Scene, camera: Camera, src: &Slot, dst: &Slot) {
    let (w, h) = src.size;
    let long = w.max(h) as f32;
    let params = |grid: (u32, u32)| Params {
        grid: Grid::new(grid),
        camera: [
            camera.dolly,
            camera.shift[0] * long,
            camera.shift[1] * long,
            camera.scale,
        ],
        offset: camera.offset.map(|offset| offset * long),
        frame: [w, h],
        scene: [scene.size.0, scene.size.1],
        tear: TEAR * (scene.span.1 - scene.span.0)
            / (LATERAL * scene.size.0.max(scene.size.1) as f32),
        block: BLOCK as u32,
    };
    let format = wgpu::TextureFormat::Rgba32Float;
    let cells = enc.cached_map("Viewpoint Scene", scene.key, scene.size, format, || {
        scene.cells.clone()
    });
    let block = BLOCK as u32;
    let blocks = (scene.size.0.div_ceil(block), scene.size.1.div_ceil(block));
    let copies = enc.cached_map("Viewpoint Copies", scene.key, blocks, format, || {
        scene.copies.clone()
    });
    let depth = enc.scratch("Viewpoint Depth", w as u64 * h as u64 * KEY_BYTES);
    let inputs = [&src.view, &cells.view, &copies.view];
    for (entry, size, out) in [
        ("vp_splat", (2 * w, h), Out::None),
        ("vp_resolve", (w, h), Out::F16(&dst.view)),
    ] {
        enc.run(
            Group::Viewpoint,
            entry,
            &params(size),
            size,
            &inputs,
            out,
            Bind {
                scratch: Some(&depth),
                ..Default::default()
            },
        );
    }
}
