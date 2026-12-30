use crate::merge::align::apply;
use crate::merge::homography::{
    Correspondence, estimate_homography, fit_homography, transfer_error_sq,
};
use crate::merge::raster::{Raster, gaussian_blur, median};
use nalgebra::{Matrix3, SMatrix, Vector2};
use rayon::prelude::*;

const CORE_SIGMA: f32 = 1.2;
const SURROUND_SIGMA: f32 = 5.0;
const NOISE_BLOCK: usize = 64;
const DETECTION_SIGMAS: f32 = 5.0;
const PEAK_RADIUS: usize = 3;
const MAX_STARS: usize = 3000;
const PATTERN_STARS: usize = 300;
const PATTERN_NEIGHBOURS: usize = 6;
const SIDE_TOLERANCE: f64 = 2.5;
const MIN_VOTES: u16 = 3;
const MIN_PATTERN_MATCHES: usize = 10;
const STATIONARY_DISTANCE: f64 = 1.0;
const PATTERN_THRESHOLD: f64 = 4.0;
const REFINE_RADII: [f64; 4] = [8.0, 5.0, 3.0, 3.0];
const RESIDUAL_FLOOR: f64 = 0.4;
const RANSAC_SEED: u64 = 0x57a2_57ac;
pub const CUBIC_TERMS: usize = 10;
const MIN_WARP_STARS: usize = 60;
const WARP_RIDGE: f64 = 0.3;
const WARP_ITERATIONS: usize = 8;
const INVERSE_STEPS: usize = 3;

pub fn cubic_terms(x: f64, y: f64) -> [f64; CUBIC_TERMS] {
    [
        1.0,
        x,
        y,
        x * x,
        x * y,
        y * y,
        x * x * x,
        x * x * y,
        x * y * y,
        y * y * y,
    ]
}

pub type Star = Vector2<f64>;

#[derive(Clone)]
pub struct StarTransform {
    homography: Matrix3<f64>,
    warp: Option<SMatrix<f64, CUBIC_TERMS, 2>>,
    centre: Vector2<f64>,
    radius: f64,
}

impl StarTransform {
    pub fn identity(width: usize, height: usize) -> Self {
        Self::new(Matrix3::identity(), width, height)
    }

    fn new(homography: Matrix3<f64>, width: usize, height: usize) -> Self {
        let centre = Vector2::new(width as f64, height as f64) * 0.5;
        StarTransform {
            homography,
            warp: None,
            centre,
            radius: centre.norm(),
        }
    }

    fn terms(&self, x: f64, y: f64) -> [f64; CUBIC_TERMS] {
        let x = (x.clamp(0.0, 2.0 * self.centre.x) - self.centre.x) / self.radius;
        let y = (y.clamp(0.0, 2.0 * self.centre.y) - self.centre.y) / self.radius;
        cubic_terms(x, y)
    }

