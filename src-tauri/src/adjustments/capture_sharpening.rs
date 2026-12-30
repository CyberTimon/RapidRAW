use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use glam::{Mat3, Vec3};
use image::{DynamicImage, Rgb32FImage};
use rayon::prelude::*;
use wgpu::util::DeviceExt;

use crate::app::settings::AppSettings;
use crate::decode::develop::{release, storage, upload, whole};
use crate::decode::formats::is_raw_file;
use crate::decode::gpu_fallback::{Load, on_gpu, scoped};
use crate::library::sidecars::parse_virtual_path;
use crate::render::color_space::working_luma;
use crate::render::gpu::context::DecodeGpu;

const SHADER: &str = include_str!("../shaders/capture.wgsl");
const DEFAULT_AMOUNT: f32 = 100.0;

const PEDESTAL: f32 = 0.001;
const STOP_PEDESTAL: f32 = 0.9;
const MIN_RADIUS: f32 = 0.4;
const MAX_RADIUS: f32 = 2.0;
const DEFAULT_RADIUS: f32 = 0.75;
const ITERATIONS: u32 = 20;
const TILE: usize = 42;
const MAX_TAPS: usize = 13;
const HALVES: [usize; 5] = [1, 2, 3, 4, 6];
const SETTLED: f32 = 0.01;
const CLIP_LEVEL: f32 = 0.98;
const BLEND_SIGMA: f32 = 2.0;
const BAND_FLOATS: usize = 4 << 20;
const IDENTITY_SAMPLES: usize = 4096;

const MIN_TILE_L: f32 = 2000.0 / 327.68;
const MAX_TILE_L: f32 = 20000.0 / 327.68;
const MIN_TILE_VARIANCE: f64 = 0.5 / 327.68;
const FLAT_COARSE: f64 = 1.0 / 327.68;
const FLAT_FINE: f64 = 8.0 / 327.68;
const NOISE_SHARE: f64 = 0.35;
const COARSE_TILE: usize = 80;
const FINE_TILE: usize = 40;
const CELL: usize = 10;

#[derive(Clone, Copy, Default)]
pub struct Capture {
    pub radius: Option<f32>,
    pub camera: Option<[[f32; 3]; 3]>,
}

#[derive(Clone, Copy)]
struct Develop {
    dims: (u32, u32),
    amount: f32,
    radius: f32,
    to_camera: Option<Mat3>,
    generation: u64,
}

static DEVELOPS: LazyLock<Mutex<HashMap<String, Develop>>> = LazyLock::new(Default::default);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static AMOUNT: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static GAINS: Mutex<Option<(u64, Arc<Vec<f32>>)>> = Mutex::new(None);

fn source_key(path: &str) -> String {
    parse_virtual_path(path).0.to_string_lossy().into_owned()
}

pub fn configure(settings: &AppSettings) -> f32 {
    let amount = settings
        .capture_sharpening
        .unwrap_or(DEFAULT_AMOUNT)
        .clamp(0.0, 100.0)
        / 100.0;
    AMOUNT.store(amount.to_bits(), Ordering::Relaxed);
    amount
}

pub fn remember(path: &str, dims: (u32, u32), capture: Option<Capture>, settings: &AppSettings) {
    let amount = configure(settings);
    let mut develops = DEVELOPS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(capture) = capture.filter(|_| amount > 0.0) else {
        develops.remove(&source_key(path));
        return;
    };
    let to_camera = capture
        .camera
        .map(|rows| Mat3::from_cols_array_2d(&rows).transpose())
        .filter(|m| m.determinant().abs() > f32::EPSILON)
        .map(|m| m.inverse());
    let develop = Develop {
        dims,
        amount,
        radius: capture
            .radius
            .filter(|r| r.is_finite())
            .unwrap_or(DEFAULT_RADIUS)
            .clamp(MIN_RADIUS, MAX_RADIUS),
        to_camera,
        generation: GENERATION.fetch_add(1, Ordering::Relaxed),
    };
    develops.insert(source_key(path), develop);
}

fn develop(path: &str) -> Option<Develop> {
    DEVELOPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&source_key(path))
        .copied()
}

pub fn tag(input: &str, path: &str) -> String {
    let amount = f32::from_bits(AMOUNT.load(Ordering::Relaxed));
    if amount > 0.0 && is_raw_file(parse_virtual_path(path).0) {
        format!("{input}+capture{:.0}", amount * 100.0)
    } else {
        input.to_string()
    }
}

