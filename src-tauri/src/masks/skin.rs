//! Skin mask: the AI foreground (or the face segmenter) tells where a person is, and a skin
//! colour model learned from that person's own face, or from the foreground when no face is
//! found, keeps only the pixels whose colour is skin. Eyes, brows, lips, teeth and hair are
//! cut out again when faces were found.

use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, GrayImage};
use rayon::prelude::*;

use crate::ai::guided_filter::fast_color_guided_filter;
use crate::masks::face::{FaceAnalysis, FacePart, compose_face_mask};

const WORK_SIZE: f32 = 1024.0;
const MIN_SEEDS: usize = 64;
const FACE_SEED: u8 = 204;
const FOREGROUND_SEED: u8 = 153;
const CORE_DISTANCE: f32 = 2.0;
const EDGE_DISTANCE: f32 = 3.5;
const OUTLIER_DISTANCE: f32 = 3.0;
const MIN_STD: [f32; 2] = [0.012, 0.008];
const DARK_SUM: [f32; 2] = [30.0, 90.0];
const WARMTH: [f32; 2] = [0.012, 0.035];
const CLEANUP_SIGMA: f32 = 1.0;
const REFINE_RADIUS: usize = 4;
const REFINE_EPS: f32 = 0.002;

const FEATURES: [FacePart; 6] = [
    FacePart::Eyebrows,
    FacePart::EyeWhites,
    FacePart::Iris,
    FacePart::Lips,
    FacePart::Teeth,
    FacePart::Hair,
];

/// Gaussian model of skin in rg chromaticity, which ignores how bright a pixel is, so shaded
/// and lit skin of one person fall on the same spot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinModel {
    mean: [f32; 2],
    inverse_covariance: [[f32; 2]; 2],
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn chromaticity([r, g, b]: [u8; 3]) -> Option<[f32; 2]> {
    let sum = r as f32 + g as f32 + b as f32;
    (sum >= DARK_SUM[0]).then(|| [r as f32 / sum, g as f32 / sum])
}

/// The classic YCbCr box for skin, only used to pick seeds when no face is found.
fn looks_like_skin([r, g, b]: [u8; 3]) -> bool {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    let cb = 128.0 + (b - y) * 0.564;
    let cr = 128.0 + (r - y) * 0.713;
    y > 40.0 && (77.0..=127.0).contains(&cb) && (133.0..=173.0).contains(&cr)
}

impl SkinModel {
    /// Average skin, from very light to very dark complexions.
    pub fn generic() -> Self {
        Self::from_moments(
            [0.44, 0.32],
            [[0.05f32.powi(2), 0.0], [0.0, 0.02f32.powi(2)]],
        )
    }

    fn from_moments(mean: [f32; 2], covariance: [[f32; 2]; 2]) -> Self {
        let a = covariance[0][0].max(MIN_STD[0].powi(2));
        let d = covariance[1][1].max(MIN_STD[1].powi(2));
        let limit = 0.95 * (a * d).sqrt();
        let b = covariance[0][1].clamp(-limit, limit);
        let determinant = a * d - b * b;
        Self {
            mean,
            inverse_covariance: [
                [d / determinant, -b / determinant],
                [-b / determinant, a / determinant],
            ],
        }
    }

    fn moments(samples: &[[f32; 2]]) -> ([f32; 2], [[f32; 2]; 2]) {
        let n = samples.len() as f32;
        let mean = samples
            .iter()
            .fold([0.0, 0.0], |acc, s| [acc[0] + s[0], acc[1] + s[1]])
            .map(|v| v / n);
        let mut covariance = [[0.0f32; 2]; 2];
        for s in samples {
            let d = [s[0] - mean[0], s[1] - mean[1]];
            covariance[0][0] += d[0] * d[0];
            covariance[0][1] += d[0] * d[1];
            covariance[1][1] += d[1] * d[1];
        }
        covariance[0][0] /= n;
        covariance[0][1] /= n;
        covariance[1][1] /= n;
        covariance[1][0] = covariance[0][1];
        (mean, covariance)
    }

    /// Fits the model, then fits it again without the samples it calls outliers (hair, lips or
    /// clothes that slipped into the seeds).
    pub fn fit(samples: &[[f32; 2]]) -> Option<Self> {
        if samples.len() < MIN_SEEDS {
            return None;
        }
        let (mean, covariance) = Self::moments(samples);
        let first = Self::from_moments(mean, covariance);
        let inliers: Vec<[f32; 2]> = samples
            .iter()
            .copied()
            .filter(|&s| first.distance(s) <= OUTLIER_DISTANCE)
            .collect();
        if inliers.len() < MIN_SEEDS {
            return Some(first);
        }
        let (mean, covariance) = Self::moments(&inliers);
        Some(Self::from_moments(mean, covariance))
    }

    pub fn distance(&self, p: [f32; 2]) -> f32 {
        let d = [p[0] - self.mean[0], p[1] - self.mean[1]];
        let m = self.inverse_covariance;
        (d[0] * (m[0][0] * d[0] + m[0][1] * d[1]) + d[1] * (m[1][0] * d[0] + m[1][1] * d[1]))
            .max(0.0)
            .sqrt()
    }

