use crate::merge::raster::{
    Raster, gaussian_blur, map_pixels, max_filter, median, percentile, push_pull_fill, tone_gray,
};
use crate::merge::source::Defect;
use crate::render::image_processing::smoothstep;
use nalgebra::Vector3;
use rayon::prelude::*;

pub const CELL: usize = 8;
pub const MIN_SKY: f32 = 0.5;
const FILL_LEVELS: usize = 12;
const ROUNDS: usize = 3;
const COARSE_MARGIN: usize = 4;
const CLEAR_SKY: f32 = 0.98;
const SKY_COLOUR_SIGMA: f32 = 3.0;
const REACH_SIGMA: f32 = 40.0;
const REACH: f32 = 0.02;
const FILL_SHARE: f32 = 0.05;
const REFERENCE_SMOOTHING: f32 = 0.7;
const TYPICAL_SMOOTHING: f32 = 1.0;
const SKY_SPREAD: f64 = 0.9;
const REFERENCE_FLOOR: f32 = 0.02;
const TYPICAL_FLOOR: f32 = 0.015;
const TYPICAL_SHARE: f32 = 0.8;
const GROUND_LOW: f32 = 1.3;
const GROUND_HIGH: f32 = 2.6;
const BLOCK: usize = 4;
pub const SWAY_CLEARANCE: usize = 24;
pub const SWAY_REACH: f32 = 40.0;
const SWAY_FEATHER: f32 = 1.5;
const NEARBY_SHARE: f32 = 0.01;
const DESPECKLE_SIGMA: f32 = 1.0;
const DEFECT_SPREAD: f32 = 1.0;
const STRONG_DEFECT: f32 = 6.0;
const STRONG_SPREAD: f32 = 10.0;
const DEFECT_CONTRAST: f32 = 0.25;
const DEFECT_SHARED: f32 = 0.75;
const DEFECT_SPILL: f32 = 0.3;
const DISTINCT_LOW: f32 = 0.1;
const DISTINCT_HIGH: f32 = 0.3;
const EDGE_GROUND: f64 = 2.4;
const EDGE_REACH: f64 = 3.6;
const EDGE_SKY_SIGMA: f32 = 0.5;
const EDGE_GROUND_SIGMA: f32 = 0.7;
const EDGE_SOFT: f32 = 0.5;
const EDGE_CONTRAST_LOW: f32 = 0.2;
const EDGE_CONTRAST_HIGH: f32 = 0.45;
const EDGE_MISFIT_LOW: f32 = 0.15;
const EDGE_MISFIT_HIGH: f32 = 0.35;

pub fn sample_scaled(map: &Raster, x: f64, y: f64, width: usize, height: usize, out: &mut [f32]) {
    map.bilinear(
        ((x + 0.5) * map.width as f64 / width as f64 - 0.5) as f32,
        ((y + 0.5) * map.height as f64 / height as f64 - 0.5) as f32,
        out,
    );
}

pub fn sky_background(image: &Raster, mask: &Raster, sigma: f32) -> Raster {
    let (columns, rows) = (image.width.div_ceil(CELL), image.height.div_ceil(CELL));
    let cells: Vec<[f32; 4]> = (0..columns * rows)
        .into_par_iter()
        .map(|i| {
            let (x0, y0) = ((i % columns) * CELL, (i / columns) * CELL);
            let inside: Vec<usize> = (y0..(y0 + CELL).min(image.height))
                .flat_map(|y| (x0..(x0 + CELL).min(image.width)).map(move |x| (x, y)))
                .map(|(x, y)| y * image.width + x)
                .filter(|&p| mask.data[p] > 0.9)
                .collect();
            let share = inside.len() as f32 / (CELL * CELL) as f32;
            if share < 0.25 {
                return [0.0; 4];
            }
            let channel =
                |c: usize| share * median(inside.iter().map(|&p| image.pixel_at(p)[c]).collect());
            [channel(0), channel(1), channel(2), share]
        })
        .collect();
    let weighted = gaussian_blur(
        &Raster::from_data(columns, rows, 4, cells.into_flattened()),
        sigma,
    );
    let valid: Vec<f32> = weighted
        .data
        .iter()
        .skip(3)
        .step_by(4)
        .map(|&w| (w / FILL_SHARE).min(1.0))
        .collect();
    let mut background = map_pixels(&weighted, 3, |p, o| {
        for c in 0..3 {
            o[c] = p[c] / p[3].max(1e-6);
        }
    });
    push_pull_fill(&mut background, &valid, FILL_LEVELS);
    background
}

fn deviation(image: &Raster, mask: &Raster) -> Raster {
    let background = sky_background(image, mask, SKY_COLOUR_SIGMA);
    let (width, height) = (image.width, image.height);
    let data = (0..width * height)
        .into_par_iter()
        .map(|i| {
            let mut sky = [0.0f32; 3];
            sample_scaled(
                &background,
                (i % width) as f64,
                (i / width) as f64,
                width,
                height,
                &mut sky,
            );
            let p = image.pixel_at(i);
            (0..3).map(|c| (p[c] - sky[c]).powi(2)).sum::<f32>().sqrt()
        })
        .collect();
    Raster::from_data(width, height, 1, data)
}