pub fn ai_input<'a>(
    base: &'a DynamicImage,
    path: &str,
    steady: bool,
) -> Result<Cow<'a, DynamicImage>, String> {
    let input = crate::ai::shake_reduction::steadied(base, path, steady)?;
    Ok(apply(input, path, steady))
}

pub fn apply<'a>(
    image: Cow<'a, DynamicImage>,
    path: &str,
    steadied: bool,
) -> Cow<'a, DynamicImage> {
    let DynamicImage::ImageRgb32F(rgb) = image.as_ref() else {
        return image;
    };
    let Some(mut develop) = develop(path).filter(|d| d.dims == rgb.dimensions()) else {
        return image;
    };
    if steadied {
        develop.radius = crate::ai::shake_reduction::SHARPEN_RADIUS;
    }
    let Some(stops) = gains(rgb, path, develop) else {
        return image;
    };
    let width = rgb.width() as usize;
    let sharpen = |row: &mut [f32], stops: &[f32]| {
        for (px, &stops) in row.as_chunks_mut::<3>().0.iter_mut().zip(stops) {
            if stops != 0.0 {
                let factor = (stops * develop.amount).exp2();
                px.iter_mut()
                    .for_each(|c| *c = (*c + PEDESTAL) * factor - PEDESTAL);
            }
        }
    };
    let sharpened = match image {
        Cow::Owned(DynamicImage::ImageRgb32F(mut rgb)) => {
            rgb.par_chunks_mut(width * 3)
                .zip(stops.par_chunks(width))
                .for_each(|(row, stops)| sharpen(row, stops));
            rgb
        }
        image => {
            let Some(source) = image.as_rgb32f() else {
                return image;
            };
            let (w, h) = source.dimensions();
            let mut data = vec![0f32; source.as_raw().len()];
            data.par_chunks_mut(width * 3)
                .zip(source.as_raw().par_chunks(width * 3))
                .zip(stops.par_chunks(width))
                .for_each(|((row, from), stops)| {
                    row.copy_from_slice(from);
                    sharpen(row, stops);
                });
            match Rgb32FImage::from_raw(w, h, data) {
                Some(rgb) => rgb,
                None => return image,
            }
        }
    };
    Cow::Owned(DynamicImage::ImageRgb32F(sharpened))
}

fn identity(rgb: &Rgb32FImage, path: &str, develop: Develop) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        source_key(path),
        develop.generation,
        develop.radius.to_bits(),
        rgb.dimensions(),
    )
        .hash(&mut hasher);
    let raw = rgb.as_raw();
    for value in raw.iter().step_by((raw.len() / IDENTITY_SAMPLES).max(1)) {
        value.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn gains(rgb: &Rgb32FImage, path: &str, develop: Develop) -> Option<Arc<Vec<f32>>> {
    let radius = develop.radius;
    let key = identity(rgb, path, develop);
    if let Some((cached, stops)) = GAINS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *cached == key
    {
        return Some(Arc::clone(stops));
    }
    let started = Instant::now();
    let (width, height) = (rgb.width() as usize, rgb.height() as usize);
    if width < COARSE_TILE || height < COARSE_TILE {
        return None;
    }
    let planes = Planes::new(rgb, develop.to_camera);
    let kernel = Kernel::new(radius);
    let load = Load {
        pixels: width * height,
        demosaic: false,
    };
    let (processor, stops) = match on_gpu(load, |context| {
        with_kernels(&context.device, |kernels| {
            deconvolve_gpu(kernels, context, &planes, &kernel)
        })
    }) {
        Some(stops) => ("GPU", stops),
        None => ("CPU", deconvolve_cpu(&planes, &kernel)),
    };
    log::info!(
        "{} capture sharpening of {}x{} at radius {:.2}, threshold {:.2} took {:?}",
        processor,
        width,
        height,
        radius,
        planes.threshold,
        started.elapsed()
    );
    let stops = Arc::new(stops);
    *GAINS.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, Arc::clone(&stops)));
    Some(stops)
}

struct Planes {
    width: usize,
    height: usize,
    luma: Vec<f32>,
    blend: Vec<f32>,
    threshold: f32,
}

