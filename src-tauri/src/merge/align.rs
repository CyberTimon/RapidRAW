use crate::merge::features::{FeatureSet, detect_features};
use crate::merge::flow::FlowField;
use crate::merge::homography::{
    Correspondence, estimate_homography, fit_homography, transfer_error_sq,
};
use crate::merge::matching::match_features;
use crate::merge::raster::{Interpolation, Raster};
use nalgebra::{DMatrix, Matrix3, Vector2, Vector3};
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

const MAX_FEATURES: usize = 4000;
const INLIER_THRESHOLD: f64 = 2.0;
const MIN_INLIERS: usize = 24;
const MIN_INLIER_RATIO: f64 = 0.15;
const MAX_CORNER_SHIFT: f64 = 0.2;
const RANSAC_SEED: u64 = 0x5eed_a11c;
const IDENTITY_DISPLACEMENT: f64 = 0.3;
const MAX_LAYERS: usize = 3;
const MIN_AGREEMENT: f64 = 0.5;
const MIN_CALMNESS: f64 = 0.5;
const STILL_ERROR_RATIO: f64 = 1.3;
const COVERAGE_CELLS: f64 = 16.0;
const MOTION_SLACK: f64 = 4.0;
const MESH_CELLS: f64 = 13.0;
const MESH_STIFFNESS: f64 = 3.0;
const MESH_DAMPING: f64 = 0.02;
const MESH_TOLERANCES: [f64; 12] = [
    1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.35, 0.35, 0.35, 0.35, 0.35,
];

pub struct Placement {
    pub transform: Matrix3<f64>,
    pub mesh: Option<FlowField>,
}

impl Default for Placement {
    fn default() -> Self {
        Placement {
            transform: Matrix3::identity(),
            mesh: None,
        }
    }
}

pub struct AlignmentFeatures {
    features: FeatureSet,
    scale: f64,
    width: f64,
    height: f64,
}

impl AlignmentFeatures {
    pub fn detect(gray: &Raster, full_width: usize, full_height: usize) -> Self {
        assert_eq!(gray.channels, 1, "alignment features need a gray image");
        AlignmentFeatures {
            features: detect_features(gray, MAX_FEATURES),
            scale: full_width as f64 / gray.width as f64,
            width: full_width as f64,
            height: full_height as f64,
        }
    }

    pub fn filtered(&self, keep: impl Fn(f64, f64) -> bool) -> Self {
        let mut features = FeatureSet::default();
        for i in 0..self.features.len() {
            let position = self.full_resolution(i);
            if keep(position.x, position.y) {
                features.keypoints.push(self.features.keypoints[i]);
                features
                    .descriptors
                    .extend_from_slice(self.features.descriptor(i));
            }
        }
        AlignmentFeatures { features, ..*self }
    }

    fn full_resolution(&self, index: usize) -> Vector2<f64> {
        let kp = self.features.keypoints[index];
        Vector2::new(
            (kp.x as f64 + 0.5) * self.scale - 0.5,
            (kp.y as f64 + 0.5) * self.scale - 0.5,
        )
    }
}

pub fn apply(h: &Matrix3<f64>, x: f64, y: f64) -> Option<(f64, f64)> {
    let p = h * Vector3::new(x, y, 1.0);
    (p.z.abs() > 1e-12).then(|| (p.x / p.z, p.y / p.z))
}

fn is_plausible(h: &Matrix3<f64>, width: f64, height: f64) -> bool {
    let diagonal = (width * width + height * height).sqrt();
    [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)]
        .iter()
        .all(|&(x, y)| {
            apply(h, x, y).is_some_and(|(u, v)| {
                ((u - x).powi(2) + (v - y).powi(2)).sqrt() < MAX_CORNER_SHIFT * diagonal
            })
        })
}

#[derive(Default)]
struct Matches {
    features: Vec<usize>,
    points: Vec<Correspondence>,
}

#[derive(Default)]
struct Votes {
    inlier: usize,
    matched: usize,
}

struct Layer {
    votes: HashMap<usize, Votes>,
    fits: Vec<Option<Vec<usize>>>,
}

impl Layer {
    fn contains(&self, feature: usize) -> bool {
        self.agreement(&[feature]) > MIN_AGREEMENT
    }

    fn agreement(&self, features: &[usize]) -> f64 {
        let votes = || features.iter().filter_map(|f| self.votes.get(f));
        let matched: usize = votes().map(|v| v.matched).sum();
        votes().map(|v| v.inlier).sum::<usize>() as f64 / matched.max(1) as f64
    }
}

