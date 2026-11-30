use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, Result};
use image::Rgb32FImage;
use rawler::cfa::CFALayout;
use rawler::imgop::{Dim2, Point, Rect};
use rawler::rawimage::{RawImage, RawPhotometricInterpretation};
use rawler::RawImageData;
use rayon::prelude::*;
use wgpu::util::DeviceExt;

use crate::decode::develop::{finish_rgb, release, storage, upload, whole, Finish};
use crate::decode::gpu_fallback::{on_gpu, scoped, Load};
use crate::render::gpu::context::DecodeGpu;

mod cpu;

const SHADER: &str = include_str!("../shaders/demosaic.wgsl");
const WORKGROUP: u32 = 8;
const TILE_BUDGET: u64 = 320 << 20;
const MAX_TILE: u32 = 2048;
const RAW_ROW_SLACK: usize = 8;
const BLUR_FLOOR: f32 = 1000.0 / 65535.0;
const BLUR_CLIP: f32 = 0.98;
const BLUR_LONE_RATIO: f32 = 4.0;
const PEDESTAL_SIGMAS: f32 = 6.0;
const MIN_SHADOW_SAMPLES: u64 = 4096;
const NOISE_BINS: usize = 4096;
const NOISE_RANGE: f32 = 0.05;
const HALF_NORMAL_MEDIAN: f32 = 0.6745;

const BAYER_STAGES: &[&str] = &[
    "unpack",
    "rcd_vh",
    "rcd_green",
    "rcd_debias_h",
    "rcd_debias_v",
    "rb_prepare",
    "rb_stats",
    "rb_coef",
    "rb_average",
    "rb_tentative",
    "rb_residual",
    "rb_smooth",
];
const RUN: u32 = 4;
const PAIR: u32 = 2;

fn span(stage: &str) -> (u32, u32) {
    match stage {
        "rb_coef" => (1, PAIR),
        "rb_tentative" | "rb_out" => (1, RUN),
        _ => (1, 1),
    }
}

const MARKESTEIJN_STAGES: &[&str] = &[
    "unpack",
    "xt_minmax",
    "xt_green",
    "xt_solitary_0",
    "xt_redblue_0",
    "xt_greens_0",
    "xt_recalc_0",
    "xt_commit_0",
    "xt_solitary_4",
    "xt_redblue_4",
    "xt_greens_4",
    "xt_recalc_4",
    "xt_commit_4",
    "xt_solitary_4",
    "xt_redblue_4",
    "xt_greens_4",
    "xt_drv",
    "xt_homo",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pattern {
    Bayer,
    XTrans,
}

impl Pattern {
    fn period(self) -> usize {
        match self {
            Pattern::Bayer => 2,
            Pattern::XTrans => 6,
        }
    }

    fn margin(self) -> u32 {
        match self {
            Pattern::Bayer => 40,
            Pattern::XTrans => 32,
        }
    }

    fn texel_bytes(self) -> [u64; 5] {
        match self {
            Pattern::Bayer => [4, 8, 160, 4, 0],
            Pattern::XTrans => [4, 8, 128, 32, 4],
        }
    }

    fn stages(self) -> &'static [&'static str] {
        match self {
            Pattern::Bayer => BAYER_STAGES,
            Pattern::XTrans => MARKESTEIJN_STAGES,
        }
    }

    fn output(self) -> &'static str {
        match self {
            Pattern::Bayer => "rb_out",
            Pattern::XTrans => "xt_out",
        }
    }

    fn bin(self) -> usize {
        match self {
            Pattern::Bayer => 4,
            Pattern::XTrans => 3,
        }
    }
}

type Hexagons = [[[[i32; 2]; 8]; 3]; 3];

pub struct Mosaic<'a> {
    data: &'a RawImageData,
    stride: usize,
    domain: Rect,
    pattern: Pattern,
    colors: [[u8; 6]; 6],
    hex: Hexagons,
    solitary: [usize; 2],
    black: [f32; 4],
    scale: f32,
    wb: [f32; 3],
    noise: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    tile: [i32; 4],
    inner: [i32; 4],
    domain: [i32; 4],
    strides: [u32; 4],
    pattern: [i32; 4],
    black: [f32; 4],
    wb: [f32; 4],
    lift: [f32; 4],
    colors: [[u32; 4]; 9],
    hex: [[i32; 4]; 36],
}

