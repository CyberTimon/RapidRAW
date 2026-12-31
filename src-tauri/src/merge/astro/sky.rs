use crate::merge::align::{apply, scaled, warp};
use crate::merge::astro::matte::{
    CELL, MIN_SKY, SWAY_CLEARANCE, SWAY_REACH, eroded, open_sky, sample_scaled, sharp_mask,
    sky_background, usable_sky,
};
use crate::merge::astro::stars::{CUBIC_TERMS, StarTransform, cubic_terms, star_strength};
use crate::merge::raster::{
    Interpolation, Raster, gaussian_blur, map_pixels, max_filter, median, percentile,
    push_pull_fill,
};
use crate::render::color_space::luminance;
use crate::render::image_processing::smoothstep;
use half::f16;
use image::{Rgb, RgbImage};
use nalgebra::{Matrix3, SMatrix, SVector};
use rayon::prelude::*;

const BACKGROUND_SCALE: f32 = 1.0 / 40.0;
const MAX_BACKGROUND_SCALE: f32 = 1.0 / 8.0;
const FILL_LEVELS: usize = 12;
const EDGE_MARGIN: usize = 2;
const EDGE_FEATHER: f32 = 1.5;
const TRIM_FRAMES: f32 = 3.0;
const NOISE_BLOCK: usize = 48;
const REJECT_SIGMAS: f32 = 3.0;
const STAR_TOLERANCE: f32 = 0.6;
const REJECT_SPREAD: usize = 1;
const COVERAGE_SHARE: f32 = 0.25;
const FULL_COVERAGE: f32 = 1.5;
const GLOW_ITERATIONS: usize = 6;
const GLOW_CLIP: f32 = 1.5;
const GLOW_RIDGE: f64 = 1e-3;
const DARKEST_SKY: f32 = 0.05;
const MAX_MARGIN: f64 = 0.15;
const STAR_PATH: f64 = 6.0;
const TRAIL_BLOCK: usize = 32;
const TRAIL_STEP: f64 = 0.7;
const STAR_FAINT: f32 = 4.0;
const STAR_CLEAR: f32 = 8.0;
const STAR_REACH: usize = 3;
const STAR_FEATHER: f32 = 1.0;

#[derive(Clone, Copy)]
pub struct Canvas {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

struct SkyFrame {
    transform: StarTransform,
    steady: Option<Matrix3<f64>>,
    background: Raster,
    open: Raster,
}

impl SkyFrame {
    fn origin(&self) -> Option<impl Fn(f64, f64) -> Option<(f64, f64)> + '_> {
        let ground = self
            .steady
            .unwrap_or_else(Matrix3::identity)
            .try_inverse()?;
        let inverse = self.transform.inverse()?;
        Some(move |x, y| {
            let (u, v) = apply(&ground, x, y)?;
            inverse(u, v)
        })
    }
}

pub struct SkyStack {
    width: usize,
    height: usize,
    frames: Vec<Option<SkyFrame>>,
    background: Raster,
    glow: Raster,
    pub mask: Raster,
    usable: Raster,
}

fn glow_terms(i: usize, width: usize, height: usize) -> [f64; CUBIC_TERMS] {
    cubic_terms(
        2.0 * ((i % width) as f64 + 0.5) / width as f64 - 1.0,
        2.0 * ((i / width) as f64 + 0.5) / height as f64 - 1.0,
    )
}