struct Matcher<'a> {
    reference: &'a AlignmentFeatures,
    threshold: f64,
}

impl<'a> Matcher<'a> {
    fn new(reference: &'a AlignmentFeatures) -> Self {
        Matcher {
            reference,
            threshold: INLIER_THRESHOLD * reference.scale.max(1.0),
        }
    }

    fn matches(&self, moving: &AlignmentFeatures) -> Matches {
        let (features, points) = match_features(&self.reference.features, &moving.features)
            .into_iter()
            .map(|(a, b)| {
                let from = self.reference.full_resolution(a);
                (a, (from, moving.full_resolution(b)))
            })
            .unzip();
        Matches { features, points }
    }

    fn transform(&self, points: &[Correspondence], inliers: &[usize]) -> Option<Matrix3<f64>> {
        if inliers.len() < MIN_INLIERS {
            return None;
        }
        fit_homography(points, inliers)
            .filter(|h| is_plausible(h, self.reference.width, self.reference.height))
    }

    fn coverage_and_motion(&self, layer: &Layer, matches: &[Matches]) -> (f64, f64) {
        let cell = self.reference.width.max(self.reference.height) / COVERAGE_CELLS;
        let (mut coverage, mut motion, mut count) = (0, 0.0, 0);
        for (fit, m) in layer.fits.iter().zip(matches) {
            let members = fit
                .iter()
                .flatten()
                .filter(|&&i| layer.contains(m.features[i]))
                .map(|&i| m.points[i]);
            let covered: HashSet<(usize, usize)> = members
                .clone()
                .map(|(from, _)| ((from.x / cell) as usize, (from.y / cell) as usize))
                .collect();
            let mut motions: Vec<f64> = members.map(|(from, to)| (to - from).norm()).collect();
            if motions.is_empty() {
                continue;
            }
            motions.sort_unstable_by(f64::total_cmp);
            coverage += covered.len();
            motion += motions[motions.len() / 2];
            count += 1;
        }
        (coverage as f64, motion / count.max(1) as f64)
    }

    fn dominant(&self, points: &[Correspondence]) -> Option<Vec<usize>> {
        estimate_homography(points, self.threshold, RANSAC_SEED)
            .filter(|found| found.len() as f64 >= MIN_INLIER_RATIO * points.len() as f64)
    }

    fn fits(&self, matches: &Matches) -> Vec<Vec<usize>> {
        let mut fits = Vec::new();
        let mut left: Vec<usize> = (0..matches.points.len()).collect();
        for _ in 0..MAX_LAYERS {
            let points: Vec<Correspondence> = left.iter().map(|&i| matches.points[i]).collect();
            let Some(found) = self.dominant(&points) else {
                break;
            };
            let inliers: Vec<usize> = found.into_iter().map(|i| left[i]).collect();
            let used: HashSet<usize> = inliers.iter().copied().collect();
            left.retain(|i| !used.contains(i));
            if self.transform(&matches.points, &inliers).is_some() {
                fits.push(inliers);
            }
        }
        fits
    }

    fn layers(&self, matches: &[Matches]) -> Vec<Layer> {
        let mut found: Vec<(usize, Vec<usize>)> = matches
            .par_iter()
            .enumerate()
            .flat_map_iter(|(index, m)| self.fits(m).into_iter().map(move |fit| (index, fit)))
            .collect();
        found.sort_by_key(|(_, fit)| Reverse(fit.len()));
        let mut layers: Vec<Layer> = Vec::new();
        for (index, fit) in found {
            let features: Vec<usize> = fit.iter().map(|&i| matches[index].features[i]).collect();
            let home = layers
                .iter_mut()
                .filter(|layer| layer.fits[index].is_none())
                .map(|layer| (layer.agreement(&features), layer))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .filter(|(agreement, _)| *agreement > MIN_AGREEMENT);
            let layer = match home {
                Some((_, layer)) => layer,
                None => {
                    layers.push(Layer {
                        votes: HashMap::new(),
                        fits: matches.iter().map(|_| None).collect(),
                    });
                    layers.last_mut().unwrap()
                }
            };
            for &feature in &matches[index].features {
                layer.votes.entry(feature).or_default().matched += 1;
            }
            for feature in features {
                layer.votes.entry(feature).or_default().inlier += 1;
            }
            layer.fits[index] = Some(fit);
        }
        let mut scored: Vec<(f64, f64, Layer)> = layers
            .into_iter()
            .map(|layer| {
                let (coverage, motion) = self.coverage_and_motion(&layer, matches);
                (
                    coverage,
                    motion + MOTION_SLACK * self.reference.scale,
                    layer,
                )
            })
            .collect();
        let calmest = scored.iter().map(|s| s.1).fold(f64::MAX, f64::min);
        let score = |s: &(f64, f64, Layer)| s.0 * (calmest / s.1).max(MIN_CALMNESS);
        scored.sort_by(|a, b| score(b).total_cmp(&score(a)));
        scored.into_iter().map(|s| s.2).collect()
    }