impl Planes {
    fn new(rgb: &Rgb32FImage, to_camera: Option<Mat3>) -> Self {
        let (width, height) = (rgb.width() as usize, rgb.height() as usize);
        let weights = working_luma();
        let n = width * height;
        let mut luma = vec![0f32; n];
        let mut lightness = vec![0f32; n];
        let mut near_clip = vec![false; n];
        let clipped_rows: Vec<bool> = luma
            .par_chunks_mut(width)
            .zip(lightness.par_chunks_mut(width))
            .zip(near_clip.par_chunks_mut(width))
            .zip(rgb.as_raw().par_chunks_exact(width * 3))
            .map(|(((luma, lightness), near), pixels)| {
                let mut clipped = false;
                for (x, ((luma, lightness), px)) in luma
                    .iter_mut()
                    .zip(lightness.iter_mut())
                    .zip(pixels.as_chunks::<3>().0)
                    .enumerate()
                {
                    let y = weights[0] * px[0] + weights[1] * px[1] + weights[2] * px[2];
                    let finite = y.is_finite();
                    let y = if finite { y } else { 0.0 };
                    *luma = y.max(0.0) + PEDESTAL;
                    *lightness = l_star(y);
                    let px = Vec3::from_array(*px);
                    let raw = to_camera.map_or(px, |m| m * px);
                    if !finite || raw.max_element() >= CLIP_LEVEL {
                        near[x.saturating_sub(2)..(x + 3).min(width)].fill(true);
                        clipped = true;
                    }
                }
                clipped
            })
            .collect();
        let threshold = auto_threshold(&lightness, width, height);
        let mut blend = vec![0f32; n];
        blend
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, row)| {
                if threshold > 0.0 {
                    contrast_row(&lightness, width, y.clamp(2, height - 3), row);
                    row.iter_mut()
                        .for_each(|b| *b = blend_factor(*b, threshold));
                } else {
                    row.fill(1.0);
                }
                for near_row in
                    (y.saturating_sub(2)..(y + 3).min(height)).filter(|&r| clipped_rows[r])
                {
                    for (b, _) in row
                        .iter_mut()
                        .zip(&near_clip[near_row * width..(near_row + 1) * width])
                        .filter(|(_, near)| **near)
                    {
                        *b = 0.0;
                    }
                }
            });
        drop(near_clip);
        if threshold > 0.0 {
            gaussian(&mut blend, &mut lightness, width, height, BLEND_SIGMA);
        }
        drop(lightness);
        Self {
            width,
            height,
            luma,
            blend,
            threshold,
        }
    }
}

fn l_star(y: f32) -> f32 {
    let f = if y > 0.008856 {
        cube_root(y)
    } else {
        7.787 * y + 16.0 / 116.0
    };
    116.0 * f - 16.0
}

fn cube_root(y: f32) -> f32 {
    let mut x = f32::from_bits(y.to_bits() / 3 + 0x2a51_4067);
    for _ in 0..2 {
        let cube = x * x * x;
        x *= (cube + 2.0 * y) / (2.0 * cube + y);
    }
    x
}

fn contrast_row(l: &[f32], w: usize, y: usize, out: &mut [f32]) {
    let row = |y: usize| &l[y * w..(y + 1) * w];
    let (up2, up1, mid, down1, down2) = (row(y - 2), row(y - 1), row(y), row(y + 1), row(y + 2));
    let m = w - 4;
    let (left2, left1, right1, right2) =
        (&mid[..m], &mid[1..m + 1], &mid[3..m + 3], &mid[4..m + 4]);
    let (up2, up1, down1, down2) = (
        &up2[2..m + 2],
        &up1[2..m + 2],
        &down1[2..m + 2],
        &down2[2..m + 2],
    );
    let inner = &mut out[2..m + 2];
    for i in 0..m {
        let dx1 = right1[i] - left1[i];
        let dy1 = down1[i] - up1[i];
        let dx2 = right2[i] - left2[i];
        let dy2 = down2[i] - up2[i];
        inner[i] = (dx1 * dx1 + dy1 * dy1 + dx2 * dx2 + dy2 * dy2).sqrt() * 0.0625;
    }
    (out[0], out[1]) = (out[2], out[2]);
    (out[w - 2], out[w - 1]) = (out[w - 3], out[w - 3]);
}

fn blend_factor(contrast: f32, threshold: f32) -> f32 {
    let x = (16.0 / threshold) * contrast - 16.0;
    0.5 * (1.0 + x / (1.0 + x * x).sqrt())
}