fn fit_glow(background: &Raster, sky: &[bool]) -> Raster {
    let (width, height) = (background.width, background.height);
    let mut surface = Raster::new(width, height, 3);
    for c in 0..3 {
        let mut kept: Vec<usize> = (0..width * height).filter(|&i| sky[i]).collect();
        let mut solution = SVector::<f64, CUBIC_TERMS>::zeros();
        let value = |solution: &SVector<f64, CUBIC_TERMS>, i: usize| {
            glow_terms(i, width, height)
                .iter()
                .zip(solution.iter())
                .map(|(t, s)| t * s)
                .sum::<f64>()
        };
        for _ in 0..GLOW_ITERATIONS {
            let mut normal = SMatrix::<f64, CUBIC_TERMS, CUBIC_TERMS>::identity()
                * (GLOW_RIDGE * kept.len().max(1) as f64);
            let mut target = SVector::<f64, CUBIC_TERMS>::zeros();
            for &i in &kept {
                let terms = SVector::from(glow_terms(i, width, height));
                normal += terms * terms.transpose();
                target += terms * background.pixel_at(i)[c] as f64;
            }
            let Some(factor) = normal.cholesky() else {
                break;
            };
            solution = factor.solve(&target);
            let residual = |i: usize| background.pixel_at(i)[c] - value(&solution, i) as f32;
            let spread = 1.4826 * median(kept.iter().map(|&i| residual(i).abs()).collect());
            let next: Vec<usize> = (0..width * height)
                .filter(|&i| sky[i] && residual(i) <= GLOW_CLIP * spread.max(1e-9))
                .collect();
            if next.len() < CUBIC_TERMS * 4 {
                break;
            }
            kept = next;
        }
        for i in 0..width * height {
            surface.data[i * 3 + c] = value(&solution, i) as f32;
        }
    }
    let mut levels: Vec<f32> = (0..width * height)
        .filter(|&i| sky[i])
        .map(|i| luminance(surface.pixel_at(i)))
        .collect();
    if levels.is_empty() {
        return Raster::new(width, height, 3);
    }
    levels.sort_by(f32::total_cmp);
    let level = levels[(levels.len() as f32 * DARKEST_SKY) as usize].max(0.0);
    map_pixels(&surface, 3, |p, o| {
        for c in 0..3 {
            o[c] = p[c] - level;
        }
    })
}

struct Aligned {
    image: Raster,
    weights: Vec<f32>,
}

impl SkyStack {
    pub fn new(
        previews: &[Raster],
        transforms: Vec<Option<StarTransform>>,
        grounds: &[Option<Matrix3<f64>>],
        mask: Raster,
        (width, height): (usize, usize),
        gain: f32,
    ) -> Self {
        let centre = (width as f64 * 0.5, height as f64 * 0.5);
        let drift = transforms
            .iter()
            .flatten()
            .filter_map(|t| t.map(centre.0, centre.1))
            .map(|(u, v)| (u - centre.0).hypot(v - centre.1) / width.max(height) as f64)
            .fold(0.0, f64::max) as f32;
        let scale = BACKGROUND_SCALE.max(drift).min(MAX_BACKGROUND_SCALE);
        let sigma = scale * mask.width.max(mask.height) as f32 / CELL as f32;
        let clear = eroded(&mask, SWAY_CLEARANCE);
        let nearby = gaussian_blur(&mask, SWAY_REACH);
        let frames: Vec<Option<SkyFrame>> = transforms
            .into_iter()
            .zip(previews)
            .zip(grounds)
            .map(|((transform, preview), steady)| {
                transform.map(|transform| {
                    let placed = |map: &Raster| match steady {
                        Some(steady) => {
                            let factor = width as f64 / map.width as f64;
                            warp(
                                map,
                                &scaled(steady, factor),
                                map.width,
                                map.height,
                                Interpolation::Bilinear,
                            )
                            .0
                        }
                        None => map.clone(),
                    };
                    let open = open_sky(preview, &placed(&clear), &placed(&nearby), gain);
                    let mut visible = placed(&mask);
                    visible
                        .data
                        .par_iter_mut()
                        .enumerate()
                        .for_each(|(i, value)| {
                            let (x, y) = (i % mask.width, i / mask.width);
                            let mut share = [0.0f32];
                            sample_scaled(
                                &open,
                                x as f64,
                                y as f64,
                                mask.width,
                                mask.height,
                                &mut share,
                            );
                            *value *= share[0];
                        });
                    SkyFrame {
                        transform,
                        steady: *steady,
                        background: sky_background(preview, &visible, sigma),
                        open,
                    }
                })
            })
            .collect();
        let layers: Vec<&Raster> = frames.iter().flatten().map(|f| &f.background).collect();
        let mut background = Raster::new(layers[0].width, layers[0].height, 3);
        background
            .data
            .par_iter_mut()
            .enumerate()
            .for_each(|(i, value)| {
                *value = percentile(layers.iter().map(|l| l.data[i]).collect(), 0.5)
            });
        let sky: Vec<bool> = (0..background.width * background.height)
            .map(|i| {
                let (x, y) = (
                    (i % background.width) * CELL + CELL / 2,
                    (i / background.width) * CELL + CELL / 2,
                );
                mask.get(x.min(mask.width - 1), y.min(mask.height - 1), 0) > MIN_SKY
            })
            .collect();
        let glow = fit_glow(&background, &sky);
        let usable = usable_sky(&mask, EDGE_MARGIN, EDGE_FEATHER);
        SkyStack {
            width,
            height,
            frames,
            background,
            glow,
            mask,
            usable,
        }
    }