    /// How much a pixel looks like this skin, 0 to 1. Skin is always redder than it is green,
    /// which keeps greys and whites out even when the model is wide.
    pub fn probability(&self, rgb: [u8; 3]) -> f32 {
        let Some(p) = chromaticity(rgb) else {
            return 0.0;
        };
        let sum = rgb.iter().map(|&c| c as f32).sum::<f32>();
        (1.0 - smoothstep(CORE_DISTANCE, EDGE_DISTANCE, self.distance(p)))
            * smoothstep(DARK_SUM[0], DARK_SUM[1], sum)
            * smoothstep(WARMTH[0], WARMTH[1], p[0] - p[1])
    }
}

fn seeds(
    rgb: &[[u8; 3]],
    weights: &[u8],
    threshold: u8,
    accept: impl Fn([u8; 3]) -> bool + Sync,
) -> Vec<[f32; 2]> {
    rgb.par_iter()
        .zip(weights.par_iter())
        .filter(|&(&px, &w)| w >= threshold && accept(px))
        .filter_map(|(&px, _)| chromaticity(px))
        .collect()
}

fn resized(mask: &GrayImage, (w, h): (u32, u32)) -> GrayImage {
    if mask.dimensions() == (w, h) {
        mask.clone()
    } else {
        imageops::resize(mask, w, h, FilterType::Triangle)
    }
}

/// The skin of the people in `image`, at its full size.
pub fn compose_skin_mask(
    image: &DynamicImage,
    foreground: &GrayImage,
    faces: Option<&FaceAnalysis>,
) -> GrayImage {
    let (width, height) = image.dimensions();
    let scale = (WORK_SIZE / width.max(height) as f32).min(1.0);
    let work = (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    );

    let full_rgb = image.to_rgb8();
    let work_rgb = imageops::resize(&full_rgb, work.0, work.1, FilterType::Triangle);
    let pixels: Vec<[u8; 3]> = work_rgb.pixels().map(|p| p.0).collect();
    let foreground = resized(foreground, work);

    let faces = faces.filter(|analysis| !analysis.faces.is_empty());
    let face_skin = faces.map(|analysis| {
        resized(
            &compose_face_mask(image, analysis, &[FacePart::FaceSkin, FacePart::BodySkin]),
            work,
        )
    });
    let features =
        faces.map(|analysis| resized(&compose_face_mask(image, analysis, &FEATURES), work));

    let face_model = face_skin
        .as_ref()
        .and_then(|skin| SkinModel::fit(&seeds(&pixels, skin.as_raw(), FACE_SEED, |_| true)));
    let model = face_model
        .or_else(|| {
            SkinModel::fit(&seeds(
                &pixels,
                foreground.as_raw(),
                FOREGROUND_SEED,
                looks_like_skin,
            ))
        })
        .unwrap_or_else(SkinModel::generic);

    let values: Vec<u8> = (0..pixels.len())
        .into_par_iter()
        .map(|i| {
            let mut value = model.probability(pixels[i]) * foreground.as_raw()[i] as f32 / 255.0;
            if let Some(skin) = &face_skin {
                value = value.max(skin.as_raw()[i] as f32 / 255.0);
            }
            if let Some(features) = &features {
                value *= 1.0 - features.as_raw()[i] as f32 / 255.0;
            }
            (value.clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect();
    let mask = GrayImage::from_raw(work.0, work.1, values).unwrap_or_else(|| GrayImage::new(1, 1));
    let mask = imageops::blur(&mask, CLEANUP_SIGMA);

    fast_color_guided_filter(&full_rgb, &mask, REFINE_RADIUS, REFINE_EPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> [u8; 3] {
        [r, g, b]
    }

    #[test]
    fn generic_model_accepts_skin_and_rejects_other_colours() {
        let model = SkinModel::generic();
        for skin in [rgb(224, 172, 140), rgb(141, 85, 36), rgb(241, 194, 166)] {
            assert!(model.probability(skin) > 0.5, "{skin:?}");
        }
        for other in [rgb(40, 120, 220), rgb(60, 170, 70), rgb(128, 128, 128)] {
            assert!(model.probability(other) < 0.05, "{other:?}");
        }
    }

    #[test]
    fn fitted_model_follows_its_seeds_and_drops_outliers() {
        let mut samples: Vec<[f32; 2]> = (0..200)
            .map(|i| {
                let t = i as f32 / 200.0;
                [
                    0.40 + 0.02 * (t * 6.28).sin(),
                    0.33 + 0.01 * (t * 6.28).cos(),
                ]
            })
            .collect();
        samples.extend(std::iter::repeat_n([0.2, 0.3], 5));
        let model = SkinModel::fit(&samples).unwrap();
        assert!(model.distance([0.40, 0.33]) < 0.5);
        assert!(model.distance([0.2, 0.3]) > EDGE_DISTANCE);
    }

    #[test]
    fn too_few_seeds_fit_nothing() {
        assert!(SkinModel::fit(&[[0.4, 0.3]; 10]).is_none());
    }

    #[test]
    fn dark_pixels_are_not_skin() {
        assert_eq!(SkinModel::generic().probability(rgb(8, 5, 3)), 0.0);
    }
}