fn gaussian(plane: &mut [f32], rows: &mut [f32], w: usize, h: usize, sigma: f32) {
    let reach = (3.0 * sigma).ceil() as usize;
    let taps: Vec<f32> = (0..=2 * reach)
        .map(|k| {
            let i = k as f32 - reach as f32;
            (-(i * i) / (2.0 * sigma * sigma)).exp()
        })
        .collect();
    let total: f32 = taps.iter().sum();
    let taps: Vec<f32> = taps.iter().map(|t| t / total).collect();
    rows.par_chunks_mut(w)
        .zip(plane.par_chunks(w))
        .for_each_init(
            || vec![0f32; w + 2 * reach],
            |padded, (out, row)| {
                padded[..reach].fill(row[0]);
                padded[reach..reach + w].copy_from_slice(row);
                padded[reach + w..].fill(row[w - 1]);
                out.fill(0.0);
                for (k, &tap) in taps.iter().enumerate() {
                    for (o, &v) in out.iter_mut().zip(&padded[k..k + w]) {
                        *o += tap * v;
                    }
                }
            },
        );
    plane.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
        out.fill(0.0);
        for (k, &tap) in taps.iter().enumerate() {
            let sy = (y + k).saturating_sub(reach).min(h - 1);
            for (o, &v) in out.iter_mut().zip(&rows[sy * w..(sy + 1) * w]) {
                *o += tap * v;
            }
        }
    });
}

struct Cells {
    across: usize,
    sums: Vec<[f64; 2]>,
}

impl Cells {
    fn new(lightness: &[f32], w: usize, h: usize) -> Self {
        let (across, down) = (w / CELL, h / CELL);
        let sums = (0..across * down)
            .into_par_iter()
            .map(|i| {
                let (cx, cy) = (i % across * CELL, i / across * CELL);
                let mut sum = [0f64; 2];
                for y in cy..cy + CELL {
                    for &v in &lightness[y * w + cx..y * w + cx + CELL] {
                        sum[0] += v as f64;
                        sum[1] += v as f64 * v as f64;
                    }
                }
                sum
            })
            .collect();
        Self { across, sums }
    }

    fn index(&self, x: usize, y: usize, size: usize) -> f64 {
        let span = size / CELL;
        let (cx, cy) = (x / CELL, y / CELL);
        let mut sum = [0f64; 2];
        for j in cy..cy + span {
            for cell in &self.sums[j * self.across + cx..j * self.across + cx + span] {
                sum[0] += cell[0];
                sum[1] += cell[1];
            }
        }
        flatness(sum, size)
    }
}

fn flatness(sum: [f64; 2], size: usize) -> f64 {
    let n = (size * size) as f64;
    let mean = sum[0] / n;
    if !(MIN_TILE_L as f64..=MAX_TILE_L as f64).contains(&mean) {
        return f64::INFINITY;
    }
    let index = (sum[1] - n * mean * mean).max(0.0) / (n * mean);
    if index < MIN_TILE_VARIANCE {
        f64::INFINITY
    } else {
        index
    }
}

fn tile_flatness(lightness: &[f32], w: usize, x: usize, y: usize, size: usize) -> f64 {
    let mut sum = [0f64; 2];
    for row in y..y + size {
        for &v in &lightness[row * w + x..row * w + x + size] {
            sum[0] += v as f64;
            sum[1] += v as f64 * v as f64;
        }
    }
    flatness(sum, size)
}

fn flattest(
    tiles: impl ParallelIterator<Item = (usize, usize)>,
    index: impl Fn(usize, usize) -> f64 + Sync,
) -> Option<((usize, usize), f64)> {
    tiles
        .map(|(x, y)| ((x, y), index(x, y)))
        .filter(|(_, v)| v.is_finite())
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
}

