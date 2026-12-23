use crate::merge::focus::align::{LensWarp, MIN_QUALITY, build_pyramid, solve};
use crate::merge::raster::{
    Raster, Rect, crop, encoded_luminance, fit_size, map_pixels, median, percentile, resize_area,
    tone_gray,
};
use crate::render::agx::agx;
use crate::render::color_space::{
    luminance, srgb_decode, srgb_encode, srgb_to_working, working_to_srgb,
};
use crate::render::hdr::{Knee, MIDDLE_GREY, basic_raw_display, scene_linear_knee};
use glam::{Mat3, Vec3};
use image::DynamicImage;
use nalgebra::{SMatrix, SVector};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub const KNOTS: usize = 16;
const FIRST_KNOT_EV: f32 = -11.0;
const MIN_SCENE: f32 = 1.0e-5;
const MAX_SCENE: f32 = 16.0;
const WHITE_SHARE: f32 = 0.99;

const PROXY_SHORT_SIDE: usize = 112;
const SQUARE: std::ops::Range<f64> = 0.9..1.1;
const CERTAIN_QUALITY: f64 = 0.6;
const MARGIN: f64 = 0.12;
const CLIPPED: f32 = 0.97;
const MAX_CLIPPED_SHARE: f32 = 0.01;
const FLAT_SHARE: f64 = 0.6;
const MIN_SAMPLES: usize = 400;
const MAX_SAMPLES: usize = 1000;
const MIDTONES: std::ops::Range<f32> = 0.05..0.95;
const GREY: f32 = 0.02;

const ITERATIONS: usize = 6;
const DIFFERENCE_STEP: f32 = 1.0e-3;
const MAX_STEP: f32 = 0.3;
const OUTLIER: f32 = 0.06;
const MAX_EXPOSURE: f32 = 4.0;
const MIX_PRIOR: f64 = 5.0e-4;
const CURVE_PRIOR: f64 = 1.0e-4;
const CURVE_SMOOTHNESS: f64 = 1.0e-3;
const WHITE_PRIOR: f64 = 1.0e-2;