fn markesteijn_hexagons(colors: &[[u8; 6]; 6]) -> Option<(Hexagons, [usize; 2])> {
    const ORTH: [i32; 12] = [1, 0, 0, 1, -1, 0, 0, -1, 1, 0, 0, 1];
    const PATT: [[i32; 16]; 2] = [
        [0, 1, 0, -1, 2, 0, -1, 0, 1, 1, 1, -1, 0, 0, 0, 0],
        [0, 1, 0, -2, 1, 0, -2, 0, 1, 1, -2, -2, 1, -1, -1, 1],
    ];
    let color = |row: i32, col: i32| colors[row.rem_euclid(6) as usize][col.rem_euclid(6) as usize];
    let mut hex: Hexagons = Default::default();
    let mut filled = [[false; 3]; 3];
    let mut solitary = None;
    for row in 0..3 {
        for col in 0..3 {
            let g = (color(row, col) == 1) as usize;
            let mut ng = 0;
            for d in (0..10).step_by(2) {
                if color(row + ORTH[d], col + ORTH[d + 2]) == 1 {
                    ng = 0;
                } else {
                    ng += 1;
                }
                if ng == 4 {
                    solitary = Some([row as usize, col as usize]);
                }
                if ng == g + 1 {
                    for c in 0..8 {
                        let v = ORTH[d] * PATT[g][c * 2] + ORTH[d + 1] * PATT[g][c * 2 + 1];
                        let h = ORTH[d + 2] * PATT[g][c * 2] + ORTH[d + 3] * PATT[g][c * 2 + 1];
                        hex[row as usize][col as usize][c ^ ((g * 2) & d)] = [h, v];
                    }
                    filled[row as usize][col as usize] = true;
                }
            }
        }
    }
    if !filled.iter().flatten().all(|&f| f) {
        return None;
    }
    Some((hex, solitary?))
}

struct Kernels {
    bind_layout: wgpu::BindGroupLayout,
    pipelines: HashMap<&'static str, wgpu::ComputePipeline>,
}

type Built = (Arc<wgpu::Device>, Result<Kernels, String>);

static KERNELS: Mutex<Option<Built>> = Mutex::new(None);