fn auto_threshold(lightness: &[f32], w: usize, h: usize) -> f32 {
    let cells = Cells::new(lightness, w, h);
    let grid = |size: usize, step: usize, trim: usize| {
        let across = (w / step).saturating_sub(trim);
        let down = (h / step).saturating_sub(trim);
        (0..across * down)
            .into_par_iter()
            .map(move |i| (i % across * step, i / across * step))
            .filter(move |&(x, y)| x + size <= w && y + size <= h)
    };
    if let Some(((x, y), index)) = flattest(grid(COARSE_TILE, COARSE_TILE, 0), |x, y| {
        cells.index(x, y, COARSE_TILE)
    }) && index <= FLAT_COARSE
    {
        return contrast_threshold(lightness, w, x, y, COARSE_TILE);
    }
    let step = FINE_TILE / 4;
    let Some(((bx, by), _)) = flattest(grid(FINE_TILE, step, 3), |x, y| {
        cells.index(x, y, FINE_TILE)
    }) else {
        return 0.0;
    };
    let (x0, y0) = (bx.saturating_sub(step), by.saturating_sub(step));
    let (x1, y1) = (
        (bx + step).min(w - FINE_TILE),
        (by + step).min(h - FINE_TILE),
    );
    let around = (y0..=y1)
        .into_par_iter()
        .flat_map_iter(|y| (x0..=x1).map(move |x| (x, y)));
    match flattest(around, |x, y| tile_flatness(lightness, w, x, y, FINE_TILE)) {
        Some(((x, y), index))
            if index <= FLAT_FINE || noise_share(lightness, w, x, y, FINE_TILE) >= NOISE_SHARE =>
        {
            contrast_threshold(lightness, w, x, y, FINE_TILE)
        }
        _ => 0.0,
    }
}

fn noise_share(lightness: &[f32], w: usize, x0: usize, y0: usize, size: usize) -> f64 {
    let at = |x: usize, y: usize| lightness[y * w + x] as f64;
    let (mut sum, mut squares, mut fine) = (0f64, 0f64, 0f64);
    for y in y0 + 1..y0 + size - 1 {
        for x in x0 + 1..x0 + size - 1 {
            let local = (y - 1..=y + 1)
                .flat_map(|yy| (x - 1..=x + 1).map(move |xx| (xx, yy)))
                .map(|(xx, yy)| at(xx, yy))
                .sum::<f64>()
                / 9.0;
            let v = at(x, y);
            sum += v;
            squares += v * v;
            fine += (v - local) * (v - local);
        }
    }
    let n = ((size - 2) * (size - 2)) as f64;
    let variance = squares / n - (sum / n) * (sum / n);
    if variance > 0.0 {
        fine / n / variance
    } else {
        0.0
    }
}

fn contrast_threshold(lightness: &[f32], w: usize, x0: usize, y0: usize, size: usize) -> f32 {
    let mut row = vec![0f32; w];
    let contrasts: Vec<f32> = (y0 + 2..y0 + size - 2)
        .flat_map(|y| {
            contrast_row(lightness, w, y, &mut row);
            row[x0 + 2..x0 + size - 2].to_vec()
        })
        .collect();
    let limit = contrasts.len() as f32 / 100.0;
    (1..100)
        .find(|&c| {
            let t = c as f32 / 100.0;
            contrasts.iter().map(|&v| blend_factor(v, t)).sum::<f32>() <= limit
        })
        .unwrap_or(100) as f32
        / 100.0
}

#[derive(Clone, Copy)]
struct Kernel {
    taps: [f32; MAX_TAPS],
    half: usize,
    border: usize,
    inner: usize,
}

impl Kernel {
    fn new(sigma: f32) -> Self {
        let half = match sigma {
            s if s < 0.6 => 1,
            s if s <= 0.84 => 2,
            s if s <= 1.15 => 3,
            s if s <= 1.5 => 4,
            _ => 6,
        };
        let mut taps = [0f32; MAX_TAPS];
        for (k, tap) in taps.iter_mut().take(2 * half + 1).enumerate() {
            let i = k as f32 - half as f32;
            *tap = (-(i * i) / (2.0 * sigma * sigma)).exp();
        }
        let total: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= total);
        let border = if half <= 3 { 5 } else { 8 };
        Self {
            taps,
            half,
            border,
            inner: TILE - 2 * border,
        }
    }
}

fn stop_floor(luma: f32, blend: f32) -> f32 {
    ((luma - PEDESTAL) * 0.5 + PEDESTAL * STOP_PEDESTAL) * blend
}

fn deconvolve_cpu(planes: &Planes, kernel: &Kernel) -> Vec<f32> {
    match kernel.half {
        1 => deconvolve_tiles::<1>(planes, kernel),
        2 => deconvolve_tiles::<2>(planes, kernel),
        3 => deconvolve_tiles::<3>(planes, kernel),
        4 => deconvolve_tiles::<4>(planes, kernel),
        _ => deconvolve_tiles::<6>(planes, kernel),
    }
}

