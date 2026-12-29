use rayon::prelude::*;

const FINE_RELAX: usize = 16;
const COARSE_RELAX: usize = 32;

struct Level {
    size: (usize, usize),
    sums: Vec<f32>,
    weights: Vec<f32>,
}

impl Level {
    fn push(&self, channels: usize) -> Self {
        let (width, height) = self.size;
        let size = (width.div_ceil(2), height.div_ceil(2));
        let mut sums = vec![0.0; size.0 * size.1 * channels];
        let mut weights = vec![0.0; size.0 * size.1];
        for y in 0..height {
            for x in 0..width {
                let (fine, coarse) = (y * width + x, (y / 2) * size.0 + x / 2);
                weights[coarse] += self.weights[fine];
                for c in 0..channels {
                    sums[coarse * channels + c] += self.sums[fine * channels + c];
                }
            }
        }
        Self {
            size,
            sums,
            weights,
        }
    }
}

fn upsampled(
    coarse: &[f32],
    size: (usize, usize),
    channels: usize,
    x: usize,
    y: usize,
    c: usize,
) -> f32 {
    let at = |v: usize, limit: usize| ((v as f32 + 0.5) * 0.5 - 0.5).clamp(0.0, (limit - 1) as f32);
    let (fx, fy) = (at(x, size.0), at(y, size.1));
    let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(size.0 - 1), (y0 + 1).min(size.1 - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let texel = |x: usize, y: usize| coarse[(y * size.0 + x) * channels + c];
    let top = texel(x0, y0) + (texel(x1, y0) - texel(x0, y0)) * tx;
    let bottom = texel(x0, y1) + (texel(x1, y1) - texel(x0, y1)) * tx;
    top + (bottom - top) * ty
}

fn relax(
    values: &mut Vec<f32>,
    pinned: &[f32],
    (width, height): (usize, usize),
    channels: usize,
    iterations: usize,
) {
    let mut next = values.clone();
    for _ in 0..iterations {
        next.par_chunks_mut(width * channels)
            .enumerate()
            .for_each(|(y, row)| {
                for x in 0..width {
                    if pinned[y * width + x] > 0.0 {
                        continue;
                    }
                    let neighbors = [
                        (x > 0).then(|| y * width + x - 1),
                        (x + 1 < width).then(|| y * width + x + 1),
                        (y > 0).then(|| (y - 1) * width + x),
                        (y + 1 < height).then(|| (y + 1) * width + x),
                    ];
                    let count = neighbors.iter().flatten().count() as f32;
                    for c in 0..channels {
                        let sum: f32 = neighbors
                            .iter()
                            .flatten()
                            .map(|n| values[n * channels + c])
                            .sum();
                        row[x * channels + c] = sum / count.max(1.0);
                    }
                }
            });
        std::mem::swap(values, &mut next);
    }
}

pub fn harmonic_fill(values: &mut [f32], channels: usize, known: &[bool], size: (usize, usize)) {
    if !known.contains(&true) || !known.contains(&false) {
        return;
    }
    let mut levels = vec![Level {
        size,
        sums: values
            .iter()
            .enumerate()
            .map(|(i, v)| if known[i / channels] { *v } else { 0.0 })
            .collect(),
        weights: known.iter().map(|k| *k as u8 as f32).collect(),
    }];
    while let Some(level) = levels.last().filter(|level| level.size != (1, 1)) {
        levels.push(level.push(channels));
    }
    let mut estimate: Vec<f32> = Vec::new();
    let mut estimate_size = (1, 1);
    for (index, level) in levels.iter().enumerate().rev() {
        let (width, height) = level.size;
        let mut current = vec![0.0; width * height * channels];
        current
            .par_chunks_mut(width * channels)
            .enumerate()
            .for_each(|(y, row)| {
                for x in 0..width {
                    let i = y * width + x;
                    for c in 0..channels {
                        row[x * channels + c] = match level.weights[i] > 0.0 {
                            true => level.sums[i * channels + c] / level.weights[i],
                            false if estimate.is_empty() => 0.0,
                            false => upsampled(&estimate, estimate_size, channels, x, y, c),
                        };
                    }
                }
            });
        let iterations = if index == 0 { FINE_RELAX } else { COARSE_RELAX };
        relax(
            &mut current,
            &level.weights,
            level.size,
            channels,
            iterations,
        );
        estimate = current;
        estimate_size = level.size;
    }
    for (i, _) in known.iter().enumerate().filter(|(_, known)| !**known) {
        values[i * channels..(i + 1) * channels]
            .copy_from_slice(&estimate[i * channels..(i + 1) * channels]);
    }
}