const MIXES: [(usize, usize); 6] = [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)];
const MIX_COUNT: usize = MIXES.len();

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorMatch {
    pub exposure: f32,
    pub matrix: [[f32; 3]; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraMatch {
    pub basic: ColorMatch,
    pub agx: ColorMatch,
    pub curve: [f32; KNOTS],
}

impl ColorMatch {
    pub fn apply(&self, scene: Vec3) -> Vec3 {
        Mat3::from_cols_array_2d(&self.matrix) * scene
    }
}

impl CameraMatch {
    pub fn color(&self, agx: bool) -> &ColorMatch {
        if agx { &self.agx } else { &self.basic }
    }

    pub fn encoded(&self, scene: f32) -> f32 {
        curve_value(&self.curve, scene)
    }

    pub fn white_level(&self) -> f32 {
        let white = WHITE_SHARE * self.curve[KNOTS - 1];
        let (mut dark, mut bright) = (MIDDLE_GREY.log2(), MAX_SCENE.log2());
        for _ in 0..24 {
            let middle = 0.5 * (dark + bright);
            if self.encoded(middle.exp2()) < white {
                dark = middle;
            } else {
                bright = middle;
            }
        }
        bright
    }

    pub fn hdr_knee(&self) -> Knee {
        scene_linear_knee(
            |scene| srgb_decode(self.encoded(scene)),
            MIDDLE_GREY,
            MAX_SCENE,
        )
    }
}

pub fn shader_constants() -> String {
    format!(
        "const CAMERA_FIRST_KNOT_EV: f32 = {:?};\n\
         const CAMERA_LAST_KNOT: i32 = {};\n\
         const CAMERA_MIN_SCENE: f32 = {:?};\n",
        FIRST_KNOT_EV,
        KNOTS - 1,
        MIN_SCENE
    )
}

fn curve_value(curve: &[f32], scene: f32) -> f32 {
    let level = scene.max(MIN_SCENE).log2();
    let position = (level - FIRST_KNOT_EV).clamp(0.0, (KNOTS - 1) as f32);
    let index = (position as usize).min(KNOTS - 2);
    let t = position - index as f32;
    let s = 1.0 - t;
    let weights = [
        s * s * s,
        t * t * (3.0 * t - 6.0) + 4.0,
        s * s * (3.0 * s - 6.0) + 4.0,
        t * t * t,
    ];
    let sum: f32 = weights
        .iter()
        .enumerate()
        .map(|(i, weight)| weight * curve[(index + i).saturating_sub(1).min(KNOTS - 1)])
        .sum();
    sum / 6.0
}

fn knot_level(knot: usize) -> f32 {
    FIRST_KNOT_EV + knot as f32
}

fn basic_encoded(level: f32) -> f32 {
    srgb_encode(basic_raw_display(level.exp2()))
}

fn shrink<const C: usize>(
    (width, height): (usize, usize),
    pixel: impl Fn(usize, usize) -> [f32; C] + Sync,
) -> Raster {
    let (w, h) = fit_size(
        width,
        height,
        PROXY_SHORT_SIDE * width.max(height) / width.min(height),
    );
    let mut out = Raster::new(w, h, C);
    out.data
        .par_chunks_exact_mut(w * C)
        .enumerate()
        .for_each(|(y, row)| {
            let rows = y * height / h..(y + 1) * height / h;
            for (x, cell) in row.as_chunks_mut::<C>().0.iter_mut().enumerate() {
                let columns = x * width / w..(x + 1) * width / w;
                let mut sum = [0.0f32; C];
                for sy in rows.clone() {
                    for sx in columns.clone() {
                        for (total, value) in sum.iter_mut().zip(pixel(sx, sy)) {
                            *total += value;
                        }
                    }
                }
                let share = 1.0 / (rows.len() * columns.len()) as f32;
                *cell = sum.map(|total| total * share);
            }
        });
    out
}

pub fn scene_proxy(
    size: (usize, usize),
    camera: impl Fn(usize, usize) -> [f32; 3] + Sync,
    to_working: impl Fn([f32; 3]) -> [f32; 3] + Sync,
) -> Raster {
    let proxy = shrink(size, |x, y| {
        let [r, g, b] = camera(x, y);
        let clipped = r.max(g).max(b) >= CLIPPED;
        [r, g, b, clipped as u8 as f32]
    });
    map_pixels(&proxy, 4, |camera, out| {
        out[..3].copy_from_slice(&to_working([camera[0], camera[1], camera[2]]));
        out[3] = camera[3];
    })
}

fn preview_proxy(preview: &DynamicImage) -> Raster {
    let converted;
    let rgb = match preview.as_rgb8() {
        Some(rgb) => rgb,
        None => {
            converted = preview.to_rgb8();
            &converted
        }
    };
    let decoded: [f32; 256] = std::array::from_fn(|code| srgb_decode(code as f32 / 255.0));
    shrink((rgb.width() as usize, rgb.height() as usize), |x, y| {
        rgb.get_pixel(x as u32, y as u32)
            .0
            .map(|code| decoded[code as usize])
    })
}

fn quarter_turn(image: &Raster) -> Raster {
    let mut out = Raster::new(image.height, image.width, image.channels);
    for (index, pixel) in out.data.chunks_exact_mut(image.channels).enumerate() {
        let (x, y) = (index % image.height, index / image.height);
        pixel.copy_from_slice(image.pixel(y, image.height - 1 - x));
    }
    out
}

fn aspect(image: &Raster) -> f64 {
    image.width as f64 / image.height as f64
}

fn crop_to_aspect(image: &Raster, target: f64) -> Raster {
    let (width, height) = (image.width, image.height);
    let (w, h) = if aspect(image) > target {
        ((height as f64 * target).round() as usize, height)
    } else {
        (width, (width as f64 / target).round() as usize)
    };
    let (w, h) = (w.clamp(1, width), h.clamp(1, height));
    let rect = Rect {
        x: (width - w) / 2,
        y: (height - h) / 2,
        width: w,
        height: h,
    };
    crop(image, &rect).into_owned()
}

fn scene_luma(scene: &Raster) -> Raster {
    let luma = map_pixels(scene, 1, |pixel, out| out[0] = luminance(pixel).max(0.0));
    let gain = MIDDLE_GREY / median(luma.data.clone()).max(MIN_SCENE);
    tone_gray(&luma, gain)
}

struct Sample {
    scene: Vec3,
    target: Vec3,
}

struct Aligned {
    scene: Raster,
    luma: Raster,
    preview: Raster,
    warp: LensWarp,
    quality: f64,
}

impl Aligned {
    fn new(scene: &Raster, preview: &Raster) -> Option<Self> {
        let scene = crop_to_aspect(scene, aspect(preview));
        if scene.width > preview.width || scene.height > preview.height {
            return None;
        }
        let preview = resize_area(preview, scene.width, scene.height);
        let luma = scene_luma(&scene);
        let pose = solve(
            &build_pyramid(&luma, &encoded_luminance(&preview)),
            LensWarp::identity(scene.width, scene.height),
        );
        Some(Self {
            scene,
            luma,
            preview,
            warp: pose.warp,
            quality: pose.quality,
        })
    }

    fn samples(&self) -> Vec<Sample> {
        let (width, height) = (self.scene.width, self.scene.height);
        let slope = |x: usize, y: usize| {
            let (x, y) = (x as isize, y as isize);
            let at = |x, y| self.luma.get_clamped(x, y, 0);
            (at(x + 1, y) - at(x - 1, y)).abs() + (at(x, y + 1) - at(x, y - 1)).abs()
        };
        let margin = |side: usize| (side as f64 * MARGIN) as usize;
        let (left, top) = (margin(width), margin(height));
        let inside: Vec<(usize, usize)> = (top..height - top)
            .flat_map(|y| (left..width - left).map(move |x| (x, y)))
            .collect();
        let flat = percentile(
            inside.iter().map(|&(x, y)| slope(x, y)).collect(),
            FLAT_SHARE,
        );
        let covered = |at: f64, side: usize| (0.0..=(side - 1) as f64).contains(&at);

        let samples: Vec<Sample> = inside
            .into_iter()
            .filter(|&(x, y)| self.scene.get(x, y, 3) < MAX_CLIPPED_SHARE && slope(x, y) <= flat)
            .filter_map(|(x, y)| {
                let (u, v) = self.warp.apply(x as f64, y as f64);
                if !covered(u, self.preview.width) || !covered(v, self.preview.height) {
                    return None;
                }
                let mut shown = [0.0f32; 3];
                self.preview.bilinear(u as f32, v as f32, &mut shown);
                Some(Sample {
                    scene: Vec3::from_slice(&self.scene.pixel(x, y)[..3]),
                    target: Vec3::from_array(shown.map(srgb_encode)),
                })
            })
            .collect();
        let stride = samples.len().div_ceil(MAX_SAMPLES).max(1);
        samples.into_iter().step_by(stride).collect()
    }
}

fn may_cover(scene: &Raster, preview: &Raster) -> bool {
    let (scene, preview) = (aspect(scene), aspect(preview));
    SQUARE.contains(&scene) || SQUARE.contains(&preview) || (scene > 1.0) == (preview > 1.0)
}

fn align(scene: &Raster, mut preview: Raster) -> Option<Aligned> {
    let mut best: Option<Aligned> = None;
    for _ in 0..4 {
        if may_cover(scene, &preview)
            && let Some(aligned) = Aligned::new(scene, &preview)
            && best
                .as_ref()
                .is_none_or(|best| aligned.quality > best.quality)
        {
            let is_certain = aligned.quality >= CERTAIN_QUALITY;
            best = Some(aligned);
            if is_certain {
                break;
            }
        }
        preview = quarter_turn(&preview);
    }
    best.filter(|aligned| aligned.quality >= MIN_QUALITY)
}

fn mixed(mixes: &[f32]) -> Mat3 {
    let mut rows = [[0.0f32; 3]; 3];
    for (&(row, column), &mix) in MIXES.iter().zip(mixes) {
        rows[row][column] = mix;
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row[index] = 1.0 - row.iter().sum::<f32>();
    }
    Mat3::from_cols_array_2d(&rows).transpose()
}

fn as_preview(display: Vec3) -> Vec3 {
    let srgb = working_to_srgb() * display.map(srgb_decode);
    srgb.map(|c| srgb_encode(c.clamp(0.0, 1.0)))
}

fn minimize<const N: usize>(
    samples: &[Sample],
    mut unknowns: SVector<f32, N>,
    display: impl Fn(&SVector<f32, N>, Vec3) -> Vec3 + Sync,
    regularize: impl Fn(&SVector<f32, N>, &mut SMatrix<f64, N, N>, &mut SVector<f64, N>),
    constrain: impl Fn(&mut SVector<f32, N>),
) -> Option<SVector<f32, N>> {
    let share = 1.0 / (3 * samples.len()) as f64;
    for _ in 0..ITERATIONS {
        let moved: [SVector<f32, N>; N] = std::array::from_fn(|index| {
            let mut moved = unknowns;
            moved[index] += DIFFERENCE_STEP;
            moved
        });
        let rows: Vec<[(SVector<f64, N>, f32); 3]> = samples
            .par_iter()
            .map(|sample| {
                let shown = as_preview(display(&unknowns, sample.scene));
                let changes: [Vec3; N] = std::array::from_fn(|index| {
                    (as_preview(display(&moved[index], sample.scene)) - shown) / DIFFERENCE_STEP
                });
                std::array::from_fn(|c| {
                    let slopes = SVector::from_fn(|index, _| changes[index][c] as f64);
                    (slopes, sample.target[c] - shown[c])
                })
            })
            .collect();

        let mut normal = SMatrix::<f64, N, N>::zeros();
        let mut rhs = SVector::<f64, N>::zeros();
        for (slopes, residual) in rows.iter().flatten() {
            let weight = share / (1.0 + (residual / OUTLIER).powi(2)) as f64;
            normal += weight * slopes * slopes.transpose();
            rhs += weight * *residual as f64 * slopes;
        }
        for mix in 0..MIX_COUNT {
            normal[(mix, mix)] += MIX_PRIOR;
            rhs[mix] -= MIX_PRIOR * unknowns[mix] as f64;
        }
        regularize(&unknowns, &mut normal, &mut rhs);

        let step = normal.cholesky()?.solve(&rhs).cast::<f32>();
        unknowns += step.map(|change| change.clamp(-MAX_STEP, MAX_STEP));
        constrain(&mut unknowns);
    }
    Some(unknowns)
}

fn basic_exposure(samples: &[Sample]) -> f32 {
    const STEPS: usize = 512;
    let level = |step: usize| FIRST_KNOT_EV * (1.0 - step as f32 / (STEPS - 1) as f32);
    let shown: Vec<f32> = (0..STEPS).map(|step| basic_encoded(level(step))).collect();
    let offsets = samples
        .iter()
        .flat_map(|sample| {
            let target = srgb_to_working() * sample.target.map(srgb_decode);
            (0..3).map(move |c| (sample.scene[c], srgb_encode(target[c])))
        })
        .filter(|(scene, target)| *scene > MIN_SCENE && MIDTONES.contains(target))
        .map(|(scene, target)| {
            level(shown.partition_point(|&v| v < target).min(STEPS - 1)) - scene.log2()
        })
        .collect();
    median(offsets).clamp(-MAX_EXPOSURE, MAX_EXPOSURE)
}

fn fit_basic(samples: &[Sample], exposure: f32) -> Option<(Mat3, [f32; KNOTS])> {
    let gain = exposure.exp2();
    let is_white = |knot: usize| knot_level(knot) >= exposure;
    let prior: [f32; KNOTS] = std::array::from_fn(|knot| match knot {
        0 => 0.0,
        _ if is_white(knot) => 1.0,
        _ => basic_encoded(knot_level(knot)),
    });
    let mut start = SVector::<f32, { MIX_COUNT + KNOTS }>::zeros();
    start.as_mut_slice()[MIX_COUNT..].copy_from_slice(&prior);

    let fitted = minimize(
        samples,
        start,
        |unknowns, scene| {
            let (mixes, curve) = unknowns.as_slice().split_at(MIX_COUNT);
            (mixed(mixes) * scene * gain).map(|c| curve_value(curve, c))
        },
        |unknowns, normal, rhs| {
            let drift = |knot: usize| (unknowns[MIX_COUNT + knot] - prior[knot]) as f64;
            for knot in 0..KNOTS {
                let weight = if is_white(knot) {
                    WHITE_PRIOR
                } else {
                    CURVE_PRIOR
                };
                let index = MIX_COUNT + knot;
                normal[(index, index)] += weight;
                rhs[index] -= weight * drift(knot);
            }
            for knot in 1..KNOTS - 1 {
                let bend = [(knot - 1, 1.0), (knot, -2.0), (knot + 1, 1.0)];
                let bent: f64 = bend.iter().map(|&(at, factor)| factor * drift(at)).sum();
                for &(a, left) in &bend {
                    rhs[MIX_COUNT + a] -= CURVE_SMOOTHNESS * left * bent;
                    for &(b, right) in &bend {
                        normal[(MIX_COUNT + a, MIX_COUNT + b)] += CURVE_SMOOTHNESS * left * right;
                    }
                }
            }
        },
        |unknowns| {
            let mut floor = 0.0f32;
            for value in &mut unknowns.as_mut_slice()[MIX_COUNT..] {
                *value = value.clamp(floor, 1.0);
                floor = *value;
            }
        },
    )?;
    let (mixes, curve) = fitted.as_slice().split_at(MIX_COUNT);
    Some((mixed(mixes), std::array::from_fn(|knot| curve[knot])))
}

fn fit_agx(samples: &[Sample], exposure: f32) -> Option<(Mat3, f32)> {
    let mut start = SVector::<f32, { MIX_COUNT + 1 }>::zeros();
    start[MIX_COUNT] = exposure;
    let fitted = minimize(
        samples,
        start,
        |unknowns, scene| {
            let (mixes, exposure) = unknowns.as_slice().split_at(MIX_COUNT);
            agx().tonemap(mixed(mixes) * scene * exposure[0].exp2())
        },
        |_, _, _| {},
        |unknowns| {
            unknowns[MIX_COUNT] = unknowns[MIX_COUNT].clamp(-MAX_EXPOSURE, MAX_EXPOSURE);
        },
    )?;
    let (mixes, exposure) = fitted.as_slice().split_at(MIX_COUNT);
    Some((mixed(mixes), exposure[0]))
}

pub fn fit(scene: &Raster, preview: &DynamicImage) -> Option<CameraMatch> {
    let samples = align(scene, preview_proxy(preview))?.samples();
    if samples.len() < MIN_SAMPLES {
        return None;
    }
    let is_grey = samples
        .iter()
        .all(|sample| sample.target.max_element() - sample.target.min_element() < GREY);
    let color = |matrix: Mat3, exposure: f32| {
        let shared = matrix.transpose() * Vec3::splat(1.0 / 3.0);
        let matrix = if is_grey {
            Mat3::from_cols(shared, shared, shared).transpose()
        } else {
            matrix
        };
        ColorMatch {
            exposure,
            matrix: matrix.to_cols_array_2d(),
        }
    };
    let exposure = basic_exposure(&samples);
    let (basic, curve) = fit_basic(&samples, exposure)?;
    let (agx, agx_exposure) = fit_agx(&samples, exposure)?;
    Some(CameraMatch {
        basic: color(basic, exposure),
        agx: color(agx, agx_exposure),
        curve,
    })
}
