use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::render::gpu::compute::{
    self, Bind, ComputeEncoder, Grid, Group, IMAGE_FORMAT, Out, Slot, Tex,
};
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::processor::read_buffer;
use crate::render::uniforms::{AllAdjustments, MAX_MASKS};

const LEVELS: usize = 5;
const HIST: usize = 1024;
const HIST_ZERO: f64 = 768.0;
const HIST_STEPS: f64 = 16.0;
const EXACT_ZERO: usize = 64;
const MIN_POWER: f32 = 1e-12;
const FLOOR_BINS: usize = 20;
const FLOOR_SUBS: usize = 32;
const FLOOR_MIN_BLOCKS: u64 = 40;
const FLOOR_MIN_SELECTED: u64 = 8;
const FLOOR_MAX_WEIGHT: u64 = 2000;
const FLOOR_CLIP: f64 = 3.0;
const FLOOR_RANGE: (f32, f32) = (2e-4, 0.05);
const DEFAULT_FLOOR: f32 = 2e-3;
const SELECT_SHARE: f64 = 0.1;
const MIN_SELECTED: u32 = 64;
const MIN_BLOCKS: u32 = 256;
const MIN_LEVEL_SIDE: u32 = 32;
const MAD_SCALE: f32 = 1.4826 * 1.25;
const LF_CLIP: f32 = 1.1;
const FIRST_DECAY: f32 = 0.85;
const DECAY_FLOOR: f32 = 0.6;
const DECAY_SLACK: f32 = 1.05;
const HARD_THRESHOLD: f32 = 3.2;
const HF_BOOST: f32 = 2.5;
const TABLE: usize = 40;
const BAND: u32 = 64;
const LANES: u32 = 16;
const SMALL_TILE: (u32, u32) = (16, 8);
const GUIDE_LEVELS: std::ops::Range<usize> = 0..5;
const GUIDE_EPS: f32 = 1.0;
const FLAT_LEVEL: f32 = 3.0;
const SRGB: u32 = 1;
const MASKED: u32 = 2;
const RESID: u32 = 4;
const SHIFT: u32 = 8;
const PLANE: u32 = 16;
const REFINE: u32 = 32;
const REFINE_LIST: u64 = 16;
const DA_RUN: u32 = 8;
const DA_ITEMS: u32 = 4;
const DA_CHUNK: u32 = 1 << 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    grid: Grid,
    tune: [f32; 4],
    amount: [f32; 4],
    level: [u32; 4],
    masks: [[f32; 4]; MAX_MASKS / 2],
}

pub struct NoiseProfile {
    floor: f32,
    levels: usize,
    tables: Vec<[f32; 4]>,
}

impl NoiseProfile {
    pub fn usable(&self) -> bool {
        self.levels > 0
    }