    fn place(&self, matches: &Matches, layers: &[Layer]) -> Option<Placement> {
        let (background, others) = layers.split_first()?;
        let members: Vec<Correspondence> = (0..matches.points.len())
            .filter(|&i| background.contains(matches.features[i]))
            .map(|i| matches.points[i])
            .collect();
        let inliers = self.dominant(&members)?;
        let transform = self.transform(&members, &inliers)?;
        let error = |t: &Matrix3<f64>| {
            let mut errors: Vec<f64> = inliers
                .iter()
                .map(|&i| transfer_error_sq(t, &members[i]))
                .collect();
            errors.sort_unstable_by(f64::total_cmp);
            errors[errors.len() / 2]
        };
        let freedom = 1.0 - 4.0 / inliers.len() as f64;
        if error(&Matrix3::identity()) * freedom <= STILL_ERROR_RATIO * error(&transform) {
            return Some(Placement::default());
        }
        let points: Vec<Correspondence> = (0..matches.points.len())
            .filter(|&i| !others.iter().any(|l| l.contains(matches.features[i])))
            .map(|i| matches.points[i])
            .collect();
        Some(Placement {
            transform,
            mesh: self.mesh(&transform, &points),
        })
    }

    fn mesh(&self, transform: &Matrix3<f64>, points: &[Correspondence]) -> Option<FlowField> {
        let (width, height) = (self.reference.width, self.reference.height);
        let cell = width.max(height) / MESH_CELLS;
        let columns = (width / cell).round().max(2.0) as usize;
        let rows = (height / cell).round().max(2.0) as usize;
        let inverse = transform.try_inverse()?;
        let samples: Vec<_> = points
            .iter()
            .filter_map(|(from, to)| {
                let (x, y) = apply(&inverse, to.x, to.y)?;
                let gx = ((from.x + 0.5) / width * columns as f64 - 0.5)
                    .clamp(0.0, (columns - 1) as f64);
                let gy =
                    ((from.y + 0.5) / height * rows as f64 - 0.5).clamp(0.0, (rows - 1) as f64);
                let (left, top) = ((gx as usize).min(columns - 2), (gy as usize).min(rows - 2));
                let (fx, fy) = (gx - left as f64, gy - top as f64);
                let node = top * columns + left;
                let nodes = [
                    (node, (1.0 - fx) * (1.0 - fy)),
                    (node + 1, fx * (1.0 - fy)),
                    (node + columns, (1.0 - fx) * fy),
                    (node + columns + 1, fx * fy),
                ];
                Some((nodes, Vector2::new(x, y) - from))
            })
            .collect();

        let count = columns * rows;
        let mut prior = DMatrix::<f64>::identity(count, count) * MESH_DAMPING;
        let mut bend = |nodes: &[(usize, f64)]| {
            for &(a, wa) in nodes {
                for &(b, wb) in nodes {
                    prior[(a, b)] += MESH_STIFFNESS * wa * wb;
                }
            }
        };
        for y in 0..rows {
            for x in 0..columns {
                let i = y * columns + x;
                if x + 2 < columns {
                    bend(&[(i, 1.0), (i + 1, -2.0), (i + 2, 1.0)]);
                }
                if y + 2 < rows {
                    bend(&[(i, 1.0), (i + columns, -2.0), (i + 2 * columns, 1.0)]);
                }
                if x + 1 < columns && y + 1 < rows {
                    let below = i + columns;
                    bend(&[(i, 1.0), (i + 1, -1.0), (below, -1.0), (below + 1, 1.0)]);
                }
            }
        }

        let mut shifts = DMatrix::<f64>::zeros(count, 2);
        for tolerance in MESH_TOLERANCES.map(|t| t * self.threshold) {
            let mut normal = prior.clone();
            let mut target = DMatrix::<f64>::zeros(count, 2);
            for (nodes, offset) in &samples {
                let current = nodes.iter().fold(Vector2::zeros(), |sum, &(i, w)| {
                    sum + Vector2::new(shifts[(i, 0)], shifts[(i, 1)]) * w
                });
                let error = (current - offset).norm_squared() / tolerance.powi(2);
                let trust = (1.0 + error).powi(-2);
                for &(a, wa) in nodes {
                    target[(a, 0)] += trust * wa * offset.x;
                    target[(a, 1)] += trust * wa * offset.y;
                    for &(b, wb) in nodes {
                        normal[(a, b)] += trust * wa * wb;
                    }
                }
            }
            shifts = normal.cholesky()?.solve(&target);
        }
        let largest = shifts.row_iter().map(|s| s.norm()).fold(0.0, f64::max);
        (largest >= IDENTITY_DISPLACEMENT).then(|| {
            let (sx, sy) = (columns as f64 / width, rows as f64 / height);
            let vectors = shifts
                .row_iter()
                .map(|s| [(s[0] * sx) as f32, (s[1] * sy) as f32])
                .collect();
            FlowField::new(columns, rows, vectors)
        })
    }
}