type Band = fn(&mut Block, &Planes, &Kernel, usize, &mut [f32]);

fn deconvolve_tiles<const H: usize>(planes: &Planes, kernel: &Kernel) -> Vec<f32> {
    let (w, h, inner) = (planes.width, planes.height, kernel.inner);
    let band = band_for::<H>();
    let mut stops = vec![0f32; w * h];
    stops
        .par_chunks_mut(w * inner)
        .enumerate()
        .for_each(|(index, rows)| band(&mut Block::default(), planes, kernel, index * inner, rows));
    stops
}

fn band_for<const H: usize>() -> Band {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        return |block, planes, kernel, y0, out| unsafe {
            deconvolve_band_avx2::<H>(block, planes, kernel, y0, out)
        };
    }
    deconvolve_band::<H>
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn deconvolve_band_avx2<const H: usize>(
    block: &mut Block,
    planes: &Planes,
    kernel: &Kernel,
    y0: usize,
    out: &mut [f32],
) {
    deconvolve_band::<H>(block, planes, kernel, y0, out);
}

#[inline(always)]
fn deconvolve_band<const H: usize>(
    block: &mut Block,
    planes: &Planes,
    kernel: &Kernel,
    y0: usize,
    out: &mut [f32],
) {
    for x0 in (0..planes.width).step_by(kernel.inner) {
        block.deconvolve::<H>(planes, kernel, x0, y0, out);
    }
}

struct Block {
    est: Vec<f32>,
    orig: Vec<f32>,
    floor: Vec<f32>,
    tmp: Vec<f32>,
    ratio: Vec<f32>,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            est: vec![0.0; TILE * TILE],
            orig: vec![0.0; TILE * TILE],
            floor: vec![0.0; TILE * TILE],
            tmp: vec![0.0; TILE * TILE],
            ratio: vec![0.0; TILE * TILE],
        }
    }
}

impl Block {
    #[inline(always)]
    fn deconvolve<const H: usize>(
        &mut self,
        planes: &Planes,
        kernel: &Kernel,
        x0: usize,
        y0: usize,
        out: &mut [f32],
    ) {
        let (w, h) = (planes.width, planes.height);
        let (border, inner) = (kernel.border, kernel.inner);
        let (cols, rows) = (inner.min(w - x0), inner.min(h - y0));
        let peak = (0..rows)
            .flat_map(|y| &planes.blend[(y0 + y) * w + x0..(y0 + y) * w + x0 + cols])
            .fold(0f32, |m, &b| m.max(b));
        if peak < SETTLED {
            return;
        }
        let at = |tx: usize, ty: usize| (y0 + ty - border) * w + x0 + tx - border;
        for ty in 0..TILE {
            let sy = (y0 + ty).saturating_sub(border).min(h - 1);
            for tx in 0..TILE {
                let sx = (x0 + tx).saturating_sub(border).min(w - 1);
                let i = ty * TILE + tx;
                self.orig[i] = planes.luma[sy * w + sx];
                let inside =
                    (border..border + cols).contains(&tx) && (border..border + rows).contains(&ty);
                self.floor[i] = if inside {
                    let p = at(tx, ty);
                    stop_floor(planes.luma[p], planes.blend[p])
                } else {
                    f32::NEG_INFINITY
                };
            }
        }
        self.est.copy_from_slice(&self.orig);
        let taps = &kernel.taps;
        for iteration in 0..ITERATIONS {
            row_blur::<H>(&self.est, &mut self.tmp, taps);
            for (y, (ratio, orig)) in self
                .ratio
                .as_chunks_mut::<TILE>()
                .0
                .iter_mut()
                .zip(self.orig.as_chunks::<TILE>().0)
                .enumerate()
            {
                let blurred = col_blur::<H>(&self.tmp, y, taps);
                for x in 0..TILE {
                    ratio[x] = orig[x] / blurred[x].max(1e-6);
                }
            }
            row_blur::<H>(&self.ratio, &mut self.tmp, taps);
            let mut below = false;
            for (y, (est, floor)) in self
                .est
                .as_chunks_mut::<TILE>()
                .0
                .iter_mut()
                .zip(self.floor.as_chunks::<TILE>().0)
                .enumerate()
            {
                let blurred = col_blur::<H>(&self.tmp, y, taps);
                for x in 0..TILE {
                    est[x] *= blurred[x];
                    below |= est[x] < floor[x];
                }
            }
            if iteration + 1 < ITERATIONS && below {
                break;
            }
        }
        for ty in border..border + rows {
            for tx in border..border + cols {
                let p = at(tx, ty);
                let (luma, blend) = (planes.luma[p], planes.blend[p]);
                let sharpened = luma + blend * (self.est[ty * TILE + tx] - luma);
                out[(ty - border) * w + x0 + tx - border] = (sharpened / luma).log2();
            }
        }
    }
}