pub fn open_sky(image: &Raster, clear: &Raster, nearby: &Raster, gain: f32) -> Raster {
    let (columns, rows) = (image.width.div_ceil(BLOCK), image.height.div_ceil(BLOCK));
    let toned = tone_gray(image, gain);
    let background = sky_background(&toned, clear, SKY_COLOUR_SIGMA);
    let measured: Vec<(f32, bool, bool)> = (0..columns * rows)
        .into_par_iter()
        .map(|i| {
            let (x0, y0) = ((i % columns) * BLOCK, (i / columns) * BLOCK);
            let (x1, y1) = (
                (x0 + BLOCK).min(image.width),
                (y0 + BLOCK).min(image.height),
            );
            let block = [0, 1, 2].map(|c| {
                median(
                    (y0..y1)
                        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                        .map(|(x, y)| toned.get(x, y, c))
                        .collect(),
                )
            });
            let mut sky = [0.0f32; 3];
            let (column, row) = ((i % columns) as f64, (i / columns) as f64);
            sample_scaled(&background, column, row, columns, rows, &mut sky);
            let distance = (0..3)
                .map(|c| (block[c] - sky[c]).powi(2))
                .sum::<f32>()
                .sqrt();
            (
                distance,
                clear.get(x0, y0, 0) > 0.9,
                nearby.get(x0, y0, 0) < 1.0 - NEARBY_SHARE,
            )
        })
        .collect();
    let scale = percentile(
        measured.iter().filter(|m| m.1).map(|m| m.0).collect(),
        SKY_SPREAD,
    )
    .max(REFERENCE_FLOOR);
    let blocked = measured
        .iter()
        .map(|&(distance, _, near)| match near {
            true => smoothstep(GROUND_LOW, GROUND_HIGH, distance / scale),
            false => 0.0,
        })
        .collect();
    let solid = opened(&Raster::from_data(columns, rows, 1, blocked), 1);
    let blocked = max_filter(&solid, 1);
    map_pixels(&gaussian_blur(&blocked, SWAY_FEATHER), 1, |p, o| {
        o[0] = 1.0 - p[0]
    })
}

pub fn find_defects(source: &Raster) -> Vec<Defect> {
    let (width, height) = (source.width, source.height);
    (2..height.saturating_sub(2))
        .into_par_iter()
        .flat_map_iter(|y| {
            (2..width.saturating_sub(2)).flat_map(move |x| {
                (0..3).filter_map(move |c| {
                    let around = source.ring(x, y, c);
                    let (low, middle, high) = (around[0], around[8], around[15]);
                    let value = source.get(x, y, c);
                    let outside = (value - high).max(low - value);
                    let contrast = value / middle.max(1e-6) - 1.0;
                    let spread = match contrast > STRONG_DEFECT {
                        true => STRONG_SPREAD,
                        false => DEFECT_SPREAD,
                    };
                    if outside <= spread * (high - low) || outside <= DEFECT_CONTRAST * middle {
                        return None;
                    }
                    let corners = [
                        (x - 1, y - 1),
                        (x + 1, y - 1),
                        (x - 1, y + 1),
                        (x + 1, y + 1),
                    ];
                    let spill = corners
                        .iter()
                        .map(|&(x, y)| source.get(x, y, c) - middle)
                        .sum::<f32>()
                        / 4.0;
                    if spill / (value - middle) > DEFECT_SPILL {
                        return None;
                    }
                    let shared = (0..3).filter(|&k| k != c).all(|k| {
                        let other = source.get(x, y, k) / source.ring(x, y, k)[8].max(1e-6) - 1.0;
                        other * contrast.signum() > DEFECT_SHARED * contrast.abs()
                    });
                    (!shared).then_some((x, y, c))
                })
            })
        })
        .collect()
}

pub fn eroded(mask: &Raster, radius: usize) -> Raster {
    let blocked = max_filter(&map_pixels(mask, 1, |p, o| o[0] = 1.0 - p[0]), radius);
    map_pixels(&blocked, 1, |p, o| o[0] = 1.0 - p[0])
}

fn opened(map: &Raster, radius: usize) -> Raster {
    max_filter(&eroded(map, radius), radius)
}