pub fn estimate_transform(
    reference: &AlignmentFeatures,
    moving: &AlignmentFeatures,
) -> Option<Matrix3<f64>> {
    let matcher = Matcher::new(reference);
    let points = matcher.matches(moving).points;
    matcher.transform(&points, &matcher.dominant(&points)?)
}

pub fn align_series(features: &[&AlignmentFeatures], reference: usize) -> Vec<Option<Placement>> {
    let matcher = Matcher::new(features[reference]);
    let matches: Vec<Matches> = (0..features.len())
        .map(|i| {
            if i == reference {
                Matches::default()
            } else {
                matcher.matches(features[i])
            }
        })
        .collect();
    let layers = matcher.layers(&matches);
    let mut placements: Vec<Option<Placement>> = matches
        .par_iter()
        .map(|m| matcher.place(m, &layers))
        .collect();
    placements[reference] = Some(Placement::default());
    placements
}

pub fn max_displacement(h: &Matrix3<f64>, width: f64, height: f64) -> f64 {
    [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)]
        .iter()
        .map(|&(x, y)| {
            apply(h, x, y).map_or(f64::INFINITY, |(u, v)| {
                ((u - x).powi(2) + (v - y).powi(2)).sqrt()
            })
        })
        .fold(0.0, f64::max)
}

pub fn downscaled(h: &Matrix3<f64>, factor: f64) -> Matrix3<f64> {
    let offset = 0.5 * factor - 0.5;
    let to_full = Matrix3::new(factor, 0.0, offset, 0.0, factor, offset, 0.0, 0.0, 1.0);
    let from_full = to_full.try_inverse().expect("scaling matrix is invertible");
    from_full * h * to_full
}

pub fn scaled(h: &Matrix3<f64>, factor: f64) -> Matrix3<f64> {
    if *h == Matrix3::identity() {
        *h
    } else {
        downscaled(h, factor)
    }
}

pub fn warp(
    source: &Raster,
    h: &Matrix3<f64>,
    width: usize,
    height: usize,
    interpolation: Interpolation,
) -> (Raster, Vec<f32>) {
    warp_with(source, width, height, interpolation, |x, y| apply(h, x, y))
}

pub fn warp_with(
    source: &Raster,
    width: usize,
    height: usize,
    interpolation: Interpolation,
    map: impl Fn(f64, f64) -> Option<(f64, f64)> + Sync,
) -> (Raster, Vec<f32>) {
    let ch = source.channels;
    let mut out = Raster::new(width, height, ch);
    let mut valid = vec![0.0f32; width * height];
    let (sw, sh) = (source.width as f64, source.height as f64);
    out.data
        .par_chunks_mut(width * ch)
        .zip(valid.par_chunks_mut(width))
        .enumerate()
        .for_each(|(y, (row, valid_row))| {
            let mut sample = [0.0f32; 4];
            for x in 0..width {
                let Some((u, v)) = map(x as f64, y as f64) else {
                    continue;
                };
                source.sample(interpolation, u as f32, v as f32, &mut sample[..ch]);
                row[x * ch..x * ch + ch].copy_from_slice(&sample[..ch]);
                let edge = (u + 0.5).min(v + 0.5).min(sw - 0.5 - u).min(sh - 0.5 - v);
                valid_row[x] = (edge as f32).clamp(0.0, 1.0);
            }
        });
    (out, valid)
}