#[inline(always)]
fn row_blur<const H: usize>(src: &[f32], dst: &mut [f32], taps: &[f32; MAX_TAPS]) {
    for (row, out) in src
        .as_chunks::<TILE>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<TILE>().0)
    {
        let mut padded = [0f32; TILE + MAX_TAPS];
        padded[..H].fill(row[0]);
        padded[H..H + TILE].copy_from_slice(row);
        padded[H + TILE..2 * H + TILE].fill(row[TILE - 1]);
        for x in 0..TILE {
            out[x] = taps[H] * padded[x + H];
        }
        for (k, &tap) in taps.iter().enumerate().take(H) {
            for x in 0..TILE {
                out[x] += tap * (padded[x + k] + padded[x + 2 * H - k]);
            }
        }
    }
}

#[inline(always)]
fn col_blur<const H: usize>(src: &[f32], y: usize, taps: &[f32; MAX_TAPS]) -> [f32; TILE] {
    let rows = src.as_chunks::<TILE>().0;
    let at = |k: usize| &rows[(y + k).saturating_sub(H).min(TILE - 1)];
    let mut sum = [0f32; TILE];
    let center = at(H);
    for x in 0..TILE {
        sum[x] = taps[H] * center[x];
    }
    for (k, &tap) in taps.iter().enumerate().take(H) {
        let (a, b) = (at(k), at(2 * H - k));
        for x in 0..TILE {
            sum[x] += tap * (a[x] + b[x]);
        }
    }
    sum
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    dims: [u32; 4],
    tile: [u32; 4],
    band: [u32; 4],
    taps: [[f32; 4]; MAX_TAPS + 4],
}

struct Kernels {
    layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::ComputePipeline; HALVES.len()],
}

type Built = (Arc<wgpu::Device>, Result<Kernels, String>);

static KERNELS: Mutex<Option<Built>> = Mutex::new(None);

impl Kernels {
    fn new(device: &wgpu::Device) -> Self {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Capture Sharpening BGL"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, storage(true)),
                entry(2, storage(true)),
                entry(3, storage(false)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Capture Sharpening Layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let checks = wgpu::ShaderRuntimeChecks {
            force_loop_bounding: false,
            ..wgpu::ShaderRuntimeChecks::checked()
        };
        let module = unsafe {
            device.create_shader_module_trusted(
                wgpu::ShaderModuleDescriptor {
                    label: Some("Capture Sharpening Shader"),
                    source: wgpu::ShaderSource::Wgsl(SHADER.into()),
                },
                checks,
            )
        };
        let pipelines = HALVES.map(|half| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("deconvolve"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("deconvolve"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("HALF", half as f64)],
                    zero_initialize_workgroup_memory: false,
                },
                cache: None,
            })
        });
        Self { layout, pipelines }
    }
}

fn with_kernels<T>(device: &Arc<wgpu::Device>, f: impl FnOnce(&Kernels) -> Result<T>) -> Result<T> {
    let mut guard = KERNELS.lock().unwrap_or_else(|e| e.into_inner());
    if guard
        .as_ref()
        .is_some_and(|(owner, _)| !Arc::ptr_eq(owner, device))
    {
        *guard = None;
    }
    let (_, kernels) = guard.get_or_insert_with(|| {
        let kernels = scoped(device, || Ok(Kernels::new(device)));
        (Arc::clone(device), kernels.map_err(|e| e.to_string()))
    });
    f(kernels.as_ref().map_err(|e| anyhow!("{}", e))?)
}