    fn guide(&self, level: usize) -> f32 {
        let base = level * TABLE + 16;
        let power = (1..64)
            .map(|k| self.tables[base + k / 4][k % 4])
            .sum::<f32>()
            / 63.0;
        GUIDE_EPS * GUIDE_EPS * power.max(MIN_POWER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Denoise {
    luma: f32,
    color: f32,
    masks: [[f32; 2]; MAX_MASKS],
    count: u32,
}

fn level_sizes(size: (u32, u32), levels: usize) -> Vec<(u32, u32)> {
    std::iter::successors(Some(size), |s| Some((s.0.div_ceil(2), s.1.div_ceil(2))))
        .take(levels)
        .collect()
}

fn blocks(size: (u32, u32)) -> (u32, u32) {
    (size.0 / 8, size.1 / 8)
}

fn bin_value(bin: usize, offset: f64) -> f64 {
    ((bin as f64 + offset - HIST_ZERO) / HIST_STEPS).exp2()
}

fn quantile(hist: &[u32], rank: u64) -> f64 {
    let mut seen = 0u64;
    for (bin, &count) in hist.iter().enumerate() {
        let count = count as u64;
        if seen + count > rank {
            return bin_value(bin, ((rank - seen) as f64 + 0.5) / count as f64);
        }
        seen += count;
    }
    0.0
}

fn total(hist: &[u32]) -> u64 {
    hist.iter().map(|&n| n as u64).sum()
}

fn fit_floor(hist: &[u32]) -> f32 {
    let (energies, means) = hist.split_at(FLOOR_BINS * HIST);
    let mut normal = [0.0f64; 5];
    let mut rows = 0;
    for bin in 0..FLOOR_BINS {
        let energy = &energies[bin * HIST..(bin + 1) * HIST];
        let n = total(energy);
        if n < FLOOR_MIN_BLOCKS {
            continue;
        }
        let selected = ((n as f64 * SELECT_SHARE) as u64).max(FLOOR_MIN_SELECTED);
        let v = quantile(energy, (selected - 1) / 2);
        let subs = &means[bin * FLOOR_SUBS..(bin + 1) * FLOOR_SUBS];
        let rank = (n - 1) / 2;
        let mut seen = 0u64;
        let mut position = bin as f64;
        for (sub, &count) in subs.iter().enumerate() {
            let count = count as u64;
            if seen + count > rank {
                let within = ((rank - seen) as f64 + 0.5) / count as f64;
                position += (sub as f64 + within) / FLOOR_SUBS as f64;
                break;
            }
            seen += count;
        }
        let m = 10f64.powf(position / 5.0 - 4.0);
        if v <= 0.0 || m < FLOOR_CLIP * v.sqrt() {
            continue;
        }
        let w = (n.min(FLOOR_MAX_WEIGHT) as f64).sqrt();
        let (a0, a1) = (m * w / v, w / v);
        normal[0] += a0 * a0;
        normal[1] += a0 * a1;
        normal[2] += a1 * a1;
        normal[3] += a0 * w;
        normal[4] += a1 * w;
        rows += 1;
    }
    let det = normal[0] * normal[2] - normal[1] * normal[1];
    if rows < 2 || det.abs() <= f64::EPSILON * normal[0] * normal[2] {
        return DEFAULT_FLOOR;
    }
    let a = ((normal[3] * normal[2] - normal[1] * normal[4]) / det).max(1e-12);
    let b = ((normal[0] * normal[4] - normal[1] * normal[3]) / det).max(0.0);
    ((b / a) as f32).clamp(FLOOR_RANGE.0, FLOOR_RANGE.1)
}

fn radius(k: usize) -> usize {
    k / 8 + k % 8
}

fn mid_rms(s: &[f32; 64]) -> f32 {
    let (sum, n) = (0..64)
        .filter(|&k| (3..=9).contains(&radius(k)))
        .fold((0.0, 0.0), |(sum, n), k| (sum + s[k] * s[k], n + 1.0));
    (sum / n).sqrt()
}

fn sigmas(hist: &[u32]) -> [f32; 64] {
    let mut s = [0.0f32; 64];
    for (k, value) in s.iter_mut().enumerate() {
        let coef = &hist[k * HIST..(k + 1) * HIST];
        let zeros = total(&coef[..EXACT_ZERO]);
        let n = total(coef) - zeros;
        if n > 0 {
            *value = quantile(coef, zeros + (n - 1) / 2) as f32 * MAD_SCALE;
        }
    }
    let cap = LF_CLIP * s[18].max(s[3]).max(s[24]);
    for k in [1, 8, 9, 2, 16] {
        s[k] = s[k].min(cap);
    }
    s
}

fn tables(sigma: &[Vec<[f32; 64]>; 3]) -> Vec<[f32; 4]> {
    let mut out = vec![[0.0f32; 4]; 3 * LEVELS * TABLE];
    for (channel, levels) in sigma.iter().enumerate() {
        for (level, s) in levels.iter().enumerate() {
            let base = (channel * LEVELS + level) * TABLE;
            for (k, &sk) in s.iter().enumerate() {
                let reach = ((k / 8).max(k % 8) as f32 - 4.0) / 3.0;
                let lambda = HARD_THRESHOLD + HF_BOOST * reach.clamp(0.0, 1.0);
                out[base + k / 4][k % 4] = (lambda * sk).powi(2);
                out[base + 16 + k / 4][k % 4] = sk * sk;
            }
            for k in 0..16 {
                let (y, x) = (k / 4, k % 4);
                let power = [0, 1, 8, 9]
                    .iter()
                    .map(|o| s[y * 16 + x * 2 + o].powi(2))
                    .sum::<f32>()
                    / 4.0;
                let reach = (y.max(x) as f32 - 2.0) / 1.5;
                let lambda = HARD_THRESHOLD + HF_BOOST * reach.clamp(0.0, 1.0);
                out[base + 32 + y][x] = lambda * lambda * power;
                out[base + 36 + y][x] = power;
            }
        }
    }
    out
}

fn histogram(
    context: &GpuContext,
    len: usize,
    build: impl FnOnce(&mut ComputeEncoder, &wgpu::Buffer),
) -> Result<Vec<u32>, String> {
    let bytes = (len * 4) as u64;
    let readback = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Denoise Readback"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let scratch = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Denoise Histogram"),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    compute::encode(context, |enc| {
        build(enc, &scratch);
        enc.encoder
            .copy_buffer_to_buffer(&scratch, 0, &readback, 0, bytes);
    })?;
    read_buffer(context, &readback, |bytes| {
        bytemuck::cast_slice(bytes).to_vec()
    })
}

fn pyramid(
    enc: &mut ComputeEncoder,
    source: &wgpu::TextureView,
    sizes: &[(u32, u32)],
    flags: u32,
    floor: f32,
) -> Vec<Tex> {
    let mut levels: Vec<Tex> = Vec::with_capacity(sizes.len());
    for (level, &size) in sizes.iter().enumerate() {
        let format = if level == 0 {
            IMAGE_FORMAT
        } else {
            wgpu::TextureFormat::Rgba32Float
        };
        let out = enc.texture("Denoise Level", size, format);
        let (entry, input, src) = match levels.last() {
            Some(finer) => ("dn_down", &finer.view, sizes[level - 1]),
            None => ("dn_stab", source, size),
        };
        let params = Params {
            grid: Grid {
                flags,
                ..Grid::new(size).with_src(src)
            },
            tune: [floor, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        enc.run(
            Group::Denoise,
            entry,
            &params,
            size,
            &[input],
            if level == 0 {
                Out::F16(&out.view)
            } else {
                Out::F32(&out.view)
            },
            Bind::default(),
        );
        levels.push(out);
    }
    levels
}

pub fn estimate(
    context: &GpuContext,
    source: &wgpu::TextureView,
    size: (u32, u32),
    is_raw: bool,
) -> Result<NoiseProfile, String> {
    let flags = if is_raw { 0 } else { SRGB };
    let sizes: Vec<(u32, u32)> = level_sizes(size, LEVELS)
        .into_iter()
        .take_while(|&s| blocks(s).0 * blocks(s).1 >= MIN_BLOCKS)
        .collect();
    if sizes.is_empty() {
        return Ok(NoiseProfile {
            floor: DEFAULT_FLOOR,
            levels: 0,
            tables: Vec::new(),
        });
    }
    let levels = sizes
        .iter()
        .position(|s| s.0.min(s.1) < MIN_LEVEL_SIDE)
        .map_or(sizes.len(), |level| level + 1);

    let block_groups = |size: (u32, u32)| {
        let (w, h) = blocks(size);
        (w.div_ceil(LANES), h)
    };
    let floor_hist = histogram(context, FLOOR_BINS * (HIST + FLOOR_SUBS), |enc, scratch| {
        let params = Params {
            grid: Grid {
                flags,
                ..Grid::new(blocks(size))
            },
            ..Default::default()
        };
        enc.run(
            Group::Denoise,
            "dn_floor",
            &params,
            blocks(size),
            &[source],
            Out::None,
            Bind {
                scratch: Some(scratch),
                groups: Some(block_groups(size)),
                ..Default::default()
            },
        );
    })?;
    let floor = fit_floor(&floor_hist);

    let activity_at = sizes.len() * 3 * 64 * HIST;
    let select_at = activity_at + sizes.len() * 3 * HIST;
    let coefs = histogram(context, select_at + sizes.len() * 3, |enc, scratch| {
        let planes = pyramid(enc, source, &sizes, flags, floor);
        for (level, plane) in planes.iter().enumerate() {
            let (w, h) = blocks(sizes[level]);
            let n = w * h;
            let wanted = ((n as f64 * SELECT_SHARE) as u32).clamp(MIN_SELECTED, n);
            let activity = (activity_at + level * 3 * HIST) as u32;
            let select = (select_at + level * 3) as u32;
            let bind = Bind {
                scratch: Some(scratch),
                groups: Some(block_groups(sizes[level])),
                ..Default::default()
            };
            let run = |enc: &mut ComputeEncoder,
                       entry: &str,
                       dst: (u32, u32),
                       level: [u32; 4],
                       bind: Bind| {
                let params = Params {
                    grid: Grid::new(dst),
                    level,
                    ..Default::default()
                };
                enc.run(
                    Group::Denoise,
                    entry,
                    &params,
                    dst,
                    &[&plane.view],
                    Out::None,
                    bind,
                );
            };
            run(enc, "dn_activity", (w, h), [activity, 0, 0, 0], bind);
            run(
                enc,
                "dn_select",
                (3, 1),
                [activity, wanted, select, 0],
                Bind {
                    scratch: Some(scratch),
                    ..Default::default()
                },
            );
            run(
                enc,
                "dn_coefs",
                (w, h),
                [(level * 3 * 64 * HIST) as u32, select, 0, 0],
                bind,
            );
        }
    })?;

    let mut sigma: [Vec<[f32; 64]>; 3] = Default::default();
    for (channel, out) in sigma.iter_mut().enumerate() {
        for level in 0..levels {
            let mut s = sigmas(&coefs[(level * 3 + channel) * 64 * HIST..][..64 * HIST]);
            if channel == 0 && level >= 1 {
                let decay = if level == 1 {
                    FIRST_DECAY
                } else {
                    DECAY_FLOOR.max(mid_rms(&out[1]) / mid_rms(&out[0]) * DECAY_SLACK)
                };
                let limit = mid_rms(&out[level - 1]) * decay;
                let current = mid_rms(&s);
                if current > limit {
                    s.iter_mut().for_each(|v| *v *= limit / current);
                }
            }
            out.push(s);
        }
    }
    Ok(NoiseProfile {
        floor,
        levels,
        tables: tables(&sigma),
    })
}

fn sweep_groups(size: (u32, u32), stride: u32) -> (u32, u32) {
    (
        (size.0 + 1).div_ceil(stride * LANES - 6),
        size.1.div_ceil(BAND),
    )
}

fn sweep(
    enc: &mut ComputeEncoder,
    entry: &str,
    params: &Params,
    inputs: [&wgpu::TextureView; 3],
    data: &wgpu::Buffer,
    quincunx: bool,
) -> Tex {
    let size = (params.grid.dst[0], params.grid.dst[1]);
    let stride = if entry.ends_with('3') { 3 } else { 2 };
    let bind = Bind {
        data: Some(data),
        groups: Some(sweep_groups(size, stride)),
        ..Default::default()
    };
    let first = enc.texture("Denoise Plane", size, wgpu::TextureFormat::R32Float);
    enc.run(
        Group::Denoise,
        entry,
        params,
        size,
        &inputs,
        Out::R32(&first.view),
        bind,
    );
    if !quincunx {
        return first;
    }
    let out = enc.texture("Denoise Plane", size, wgpu::TextureFormat::R32Float);
    let shifted = Params {
        grid: Grid {
            flags: params.grid.flags | SHIFT,
            ..params.grid
        },
        ..*params
    };
    enc.run(
        Group::Denoise,
        entry,
        &shifted,
        size,
        &[inputs[0], inputs[1], inputs[2], &first.view],
        Out::R32(&out.view),
        bind,
    );
    out
}

fn da3d_items(size: (u32, u32), pass: u32) -> (u32, u32) {
    if pass == 0 {
        let cells = (size.0.div_ceil(16), size.1.div_ceil(16));
        return (cells.0 * cells.1.div_ceil(DA_RUN), DA_RUN);
    }
    let step = 16 >> pass;
    let (x, y) = (size.0.div_ceil(step), size.1.div_ceil(step));
    (x * y - x.div_ceil(2) * y.div_ceil(2), 1)
}

fn refine(
    enc: &mut ComputeEncoder,
    params: &Params,
    plane: &wgpu::TextureView,
    gain: &wgpu::TextureView,
    luma: &wgpu::TextureView,
    resid: Option<&wgpu::TextureView>,
    data: &wgpu::Buffer,
) -> Option<Tex> {
    let size = (params.grid.dst[0], params.grid.dst[1]);
    let pixels = size.0 as u64 * size.1 as u64;
    let acc = REFINE_LIST + size.0.div_ceil(4) as u64 * size.1.div_ceil(4) as u64;
    let bytes = (acc + 2 * pixels) * 4;
    let limits = enc.device.limits();
    if acc + 2 * pixels > u32::MAX as u64
        || bytes > limits.max_storage_buffer_binding_size
        || bytes > limits.max_buffer_size
    {
        return None;
    }
    let guide = enc.texture("Denoise Guide", size, wgpu::TextureFormat::R32Float);
    enc.run(
        Group::Denoise,
        "dn_guide0",
        &Params {
            grid: Grid {
                flags: if resid.is_some() { RESID } else { 0 },
                ..params.grid
            },
            ..*params
        },
        size,
        &[plane, plane, luma, plane, plane, resid.unwrap_or(plane)],
        Out::R32(&guide.view),
        Bind::default(),
    );
    let scratch = enc.scratch("Denoise Refine", bytes);
    let acc = acc as u32;
    for pass in 0..3u32 {
        let pass_params = Params {
            level: [0, pass, acc, 0],
            ..*params
        };
        if pass > 0 {
            let step = 16 >> pass;
            enc.run(
                Group::Denoise,
                "dn_da3d_pick",
                &pass_params,
                size,
                &[],
                Out::None,
                Bind {
                    scratch: Some(&scratch),
                    groups: Some((
                        size.0.div_ceil(step).div_ceil(8),
                        size.1.div_ceil(step).div_ceil(8),
                    )),
                    ..Default::default()
                },
            );
        }
        let (items, weight) = da3d_items(size, pass);
        let groups = items.div_ceil(DA_ITEMS);
        let chunk = DA_CHUNK / weight / DA_ITEMS;
        for first in (0..groups).step_by(chunk as usize) {
            enc.run(
                Group::Denoise,
                "dn_da3d",
                &Params {
                    level: [0, pass, acc, first],
                    ..*params
                },
                size,
                &[plane, gain, &guide.view],
                Out::None,
                Bind {
                    scratch: Some(&scratch),
                    data: Some(data),
                    groups: Some((chunk.min(groups - first), 1)),
                    ..Default::default()
                },
            );
        }
    }
    let correction = enc.texture("Denoise Correction", size, wgpu::TextureFormat::R32Float);
    enc.run(
        Group::Denoise,
        "dn_refine",
        &Params {
            level: [0, 0, acc, 0],
            ..*params
        },
        size,
        &[plane, plane, &guide.view],
        Out::R32(&correction.view),
        Bind {
            scratch: Some(&scratch),
            ..Default::default()
        },
    );
    Some(correction)
}

pub fn opaque(enc: &mut ComputeEncoder, source: &wgpu::TextureView, size: (u32, u32)) -> Slot {
    let output = enc.texture("Denoised", size, IMAGE_FORMAT);
    enc.run(
        Group::Denoise,
        "dn_opaque",
        &Params {
            grid: Grid::new(size),
            ..Default::default()
        },
        size,
        &[source],
        Out::F16(&output.view),
        Bind::default(),
    );
    output.detach()
}

fn small(
    enc: &mut ComputeEncoder,
    entry: &str,
    params: &Params,
    inputs: [&wgpu::TextureView; 4],
    data: &wgpu::Buffer,
) -> Tex {
    let size = (params.grid.dst[0], params.grid.dst[1]);
    let out = enc.texture("Denoise Plane", size, wgpu::TextureFormat::R32Float);
    enc.run(
        Group::Denoise,
        entry,
        params,
        size,
        &inputs,
        Out::R32(&out.view),
        Bind {
            data: Some(data),
            groups: Some((size.0.div_ceil(SMALL_TILE.0), size.1.div_ceil(SMALL_TILE.1))),
            ..Default::default()
        },
    );
    out
}

impl Denoise {
    pub fn new(adjustments: &AllAdjustments, mask_layers: u32) -> Option<Self> {
        let count = adjustments
            .mask_count
            .min(mask_layers)
            .min(MAX_MASKS as u32);
        let mut masks = [[0.0; 2]; MAX_MASKS];
        for (index, mask) in masks.iter_mut().enumerate().take(count as usize) {
            let m = &adjustments.mask_adjustments[index];
            *mask = [m.luma_noise_reduction, m.color_noise_reduction];
        }
        let denoise = Self {
            luma: adjustments.global.luma_noise_reduction,
            color: adjustments.global.color_noise_reduction,
            masks,
            count,
        };
        (denoise.active(0) || denoise.active(1)).then_some(denoise)
    }

    fn global(&self, group: usize) -> f32 {
        if group == 0 { self.luma } else { self.color }
    }

    fn active(&self, group: usize) -> bool {
        self.global(group) > 0.0 || self.masks.iter().any(|mask| mask[group] > 0.0)
    }

    pub fn masked(&self) -> bool {
        self.masks
            .iter()
            .any(|mask| mask[0] != 0.0 || mask[1] != 0.0)
    }

    pub fn cache_key(&self, input_id: u64, mask_key: u64) -> u64 {
        let mut hasher = DefaultHasher::new();
        (
            input_id,
            mask_key,
            self.luma.to_bits(),
            self.color.to_bits(),
            self.count,
        )
            .hash(&mut hasher);
        self.masks
            .iter()
            .for_each(|mask| (mask[0].to_bits(), mask[1].to_bits()).hash(&mut hasher));
        hasher.finish()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        enc: &mut ComputeEncoder,
        source: &wgpu::TextureView,
        size: (u32, u32),
        scale: f32,
        is_raw: bool,
        masks: &wgpu::TextureView,
        profile: &NoiseProfile,
    ) -> Slot {
        let channels: Vec<usize> = (0..3)
            .filter(|&channel| self.active(channel.min(1)))
            .collect();
        let bits = channels
            .iter()
            .fold(0u32, |bits, channel| bits | 1 << channel);
        let sizes = level_sizes(size, profile.levels);
        let shift = scale.max(1.0).log2();
        let masked = self.masked();
        let flags = (if is_raw { 0 } else { SRGB }) | (if masked { MASKED } else { 0 });
        let mut packed = [[0.0f32; 4]; MAX_MASKS / 2];
        for (index, mask) in self.masks.iter().enumerate() {
            packed[index / 2][index % 2 * 2] = mask[0];
            packed[index / 2][index % 2 * 2 + 1] = mask[1];
        }
        let base = Params {
            tune: [profile.floor, 0.0, 0.0, 0.0],
            amount: [self.luma, self.color, self.count as f32, 0.0],
            masks: packed,
            ..Default::default()
        };
        let planes = pyramid(enc, source, &sizes, flags, profile.floor);
        let mut strength: Vec<Tex> = Vec::new();
        if masked {
            for (level, &level_size) in sizes.iter().enumerate() {
                let out = enc.texture(
                    "Denoise Strength",
                    level_size,
                    if level == 0 {
                        IMAGE_FORMAT
                    } else {
                        wgpu::TextureFormat::Rgba32Float
                    },
                );
                let (entry, input) = match strength.last() {
                    Some(finer) => ("dn_down", &finer.view),
                    None => ("dn_strength", source),
                };
                let params = Params {
                    grid: Grid::new(level_size).with_src(sizes[level.saturating_sub(1)]),
                    ..base
                };
                enc.run(
                    Group::Denoise,
                    entry,
                    &params,
                    level_size,
                    &[input],
                    if level == 0 {
                        Out::F16(&out.view)
                    } else {
                        Out::F32(&out.view)
                    },
                    Bind {
                        layers: Some(masks),
                        ..Default::default()
                    },
                );
                strength.push(out);
            }
        }
        let data = enc.buffer("Denoise Tables", bytemuck::cast_slice(&profile.tables));

        let mut filtered: Vec<Vec<Option<Tex>>> = Vec::with_capacity(sizes.len());
        for (level, &level_size) in sizes.iter().enumerate() {
            let z = &planes[level].view;
            let gain = strength.get(level).map_or(z, |s| &s.view);
            let mut row: Vec<Option<Tex>> = vec![None, None, None];
            for &channel in channels
                .iter()
                .filter(|&&channel| channel == 0 || level > 0)
            {
                let params = Params {
                    grid: Grid {
                        channel: channel as u32,
                        flags,
                        ..Grid::new(level_size)
                    },
                    tune: [profile.floor, level as f32, 0.0, 0.0],
                    level: [((channel * LEVELS + level) * TABLE) as u32, 0, 0, 0],
                    ..base
                };
                let out = if channel == 0 {
                    let (hard, wiener) = match level {
                        0 => ("dn_hard3", "dn_wiener3"),
                        _ => ("dn_hard", "dn_wiener"),
                    };
                    let pilot = sweep(enc, hard, &params, [z, gain, z], &data, level > 0);
                    let out = sweep(enc, wiener, &params, [z, gain, &pilot.view], &data, true);
                    match level {
                        0 => {
                            let pilot = small(enc, "dn_hard4", &params, [z, gain, z, z], &data);
                            small(
                                enc,
                                "dn_wiener4",
                                &params,
                                [z, gain, &pilot.view, &out.view],
                                &data,
                            )
                        }
                        _ => out,
                    }
                } else {
                    sweep(enc, "dn_single", &params, [z, gain, z], &data, false)
                };
                row[channel] = Some(out);
            }
            if GUIDE_LEVELS.contains(&level) && channels.contains(&1) {
                let guide = row[0].as_ref().map_or(z, |t| &t.view);
                let plane = |channel: usize| row[channel].as_ref().map_or(z, |t| &t.view);
                let gate = (level as f32 + shift - FLAT_LEVEL + 1.0).clamp(0.0, 1.0);
                let params = Params {
                    grid: Grid {
                        flags: flags | if level == 0 { PLANE } else { 0 },
                        ..Grid::new(level_size)
                    },
                    tune: [profile.floor, level as f32, profile.guide(level), gate],
                    ..base
                };
                let [cb, cr] = [1, 2].map(|channel| {
                    let out =
                        enc.texture("Denoise Plane", level_size, wgpu::TextureFormat::R32Float);
                    enc.run(
                        Group::Denoise,
                        "dn_guided",
                        &Params {
                            grid: Grid {
                                channel,
                                ..params.grid
                            },
                            ..params
                        },
                        level_size,
                        &[guide, gain, z, plane(channel as usize)],
                        Out::R32(&out.view),
                        Bind {
                            groups: Some((level_size.0.div_ceil(120), level_size.1.div_ceil(BAND))),
                            ..Default::default()
                        },
                    );
                    out
                });
                row[1] = Some(cb);
                row[2] = Some(cr);
            }
            filtered.push(row);
        }

        let mut above: Option<Tex> = None;
        let output = enc.texture("Denoised", size, IMAGE_FORMAT);
        for level in (0..sizes.len()).rev() {
            let z = &planes[level].view;
            let row = &filtered[level];
            let view = |channel: usize| row[channel].as_ref().map_or(z, |t| &t.view);
            let resid = above.take().map(|outer| {
                let out = enc.texture(
                    "Denoise Residual",
                    sizes[level + 1],
                    wgpu::TextureFormat::Rgba32Float,
                );
                let params = Params {
                    grid: Grid::new(sizes[level + 1]).with_src(sizes[level]),
                    level: [0, bits, 0, 0],
                    ..base
                };
                enc.run(
                    Group::Denoise,
                    "dn_resid",
                    &params,
                    sizes[level + 1],
                    &[&outer.view, z, view(0), view(1), view(2)],
                    Out::F32(&out.view),
                    Bind::default(),
                );
                out
            });
            let params = Params {
                grid: Grid {
                    flags: (flags & SRGB) | (if resid.is_some() { RESID } else { 0 }),
                    ..Grid::new(sizes[level])
                        .with_src(sizes.get(level + 1).copied().unwrap_or(sizes[level]))
                },
                level: [0, bits, 0, 0],
                ..base
            };
            let r = resid.as_ref().map_or(z, |t| &t.view);
            if level == 0 {
                let refined = channels
                    .contains(&0)
                    .then(|| {
                        let gain = strength.first().map_or(z, |s| &s.view);
                        let params = Params {
                            grid: Grid {
                                flags,
                                src: params.grid.src,
                                ..Grid::new(size)
                            },
                            tune: [profile.floor, 0.0, profile.guide(0), 0.0],
                            ..base
                        };
                        refine(
                            enc,
                            &params,
                            z,
                            gain,
                            view(0),
                            resid.as_ref().map(|t| &t.view),
                            &data,
                        )
                    })
                    .flatten();
                let params = match &refined {
                    Some(_) => Params {
                        grid: Grid {
                            flags: params.grid.flags | REFINE,
                            ..params.grid
                        },
                        ..params
                    },
                    None => params,
                };
                enc.run(
                    Group::Denoise,
                    "dn_final",
                    &params,
                    size,
                    &[
                        source,
                        refined.as_ref().map_or(z, |t| &t.view),
                        view(0),
                        view(1),
                        view(2),
                        r,
                    ],
                    Out::F16(&output.view),
                    Bind::default(),
                );
            } else {
                let out = enc.texture(
                    "Denoise Fused",
                    sizes[level],
                    wgpu::TextureFormat::Rgba32Float,
                );
                enc.run(
                    Group::Denoise,
                    "dn_fuse",
                    &params,
                    sizes[level],
                    &[z, z, view(0), view(1), view(2), r],
                    Out::F32(&out.view),
                    Bind::default(),
                );
                above = Some(out);
            }
        }
        output.detach()
    }
}