pub fn sharp_mask(ground: &Raster, mask: &Raster) -> (Raster, Raster) {
    let (width, height) = (ground.width, ground.height);
    let position = |i: usize| ((i % width) as f64, (i / width) as f64);
    let coarse = (0..width * height).into_par_iter().map(|i| {
        let mut value = [0.0f32];
        let (x, y) = position(i);
        sample_scaled(mask, x, y, width, height, &mut value);
        value[0]
    });
    let mut sharp = Raster::from_data(width, height, 1, coarse.collect());
    let radius = |reach: f64| (reach * width as f64 / mask.width as f64).round() as usize;
    let solid = map_pixels(&max_filter(&sharp, radius(EDGE_GROUND)), 1, |p, o| {
        o[0] = 1.0 - p[0]
    });
    let sky = sky_background(ground, &sharp, EDGE_SKY_SIGMA);
    let land = sky_background(ground, &solid, EDGE_GROUND_SIGMA);
    let most = max_filter(&sharp, radius(EDGE_REACH));
    let least = eroded(&sharp, radius(EDGE_REACH));
    sharp
        .data
        .par_iter_mut()
        .enumerate()
        .for_each(|(i, value)| {
            let edge = smoothstep(0.0, EDGE_SOFT, most.data[i].min(1.0 - least.data[i]));
            if edge <= 0.0 {
                return;
            }
            let (mut above, mut below) = ([0.0f32; 3], [0.0f32; 3]);
            let (x, y) = position(i);
            sample_scaled(&sky, x, y, width, height, &mut above);
            sample_scaled(&land, x, y, width, height, &mut below);
            let above = Vector3::from(above);
            let below = Vector3::from(below);
            let level = above.norm().max(1e-6);
            let apart = above - below;
            let offset = Vector3::from_column_slice(ground.pixel_at(i)) - below;
            let share = (offset.dot(&apart) / apart.norm_squared().max(1e-9)).clamp(0.0, 1.0);
            let misfit = (offset - apart * share).norm() / level;
            let contrast = apart.norm() / level;
            let trust = edge
                * smoothstep(EDGE_CONTRAST_LOW, EDGE_CONTRAST_HIGH, contrast)
                * (1.0 - smoothstep(EDGE_MISFIT_LOW, EDGE_MISFIT_HIGH, misfit));
            *value += trust * (share - *value);
        });
    (sharp, sky)
}

pub fn usable_sky(mask: &Raster, margin: usize, feather: f32) -> Raster {
    gaussian_blur(&eroded(mask, margin), feather)
}

pub fn typical_frame(frames: &[Raster]) -> Raster {
    let (width, height) = (frames[0].width, frames[0].height);
    let data = (0..width * height * 3)
        .into_par_iter()
        .map(|i| percentile(frames.iter().map(|f| f.data[i]).collect(), 0.5))
        .collect();
    Raster::from_data(width, height, 3, data)
}

pub fn refine_mask(coarse: &Raster, reference: &Raster, typical: &Raster, gain: f32) -> Raster {
    let reference = gaussian_blur(&tone_gray(reference, gain), REFERENCE_SMOOTHING);
    let typical = gaussian_blur(&tone_gray(typical, gain), TYPICAL_SMOOTHING);
    let reach = gaussian_blur(coarse, REACH_SIGMA);
    let (width, height) = (coarse.width, coarse.height);
    let mut mask = eroded(coarse, COARSE_MARGIN);
    let mut ground = Raster::new(width, height, 1);
    for _ in 0..ROUNDS {
        let own = deviation(&reference, &mask);
        let usual = deviation(&typical, &mask);
        let spread = |deviation: &Raster| {
            percentile(
                deviation
                    .data
                    .iter()
                    .zip(&mask.data)
                    .filter(|(_, m)| **m > 0.9)
                    .map(|(d, _)| *d)
                    .collect(),
                SKY_SPREAD,
            )
        };
        let own_scale = spread(&own).max(REFERENCE_FLOOR);
        let usual_scale = (TYPICAL_SHARE * spread(&usual)).max(TYPICAL_FLOOR);
        ground.data = (own.data.par_iter())
            .zip(&usual.data)
            .map(|(own, usual)| {
                smoothstep(
                    GROUND_LOW,
                    GROUND_HIGH,
                    (own / own_scale).min(usual / usual_scale),
                )
            })
            .collect();
        ground = gaussian_blur(&ground, DESPECKLE_SIGMA);
        ground
            .data
            .par_iter_mut()
            .for_each(|v| *v = smoothstep(0.25, 0.75, *v));
        mask.data = (0..width * height)
            .into_par_iter()
            .map(|i| {
                if coarse.data[i] > CLEAR_SKY {
                    1.0
                } else {
                    (1.0 - ground.data[i]) * smoothstep(0.0, REACH, reach.data[i])
                }
            })
            .collect();
    }
    let certain = map_pixels(coarse, 1, |p, o| o[0] = if p[0] < 0.1 { 1.0 } else { 0.0 });
    let mut found = certain.clone();
    found
        .data
        .par_iter_mut()
        .zip(&ground.data)
        .for_each(|(f, g)| *f *= g);
    let (certain, found) = (
        gaussian_blur(&certain, REACH_SIGMA),
        gaussian_blur(&found, REACH_SIGMA),
    );
    mask.data.par_iter_mut().enumerate().for_each(|(i, value)| {
        if certain.data[i] > 1e-3 {
            let distinct = found.data[i] / certain.data[i];
            let trust = smoothstep(DISTINCT_LOW, DISTINCT_HIGH, distinct);
            let plain = smoothstep(0.25, 0.75, coarse.data[i]);
            *value = plain + trust * (*value - plain);
        }
    });
    mask
}