pub fn forget() {
    *KERNELS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn warm(device: &Arc<wgpu::Device>) -> Result<()> {
    with_kernels(device, |_| Ok(()))
}

struct Slot {
    luma: wgpu::Buffer,
    blend: wgpu::Buffer,
    output: wgpu::Buffer,
    staging: wgpu::Buffer,
}

fn deconvolve_gpu(
    kernels: &Kernels,
    context: &DecodeGpu,
    planes: &Planes,
    kernel: &Kernel,
) -> Result<Vec<f32>> {
    let device = &*context.device;
    let queue = &*context.queue;
    let (w, h) = (planes.width, planes.height);
    let (border, inner) = (kernel.border, kernel.inner);
    let band_blocks = (BAND_FLOATS / (w * inner)).max(1);
    let band_rows = band_blocks * inner;
    let input_rows = band_rows + 2 * border;
    let binding_limit = context
        .limits
        .max_storage_buffer_binding_size
        .min(context.limits.max_buffer_size);
    if (input_rows * w * 4) as u64 > binding_limit {
        return Err(anyhow!("Image too wide for GPU capture sharpening"));
    }

    let input_usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    let (input_bytes, band_bytes) = ((input_rows * w * 4) as u64, (band_rows * w * 4) as u64);
    let slots: [Slot; 2] = std::array::from_fn(|_| Slot {
        luma: storage(device, "Capture Luma", input_bytes, input_usage),
        blend: storage(device, "Capture Blend", input_bytes, input_usage),
        output: storage(
            device,
            "Capture Stops",
            band_bytes,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        ),
        staging: storage(
            device,
            "Capture Readback",
            band_bytes,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        ),
    });
    let mut taps = [[0f32; 4]; MAX_TAPS + 4];
    for (slot, &tap) in taps[2..]
        .iter_mut()
        .zip(&kernel.taps[..2 * kernel.half + 1])
    {
        slot[0] = tap;
    }
    let pipeline = &kernels.pipelines[HALVES
        .iter()
        .position(|&half| half == kernel.half)
        .unwrap_or(HALVES.len() - 1)];

    let mut stops = vec![0f32; w * h];
    let mut pending: Option<(&Slot, &mut [f32], Option<wgpu::SubmissionIndex>)> = None;
    for (band, out) in stops.chunks_mut(band_rows * w).enumerate() {
        let slot = &slots[band % 2];
        let out_top = band * band_rows;
        let out_rows = out.len() / w;
        let top = out_top.saturating_sub(border);
        let bottom = (out_top + out_rows + border).min(h);
        upload(
            queue,
            &slot.luma,
            0,
            bytemuck::cast_slice(&planes.luma[top * w..bottom * w]),
        )?;
        upload(
            queue,
            &slot.blend,
            0,
            bytemuck::cast_slice(&planes.blend[top * w..bottom * w]),
        )?;
        let params = Params {
            dims: [w as u32, h as u32, top as u32, out_top as u32],
            tile: [border as u32, inner as u32, kernel.half as u32, ITERATIONS],
            band: [out_rows as u32, 0, 0, 0],
            taps,
        };
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Capture Params"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Capture Sharpening BG"),
            layout: &kernels.layout,
            entries: &[
                whole(0, &uniform),
                whole(1, &slot.luma),
                whole(2, &slot.blend),
                whole(3, &slot.output),
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Capture Sharpening Encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(w.div_ceil(inner) as u32, out_rows.div_ceil(inner) as u32, 1);
        }
        encoder.copy_buffer_to_buffer(&slot.output, 0, &slot.staging, 0, (out.len() * 4) as u64);
        let submission = queue.submit(Some(encoder.finish()));
        release((uniform, bind_group));
        if let Some((slot, out, submission)) = pending.replace((slot, out, submission)) {
            read_stops(device, &slot.staging, out, submission)?;
        }
    }
    if let Some((slot, out, submission)) = pending {
        read_stops(device, &slot.staging, out, submission)?;
    }
    release(slots);
    Ok(stops)
}

fn read_stops(
    device: &wgpu::Device,
    staging: &wgpu::Buffer,
    out: &mut [f32],
    submission: Option<wgpu::SubmissionIndex>,
) -> Result<()> {
    let slice = staging.slice(..(out.len() * 4) as u64);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(Duration::from_secs(60)),
        })
        .map_err(|e| anyhow!("Capture sharpening poll failed: {}", e))?;
    rx.recv()?
        .map_err(|e| anyhow!("Capture sharpening readback failed: {}", e))?;
    {
        let mapped = slice
            .get_mapped_range()
            .map_err(|e| anyhow!("Capture sharpening map range failed: {}", e))?;
        let target: &mut [u8] = bytemuck::cast_slice_mut(out);
        target.copy_from_slice(&mapped);
    }
    staging.unmap();
    Ok(())
}