    pub fn moves(&self, x: f64, y: f64) -> bool {
        self.frames
            .iter()
            .flatten()
            .filter_map(|f| f.transform.map(x, y))
            .any(|(u, v)| (u - x).hypot(v - y) > STAR_PATH)
    }

    pub fn canvas(&self, width: usize, height: usize, margins: bool) -> Canvas {
        let (across, down) = (self.width as f64, self.height as f64);
        let mut bounds = [0.0f64; 4];
        if margins {
            for origin in self.frames.iter().flatten().filter_map(SkyFrame::origin) {
                for (x, y) in [0.0, 0.5, 1.0]
                    .into_iter()
                    .flat_map(|x| [0.0, 0.5, 1.0].map(|y| (x * across, y * down)))
                    .filter_map(|(x, y)| origin(x, y))
                {
                    for (bound, beyond) in bounds.iter_mut().zip([-x, -y, x - across, y - down]) {
                        *bound = bound.max(beyond);
                    }
                }
            }
        }
        let scale = width as f64 / across;
        let limit = MAX_MARGIN * width.max(height) as f64;
        let [left, top, right, bottom] = bounds.map(|b| (b * scale).ceil().min(limit) as usize);
        Canvas {
            left,
            top,
            width: width + left + right,
            height: height + top + bottom,
        }
    }

    fn align(&self, index: usize, image: &Raster, canvas: Canvas) -> Option<Aligned> {
        let frame = self.frames[index].as_ref()?;
        let scale = self.width as f64 / image.width as f64;
        let Canvas { width, height, .. } = canvas;
        let mut out = Raster::new(width, height, 3);
        let mut weights = vec![0.0f32; width * height];
        out.data
            .par_chunks_mut(width * 3)
            .zip(weights.par_chunks_mut(width))
            .enumerate()
            .for_each(|(y, (row, row_weights))| {
                let fy = (y as f64 - canvas.top as f64 + 0.5) * scale - 0.5;
                let (mut own, mut clean) = ([0.0f32; 3], [0.0f32; 3]);
                let (mut usable, mut open) = ([0.0f32], [0.0f32]);
                for x in 0..width {
                    let fx = (x as f64 - canvas.left as f64 + 0.5) * scale - 0.5;
                    let Some((u, v)) = frame.transform.map(fx, fy) else {
                        continue;
                    };
                    if u < 0.0
                        || v < 0.0
                        || u > (self.width - 1) as f64
                        || v > (self.height - 1) as f64
                    {
                        continue;
                    }
                    let Some((gu, gv)) = frame
                        .steady
                        .map_or(Some((u, v)), |steady| apply(&steady, u, v))
                    else {
                        continue;
                    };
                    sample_scaled(&self.usable, gu, gv, self.width, self.height, &mut usable);
                    if usable[0] < MIN_SKY {
                        continue;
                    }
                    sample_scaled(&frame.open, u, v, self.width, self.height, &mut open);
                    if open[0] <= MIN_SKY {
                        continue;
                    }
                    let pixel = &mut row[x * 3..x * 3 + 3];
                    image.lanczos_deringed(
                        ((u + 0.5) / scale - 0.5) as f32,
                        ((v + 0.5) / scale - 0.5) as f32,
                        pixel,
                    );
                    sample_scaled(&frame.background, u, v, self.width, self.height, &mut own);
                    sample_scaled(
                        &self.background,
                        fx,
                        fy,
                        self.width,
                        self.height,
                        &mut clean,
                    );
                    for c in 0..3 {
                        pixel[c] += clean[c] - own[c];
                    }
                    let clouded = luminance(&own) / luminance(&clean).max(1e-9);
                    let share = (open[0] - MIN_SKY) / (1.0 - MIN_SKY);
                    row_weights[x] = share * (1.0 / (clouded * clouded)).min(1.0);
                }
            });
        Some(Aligned {
            image: out,
            weights,
        })
    }