    fn distortion(&self, x: f64, y: f64) -> (f64, f64) {
        let Some(warp) = &self.warp else {
            return (0.0, 0.0);
        };
        self.terms(x, y)
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(u, v), (k, term)| {
                (u + term * warp[(k, 0)], v + term * warp[(k, 1)])
            })
    }

    pub fn map(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (u, v) = apply(&self.homography, x, y)?;
        let (du, dv) = self.distortion(x, y);
        Some((u + du, v + dv))
    }

    pub fn inverse(&self) -> Option<impl Fn(f64, f64) -> Option<(f64, f64)> + '_> {
        let back = self.homography.try_inverse()?;
        Some(move |u, v| {
            let (mut x, mut y) = apply(&back, u, v)?;
            for _ in 0..INVERSE_STEPS {
                let (du, dv) = self.distortion(x, y);
                (x, y) = apply(&back, u - du, v - dv)?;
            }
            Some((x, y))
        })
    }

    fn fit_warp(&mut self, pairs: &[Correspondence]) {
        self.warp = None;
        if pairs.len() < MIN_WARP_STARS {
            return;
        }
        let rows: Vec<([f64; CUBIC_TERMS], Vector2<f64>)> = pairs
            .iter()
            .filter_map(|(a, b)| {
                let (u, v) = apply(&self.homography, a.x, a.y)?;
                Some((self.terms(a.x, a.y), b - Vector2::new(u, v)))
            })
            .collect();
        let mut weights = vec![1.0; rows.len()];
        for _ in 0..WARP_ITERATIONS {
            let mut normal = SMatrix::<f64, CUBIC_TERMS, CUBIC_TERMS>::identity() * WARP_RIDGE;
            let mut target = SMatrix::<f64, CUBIC_TERMS, 2>::zeros();
            for ((terms, residual), &w) in rows.iter().zip(&weights) {
                for r in 0..CUBIC_TERMS {
                    for c in 0..CUBIC_TERMS {
                        normal[(r, c)] += w * terms[r] * terms[c];
                    }
                    target[(r, 0)] += w * terms[r] * residual.x;
                    target[(r, 1)] += w * terms[r] * residual.y;
                }
            }
            let Some(solution) = normal.cholesky().map(|c| c.solve(&target)) else {
                return;
            };
            for ((terms, residual), w) in rows.iter().zip(&mut weights) {
                let fitted = (0..CUBIC_TERMS).fold(Vector2::zeros(), |acc: Vector2<f64>, k| {
                    acc + Vector2::new(solution[(k, 0)], solution[(k, 1)]) * terms[k]
                });
                *w = 1.0 / (residual - fitted).norm().max(RESIDUAL_FLOOR);
            }
            self.warp = Some(solution);
        }
    }
}

fn block_noise(detail: &Raster) -> Raster {
    let (columns, rows) = (
        detail.width.div_ceil(NOISE_BLOCK),
        detail.height.div_ceil(NOISE_BLOCK),
    );
    let data = (0..columns * rows)
        .into_par_iter()
        .map(|i| {
            let (x0, y0) = ((i % columns) * NOISE_BLOCK, (i / columns) * NOISE_BLOCK);
            let values = (y0..(y0 + NOISE_BLOCK).min(detail.height))
                .flat_map(|y| (x0..(x0 + NOISE_BLOCK).min(detail.width)).map(move |x| (x, y)))
                .map(|(x, y)| detail.get(x, y, 0).abs())
                .filter(|&v| v > 0.0)
                .collect();
            median(values) * 1.4826
        })
        .collect();
    Raster::from_data(columns, rows, 1, data)
}

fn star_detail(gray: &Raster, surround: &Raster) -> Raster {
    let mut detail = gaussian_blur(gray, CORE_SIGMA);
    detail
        .data
        .par_iter_mut()
        .zip(&surround.data)
        .for_each(|(d, s)| *d -= s);
    detail
}

pub fn star_strength(gray: &Raster) -> Raster {
    let mut detail = star_detail(gray, &gaussian_blur(gray, SURROUND_SIGMA));
    let noise = block_noise(&detail);
    let width = gray.width;
    detail.data.par_iter_mut().enumerate().for_each(|(i, d)| {
        *d /= noise
            .get(i % width / NOISE_BLOCK, i / width / NOISE_BLOCK, 0)
            .max(1e-9)
    });
    detail
}

