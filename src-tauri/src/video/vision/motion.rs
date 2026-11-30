use serde::{Deserialize, Serialize};

use super::features::detect_among;
use super::flow::track_forward;
use super::frame::{GrayFrame, Pyramid, from_level, to_level};
use super::geometry::{Model, Pair, Transform, ransac};

pub const ANALYSIS_SIDE: u32 = 640;
const LEVELS: usize = 5;
const DETECTION_LEVEL: usize = 1;
const FEATURES: usize = 160;
const REFILL: usize = FEATURES * 7 / 10;
const GRID: usize = 8;
const SPACING: f32 = 1.0 / 60.0;
const INLIER_DISTANCE: f32 = 1.0 / 320.0;
const MIN_INLIERS: usize = 12;
const MIN_INLIER_RATIO: f32 = 0.15;
const SOFT_REACH: f32 = 2.5;
const SOFT_ROUNDS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Similarity {
    pub dx: f32,
    pub dy: f32,
    pub angle: f32,
    pub scale: f32,
}

impl Similarity {
    pub const IDENTITY: Self = Self {
        dx: 0.0,
        dy: 0.0,
        angle: 0.0,
        scale: 1.0,
    };

    pub(super) fn from_transform(transform: &Transform, units: [f32; 2]) -> Self {
        Self {
            dx: transform.tx / units[0],
            dy: transform.ty / units[1],
            angle: transform.angle(),
            scale: transform.scale(),
        }
    }

    pub(super) fn transform(&self, units: [f32; 2]) -> Transform {
        Transform::from_parts(
            self.scale,
            self.angle,
            [self.dx * units[0], self.dy * units[1]],
        )
    }
}

pub struct MotionFrame {
    pyramid: Pyramid,
}

impl MotionFrame {
    pub fn new(frame: GrayFrame) -> Self {
        Self {
            pyramid: Pyramid::new(frame, LEVELS),
        }
    }

    fn size(&self) -> [f32; 2] {
        let base = &self.pyramid.0[0];
        [base.width as f32, base.height as f32]
    }

    fn corners(&self, taken: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let [width, height] = self.size();
        let level = (self.pyramid.0.len() - 1).min(DETECTION_LEVEL);
        let detection = &self.pyramid.0[level];
        let taken: Vec<[f32; 2]> = taken.iter().map(|&point| to_level(point, level)).collect();
        detect_among(
            detection,
            [0.0, 0.0, detection.width as f32, detection.height as f32],
            FEATURES.saturating_sub(taken.len()),
            width.max(height) * SPACING / (1u32 << level) as f32,
            GRID,
            |_| true,
            &taken,
        )
        .into_iter()
        .map(|point| from_level(point, level))
        .collect()
    }
}

#[derive(Default)]
pub struct MotionTracker {
    points: Vec<[f32; 2]>,
}

impl MotionTracker {
    pub fn step(&mut self, previous: &MotionFrame, next: &MotionFrame) -> Option<Similarity> {
        let [width, height] = previous.size();
        if next.size() != [width, height] {
            self.points.clear();
            return None;
        }
        if self.points.is_empty() {
            self.points = previous.corners(&[]);
        }
        let center = [(width - 1.0) * 0.5, (height - 1.0) * 0.5];
        let centered = |point: [f32; 2]| [point[0] - center[0], point[1] - center[1]];
        let moved = track_forward(&previous.pyramid, &next.pyramid, &self.points);
        let pairs: Vec<Pair> = self
            .points
            .iter()
            .zip(&moved)
            .filter_map(|(&from, to)| Some((centered(from), centered((*to)?))))
            .collect();
        self.points = moved.into_iter().flatten().collect();
        if self.points.len() < REFILL {
            let added = next.corners(&self.points);
            self.points.extend(added);
        }
        estimate(&pairs, width, height)
    }
}

fn estimate(pairs: &[Pair], width: f32, height: f32) -> Option<Similarity> {
    let threshold = width.max(height) * INLIER_DISTANCE;
    let (found, _) = ransac::<Transform>(pairs, threshold)?;
    let transform = soften(pairs, found, threshold * SOFT_REACH).unwrap_or(found);
    let inliers = pairs
        .iter()
        .filter(|pair| transform.error(pair) <= threshold * threshold)
        .count();
    let reliable =
        inliers >= MIN_INLIERS && inliers as f32 >= MIN_INLIER_RATIO * pairs.len() as f32;
    reliable.then(|| Similarity::from_transform(&transform, [width, height]))
}

fn soften(pairs: &[Pair], mut transform: Transform, reach: f32) -> Option<Transform> {
    let limit = f64::from(reach * reach);
    for _ in 0..SOFT_ROUNDS {
        transform = Transform::fit_weighted(pairs.iter().map(|pair| {
            let share = f64::from(transform.error(pair)) / limit;
            (
                pair,
                if share < 1.0 {
                    (1.0 - share).powi(2)
                } else {
                    0.0
                },
            )
        }))?;
    }
    Some(transform)
}