    fn background_at(&self, map: &Raster, x: f64, y: f64, scale: f64) -> [f32; 3] {
        let mut out = [0.0f32; 3];
        sample_scaled(
            map,
            (x + 0.5) * scale - 0.5,
            (y + 0.5) * scale - 0.5,
            self.width,
            self.height,
            &mut out,
        );
        out
    }

    pub fn frames(&self) -> Vec<usize> {
        (0..self.frames.len())
            .filter(|&i| self.frames[i].is_some())
            .collect()
    }

    pub fn compose(&self, ground: &Raster, sky: &StackedSky, glow_removal: f32) -> Raster {
        let (width, height) = (ground.width, ground.height);
        let scale = self.width as f64 / width as f64;
        let (mask, ground_sky) = sharp_mask(ground, &self.mask);
        let full = (COVERAGE_SHARE * self.frames().len() as f32).min(FULL_COVERAGE);
        let mut out = Raster::new(width, height, 3);
        out.data
            .par_chunks_mut(width * 3)
            .enumerate()
            .for_each(|(y, row)| {
                let mut usable = [0.0f32];
                let fy = (y as f64 + 0.5) * scale - 0.5;
                for x in 0..width {
                    let fx = (x as f64 + 0.5) * scale - 0.5;
                    let i = y * width + x;
                    let mask = mask.data[i];
                    let base = ground.pixel_at(i);
                    let pixel = &mut row[x * 3..x * 3 + 3];
                    pixel.copy_from_slice(base);
                    if mask <= 0.0 {
                        continue;
                    }
                    sample_scaled(&self.usable, fx, fy, self.width, self.height, &mut usable);
                    let at = |map: &Raster| self.background_at(map, x as f64, y as f64, scale);
                    let (own, clean) = (at(&ground_sky), at(&self.background));
                    let glow = at(&self.glow);
                    let s = (y + sky.canvas.top) * sky.canvas.width + x + sky.canvas.left;
                    let blend = usable[0].min(mask) * (sky.coverage[s] / full).min(1.0);
                    for c in 0..3 {
                        let still = base[c] + mask * (clean[c] - own[c]);
                        let value = still + blend * (sky.image.pixel_at(s)[c] - still);
                        pixel[c] = (value - glow_removal * mask * glow[c]).max(0.0);
                    }
                }
            });
        out
    }

    fn stars(&self, sky: &StackedSky, scale: f64) -> Raster {
        let (width, height) = (sky.image.width, sky.image.height);
        let mut light = Raster::new(width, height, 3);
        light
            .data
            .par_chunks_mut(3)
            .enumerate()
            .filter(|(i, _)| sky.coverage[*i] > 0.0)
            .for_each(|(i, pixel)| {
                let x = (i % width) as f64 - sky.canvas.left as f64;
                let y = (i / width) as f64 - sky.canvas.top as f64;
                let clean = self.background_at(&self.background, x, y, scale);
                let stacked = sky.image.pixel_at(i);
                for c in 0..3 {
                    pixel[c] = stacked[c] - clean[c];
                }
            });
        let frames = self.frames().len() as f32;
        let mut gray = map_pixels(&light, 1, |p, o| o[0] = luminance(p));
        gray.data
            .par_iter_mut()
            .zip(&sky.coverage)
            .for_each(|(v, covered)| *v *= (covered / frames).sqrt());
        let mut strength = star_strength(&gray);
        strength
            .data
            .par_iter_mut()
            .for_each(|s| *s = smoothstep(STAR_FAINT, STAR_CLEAR, *s));
        let shape = gaussian_blur(&max_filter(&strength, STAR_REACH), STAR_FEATHER);
        light
            .data
            .par_chunks_mut(3)
            .zip(&shape.data)
            .for_each(|(p, s)| p.iter_mut().for_each(|v| *v = (*v * s).max(0.0)));
        light
    }