pub fn detect_stars(gray: &Raster) -> Vec<Star> {
    let surround = gaussian_blur(gray, SURROUND_SIGMA);
    let detail = star_detail(gray, &surround);
    let noise = block_noise(&detail);
    let (width, height) = (gray.width, gray.height);
    let border = 3 * PEAK_RADIUS;
    if width <= 2 * border || height <= 2 * border {
        return Vec::new();
    }
    let mut found: Vec<(f32, Star)> = (border..height - border)
        .into_par_iter()
        .flat_map_iter(|y| {
            let (detail, noise, surround) = (&detail, &noise, &surround);
            (border..width - border).filter_map(move |x| {
                let value = detail.get(x, y, 0);
                let sigma = noise.get(x / NOISE_BLOCK, y / NOISE_BLOCK, 0).max(1e-9);
                if value < DETECTION_SIGMAS * sigma {
                    return None;
                }
                let window = || {
                    (y - PEAK_RADIUS..=y + PEAK_RADIUS).flat_map(move |yy| {
                        (x - PEAK_RADIUS..=x + PEAK_RADIUS).map(move |xx| (xx, yy))
                    })
                };
                let is_peak = window().all(|(xx, yy)| {
                    let other = detail.get(xx, yy, 0);
                    other < value || (other == value && (yy, xx) >= (y, x))
                });
                if !is_peak {
                    return None;
                }
                let mut sum = Vector2::zeros();
                let mut total = 0.0f64;
                for (xx, yy) in window() {
                    let (dx, dy) = (xx as f64 - x as f64, yy as f64 - y as f64);
                    let light = (gray.get(xx, yy, 0) - surround.get(xx, yy, 0)).max(0.0) as f64;
                    let w = light * (-(dx * dx + dy * dy) / 8.0).exp();
                    sum += Vector2::new(dx, dy) * w;
                    total += w;
                }
                (total > 0.0).then(|| {
                    (
                        value / sigma,
                        Vector2::new(x as f64, y as f64) + sum / total,
                    )
                })
            })
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.truncate(MAX_STARS);
    found.into_iter().map(|(_, star)| star).collect()
}

fn nearest(stars: &[Star], point: &Star) -> Option<(usize, f64)> {
    stars
        .iter()
        .enumerate()
        .map(|(i, s)| (i, (s - point).norm_squared()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, d)| (i, d.sqrt()))
}

fn moving_only(stars: &[Star], others: &[Star]) -> Vec<Star> {
    stars
        .par_iter()
        .filter(|s| nearest(others, s).is_none_or(|(_, d)| d > STATIONARY_DISTANCE))
        .copied()
        .collect()
}

struct Pattern {
    sides: [f64; 3],
    corners: [usize; 3],
}

fn patterns(stars: &[Star]) -> Vec<Pattern> {
    let mut triples: Vec<[usize; 3]> = stars
        .iter()
        .enumerate()
        .flat_map(|(i, star)| {
            let mut order: Vec<usize> = (0..stars.len()).filter(|&j| j != i).collect();
            order.sort_by(|&a, &b| {
                (stars[a] - star)
                    .norm_squared()
                    .total_cmp(&(stars[b] - star).norm_squared())
            });
            order.truncate(PATTERN_NEIGHBOURS);
            let pairs: Vec<[usize; 3]> = order
                .iter()
                .enumerate()
                .flat_map(|(k, &a)| {
                    order[k + 1..].iter().map(move |&b| {
                        let mut triple = [i, a, b];
                        triple.sort_unstable();
                        triple
                    })
                })
                .collect();
            pairs
        })
        .collect();
    triples.sort_unstable();
    triples.dedup();
    let mut patterns: Vec<Pattern> = triples
        .into_iter()
        .map(|[a, b, c]| {
            let mut opposite = [
                ((stars[b] - stars[c]).norm(), a),
                ((stars[a] - stars[c]).norm(), b),
                ((stars[a] - stars[b]).norm(), c),
            ];
            opposite.sort_by(|x, y| x.0.total_cmp(&y.0));
            Pattern {
                sides: opposite.map(|o| o.0),
                corners: opposite.map(|o| o.1),
            }
        })
        .collect();
    patterns.sort_by(|a, b| a.sides[2].total_cmp(&b.sides[2]));
    patterns
}

fn match_patterns(reference: &[Star], moving: &[Star]) -> Option<Matrix3<f64>> {
    let reference = &reference[..reference.len().min(PATTERN_STARS)];
    let moving = &moving[..moving.len().min(PATTERN_STARS)];
    let (from, to) = (patterns(reference), patterns(moving));
    let mut votes = vec![0u16; reference.len() * moving.len()];
    for pattern in &from {
        let start = to.partition_point(|t| t.sides[2] < pattern.sides[2] - SIDE_TOLERANCE);
        for candidate in &to[start..] {
            if candidate.sides[2] > pattern.sides[2] + SIDE_TOLERANCE {
                break;
            }
            if (0..2).all(|k| (candidate.sides[k] - pattern.sides[k]).abs() < SIDE_TOLERANCE) {
                for k in 0..3 {
                    votes[pattern.corners[k] * moving.len() + candidate.corners[k]] += 1;
                }
            }
        }
    }
    let strongest = |cells: &mut dyn Iterator<Item = usize>| {
        cells
            .map(|i| (votes[i], i))
            .max_by_key(|&(count, i)| (count, std::cmp::Reverse(i)))
            .filter(|&(count, _)| count >= MIN_VOTES)
            .map(|(_, i)| i)
    };
    let pairs: Vec<Correspondence> = (0..reference.len())
        .filter_map(|a| {
            let cell = strongest(&mut (a * moving.len()..(a + 1) * moving.len()))?;
            let b = cell % moving.len();
            let best = strongest(&mut (b..votes.len()).step_by(moving.len()))?;
            (best == cell).then(|| (reference[a], moving[b]))
        })
        .collect();
    let inliers = estimate_homography(&pairs, PATTERN_THRESHOLD, RANSAC_SEED)?;
    if inliers.len() < MIN_PATTERN_MATCHES || inliers.len() * 2 < pairs.len() {
        return None;
    }
    fit_homography(&pairs, &inliers)
}

fn refine(
    reference: &[Star],
    moving: &[Star],
    start: Matrix3<f64>,
    width: usize,
    height: usize,
) -> Option<StarTransform> {
    let mut transform = StarTransform::new(start, width, height);
    for radius in REFINE_RADII {
        let pairs: Vec<Correspondence> = reference
            .par_iter()
            .filter_map(|star| {
                let (u, v) = transform.map(star.x, star.y)?;
                let (index, distance) = nearest(moving, &Vector2::new(u, v))?;
                (distance < radius).then(|| (*star, moving[index]))
            })
            .collect();
        let inliers = estimate_homography(&pairs, radius, RANSAC_SEED)?;
        if inliers.len() < MIN_PATTERN_MATCHES {
            return None;
        }
        transform.homography = fit_homography(&pairs, &inliers)?;
        let kept: Vec<Correspondence> = pairs
            .into_iter()
            .filter(|p| transfer_error_sq(&transform.homography, p) < radius * radius)
            .collect();
        transform.fit_warp(&kept);
    }
    Some(transform)
}

pub fn register(
    stars: &[Vec<Star>],
    reference: usize,
    width: usize,
    height: usize,
) -> Vec<Option<StarTransform>> {
    let align = |a: &[Star], b: &[Star], start: Option<Matrix3<f64>>| {
        let solve = |a: &[Star], b: &[Star]| {
            let start = start.or_else(|| match_patterns(a, b))?;
            refine(a, b, start, width, height)
        };
        solve(&moving_only(a, b), &moving_only(b, a)).or_else(|| solve(a, b))
    };
    let mut transforms: Vec<Option<StarTransform>> = (0..stars.len())
        .into_par_iter()
        .map(|i| match i == reference {
            true => Some(StarTransform::identity(width, height)),
            false => align(&stars[reference], &stars[i], None),
        })
        .collect();
    let outward = (reference + 1..stars.len())
        .map(|i| (i, i - 1))
        .chain((0..reference).rev().map(|i| (i, i + 1)));
    for (i, neighbour) in outward {
        if transforms[i].is_some() {
            continue;
        }
        transforms[i] = transforms[neighbour].as_ref().and_then(|known| {
            let step = align(&stars[neighbour], &stars[i], None)?;
            let start = step.homography * known.homography;
            align(&stars[reference], &stars[i], Some(start))
        });
    }
    transforms
}