impl Kernels {
    fn new(device: &wgpu::Device) -> Self {
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let mut entries = vec![
            buffer(0, wgpu::BufferBindingType::Uniform),
            buffer(1, wgpu::BufferBindingType::Storage { read_only: true }),
        ];
        entries.extend((2..8).map(|binding| {
            buffer(
                binding,
                wgpu::BufferBindingType::Storage { read_only: false },
            )
        }));
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Demosaic BGL"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Demosaic Layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Demosaic Shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let mut pipelines = HashMap::new();
        for pattern in [Pattern::Bayer, Pattern::XTrans] {
            for entry in pattern.stages().iter().copied().chain([pattern.output()]) {
                pipelines.entry(entry).or_insert_with(|| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(entry),
                        layout: Some(&pipeline_layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
                });
            }
        }
        Self {
            bind_layout,
            pipelines,
        }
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

pub(crate) fn mosaic_domain(raw_image: &RawImage) -> Option<Rect> {
    active_domain(raw_image, 64)
}

pub(crate) fn active_domain(raw_image: &RawImage, min_size: usize) -> Option<Rect> {
    let domain = raw_image
        .active_area
        .unwrap_or(Rect::new(Point::zero(), raw_image.dim()));
    (domain.p.x + domain.d.w <= raw_image.width
        && domain.p.y + domain.d.h <= raw_image.height
        && domain.d.w >= min_size
        && domain.d.h >= min_size)
        .then_some(domain)
}

pub(crate) fn black_levels(raw_image: &RawImage) -> Option<[f32; 4]> {
    let black = &raw_image.blacklevel;
    if black.cpp != 1 || black.delta_h.iter().chain(&black.delta_v).any(|d| d.n != 0) {
        return None;
    }
    let area = Rect::new(Point::zero(), raw_image.dim());
    let levels: [f32; 4] = std::array::from_fn(|i| black.level(i / 2, i % 2, 0, area));
    (0..2 * black.height)
        .all(|row| {
            (0..2 * black.width)
                .all(|col| black.level(row, col, 0, area) == levels[(row & 1) * 2 + (col & 1)])
        })
        .then_some(levels)
}

pub(crate) fn white_level(raw_image: &RawImage) -> f32 {
    raw_image
        .whitelevel
        .0
        .first()
        .copied()
        .unwrap_or(u16::MAX as u32) as f32
}

pub fn forget() {
    *KERNELS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn warm(device: &Arc<wgpu::Device>) -> Result<()> {
    with_kernels(device, |_| Ok(()))
}

impl<'a> Mosaic<'a> {
    pub fn new(raw_image: &'a RawImage, wb: [f32; 3]) -> Option<Self> {
        let RawPhotometricInterpretation::Cfa(config) = &raw_image.photometric else {
            return None;
        };
        let len = match &raw_image.data {
            RawImageData::Integer(data) => data.len(),
            RawImageData::Float(data) => data.len(),
        };
        if raw_image.cpp != 1
            || config.layout != CFALayout::Rectangular
            || len < raw_image.width * raw_image.height
            || wb.iter().any(|c| !c.is_finite() || *c <= 0.0)
        {
            return None;
        }
        let pattern = match (config.cfa.width, config.cfa.height) {
            (2, 2) => Pattern::Bayer,
            (6, 6) => Pattern::XTrans,
            _ => return None,
        };
        let colors: [[u8; 6]; 6] =
            std::array::from_fn(|y| std::array::from_fn(|x| config.cfa.color_at(y, x) as u8));
        let counts = [0u8, 1, 2].map(|c| colors.iter().flatten().filter(|&&v| v == c).count());
        if colors.iter().flatten().any(|&c| c > 2) || counts.contains(&0) {
            return None;
        }
        let (hex, solitary) = match pattern {
            Pattern::Bayer => Default::default(),
            Pattern::XTrans if counts == [8, 20, 8] => markesteijn_hexagons(&colors)?,
            Pattern::XTrans => return None,
        };

        let domain = mosaic_domain(raw_image)?;
        let black = black_levels(raw_image)?;
        let white = white_level(raw_image);

        let mut mosaic = Self {
            data: &raw_image.data,
            stride: raw_image.width,
            domain,
            pattern,
            colors,
            hex,
            solitary,
            black,
            scale: 1.0 / (white - black[0]).max(1.0),
            wb,
            noise: 0.0,
        };
        mosaic.noise = mosaic.read_noise();
        Some(mosaic)
    }

    fn read_noise(&self) -> f32 {
        let Rect { p, d } = self.domain;
        let unit = NOISE_BINS as f32 / NOISE_RANGE;
        let hist = (p.y..p.y + d.h)
            .into_par_iter()
            .filter(|y| y & 2 == 0)
            .fold(
                || vec![0u64; NOISE_BINS],
                |mut hist, y| {
                    let line = y * self.stride;
                    let black = &self.black[(y & 1) * 2..(y & 1) * 2 + 2];
                    for x in p.x..p.x + d.w {
                        let below = (black[x & 1] - self.sample(line + x)) * self.scale;
                        if below > 0.0 {
                            hist[((below * unit) as usize).min(NOISE_BINS - 1)] += 1;
                        }
                    }
                    hist
                },
            )
            .reduce(
                || vec![0u64; NOISE_BINS],
                |mut a, b| {
                    a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
                    a
                },
            );
        let total: u64 = hist.iter().sum();
        if total < MIN_SHADOW_SAMPLES {
            return 0.0;
        }
        let mut seen = 0;
        let median = hist
            .iter()
            .position(|&n| {
                seen += n;
                2 * seen >= total
            })
            .unwrap_or(0);
        (median as f32 + 0.5) / unit / HALF_NORMAL_MEDIAN
    }

    pub fn floor(&self) -> [f32; 3] {
        let [r, g, b, _] = self.lift();
        [r, g, b]
    }

    fn lift(&self) -> [f32; 4] {
        let pedestal = PEDESTAL_SIGMAS * self.noise;
        [
            pedestal * self.wb[0],
            pedestal * self.wb[1],
            pedestal * self.wb[2],
            pedestal,
        ]
    }

    #[inline]
    pub(super) fn sample(&self, i: usize) -> f32 {
        match self.data {
            RawImageData::Integer(data) => data[i] as f32,
            RawImageData::Float(data) => data[i],
        }
    }

    fn sample_bytes(&self) -> usize {
        match self.data {
            RawImageData::Integer(_) => 2,
            RawImageData::Float(_) => 4,
        }
    }

    pub fn domain(&self) -> Rect {
        self.domain
    }

    pub fn blur_radius(&self) -> Option<f32> {
        let Rect { p, d } = self.domain;
        let (x0, x1) = (p.x + 3, (p.x + d.w).saturating_sub(3));
        let (y0, y1) = (p.y + 2, (p.y + d.h).saturating_sub(3));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let green = |y: usize, x: usize| self.colors[y % 6][x % 6] == 1;
        let value = |y: usize, x: usize| {
            (self.sample(y * self.stride + x) - self.black[(y & 1) * 2 + (x & 1)]) * self.scale
        };
        let unreliable = |(by, bx): (usize, usize), (py, px): (usize, usize), bright: f32| {
            let mut lone = true;
            for y in by - 2..=by + 2 {
                for x in bx - 2..=bx + 2 {
                    if !green(y, x) || (y, x) == (by, bx) || (y, x) == (py, px) {
                        continue;
                    }
                    let v = value(y, x);
                    if v >= BLUR_CLIP {
                        return true;
                    }
                    lone &= v * BLUR_LONE_RATIO < bright;
                }
            }
            lone
        };
        let ratio = (y0..y1)
            .into_par_iter()
            .map(|y| {
                let mut best = 1.0f32;
                for x in (x0..x1).filter(|&x| green(y, x)) {
                    let here = value(y, x);
                    for nx in [x - 1, x + 1].into_iter().filter(|&nx| green(y + 1, nx)) {
                        let there = value(y + 1, nx);
                        let (bright, dim, at, other) = if here > there {
                            (here, there, (y, x), (y + 1, nx))
                        } else {
                            (there, here, (y + 1, nx), (y, x))
                        };
                        if dim > BLUR_FLOOR
                            && bright < BLUR_CLIP
                            && bright > best * dim
                            && !unreliable(at, other, bright)
                        {
                            best = bright / dim;
                        }
                    }
                }
                best
            })
            .reduce(|| 1.0, f32::max);
        (ratio > 1.0).then(|| (1.0 / ratio.ln()).sqrt())
    }

    pub fn bin(&self) -> (Vec<[f32; 3]>, Dim2) {
        let size = self.pattern.bin();
        let align = |start: usize, solitary: usize| match self.pattern {
            Pattern::Bayer => start,
            Pattern::XTrans => start + (solitary + 2 + 3 - start % 3) % 3,
        };
        let x0 = align(self.domain.p.x, self.solitary[1]);
        let y0 = align(self.domain.p.y, self.solitary[0]);
        let width = (self.domain.p.x + self.domain.d.w - x0) / size;
        let height = (self.domain.p.y + self.domain.d.h - y0) / size;

        let gain: [[(usize, f32, f32); 6]; 6] = std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                let c = self.colors[y][x] as usize;
                (
                    c,
                    self.black[(y & 1) * 2 + (x & 1)],
                    self.scale * self.wb[c],
                )
            })
        });
        let mut counts = [0f32; 3];
        for y in 0..size {
            for x in 0..size {
                counts[gain[(y0 + y) % 6][(x0 + x) % 6].0] += 1.0;
            }
        }
        let norm = counts.map(|n| 1.0 / n);