    pub fn trails(&self, sky: &StackedSky, width: usize, height: usize) -> StackedSky {
        let scale = self.width as f64 / width as f64;
        let light = self.stars(sky, scale);
        let (columns, rows) = (
            light.width.div_ceil(TRAIL_BLOCK),
            light.height.div_ceil(TRAIL_BLOCK),
        );
        let lit: Vec<bool> = (0..columns * rows)
            .into_par_iter()
            .map(|i| {
                let (x0, y0) = (i % columns * TRAIL_BLOCK, i / columns * TRAIL_BLOCK);
                let x1 = (x0 + TRAIL_BLOCK).min(light.width);
                (y0..(y0 + TRAIL_BLOCK).min(light.height)).any(|y| {
                    light.data[light.index(x0, y)..light.index(x1 - 1, y) + 3]
                        .iter()
                        .any(|&v| v > 0.0)
                })
            })
            .collect();
        let origins: Vec<_> = self
            .frames
            .iter()
            .flatten()
            .filter_map(SkyFrame::origin)
            .collect();
        let place = |index: usize, x: usize, y: usize| {
            origins[index](
                (x as f64 + 0.5) * scale - 0.5,
                (y as f64 + 0.5) * scale - 0.5,
            )
            .map(|(u, v)| {
                [
                    (u + 0.5) / scale - 0.5 + sky.canvas.left as f64,
                    (v + 0.5) / scale - 0.5 + sky.canvas.top as f64,
                ]
            })
        };
        let sweep = |x0: usize, y0: usize| {
            let mut block = [[0.0f32; 4]; TRAIL_BLOCK * TRAIL_BLOCK];
            let corners: Vec<Option<[[f64; 2]; 4]>> = (0..origins.len())
                .map(|k| {
                    let corner =
                        |i: usize| place(k, x0 + i % 2 * TRAIL_BLOCK, y0 + i / 2 * TRAIL_BLOCK);
                    Some([corner(0)?, corner(1)?, corner(2)?, corner(3)?])
                })
                .collect();
            for pair in corners.windows(2) {
                let (Some(from), Some(to)) = (pair[0], pair[1]) else {
                    continue;
                };
                let both = || from.iter().chain(&to);
                let span = |axis: usize, blocks: usize| {
                    let low = both().map(|p| p[axis]).fold(f64::INFINITY, f64::min) - 1.0;
                    let high = both().map(|p| p[axis]).fold(f64::NEG_INFINITY, f64::max) + 1.0;
                    let block = |v: f64| (v.max(0.0) as usize / TRAIL_BLOCK).min(blocks);
                    block(low)..block(high + TRAIL_BLOCK as f64)
                };
                let (across, down) = (span(0, columns), span(1, rows));
                if !down
                    .into_iter()
                    .any(|r| across.clone().any(|c| lit[r * columns + c]))
                {
                    continue;
                }
                let travel = (0..4)
                    .map(|i| (to[i][0] - from[i][0]).hypot(to[i][1] - from[i][1]))
                    .fold(0.0, f64::max);
                let steps = (travel / TRAIL_STEP).ceil().max(1.0) as usize;
                for step in 0..=steps {
                    let t = step as f64 / steps as f64;
                    let at = std::array::from_fn::<_, 4, _>(|i| {
                        [0, 1].map(|a| from[i][a] + t * (to[i][a] - from[i][a]))
                    });
                    let mut value = [0.0f32; 3];
                    for (i, best) in block.iter_mut().enumerate() {
                        let fx = (i % TRAIL_BLOCK) as f64 / TRAIL_BLOCK as f64;
                        let fy = (i / TRAIL_BLOCK) as f64 / TRAIL_BLOCK as f64;
                        let [u, v] = [0, 1].map(|a| {
                            let top = at[0][a] + fx * (at[1][a] - at[0][a]);
                            let bottom = at[2][a] + fx * (at[3][a] - at[2][a]);
                            top + fy * (bottom - top)
                        });
                        light.bilinear(u as f32, v as f32, &mut value);
                        let level = luminance(&value);
                        if level > best[3] {
                            *best = [value[0], value[1], value[2], level];
                        }
                    }
                }
            }
            block
        };
        let mut image = Raster::new(width, height, 3);
        image
            .data
            .par_chunks_mut(width * 3 * TRAIL_BLOCK)
            .enumerate()
            .for_each(|(band, lines)| {
                for x0 in (0..width).step_by(TRAIL_BLOCK) {
                    let y0 = band * TRAIL_BLOCK;
                    let block = sweep(x0, y0);
                    for (row, line) in lines.chunks_mut(width * 3).enumerate() {
                        for x in x0..(x0 + TRAIL_BLOCK).min(width) {
                            let star = block[row * TRAIL_BLOCK + x - x0];
                            let clean = self.background_at(
                                &self.background,
                                x as f64,
                                (y0 + row) as f64,
                                scale,
                            );
                            for c in 0..3 {
                                line[x * 3 + c] = clean[c] + star[c];
                            }
                        }
                    }
                }
            });
        StackedSky {
            canvas: self.canvas(width, height, false),
            image,
            coverage: vec![self.frames().len() as f32; width * height],
        }
    }

    pub fn mask_image(&self) -> RgbImage {
        RgbImage::from_fn(self.mask.width as u32, self.mask.height as u32, |x, y| {
            Rgb([(self.mask.get(x as usize, y as usize, 0) * 255.0) as u8; 3])
        })
    }
}

pub struct StackedSky {
    canvas: Canvas,
    image: Raster,
    coverage: Vec<f32>,
}

pub struct Estimate {
    canvas: Canvas,
    sum: Raster,
    low: Vec<f16>,
    high: Vec<f16>,
    count: Vec<f32>,
}

impl Estimate {
    pub fn new(canvas: Canvas) -> Self {
        let Canvas { width, height, .. } = canvas;
        let size = width * height;
        Estimate {
            canvas,
            sum: Raster::new(width, height, 3),
            low: vec![f16::INFINITY; size * 3],
            high: vec![f16::NEG_INFINITY; size * 3],
            count: vec![0.0; size],
        }
    }

    pub fn add(&mut self, stack: &SkyStack, index: usize, image: &Raster) {
        let Some(aligned) = stack.align(index, image, self.canvas) else {
            return;
        };
        self.sum
            .data
            .par_chunks_mut(3)
            .zip(self.low.par_chunks_mut(3))
            .zip(self.high.par_chunks_mut(3))
            .zip(self.count.par_iter_mut())
            .enumerate()
            .for_each(|(i, (((sum, low), high), count))| {
                if aligned.weights[i] <= 0.0 {
                    return;
                }
                let p = aligned.image.pixel_at(i);
                for c in 0..3 {
                    sum[c] += p[c];
                    let value = f16::from_f32(p[c]);
                    low[c] = low[c].min(value);
                    high[c] = high[c].max(value);
                }
                *count += 1.0;
            });
    }

    pub fn finish(self) -> Merge {
        let mut centre = self.sum;
        let (width, height) = (centre.width, centre.height);
        centre
            .data
            .par_chunks_mut(3)
            .zip(self.low.par_chunks(3))
            .zip(self.high.par_chunks(3))
            .zip(self.count.par_iter())
            .for_each(|(((sum, low), high), &count)| {
                for c in 0..3 {
                    sum[c] = if count >= TRIM_FRAMES {
                        (sum[c] - low[c].to_f32() - high[c].to_f32()) / (count - 2.0)
                    } else {
                        sum[c] / count.max(1.0)
                    };
                }
            });
        Merge {
            canvas: self.canvas,
            centre,
            sum: Raster::new(width, height, 3),
            weight: vec![0.0; width * height],
        }
    }
}

pub struct Merge {
    canvas: Canvas,
    centre: Raster,
    sum: Raster,
    weight: Vec<f32>,
}