        let mut out = vec![[0.0f32; 3]; width * height];
        out.par_chunks_exact_mut(width)
            .enumerate()
            .for_each(|(by, row)| {
                let top = y0 + by * size;
                for (bx, px) in row.iter_mut().enumerate() {
                    let left = x0 + bx * size;
                    let mut sum = [0.0f32; 3];
                    for y in top..top + size {
                        let line = y * self.stride;
                        let lut = &gain[y % 6];
                        for x in left..left + size {
                            let (c, black, mul) = lut[x % 6];
                            sum[c] += (self.sample(line + x) - black) * mul;
                        }
                    }
                    *px = std::array::from_fn(|c| sum[c] * norm[c]);
                }
            });
        (out, Dim2::new(width, height))
    }

    pub fn develop(
        &self,
        crop: Rect,
        finish: &Finish,
        check_cancel: impl Fn() -> Result<()>,
    ) -> Result<Rgb32FImage> {
        let started = Instant::now();
        let load = Load {
            pixels: crop.d.w * crop.d.h,
            demosaic: true,
        };
        let gpu = on_gpu(load, |context| {
            with_kernels(&context.device, |kernels| {
                self.run(kernels, context, crop, finish)
            })
        });
        let (processor, image) = match gpu {
            Some(image) => ("GPU", image),
            None => {
                let demosaiced = self.demosaic(crop);
                check_cancel()?;
                let (width, height) = (crop.d.w as u32, crop.d.h as u32);
                ("CPU", finish_rgb(&demosaiced, width, height, finish))
            }
        };
        log::info!(
            "{} develop of {}x{} took {:?}",
            processor,
            crop.d.w,
            crop.d.h,
            started.elapsed()
        );
        Ok(image)
    }

    fn params(&self) -> Params {
        let mut colors = [[0u32; 4]; 9];
        for i in 0..36 {
            colors[i / 4][i % 4] = self.colors[i / 6][i % 6] as u32;
        }
        let mut hex = [[0i32; 4]; 36];
        for (row, hex_row) in self.hex.iter().enumerate() {
            for (col, offsets) in hex_row.iter().enumerate() {
                for (k, &[dx, dy]) in offsets.iter().enumerate() {
                    let e = (row * 3 + col) * 8 + k;
                    hex[e / 2][(e % 2) * 2] = dx;
                    hex[e / 2][(e % 2) * 2 + 1] = dy;
                }
            }
        }
        Params {
            tile: [0; 4],
            inner: [0; 4],
            domain: [
                self.domain.p.x as i32,
                self.domain.p.y as i32,
                (self.domain.p.x + self.domain.d.w) as i32,
                (self.domain.p.y + self.domain.d.h) as i32,
            ],
            strides: [0; 4],
            pattern: [
                self.pattern.period() as i32,
                self.solitary[1] as i32,
                self.solitary[0] as i32,
                (self.sample_bytes() == 4) as i32,
            ],
            black: self.black,
            wb: [self.wb[0], self.wb[1], self.wb[2], self.scale],
            lift: self.lift(),
            colors,
            hex,
        }
    }

    fn run(
        &self,
        kernels: &Kernels,
        context: &DecodeGpu,
        crop: Rect,
        finish: &Finish,
    ) -> Result<Rgb32FImage> {
        let device = &*context.device;
        let queue = &*context.queue;
        let limits = &context.limits;
        let binding_limit = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let alignment = limits.min_storage_buffer_offset_alignment.max(4) as usize;

        let pattern = self.pattern;
        let margin = pattern.margin();
        let texel = pattern.texel_bytes();
        let largest = texel.iter().copied().max().unwrap_or(4);
        let total: u64 = texel.iter().sum();
        let texels = (binding_limit / largest).min(TILE_BUDGET / total);
        let side = ((texels as f64).sqrt() as u32).min(MAX_TILE) / WORKGROUP * WORKGROUP;

        let (crop_w, crop_h) = (crop.d.w as u32, crop.d.h as u32);
        let inner_w = side.saturating_sub(2 * margin).min(crop_w);
        let inner_h = side.saturating_sub(2 * margin).min(crop_h);
        if inner_w < 16 || inner_h < 16 {
            return Err(anyhow!("GPU limits too small for demosaicing"));
        }
        let tile_texels = (inner_w + 2 * margin) as u64 * (inner_h + 2 * margin) as u64;

        let scratch: Vec<wgpu::Buffer> = texel
            .iter()
            .map(|bytes| {
                storage(
                    device,
                    "Demosaic Scratch",
                    tile_texels * bytes,
                    wgpu::BufferUsages::STORAGE,
                )
            })
            .collect();
        let cam = storage(
            device,
            "Demosaic Camera",
            crop_w as u64 * crop_h as u64 * 12,
            wgpu::BufferUsages::STORAGE,
        );

        let first_row = self.domain.p.y;
        let rows = first_row * self.stride..(first_row + self.domain.d.h) * self.stride;
        let raw_data: &[u8] = match self.data {
            RawImageData::Integer(data) => bytemuck::cast_slice(&data[rows]),
            RawImageData::Float(data) => bytemuck::cast_slice(&data[rows]),
        };
        let bytes = self.sample_bytes();
        let raw_bytes = raw_data.len().div_ceil(4) * 4;
        let raw = storage(
            device,
            "Demosaic Raw",
            raw_bytes as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let mut uploaded = 0;

        let base = self.params();
        for y0 in (0..crop_h).step_by(inner_h as usize) {
            let rows = inner_h.min(crop_h - y0);
            let top = (crop.p.y as u32 + y0) as i32 - margin as i32;
            let row_lo = (top - RAW_ROW_SLACK as i32).max(first_row as i32) as usize - first_row;
            let row_hi = ((top + (rows + 2 * margin) as i32) as usize + RAW_ROW_SLACK)
                .min(first_row + self.domain.d.h)
                - first_row;
            let start = row_lo * self.stride * bytes / alignment * alignment;
            let end = ((row_hi * self.stride * bytes).div_ceil(4) * 4).min(raw_bytes);
            let raw_base = first_row * self.stride + start / bytes;
            if end > uploaded {
                upload(
                    queue,
                    &raw,
                    uploaded,
                    &raw_data[uploaded..end.min(raw_data.len())],
                )?;
                uploaded = end;
            }
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Demosaic Encoder"),
            });
            let mut x0 = 0;
            while x0 < crop_w {
                let cols = inner_w.min(crop_w - x0);
                let tile = [cols + 2 * margin, rows + 2 * margin];
                let origin = [(crop.p.x as u32 + x0) as i32 - margin as i32, top];

                let params = Params {
                    tile: [origin[0], origin[1], tile[0] as i32, tile[1] as i32],
                    inner: [margin as i32, margin as i32, cols as i32, rows as i32],
                    strides: [
                        self.stride as u32,
                        raw_base as u32,
                        crop_w,
                        (y0 * crop_w + x0) * 3,
                    ],
                    ..base
                };
                let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Demosaic Params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let mut entries = vec![
                    whole(0, &uniform),
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &raw,
                            offset: start as u64,
                            size: NonZeroU64::new((end - start) as u64),
                        }),
                    },
                ];
                entries.extend(
                    scratch
                        .iter()
                        .enumerate()
                        .map(|(i, b)| whole(2 + i as u32, b)),
                );
                entries.push(whole(7, &cam));
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Demosaic BG"),
                    layout: &kernels.bind_layout,
                    entries: &entries,
                });

                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_bind_group(0, &bind_group, &[]);
                for stage in pattern.stages() {
                    let (sx, sy) = span(stage);
                    pass.set_pipeline(&kernels.pipelines[stage]);
                    pass.dispatch_workgroups(
                        tile[0].div_ceil(WORKGROUP * sx),
                        tile[1].div_ceil(WORKGROUP * sy),
                        1,
                    );
                }
                let (sx, sy) = span(pattern.output());
                pass.set_pipeline(&kernels.pipelines[pattern.output()]);
                pass.dispatch_workgroups(
                    cols.div_ceil(WORKGROUP * sx),
                    rows.div_ceil(WORKGROUP * sy),
                    1,
                );
                drop(pass);
                x0 += cols;
            }
            queue.submit(Some(encoder.finish()));
        }
        drop(scratch);
        let encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Develop Encoder"),
        });
        let developed =
            crate::decode::develop::finish(context, encoder, &cam, crop_w, crop_h, finish);
        release((cam, raw));
        developed
    }
}