impl Merge {
    fn spread(&self, aligned: &Aligned) -> Raster {
        let (width, height) = (self.centre.width, self.centre.height);
        let (columns, rows) = (width.div_ceil(NOISE_BLOCK), height.div_ceil(NOISE_BLOCK));
        let mut valid = vec![0.0f32; columns * rows];
        let mut spread = Raster::new(columns, rows, 6);
        spread
            .data
            .par_chunks_mut(6)
            .zip(valid.par_iter_mut())
            .enumerate()
            .for_each(|(i, (cell, valid))| {
                let (x0, y0) = ((i % columns) * NOISE_BLOCK, (i / columns) * NOISE_BLOCK);
                let inside: Vec<usize> = (y0..(y0 + NOISE_BLOCK).min(height))
                    .flat_map(|y| (x0..(x0 + NOISE_BLOCK).min(width)).map(move |x| y * width + x))
                    .filter(|&p| aligned.weights[p] > 0.0)
                    .collect();
                for c in 0..3 {
                    let apart: Vec<f32> = inside
                        .iter()
                        .map(|&p| (aligned.image.pixel_at(p)[c], self.centre.pixel_at(p)[c]))
                        .filter(|(value, centre)| {
                            (value - centre).abs() > f16::EPSILON.to_f32() * value.abs()
                        })
                        .map(|(value, centre)| value - centre)
                        .collect();
                    if apart.len() < NOISE_BLOCK {
                        return;
                    }
                    let level = median(apart.clone());
                    cell[c] = level;
                    cell[c + 3] =
                        1.4826 * median(apart.iter().map(|d| (d - level).abs()).collect());
                }
                *valid = 1.0;
            });
        push_pull_fill(&mut spread, &valid, FILL_LEVELS);
        spread
    }

    pub fn add(&mut self, stack: &SkyStack, index: usize, image: &Raster) {
        let Some(aligned) = stack.align(index, image, self.canvas) else {
            return;
        };
        let (width, height) = (self.centre.width, self.centre.height);
        let scale = stack.width as f64 / image.width as f64;
        let spread = self.spread(&aligned);
        let expected = |i: usize| {
            let mut value = [0.0f32; 6];
            sample_scaled(
                &spread,
                (i % width) as f64,
                (i / width) as f64,
                width,
                height,
                &mut value,
            );
            value
        };
        let rejection: Vec<f32> = (0..width * height)
            .into_par_iter()
            .map(|i| {
                if aligned.weights[i] <= 0.0 {
                    return 0.0;
                }
                let (x, y) = (i % width, i / width);
                let expected = expected(i);
                let clean = stack.background_at(
                    &stack.background,
                    x as f64 - self.canvas.left as f64,
                    y as f64 - self.canvas.top as f64,
                    scale,
                );
                let centre = self.centre.pixel_at(i);
                let p = aligned.image.pixel_at(i);
                (0..3)
                    .map(|c| {
                        let allowed = REJECT_SIGMAS * expected[c + 3]
                            + STAR_TOLERANCE * (centre[c] - clean[c]).max(0.0);
                        (p[c] - expected[c] - centre[c]).abs() / allowed.max(1e-9)
                    })
                    .fold(0.0, f32::max)
            })
            .map(|distance: f32| smoothstep(0.9, 1.2, distance))
            .collect();
        let rejection = max_filter(
            &Raster::from_data(width, height, 1, rejection),
            REJECT_SPREAD,
        );
        self.sum
            .data
            .par_chunks_mut(3)
            .zip(self.weight.par_iter_mut())
            .enumerate()
            .for_each(|(i, (sum, total))| {
                let weight = aligned.weights[i] * (1.0 - rejection.data[i]);
                if weight <= 0.0 {
                    return;
                }
                let p = aligned.image.pixel_at(i);
                let expected = expected(i);
                for c in 0..3 {
                    sum[c] += weight * (p[c] - expected[c]);
                }
                *total += weight;
            });
    }

    pub fn finish(mut self) -> StackedSky {
        self.sum
            .data
            .par_chunks_mut(3)
            .zip(self.weight.par_iter())
            .for_each(|(p, &w)| {
                if w > 0.0 {
                    p.iter_mut().for_each(|v| *v /= w);
                }
            });
        StackedSky {
            canvas: self.canvas,
            image: self.sum,
            coverage: self.weight,
        }
    }
}
