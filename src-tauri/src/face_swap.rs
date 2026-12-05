//! Face swap for Facial Refine: the face of a person in another photo (another frame of the
//! same burst, usually) replaces the face in the open image.
//!
//! Everything happens on the linear values of both images, never on 8 bit previews, so the
//! swapped face keeps the dynamic range of its file: highlights above white stay above
//! white and shadows keep their depth, for the exposure and tone edits that come after.
//!
//! The donor face is aligned to the target with its landmarks, cut out with what the
//! parsing model sees as face in both images, and fitted into the target with a smooth
//! multiplicative correction: the ratio between the two images along the edge of the cut
//! is spread over the face as a harmonic (membrane) field, as in Poisson image cloning but
//! in the log domain. The light, color and exposure of the target then carry through the
//! swapped face while its own detail and contrast stay untouched.

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, GrayImage, ImageBuffer, Rgb, RgbImage};
use rayon::prelude::*;
use serde_json::Value;
use tauri::Manager;

use crate::ai::models::get_or_init_face_models;
use crate::app::state::AppState;
use crate::decode::formats::is_raw_file;
use crate::face_parsing::{FaceModels, FaceRegion, ParsedFace, analyze_faces, render_region};
use crate::render::color_space::{srgb_decode, srgb_encode};

/// Offset that keeps the logarithm of black finite.
const LOG_EPSILON: f32 = 1e-4;
/// Strongest correction the fit may apply, as a natural log ratio (about four stops).
const MAX_CORRECTION: f32 = 5.5;
/// Cells along the longer side of the grid the correction field is solved on.
const FIELD_CELLS: usize = 96;

/// A face of the donor photo, with the pixels around it in linear working space.
pub struct DonorFace {
    pub center: [f32; 2],
    pub width: f32,
    pub thumbnail: String,
    landmarks: [[f32; 2]; 5],
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    linear: Vec<f32>,
    zone: Vec<f32>,
    features: Vec<f32>,
}

pub struct DonorImage {
    pub path: String,
    pub faces: Vec<DonorFace>,
}

/// The face to be replaced, as Facial Refine found it in the open image.
pub struct SwapTarget<'a> {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub width: f32,
    pub landmarks: [[f32; 2]; 5],
    /// The crop in the values of the base image (linear for raw files).
    pub base: &'a [f32],
    pub is_raw: bool,
    pub zone: &'a [u8],
    pub features: &'a [u8],
    pub controls: SwapControls,
}

/// The open image with the donor face in it, over the target crop.
pub struct SwapResult {
    /// The swapped face alone, in the values of the base image.
    pub face: Vec<f32>,
    /// Where the swapped face applies, `0.0..=1.0`.
    pub mask: Vec<f32>,
}

fn donor_cache() -> &'static Mutex<Option<Arc<DonorImage>>> {
    static CACHE: Mutex<Option<Arc<DonorImage>>> = Mutex::new(None);
    &CACHE
}

/// Decodes `path` and finds its faces, left to right. The last donor is kept, since a
/// donor is usually picked once and then used while the sliders move.
pub async fn donor_image(
    app_handle: &tauri::AppHandle,
    path: &str,
) -> Result<Arc<DonorImage>, String> {
    if let Some(cached) = donor_cache()
        .lock()
        .unwrap()
        .as_ref()
        .filter(|donor| donor.path == path)
    {
        return Ok(cached.clone());
    }

    let state = app_handle.state::<AppState>();
    let models = get_or_init_face_models(app_handle, &state.ai_state, &state.ai_init_lock)
        .await
        .map_err(|e| e.to_string())?;
    let base = crate::ai::jobs::decode_source(app_handle, std::path::Path::new(path))?;
    let donor = Arc::new(DonorImage {
        path: path.to_string(),
        faces: find_donor_faces(&base, is_raw_file(path), &models)?,
    });
    *donor_cache().lock().unwrap() = Some(donor.clone());
    Ok(donor)
}

fn find_donor_faces(
    base: &DynamicImage,
    is_raw: bool,
    models: &FaceModels,
) -> Result<Vec<DonorFace>, String> {
    let display = detection_rgb8(base, is_raw);
    let faces = analyze_faces(&display, models).map_err(|e| e.to_string())?;
    let mut donors: Vec<DonorFace> = faces
        .iter()
        .filter_map(|face| donor_face(face, base, &display, is_raw))
        .collect();
    donors.sort_by(|a, b| a.center[0].total_cmp(&b.center[0]));
    Ok(donors)
}

/// The 8 bit sRGB image faces are detected on: the base image itself for rendered files,
/// its sRGB encoding for raw files.
pub fn display_rgb8(base: &DynamicImage, is_raw: bool) -> RgbImage {
    if !is_raw {
        return base.to_rgb8();
    }
    let linear = base.to_rgb32f();
    let (w, h) = linear.dimensions();
    let bytes = linear
        .as_raw()
        .par_iter()
        .map(|&v| (srgb_encode(v).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    RgbImage::from_raw(w, h, bytes).unwrap()
}

/// The donor as faces are looked for in it: brought to a normal exposure first, since a
/// donor can be an under or overexposed frame whose faces the models would miss. Only
/// detection and the thumbnails use this; the swap takes the donor's own linear values.
fn detection_rgb8(base: &DynamicImage, is_raw: bool) -> RgbImage {
    let mut linear = base.to_rgb32f();
    if !is_raw {
        linear.par_iter_mut().for_each(|v| *v = srgb_decode(*v));
    }
    let mut luma: Vec<f32> = linear
        .as_raw()
        .par_chunks_exact(3)
        .step_by(7)
        .map(|px| 0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2])
        .collect();
    // The brightest 1% is brought up to near white, so a dark frame is lifted while a
    // normal one is left almost as it is: pushing a normal frame further washes the face
    // out and the detector misreads which way it is turned.
    let bright = luma.len() * 99 / 100;
    let highlights = if luma.is_empty() {
        0.8
    } else {
        let last = luma.len() - 1;
        *luma
            .select_nth_unstable_by(bright.min(last), f32::total_cmp)
            .1
    };
    let gain = (0.3 / highlights.max(1e-5)).clamp(1.0, 32.0);
    let (w, h) = linear.dimensions();
    let bytes = linear
        .as_raw()
        .par_iter()
        .map(|&v| (srgb_encode(v * gain).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    RgbImage::from_raw(w, h, bytes).unwrap()
}

fn donor_face(
    face: &ParsedFace,
    base: &DynamicImage,
    display: &RgbImage,
    is_raw: bool,
) -> Option<DonorFace> {
    let (img_w, img_h) = (base.width(), base.height());
    let [min_x, min_y, max_x, max_y] = face.bounds();
    let x = min_x.clamp(0.0, img_w as f32 - 1.0) as u32;
    let y = min_y.clamp(0.0, img_h as f32 - 1.0) as u32;
    let w = (max_x.clamp(0.0, img_w as f32).ceil() as u32).saturating_sub(x);
    let h = (max_y.clamp(0.0, img_h as f32).ceil() as u32).saturating_sub(y);
    if w < 8 || h < 8 {
        return None;
    }
    let slice = std::slice::from_ref(face);
    let mut linear = base.crop_imm(x, y, w, h).to_rgb32f().into_raw();
    if !is_raw {
        linear.par_iter_mut().for_each(|v| *v = srgb_decode(*v));
    }
    let mut jpeg = Cursor::new(Vec::new());
    face.thumbnail(display, 96)
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut jpeg, 85,
        ))
        .ok()?;
    Some(DonorFace {
        center: face.center(),
        width: face.width,
        thumbnail: format!(
            "data:image/jpeg;base64,{}",
            general_purpose::STANDARD.encode(jpeg.get_ref())
        ),
        landmarks: face.feature_landmarks(),
        x,
        y,
        w,
        h,
        linear,
        zone: render_region(slice, FaceRegion::SwapZone, (x, y), w, h),
        features: render_region(slice, FaceRegion::Features, (x, y), w, h),
    })
}

/// Maps a donor image point onto the target: `[a, b, c, d, tx, ty]` for
/// `x' = a x + b y + tx`, `y' = c x + d y + ty`.
type Affine = [f32; 6];

/// How a swapped face is placed and mixed. Every field at its default gives the automatic
/// result; the rest are the adjustments of the Face Swap controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwapControls {
    /// How much of the target's lighting the swapped face takes on, `0.0..=1.0`.
    pub light: f32,
    /// How much of the swapped face shows over the original, `0.0..=1.0`.
    pub opacity: f32,
    /// Size of the replaced oval, `1.0` as found, from `0.7` to `1.3`.
    pub size: f32,
    /// Width of the soft edge, `1.0` as found, from `0.0` to `2.0`.
    pub feather: f32,
    /// Shift of the donor face along the eye line and towards the chin, in eye distances.
    pub offset: [f32; 2],
    /// Turn of the donor face, in radians.
    pub rotation: f32,
    /// Scale of the donor face, `1.0` as found.
    pub scale: f32,
    /// How much the donor face is turned the way the target's head is turned,
    /// `0.0..=1.0`. At `0.0` it is placed by its eyes alone.
    pub pose: f32,
}

impl Default for SwapControls {
    fn default() -> Self {
        Self {
            light: 0.5,
            opacity: 1.0,
            size: 1.0,
            feather: 1.0,
            offset: [0.0, 0.0],
            rotation: 0.0,
            scale: 1.0,
            pose: 1.0,
        }
    }
}

/// A face's own axes, read from its eyes: the origin between the eyes, `across` along the
/// eye line (towards the subject's left eye) and `down` square to it, towards the mouth.
#[derive(Clone, Copy, Debug)]
struct EyeFrame {
    origin: [f32; 2],
    across: [f32; 2],
    down: [f32; 2],
    /// Distance between the eyes.
    eyes: f32,
    /// Distance from the eye line down to the mouth.
    mouth: f32,
}

impl EyeFrame {
    fn new(landmarks: &[[f32; 2]; 5]) -> Self {
        let [right_eye, left_eye, _, right_mouth, left_mouth] = *landmarks;
        let origin = [
            (right_eye[0] + left_eye[0]) * 0.5,
            (right_eye[1] + left_eye[1]) * 0.5,
        ];
        let line = [left_eye[0] - right_eye[0], left_eye[1] - right_eye[1]];
        let eyes = line[0].hypot(line[1]).max(1.0);
        let across = [line[0] / eyes, line[1] / eyes];
        let mouth_center = [
            (right_mouth[0] + left_mouth[0]) * 0.5 - origin[0],
            (right_mouth[1] + left_mouth[1]) * 0.5 - origin[1],
        ];
        let mut down = [-across[1], across[0]];
        let mut mouth = mouth_center[0] * down[0] + mouth_center[1] * down[1];
        if mouth < 0.0 {
            down = [-down[0], -down[1]];
            mouth = -mouth;
        }
        // A face turned to the side brings its eyes together; the mouth keeps the scale.
        let eyes = eyes.max(mouth * 0.6);
        let mouth = mouth.max(eyes * 0.5);
        Self {
            origin,
            across,
            down,
            eyes,
            mouth,
        }
    }

    fn to_face(self, p: [f32; 2]) -> [f32; 2] {
        let (dx, dy) = (p[0] - self.origin[0], p[1] - self.origin[1]);
        [
            dx * self.across[0] + dy * self.across[1],
            dx * self.down[0] + dy * self.down[1],
        ]
    }

    fn to_image(self, [a, b]: [f32; 2]) -> [f32; 2] {
        [
            self.origin[0] + a * self.across[0] + b * self.down[0],
            self.origin[1] + a * self.across[1] + b * self.down[1],
        ]
    }
}

/// Places the donor face on the target by its eyes: the eye line sets the rotation, the
/// point between the eyes the position and the eye distance the size. The face is then
/// stretched a little along its length, up to 15%, so the mouths line up too. `controls`
/// nudge the result in the face's own axes.
fn fit_eyes(from: &[[f32; 2]; 5], to: &[[f32; 2]; 5], controls: &SwapControls) -> Affine {
    let (source, target) = (EyeFrame::new(from), EyeFrame::new(to));
    let across_scale = target.eyes / source.eyes;
    let down_scale = (target.mouth / source.mouth).clamp(across_scale * 0.85, across_scale * 1.15);
    let (sin, cos) = controls.rotation.sin_cos();
    let map = |p: [f32; 2]| {
        let [a, b] = source.to_face(p);
        let (a, b) = (a * across_scale, b * down_scale);
        let (a, b) = (a * cos - b * sin, a * sin + b * cos);
        target.to_image([
            a * controls.scale + controls.offset[0] * target.eyes,
            b * controls.scale + controls.offset[1] * target.eyes,
        ])
    };
    let origin = map([0.0, 0.0]);
    let x = map([1.0, 0.0]);
    let y = map([0.0, 1.0]);
    [
        x[0] - origin[0],
        y[0] - origin[0],
        x[1] - origin[1],
        y[1] - origin[1],
        origin[0],
        origin[1],
    ]
}

/// Maps `p` with `m`.
fn apply(m: &Affine, p: [f32; 2]) -> [f32; 2] {
    [
        m[0] * p[0] + m[1] * p[1] + m[4],
        m[2] * p[0] + m[3] * p[1] + m[5],
    ]
}

/// Half axes of the head, in eye distances, and how far below the eyes its center is.
const HEAD_AXES: [f32; 3] = [1.15, 1.75, 1.3];
const HEAD_CENTER_Y: f32 = 0.45;
/// How far the tip of the nose stands out of the face, in eye distances.
const NOSE_HEIGHT: f32 = 0.42;
/// Largest turn of a head, either way, that the landmarks are read as (about 35°).
const MAX_TURN: f32 = 0.6;
/// Cells along the longer side of the grid the head turn is worked out on.
const POSE_CELLS: usize = 128;

/// A generic head, in eye distances: the origin between the eyes, `x` towards the
/// subject's left eye, `y` down towards the chin and `z` out of the face, towards the
/// camera. Only the front of the head is modeled, which is all a swap needs: a rounded
/// face with a nose standing out of it, with the proportions of the faces being swapped.
#[derive(Clone, Copy, Debug)]
struct Head {
    /// How far below the eyes the tip of the nose is.
    nose: f32,
    /// How far below the eyes the mouth is, and half its width.
    mouth: f32,
    mouth_half: f32,
}

impl Head {
    /// The head both faces are seen as: their proportions, averaged. Both are the same
    /// person, so only how each is turned tells them apart.
    fn of(faces: [&[[f32; 2]; 5]; 2]) -> Self {
        let mut sum = [0.0_f32; 3];
        for landmarks in faces {
            let frame = EyeFrame::new(landmarks);
            let point = |p: [f32; 2]| frame.to_face(p).map(|v| v / frame.eyes);
            let (right, left) = (point(landmarks[3]), point(landmarks[4]));
            sum[0] += point(landmarks[2])[1];
            sum[1] += (right[1] + left[1]) * 0.5;
            sum[2] += (left[0] - right[0]).abs() * 0.5;
        }
        Self {
            nose: (sum[0] * 0.5).clamp(0.3, 0.9),
            mouth: (sum[1] * 0.5).clamp(0.6, 1.4),
            mouth_half: (sum[2] * 0.5).clamp(0.2, 0.6),
        }
    }

    /// How far the face stands out at (`x`, `y`), from the plane of the eyes, or `None`
    /// off the modeled head.
    fn depth(&self, x: f32, y: f32) -> Option<f32> {
        let [a, b, c] = HEAD_AXES;
        let round = |x: f32, y: f32| {
            let t = 1.0 - (x / a).powi(2) - ((y - HEAD_CENTER_Y) / b).powi(2);
            (t > 0.0).then(|| c * t.sqrt())
        };
        let face = round(x, y)? - round(0.5, 0.0)?;
        // The nose rises from between the eyes to its tip and drops back under it.
        let t = (y / self.nose).clamp(0.0, 1.0);
        let height = NOSE_HEIGHT
            * (0.3 + 0.7 * t)
            * smoothstep(-0.15, 0.05, y)
            * (1.0 - smoothstep(self.nose, self.nose + 0.18, y));
        let width = 0.10 + 0.08 * t;
        Some(face + height * (-(x / width).powi(2)).exp())
    }

    /// The landmarks of the head, in the order of the detector's.
    fn landmarks(&self) -> [[f32; 3]; 5] {
        let point = |x: f32, y: f32| [x, y, self.depth(x, y).unwrap_or(0.0)];
        [
            point(-0.5, 0.0),
            point(0.5, 0.0),
            point(0.0, self.nose),
            point(-self.mouth_half, self.mouth),
            point(self.mouth_half, self.mouth),
        ]
    }

    /// The outward direction of the face at (`x`, `y`).
    fn normal(&self, x: f32, y: f32) -> Option<[f32; 3]> {
        let e = 0.01;
        let dx = (self.depth(x + e, y)? - self.depth(x - e, y)?) / (2.0 * e);
        let dy = (self.depth(x, y + e)? - self.depth(x, y - e)?) / (2.0 * e);
        let length = (dx * dx + dy * dy + 1.0).sqrt();
        Some([-dx / length, -dy / length, 1.0 / length])
    }
}

/// How a head is turned and placed in a photo, seen from far enough that its depth only
/// turns it (weak perspective).
#[derive(Clone, Copy, Debug, PartialEq)]
struct HeadPose {
    /// Pixels per eye distance.
    scale: f32,
    /// Turn to the side, nod and tilt, in radians.
    yaw: f32,
    pitch: f32,
    roll: f32,
    /// Where the point between the eyes is.
    x: f32,
    y: f32,
}

impl HeadPose {
    fn rotation(&self) -> [[f32; 3]; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let (sr, cr) = self.roll.sin_cos();
        // Tilt after nod after turn.
        let turn = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
        let nod = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
        let tilt = [[cr, -sr, 0.0], [sr, cr, 0.0], [0.0, 0.0, 1.0]];
        let mul = |a: [[f32; 3]; 3], b: [[f32; 3]; 3]| {
            let mut m = [[0.0_f32; 3]; 3];
            for (i, row) in m.iter_mut().enumerate() {
                for (j, value) in row.iter_mut().enumerate() {
                    *value = (0..3).map(|k| a[i][k] * b[k][j]).sum();
                }
            }
            m
        };
        mul(tilt, mul(nod, turn))
    }

    fn turn(rotation: &[[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
        rotation.map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2])
    }

    fn project(&self, rotation: &[[f32; 3]; 3], p: [f32; 3]) -> [f32; 2] {
        let [x, y, _] = Self::turn(rotation, p);
        [self.x + self.scale * x, self.y + self.scale * y]
    }

    /// The pose that puts the landmarks of `head` closest to `landmarks`. The eyes and the
    /// nose decide it; the corners of the mouth move with the expression and count less.
    fn fit(head: &Head, landmarks: &[[f32; 2]; 5]) -> Option<Self> {
        let model = head.landmarks();
        let [right_eye, left_eye, ..] = *landmarks;
        let unit = (left_eye[0] - right_eye[0])
            .hypot(left_eye[1] - right_eye[1])
            .max(1.0);
        let weights = [1.0, 1.0, 1.0, 0.3, 0.3];
        let pose_of = |p: &[f32; 6]| Self {
            scale: unit * p[0].exp(),
            yaw: p[1],
            pitch: p[2],
            roll: p[3],
            x: (right_eye[0] + left_eye[0]) * 0.5 + p[4] * unit,
            y: (right_eye[1] + left_eye[1]) * 0.5 + p[5] * unit,
        };
        // Misfit in eye distances, and a slight pull towards a head facing the camera.
        let residuals = |p: &[f32; 6]| -> [f32; 12] {
            let pose = pose_of(p);
            let rotation = pose.rotation();
            let mut r = [0.0_f32; 12];
            for k in 0..5 {
                let [x, y] = pose.project(&rotation, model[k]);
                r[k * 2] = weights[k] * (x - landmarks[k][0]) / unit;
                r[k * 2 + 1] = weights[k] * (y - landmarks[k][1]) / unit;
            }
            r[10] = 0.1 * p[1];
            r[11] = 0.1 * p[2];
            r
        };
        let cost = |r: &[f32; 12]| r.iter().map(|v| v * v).sum::<f32>();

        let roll = (left_eye[1] - right_eye[1]).atan2(left_eye[0] - right_eye[0]);
        let mut p = [0.0, 0.0, 0.0, roll, 0.0, 0.0];
        let mut r = residuals(&p);
        let mut damping = 1e-3_f32;
        for _ in 0..50 {
            let mut jacobian = [[0.0_f32; 6]; 12];
            for j in 0..6 {
                let h = 1e-3;
                let (mut up, mut down) = (p, p);
                up[j] += h;
                down[j] -= h;
                let (a, b) = (residuals(&up), residuals(&down));
                for i in 0..12 {
                    jacobian[i][j] = (a[i] - b[i]) / (2.0 * h);
                }
            }
            let mut normal = [[0.0_f32; 7]; 6];
            for a in 0..6 {
                for b in 0..6 {
                    normal[a][b] = (0..12).map(|i| jacobian[i][a] * jacobian[i][b]).sum();
                }
                normal[a][a] *= 1.0 + damping;
                normal[a][6] = -(0..12).map(|i| jacobian[i][a] * r[i]).sum::<f32>();
            }
            let Some(step) = solve_6(normal) else { break };
            let mut next = p;
            for j in 0..6 {
                next[j] += step[j];
            }
            next[1] = next[1].clamp(-MAX_TURN, MAX_TURN);
            next[2] = next[2].clamp(-MAX_TURN, MAX_TURN);
            let next_r = residuals(&next);
            if cost(&next_r) < cost(&r) {
                let done = cost(&r) - cost(&next_r) < 1e-9;
                (p, r) = (next, next_r);
                damping = (damping * 0.3).max(1e-6);
                if done {
                    break;
                }
            } else {
                damping *= 10.0;
            }
        }
        let pose = pose_of(&p);
        [pose.scale, pose.yaw, pose.pitch, pose.roll, pose.x, pose.y]
            .iter()
            .all(|v| v.is_finite())
            .then_some(pose)
    }
}

/// Solves a 6 by 6 linear system given as its augmented matrix.
fn solve_6(mut m: [[f32; 7]; 6]) -> Option<[f32; 6]> {
    for col in 0..6 {
        let pivot = (col..6).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))?;
        if m[pivot][col].abs() < 1e-12 {
            return None;
        }
        m.swap(col, pivot);
        for row in 0..6 {
            if row != col {
                let f = m[row][col] / m[col][col];
                let pivot_row = m[col];
                for (value, p) in m[row][col..].iter_mut().zip(&pivot_row[col..]) {
                    *value -= f * p;
                }
            }
        }
    }
    Some([0, 1, 2, 3, 4, 5].map(|i| m[i][6] / m[i][i]))
}

/// The donor's head turned the way the target's head is, over the target crop: for each
/// cell, how far from where the eye fit takes the donor the same point of the face is,
/// and how squarely the donor saw that point (`1.0` facing the camera, `0.0` edge on).
struct PoseWarp {
    x: f32,
    y: f32,
    cell: usize,
    gw: usize,
    gh: usize,
    grid: Vec<[f32; 3]>,
}

impl PoseWarp {
    /// `base` maps target pixels onto the donor the way the eyes alone place it.
    fn new(target: &SwapTarget, donor: &DonorFace, base: &Affine) -> Option<Self> {
        let head = Head::of([&donor.landmarks, &target.landmarks]);
        let to = HeadPose::fit(&head, &target.landmarks)?;
        let from = HeadPose::fit(&head, &donor.landmarks)?;
        let (to_rotation, from_rotation) = (to.rotation(), from.rotation());
        let (w, h) = (target.w as usize, target.h as usize);
        let cell = w.max(h).div_ceil(POSE_CELLS).max(1);
        let (gw, gh) = (w.div_ceil(cell), h.div_ceil(cell));

        // Points all over the face, a few to each cell, as both photos see them.
        let step = (0.4 * cell as f32 / to.scale).max(0.006);
        let mut samples = Vec::new();
        let mut y = -1.4;
        while y < 2.4 {
            let mut x = -1.3;
            while x < 1.3 {
                if let (Some(z), Some(normal)) = (head.depth(x, y), head.normal(x, y)) {
                    let toward = HeadPose::turn(&to_rotation, normal)[2];
                    let at = to.project(&to_rotation, [x, y, z]);
                    let (gx, gy) = (
                        (at[0] - target.x as f32) / cell as f32,
                        (at[1] - target.y as f32) / cell as f32,
                    );
                    if toward > 0.05
                        && gx >= 0.0
                        && gy >= 0.0
                        && (gx as usize) < gw
                        && (gy as usize) < gh
                    {
                        let g = gy as usize * gw + gx as usize;
                        let near = HeadPose::turn(&to_rotation, [x, y, z])[2];
                        let seen = from.project(&from_rotation, [x, y, z]);
                        let expected = apply(base, at);
                        let facing = HeadPose::turn(&from_rotation, normal)[2];
                        samples.push((
                            g,
                            near,
                            [seen[0] - expected[0], seen[1] - expected[1], facing],
                        ));
                    }
                }
                x += step;
            }
            y += step;
        }
        if samples.is_empty() {
            return None;
        }
        // The nose hides the cheek behind it on a turned head: each cell keeps what is
        // nearest to the camera.
        let mut nearest = vec![f32::MIN; gw * gh];
        for &(g, near, _) in &samples {
            nearest[g] = nearest[g].max(near);
        }
        let mut sums = vec![[0.0_f32; 4]; gw * gh];
        for &(g, near, value) in &samples {
            if near > nearest[g] - 0.1 {
                for c in 0..3 {
                    sums[g][c] += value[c];
                }
                sums[g][3] += 1.0;
            }
        }
        let known: Vec<bool> = sums.iter().map(|s| s[3] > 0.0).collect();
        let mut grid: Vec<[f32; 3]> = sums
            .iter()
            .map(|s| {
                if s[3] > 0.0 {
                    [s[0] / s[3], s[1] / s[3], s[2] / s[3]]
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        solve_laplace(&mut grid, &known, gw, gh);
        let mut warp = Self {
            x: target.x as f32,
            y: target.y as f32,
            cell,
            gw,
            gh,
            grid,
        };

        // The generic head never fits a face exactly: what is left at the landmarks is
        // taken out with an affine correction, so the eyes and the nose still land on the
        // target's. The mouth counts less, since it moves with the expression.
        let weights = [4.0, 4.0, 4.0, 0.3, 0.3];
        let origin = EyeFrame::new(&target.landmarks).origin;
        let mut normal = [[0.0_f32; 3]; 3];
        let mut right = [[0.0_f32; 2]; 3];
        for ((&p, &q), &weight) in target.landmarks.iter().zip(&donor.landmarks).zip(&weights) {
            let [dx, dy, _] = warp.at(p);
            let expected = apply(base, p);
            let residual = [q[0] - expected[0] - dx, q[1] - expected[1] - dy];
            let row = [p[0] - origin[0], p[1] - origin[1], 1.0];
            for a in 0..3 {
                for b in 0..3 {
                    normal[a][b] += weight * row[a] * row[b];
                }
                for c in 0..2 {
                    right[a][c] += weight * row[a] * residual[c];
                }
            }
        }
        let correction = [0, 1].map(|c| {
            let mut m = [[0.0_f32; 7]; 6];
            for a in 0..3 {
                for b in 0..3 {
                    m[a][b] = normal[a][b];
                }
                m[a][6] = right[a][c];
            }
            // The unused half of the system stays the identity.
            for (a, row) in m.iter_mut().enumerate().skip(3) {
                row[a] = 1.0;
            }
            solve_6(m).map(|s| [s[0], s[1], s[2]])
        });
        if let [Some(cx), Some(cy)] = correction {
            for gy in 0..gh {
                for gx in 0..gw {
                    let px = warp.x + (gx as f32 + 0.5) * cell as f32 - origin[0];
                    let py = warp.y + (gy as f32 + 0.5) * cell as f32 - origin[1];
                    let value = &mut warp.grid[gy * gw + gx];
                    value[0] += cx[0] * px + cx[1] * py + cx[2];
                    value[1] += cy[0] * px + cy[1] * py + cy[2];
                }
            }
        }
        Some(warp)
    }

    /// The offset and facing at image point `p`.
    fn at(&self, p: [f32; 2]) -> [f32; 3] {
        let cell = self.cell as f32;
        let gx = ((p[0] - self.x) / cell - 0.5).clamp(0.0, self.gw as f32 - 1.0);
        let gy = ((p[1] - self.y) / cell - 0.5).clamp(0.0, self.gh as f32 - 1.0);
        let (x0, y0) = (gx as usize, gy as usize);
        let (x1, y1) = ((x0 + 1).min(self.gw - 1), (y0 + 1).min(self.gh - 1));
        let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
        let at = |x: usize, y: usize| self.grid[y * self.gw + x];
        [0, 1, 2].map(|c| {
            let top = at(x0, y0)[c] * (1.0 - fx) + at(x1, y0)[c] * fx;
            let bottom = at(x0, y1)[c] * (1.0 - fx) + at(x1, y1)[c] * fx;
            top * (1.0 - fy) + bottom * fy
        })
    }
}

/// The oval that is replaced, around the features of the target face: from above the
/// brows to above the chin, cheek to cheek, `size` times that.
fn swap_oval(landmarks: &[[f32; 2]; 5], size: f32) -> impl Fn([f32; 2]) -> f32 {
    let frame = EyeFrame::new(landmarks);
    let nose = frame.to_face(landmarks[2]);
    let unit = frame.eyes.max(frame.mouth * 0.8);
    let center_across = nose[0] * 0.5;
    let top = -0.6 * unit;
    let bottom = frame.mouth + 0.62 * unit;
    let center_down = (top + bottom) * 0.5;
    let half_down = ((bottom - top) * 0.5 * size).max(1.0);
    let half_across = (unit * size).max(1.0);
    move |p| {
        let [a, b] = frame.to_face(p);
        let distance = ((a - center_across) / half_across).hypot((b - center_down) / half_down);
        1.0 - smoothstep(0.82, 1.0, distance)
    }
}

fn invert(m: &Affine) -> Affine {
    let [a, b, c, d, tx, ty] = *m;
    let det = a * d - b * c;
    let (ia, ib, ic, id) = (d / det, -b / det, -c / det, a / det);
    [ia, ib, ic, id, -(ia * tx + ib * ty), -(ic * tx + id * ty)]
}

/// Bilinear sample of a `channels` plane at `(x, y)` in its own pixel centers, or `None`
/// outside of it.
fn sample<const N: usize>(plane: &[f32], w: usize, h: usize, x: f32, y: f32) -> Option<[f32; N]> {
    if x < -0.5 || y < -0.5 || x > w as f32 - 0.5 || y > h as f32 - 0.5 {
        return None;
    }
    let (x, y) = (x.clamp(0.0, w as f32 - 1.0), y.clamp(0.0, h as f32 - 1.0));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let mut out = [0.0_f32; N];
    for (c, value) in out.iter_mut().enumerate() {
        let at = |px: usize, py: usize| plane[(py * w + px) * N + c];
        let top = at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx;
        let bottom = at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx;
        *value = top * (1.0 - fy) + bottom * fy;
    }
    Some(out)
}

/// Box blur of a single plane, `passes` times, with the given radius.
fn blur(plane: &[f32], w: usize, h: usize, radius: usize, passes: usize) -> Vec<f32> {
    let mut current = plane.to_vec();
    if radius == 0 {
        return current;
    }
    let horizontal = |src: &[f32]| -> Vec<f32> {
        let mut out = vec![0.0; w * h];
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let line = &src[y * w..(y + 1) * w];
            let mut prefix = vec![0.0_f32; w + 1];
            for x in 0..w {
                prefix[x + 1] = prefix[x] + line[x];
            }
            for (x, value) in row.iter_mut().enumerate() {
                let (a, b) = (x.saturating_sub(radius), (x + radius + 1).min(w));
                *value = (prefix[b] - prefix[a]) / (b - a) as f32;
            }
        });
        out
    };
    let transpose = |src: &[f32], w: usize, h: usize| -> Vec<f32> {
        let mut out = vec![0.0; w * h];
        out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
            for (y, value) in col.iter_mut().enumerate() {
                *value = src[y * w + x];
            }
        });
        out
    };
    for _ in 0..passes {
        let rows = horizontal(&current);
        let t = transpose(&rows, w, h);
        // Columns are rows of the transposed plane.
        let mut cols = vec![0.0; w * h];
        cols.par_chunks_mut(h).enumerate().for_each(|(x, out)| {
            let line = &t[x * h..(x + 1) * h];
            let mut prefix = vec![0.0_f32; h + 1];
            for y in 0..h {
                prefix[y + 1] = prefix[y] + line[y];
            }
            for (y, value) in out.iter_mut().enumerate() {
                let (a, b) = (y.saturating_sub(radius), (y + radius + 1).min(h));
                *value = (prefix[b] - prefix[a]) / (b - a) as f32;
            }
        });
        current = transpose(&cols, h, w);
    }
    current
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Relaxes the unknown cells of `grid` towards a harmonic field that meets the known ones.
fn solve_laplace(grid: &mut [[f32; 3]], known: &[bool], gw: usize, gh: usize) {
    // Successive over-relaxation, edges of the grid free.
    for _ in 0..500 {
        for gy in 0..gh {
            for gx in 0..gw {
                let g = gy * gw + gx;
                if known[g] {
                    continue;
                }
                let mut sum = [0.0_f32; 3];
                let mut n = 0.0;
                for (nx, ny) in [
                    (gx.wrapping_sub(1), gy),
                    (gx + 1, gy),
                    (gx, gy.wrapping_sub(1)),
                    (gx, gy + 1),
                ] {
                    if nx < gw && ny < gh {
                        let v = grid[ny * gw + nx];
                        for c in 0..3 {
                            sum[c] += v[c];
                        }
                        n += 1.0;
                    }
                }
                for c in 0..3 {
                    grid[g][c] += 1.9 * (sum[c] / n - grid[g][c]);
                }
            }
        }
    }
}

/// The log ratio that brings the donor to the target, over the whole crop.
///
/// Along the edge of the cut it is the measured ratio, so the two images meet without a
/// seam. Inside, it starts as the harmonic field that meets the edge, the smoothest
/// correction there is, as in Poisson cloning. `light` (`0.0..=1.0`) then moves it over
/// the skin towards the low frequencies of the ratio measured there, which carries the
/// target's own lighting (where the light falls and how hard it is) into the swapped face
/// while the face keeps its own detail. Eyes, brows and lips follow from the skin around.
fn correction_field(
    w: usize,
    h: usize,
    ratio: &[[f32; 3]],
    weight: &[f32],
    fallback: &[f32],
    light: f32,
    light_radius: f32,
) -> Vec<[f32; 3]> {
    let cell = w.max(h).div_ceil(FIELD_CELLS).max(1);
    let (gw, gh) = (w.div_ceil(cell), h.div_ceil(cell));
    let mut sums = vec![[0.0_f32; 4]; gw * gh];
    let mut fallback_sum = [0.0_f32; 4];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let g = (y / cell) * gw + x / cell;
            let (wt, fb) = (weight[i], fallback[i]);
            for c in 0..3 {
                sums[g][c] += ratio[i][c] * wt;
                fallback_sum[c] += ratio[i][c] * fb;
            }
            sums[g][3] += wt;
            fallback_sum[3] += fb;
        }
    }

    let enough = 0.15 * (cell * cell) as f32;
    let known: Vec<bool> = sums.iter().map(|s| s[3] > enough).collect();
    let known_total: f32 = sums
        .iter()
        .zip(&known)
        .filter(|(_, k)| **k)
        .map(|(s, _)| s[3])
        .sum();
    let mean = if known_total > 0.0 {
        let mut m = [0.0_f32; 3];
        for (s, _) in sums.iter().zip(&known).filter(|(_, k)| **k) {
            for c in 0..3 {
                m[c] += s[c] / known_total;
            }
        }
        m
    } else if fallback_sum[3] > 0.0 {
        [0, 1, 2].map(|c| fallback_sum[c] / fallback_sum[3])
    } else {
        [0.0; 3]
    };

    let mut grid: Vec<[f32; 3]> = sums
        .iter()
        .zip(&known)
        .map(|(s, &k)| {
            if k {
                [0, 1, 2].map(|c| s[c] / s[3])
            } else {
                mean
            }
        })
        .collect();
    if known_total > 0.0 {
        solve_laplace(&mut grid, &known, gw, gh);
    }

    if light > 0.0 {
        // The ratio over the skin, per cell, then blurred by normalized convolution so
        // cells without skin do not pull it towards zero.
        let mut skin = vec![[0.0_f32; 4]; gw * gh];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let g = (y / cell) * gw + x / cell;
                for c in 0..3 {
                    skin[g][c] += ratio[i][c] * fallback[i];
                }
                skin[g][3] += fallback[i];
            }
        }
        let radius = (light_radius / cell as f32).round().max(1.0) as usize;
        let planes: Vec<Vec<f32>> = (0..4)
            .map(|c| {
                let plane: Vec<f32> = skin.iter().map(|s| s[c]).collect();
                blur(&plane, gw, gh, radius, 2)
            })
            .collect();
        let mut fixed = known.clone();
        for g in 0..gw * gh {
            if known[g] || skin[g][3] <= enough {
                continue;
            }
            let low = [0, 1, 2].map(|c| planes[c][g] / planes[3][g].max(1e-6));
            for c in 0..3 {
                grid[g][c] += light * (low[c] - grid[g][c]);
            }
            fixed[g] = true;
        }
        solve_laplace(&mut grid, &fixed, gw, gh);
    }

    (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let gx = ((x as f32 + 0.5) / cell as f32 - 0.5).clamp(0.0, gw as f32 - 1.0);
            let gy = ((y as f32 + 0.5) / cell as f32 - 0.5).clamp(0.0, gh as f32 - 1.0);
            let (x0, y0) = (gx as usize, gy as usize);
            let (x1, y1) = ((x0 + 1).min(gw - 1), (y0 + 1).min(gh - 1));
            let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
            let at = |px: usize, py: usize| grid[py * gw + px];
            [0, 1, 2].map(|c| {
                let top = at(x0, y0)[c] * (1.0 - fx) + at(x1, y0)[c] * fx;
                let bottom = at(x0, y1)[c] * (1.0 - fx) + at(x1, y1)[c] * fx;
                (top * (1.0 - fy) + bottom * fy).clamp(-MAX_CORRECTION, MAX_CORRECTION)
            })
        })
        .collect()
}

/// Puts `donor` in place of the target face.
pub fn swap_face(target: &SwapTarget, donor: &DonorFace) -> SwapResult {
    let (w, h) = (target.w as usize, target.h as usize);
    let n = w * h;
    let controls = target.controls;
    // The eyes place the donor; the placement controls then move it in the target's own
    // axes, and the head turn reshapes it the way the target's head is turned.
    let placed_by_eyes = SwapControls {
        offset: [0.0, 0.0],
        rotation: 0.0,
        scale: 1.0,
        ..controls
    };
    let to_donor = invert(&fit_eyes(
        &donor.landmarks,
        &target.landmarks,
        &placed_by_eyes,
    ));
    let placement = invert(&fit_eyes(&target.landmarks, &target.landmarks, &controls));
    let pose = controls.pose.clamp(0.0, 1.0);
    let warp = if pose > 0.0 {
        PoseWarp::new(target, donor, &to_donor)
    } else {
        None
    };
    let (dw, dh) = (donor.w as usize, donor.h as usize);

    let to_linear = |v: f32| if target.is_raw { v } else { srgb_decode(v) };
    let from_linear = |v: f32| if target.is_raw { v } else { srgb_encode(v) };

    // The donor, warped onto the target crop.
    let warped: Vec<([f32; 3], f32, f32)> = (0..n)
        .into_par_iter()
        .map(|i| {
            let p = apply(
                &placement,
                [
                    target.x as f32 + (i % w) as f32 + 0.5,
                    target.y as f32 + (i / w) as f32 + 0.5,
                ],
            );
            let mut q = apply(&to_donor, p);
            // What the donor saw edge on cannot be turned to face the camera.
            let mut facing = 1.0;
            if let Some(warp) = &warp {
                let [dx, dy, seen] = warp.at(p);
                q = [q[0] + pose * dx, q[1] + pose * dy];
                facing = 1.0 - pose * (1.0 - smoothstep(0.0, 0.25, seen));
            }
            let qx = q[0] - donor.x as f32 - 0.5;
            let qy = q[1] - donor.y as f32 - 0.5;
            match sample::<3>(&donor.linear, dw, dh, qx, qy) {
                Some(color) => (
                    color.map(|v| v.max(0.0)),
                    sample::<1>(&donor.zone, dw, dh, qx, qy).unwrap()[0] * facing,
                    sample::<1>(&donor.features, dw, dh, qx, qy).unwrap()[0],
                ),
                None => ([0.0; 3], 0.0, 0.0),
            }
        })
        .collect();

    // Only what is face in both images is replaced, and the edge is pulled inside the cut
    // so nothing of the donor's hair or background comes along.
    let oval = swap_oval(&target.landmarks, controls.size);
    let cut: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            let px = target.x as f32 + (i % w) as f32 + 0.5;
            let py = target.y as f32 + (i / w) as f32 + 0.5;
            (target.zone[i] as f32 / 255.0).min(warped[i].1) * oval([px, py])
        })
        .collect();
    let feather = (target.width * 0.045 * controls.feather).round() as usize;
    let mask: Vec<f32> = if feather == 0 {
        cut.iter().map(|&c| smoothstep(0.45, 0.55, c)).collect()
    } else {
        blur(&cut, w, h, feather, 2)
            .iter()
            .map(|&b| smoothstep(0.5, 0.95, b))
            .collect()
    };

    let target_linear: Vec<[f32; 3]> = target
        .base
        .par_chunks_exact(3)
        .map(|px| [to_linear(px[0]), to_linear(px[1]), to_linear(px[2])].map(|v| v.max(0.0)))
        .collect();
    let ratio: Vec<[f32; 3]> = (0..n)
        .into_par_iter()
        .map(|i| {
            let (t, d) = (target_linear[i], warped[i].0);
            [0, 1, 2].map(|c| (t[c] + LOG_EPSILON).ln() - (d[c] + LOG_EPSILON).ln())
        })
        .collect();
    // Skin of both faces along the edge of the cut tells how the two images differ there;
    // brows, eyes and lips are left out since they rarely line up exactly.
    let skin_of_both =
        |i: usize| (1.0 - target.features[i] as f32 / 255.0) * (1.0 - warped[i].2).clamp(0.0, 1.0);
    let edge: Vec<f32> = (0..n)
        .map(|i| {
            let inside = smoothstep(0.35, 0.6, cut[i]);
            inside * (1.0 - smoothstep(0.05, 0.35, mask[i])) * skin_of_both(i)
        })
        .collect();
    let whole: Vec<f32> = (0..n).map(|i| mask[i] * skin_of_both(i)).collect();
    let field = correction_field(
        w,
        h,
        &ratio,
        &edge,
        &whole,
        controls.light,
        target.width * 0.08,
    );

    let mut face = vec![0.0_f32; n * 3];
    face.par_chunks_exact_mut(3)
        .enumerate()
        .for_each(|(i, out)| {
            if mask[i] <= 0.0 {
                return;
            }
            let d = warped[i].0;
            for c in 0..3 {
                let corrected = (d[c] + LOG_EPSILON) * field[i][c].exp() - LOG_EPSILON;
                out[c] = from_linear(corrected.max(0.0));
            }
        });
    let mask = mask
        .into_iter()
        .map(|m| m * controls.opacity.clamp(0.0, 1.0))
        .collect();
    SwapResult { face, mask }
}

/// Encodes patch pixels that are already in the values of the base image as a 16 bit
/// PNG, scaled by `hdrScale` so values above white survive. Older versions read it as an
/// ordinary patch, clipped at white.
#[allow(clippy::too_many_arguments)]
pub fn encode_base_patch(
    color: &[f32],
    mask: &[f32],
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    is_raw: bool,
) -> Result<Value, String> {
    let peak = color
        .par_chunks_exact(3)
        .zip(mask.par_iter())
        .filter(|(_, m)| **m > 0.0)
        .map(|(px, _)| px[0].max(px[1]).max(px[2]))
        .reduce(|| 0.0, f32::max);
    let scale = peak.max(1.0);
    let stored: Vec<u16> = color
        .par_chunks_exact(3)
        .zip(mask.par_iter())
        .flat_map_iter(|(px, &m)| {
            let encode = |v: f32| {
                let v = (v.max(0.0) / scale).min(1.0);
                let v = if is_raw { srgb_encode(v) } else { v };
                (v.clamp(0.0, 1.0) * 65535.0).round() as u16
            };
            if m > 0.0 {
                [encode(px[0]), encode(px[1]), encode(px[2])]
            } else {
                // Unused pixels are black, which keeps the PNG small.
                [0, 0, 0]
            }
        })
        .collect();
    let color_image: ImageBuffer<Rgb<u16>, Vec<u16>> =
        ImageBuffer::from_raw(w, h, stored).ok_or("Invalid face crop")?;
    let mut color_buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgb16(color_image)
        .write_to(&mut color_buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;

    let mask_image = GrayImage::from_raw(
        w,
        h,
        mask.iter()
            .map(|&m| (m.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
    )
    .ok_or("Invalid face crop")?;
    let mut mask_buf = Cursor::new(Vec::new());
    mask_image
        .write_to(&mut mask_buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;

    Ok(serde_json::json!({
        "color": general_purpose::STANDARD.encode(color_buf.get_ref()),
        "mask": general_purpose::STANDARD.encode(mask_buf.get_ref()),
        "offsetX": x,
        "offsetY": y,
        "width": w,
        "height": h,
        "isSrgbEncoded": is_raw,
        "hdrScale": scale,
        "primaries": crate::decode::image_loader::PATCH_PRIMARIES,
    }))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DonorFaceInfo {
    center_x: f32,
    center_y: f32,
    width: f32,
    thumbnail: String,
}

/// Lists the faces of the photo at `path`, left to right, to swap one into the open image.
#[tauri::command]
pub async fn detect_swap_faces(
    path: String,
    app_handle: tauri::AppHandle,
) -> Result<Vec<DonorFaceInfo>, String> {
    let donor = donor_image(&app_handle, &path).await?;
    Ok(donor
        .faces
        .iter()
        .map(|face| DonorFaceInfo {
            center_x: face.center[0],
            center_y: face.center[1],
            width: face.width,
            thumbnail: face.thumbnail.clone(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const FACE: [[f32; 2]; 5] = [
        [100.0, 100.0],
        [160.0, 100.0],
        [130.0, 135.0],
        [108.0, 165.0],
        [152.0, 165.0],
    ];

    /// Rotation, position and size come from the eyes, which land exactly on the target's.
    #[test]
    fn eye_fit_recovers_a_similarity() {
        let (s, angle) = (1.5_f32, 30_f32.to_radians());
        let to = FACE.map(|[x, y]| {
            [
                s * (angle.cos() * x - angle.sin() * y) + 40.0,
                s * (angle.sin() * x + angle.cos() * y) - 25.0,
            ]
        });
        let m = fit_eyes(&FACE, &to, &SwapControls::default());
        for (p, q) in FACE.iter().zip(&to) {
            let [x, y] = apply(&m, *p);
            assert!(
                (x - q[0]).abs() < 0.05 && (y - q[1]).abs() < 0.05,
                "{x},{y} vs {q:?}"
            );
        }
        let back = invert(&m);
        let [x, _] = apply(&back, to[0]);
        assert!((x - FACE[0][0]).abs() < 0.05);
    }

    /// A longer face keeps its eyes on the target's and has its mouth moved onto the
    /// target's mouth; the nudges then move it in the face's own axes.
    #[test]
    fn eye_fit_lines_up_the_mouth_and_follows_the_controls() {
        let mut longer = FACE;
        for point in &mut longer[2..] {
            point[1] = 100.0 + (point[1] - 100.0) * 1.1;
        }
        let m = fit_eyes(&longer, &FACE, &SwapControls::default());
        for (p, q) in longer.iter().zip(&FACE) {
            let [x, y] = apply(&m, *p);
            assert!(
                (x - q[0]).abs() < 0.05 && (y - q[1]).abs() < 0.05,
                "{x},{y} vs {q:?}"
            );
        }

        let nudged = SwapControls {
            offset: [0.1, -0.2],
            ..SwapControls::default()
        };
        let m = fit_eyes(&FACE, &FACE, &nudged);
        let [x, y] = apply(&m, [130.0, 100.0]);
        assert!(
            (x - 136.0).abs() < 0.05 && (y - 88.0).abs() < 0.05,
            "{x},{y}"
        );

        let turned = SwapControls {
            rotation: 90_f32.to_radians(),
            ..SwapControls::default()
        };
        let m = fit_eyes(&FACE, &FACE, &turned);
        let [x, y] = apply(&m, [160.0, 100.0]);
        assert!(
            (x - 130.0).abs() < 0.05 && (y - 130.0).abs() < 0.05,
            "{x},{y}"
        );
    }

    const HEAD: Head = Head {
        nose: 0.55,
        mouth: 0.95,
        mouth_half: 0.4,
    };

    fn seen(pose: &HeadPose, [x, y]: [f32; 2]) -> [f32; 2] {
        pose.project(&pose.rotation(), [x, y, HEAD.depth(x, y).unwrap()])
    }

    /// A head turned to the side, nodding and tilted is read back from its landmarks.
    #[test]
    fn head_pose_is_read_from_the_landmarks() {
        let truth = HeadPose {
            scale: 150.0,
            yaw: 0.25,
            pitch: -0.1,
            roll: 0.15,
            x: 400.0,
            y: 300.0,
        };
        let rotation = truth.rotation();
        let landmarks = HEAD.landmarks().map(|p| truth.project(&rotation, p));
        let pose = HeadPose::fit(&HEAD, &landmarks).unwrap();
        for (found, expected) in [
            (pose.yaw, truth.yaw),
            (pose.pitch, truth.pitch),
            (pose.roll, truth.roll),
        ] {
            assert!((found - expected).abs() < 0.03, "{pose:?}");
        }
        assert!((pose.scale / truth.scale - 1.0).abs() < 0.02, "{pose:?}");
    }

    /// The donor's head turned one way and the target's the other: every point of the
    /// target's face takes the donor's pixels from the same point of the donor's face,
    /// where the eyes alone put the cheeks and the nose well off.
    #[test]
    fn pose_warp_turns_the_donor_like_the_target() {
        let to = HeadPose {
            scale: 100.0,
            yaw: 0.2,
            pitch: 0.05,
            roll: 0.1,
            x: 200.0,
            y: 170.0,
        };
        let from = HeadPose {
            scale: 120.0,
            yaw: -0.15,
            pitch: -0.05,
            roll: -0.05,
            x: 250.0,
            y: 220.0,
        };
        let landmarks =
            |pose: &HeadPose| HEAD.landmarks().map(|p| pose.project(&pose.rotation(), p));
        let donor = DonorFace {
            center: [250.0, 250.0],
            width: 280.0,
            thumbnail: String::new(),
            landmarks: landmarks(&from),
            x: 0,
            y: 0,
            w: 500,
            h: 500,
            linear: Vec::new(),
            zone: Vec::new(),
            features: Vec::new(),
        };
        let target = SwapTarget {
            x: 0,
            y: 0,
            w: 400,
            h: 400,
            width: 230.0,
            landmarks: landmarks(&to),
            base: &[],
            is_raw: true,
            zone: &[],
            features: &[],
            controls: SwapControls::default(),
        };
        let base = invert(&fit_eyes(
            &donor.landmarks,
            &target.landmarks,
            &SwapControls::default(),
        ));
        let warp = PoseWarp::new(&target, &donor, &base).unwrap();
        let distance = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) / from.scale;
        let mut eyes_only = 0.0_f32;
        for point in [
            [-0.75, 0.4],
            [0.75, 0.4],
            [0.0, -0.6],
            [0.0, 1.3],
            [0.0, 0.5],
        ] {
            let (at, expected) = (seen(&to, point), seen(&from, point));
            let by_eyes = apply(&base, at);
            let [dx, dy, facing] = warp.at(at);
            let error = distance([by_eyes[0] + dx, by_eyes[1] + dy], expected);
            assert!(error < 0.04, "{point:?}: {error}");
            assert!(facing > 0.5);
            eyes_only = eyes_only.max(distance(by_eyes, expected));
        }
        assert!(eyes_only > 0.1, "{eyes_only}");
    }

    /// A donor shot two stops darker and warmer comes out with the target's exposure and
    /// color, keeps its own detail, and keeps values above white.
    #[test]
    fn swap_matches_the_target_and_keeps_highlights() {
        let (w, h) = (200usize, 200usize);
        let n = w * h;
        let landmarks = [
            [80.0, 80.0],
            [120.0, 80.0],
            [100.0, 105.0],
            [85.0, 130.0],
            [115.0, 130.0],
        ];
        let zone: Vec<f32> = (0..n)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                if ((x - 100.0) / 60.0).hypot((y - 105.0) / 70.0) < 1.0 {
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        let detail = |i: usize| {
            if (i % w / 4 + i / w / 4).is_multiple_of(2) {
                1.1
            } else {
                0.9
            }
        };
        let mut donor_linear = vec![0.0_f32; n * 3];
        let mut target_base = vec![0.0_f32; n * 3];
        for i in 0..n {
            let highlight = if i == 100 * w + 100 { 8.0 } else { 1.0 };
            for (c, (t, d)) in [(0.5, 0.15), (0.4, 0.09), (0.3, 0.06)].iter().enumerate() {
                target_base[i * 3 + c] = *t;
                donor_linear[i * 3 + c] = d * detail(i) * highlight;
            }
        }
        let donor = DonorFace {
            center: [100.0, 100.0],
            width: 120.0,
            thumbnail: String::new(),
            landmarks,
            x: 0,
            y: 0,
            w: w as u32,
            h: h as u32,
            linear: donor_linear,
            zone: zone.clone(),
            features: vec![0.0; n],
        };
        let zone_u8: Vec<u8> = zone.iter().map(|&z| (z * 255.0) as u8).collect();
        let features = vec![0u8; n];
        let target = SwapTarget {
            x: 0,
            y: 0,
            w: w as u32,
            h: h as u32,
            width: 120.0,
            landmarks,
            base: &target_base,
            is_raw: true,
            zone: &zone_u8,
            features: &features,
            controls: SwapControls {
                light: 1.0,
                ..SwapControls::default()
            },
        };
        let result = swap_face(&target, &donor);
        let center = 105 * w + 102;
        assert!(result.mask[center] > 0.99);
        let expected = [0.5, 0.4, 0.3];
        for (c, expected) in expected.iter().enumerate() {
            let v = result.face[center * 3 + c] / detail(center);
            assert!((v - expected).abs() < expected * 0.05, "channel {c}: {v}");
        }
        let neighbor = 105 * w + 106;
        assert!(
            (result.face[center * 3] / result.face[neighbor * 3]
                - detail(center) / detail(neighbor))
            .abs()
                < 0.02,
            "the donor's detail is kept"
        );
        assert!(
            result.face[(100 * w + 100) * 3] > 2.0,
            "highlights stay above white"
        );
        assert_eq!(result.mask[0], 0.0);
    }

    #[test]
    fn base_patches_keep_values_above_white() {
        let color = vec![0.25, 2.0, 0.5, 0.0, 0.0, 0.0];
        let mask = vec![1.0, 0.0];
        let data = encode_base_patch(&color, &mask, 0, 0, 2, 1, true).unwrap();
        assert_eq!(data["hdrScale"].as_f64().unwrap(), 2.0);
        let bytes = general_purpose::STANDARD
            .decode(data["color"].as_str().unwrap())
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgb32f();
        let green = srgb_decode(decoded.as_raw()[1]) * 2.0;
        assert!((green - 2.0).abs() < 1e-3);
        let red = srgb_decode(decoded.as_raw()[0]) * 2.0;
        assert!((red - 0.25).abs() < 1e-3);
    }
    /// Writes each face of the photos in `FACE_DUMP` (comma separated, in `FACE_TEST_DIR`)
    /// with its landmarks and masks, for experiments outside of Rust.
    #[test]
    #[ignore]
    fn dump_faces() {
        use crate::face_parsing::load_face_parser_session;
        use ort::session::Session;
        let dir = std::path::PathBuf::from(std::env::var("FACE_TEST_DIR").unwrap());
        let _ = ort::init().with_name("face-dump").commit();
        let models = FaceModels {
            detector: Mutex::new(
                Session::builder()
                    .unwrap()
                    .commit_from_file(dir.join("yunet.onnx"))
                    .unwrap(),
            ),
            parser: Mutex::new(load_face_parser_session(&dir.join("parsing.onnx")).unwrap()),
        };
        let mut log = String::new();
        for name in std::env::var("FACE_DUMP").unwrap().split(',') {
            let rgb = image::open(dir.join(format!("{name}.jpg")))
                .unwrap()
                .to_rgb8();
            let mut faces = analyze_faces(&rgb, &models).unwrap();
            faces.sort_by(|a, b| a.center()[0].total_cmp(&b.center()[0]));
            for (n, face) in faces.iter().enumerate() {
                let [a, b, c, d] = face.bounds();
                let (x, y) = (a.max(0.0) as u32, b.max(0.0) as u32);
                let w = (c.min(rgb.width() as f32) as u32) - x;
                let h = (d.min(rgb.height() as f32) as u32) - y;
                let slice = std::slice::from_ref(face);
                for (tag, region) in [
                    ("zone", FaceRegion::SwapZone),
                    ("features", FaceRegion::Features),
                    ("skin", FaceRegion::Skin),
                ] {
                    let plane = render_region(slice, region, (x, y), w, h);
                    GrayImage::from_raw(
                        w,
                        h,
                        plane
                            .iter()
                            .map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8)
                            .collect(),
                    )
                    .unwrap()
                    .save(dir.join(format!("{name}_{n}_{tag}.png")))
                    .unwrap();
                }
                image::imageops::crop_imm(&rgb, x, y, w, h)
                    .to_image()
                    .save(dir.join(format!("{name}_{n}_crop.png")))
                    .unwrap();
                log.push_str(&format!(
                    "{{\"photo\":\"{name}\",\"n\":{n},\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h},\"width\":{},\"landmarks\":{:?}}}
",
                    face.width,
                    face.feature_landmarks()
                ));
            }
        }
        std::fs::write(dir.join("faces.jsonl"), log).unwrap();
    }

    /// Runs the real models on two photos. `FACE_TEST_DIR` holds `yunet.onnx` and
    /// `parsing.onnx`; `FACE_SWAP_TARGET` and `FACE_SWAP_DONOR` are the photos. The crops
    /// before and after are written to `FACE_TEST_DIR`.
    #[test]
    #[ignore]
    fn swaps_a_real_face() {
        use crate::face_parsing::load_face_parser_session;
        use ort::session::Session;

        let dir = std::path::PathBuf::from(std::env::var("FACE_TEST_DIR").unwrap());
        let _ = ort::init().with_name("face-swap-test").commit();
        let models = FaceModels {
            detector: Mutex::new(
                Session::builder()
                    .unwrap()
                    .commit_from_file(dir.join("yunet.onnx"))
                    .unwrap(),
            ),
            parser: Mutex::new(load_face_parser_session(&dir.join("parsing.onnx")).unwrap()),
        };
        let target_path = std::env::var("FACE_SWAP_TARGET").unwrap();
        // `.linear.png` files hold linear raw data decoded elsewhere.
        let is_linear = |path: &str| path.ends_with(".linear.png");
        let is_raw = is_raw_file(&target_path) || is_linear(&target_path);
        let open = |path: &str| {
            if is_linear(path) {
                DynamicImage::ImageRgb32F(image::open(path).unwrap().to_rgb32f())
            } else if is_raw_file(path) {
                let bytes = std::fs::read(path).unwrap();
                crate::decode::image_loader::load_base_image_from_bytes(
                    &bytes,
                    path,
                    false,
                    &crate::app::settings::AppSettings::default(),
                    None,
                )
                .unwrap()
            } else {
                DynamicImage::ImageRgb32F(image::open(path).unwrap().to_rgb32f())
            }
        };
        let target_image = open(&target_path);
        let donor_image = open(&std::env::var("FACE_SWAP_DONOR").unwrap());

        let donors = find_donor_faces(&donor_image, is_raw, &models).unwrap();
        assert!(!donors.is_empty());
        let display = display_rgb8(&target_image, is_raw);
        let faces = analyze_faces(&display, &models).unwrap();
        // `FACE_SWAP_TARGET_FACE` and `FACE_SWAP_DONOR_FACE` pick a face, left to right;
        // the largest face otherwise.
        let pick = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
        };
        let mut faces = faces;
        faces.sort_by(|a, b| a.center()[0].total_cmp(&b.center()[0]));
        let face = match pick("FACE_SWAP_TARGET_FACE") {
            Some(n) => &faces[n],
            None => faces
                .iter()
                .max_by(|a, b| a.width.total_cmp(&b.width))
                .unwrap(),
        };
        let donor = match pick("FACE_SWAP_DONOR_FACE") {
            Some(n) => &donors[n],
            None => donors
                .iter()
                .max_by(|a, b| a.width.total_cmp(&b.width))
                .unwrap(),
        };

        let head = Head::of([&donor.landmarks, &face.feature_landmarks()]);
        for (name, landmarks) in [
            ("target", face.feature_landmarks()),
            ("donor", donor.landmarks),
        ] {
            let pose = HeadPose::fit(&head, &landmarks).unwrap();
            println!(
                "POSE {name} yaw {:.1} pitch {:.1} roll {:.1} eyes {:.0}",
                pose.yaw.to_degrees(),
                pose.pitch.to_degrees(),
                pose.roll.to_degrees(),
                pose.scale
            );
        }
        let [min_x, min_y, max_x, max_y] = face.bounds();
        let x = min_x.max(0.0) as u32;
        let y = min_y.max(0.0) as u32;
        let w = (max_x.min(target_image.width() as f32) as u32) - x;
        let h = (max_y.min(target_image.height() as f32) as u32) - y;
        let slice = std::slice::from_ref(face);
        let to_u8 = |plane: Vec<f32>| -> Vec<u8> {
            plane
                .iter()
                .map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8)
                .collect()
        };
        let zone = to_u8(render_region(slice, FaceRegion::SwapZone, (x, y), w, h));
        let features = to_u8(render_region(slice, FaceRegion::Features, (x, y), w, h));
        let base = target_image.crop_imm(x, y, w, h).to_rgb32f().into_raw();
        let started = std::time::Instant::now();
        let result = swap_face(
            &SwapTarget {
                x,
                y,
                w,
                h,
                width: face.width,
                landmarks: face.feature_landmarks(),
                base: &base,
                is_raw,
                zone: &zone,
                features: &features,
                controls: {
                    let var = |name: &str, default: f32| {
                        std::env::var(name)
                            .ok()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(default)
                    };
                    SwapControls {
                        light: var("FACE_SWAP_LIGHT", 0.5),
                        opacity: var("FACE_SWAP_OPACITY", 1.0),
                        size: var("FACE_SWAP_SIZE", 1.0),
                        feather: var("FACE_SWAP_FEATHER", 1.0),
                        offset: [
                            var("FACE_SWAP_OFFSET_X", 0.0),
                            var("FACE_SWAP_OFFSET_Y", 0.0),
                        ],
                        rotation: var("FACE_SWAP_ROTATION", 0.0).to_radians(),
                        scale: var("FACE_SWAP_SCALE", 1.0),
                        pose: var("FACE_SWAP_POSE", 1.0),
                    }
                },
            },
            donor,
        );
        println!("{w}x{h} swap took {:?}", started.elapsed());

        let peak = |values: &[f32]| values.iter().cloned().fold(0.0_f32, f32::max);
        println!("peak before {} after {}", peak(&base), peak(&result.face));
        let exposure: f32 = std::env::var("FACE_SWAP_EXPOSURE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0);
        let save = |name: &str, values: &[f32]| {
            let bytes = values
                .iter()
                .map(|&v| {
                    let v = if is_raw { srgb_encode(v * exposure) } else { v };
                    (v.clamp(0.0, 1.0) * 255.0).round() as u8
                })
                .collect();
            RgbImage::from_raw(w, h, bytes)
                .unwrap()
                .save(dir.join(name))
                .unwrap();
        };
        let composite: Vec<f32> = base
            .iter()
            .enumerate()
            .map(|(i, &t)| t * (1.0 - result.mask[i / 3]) + result.face[i] * result.mask[i / 3])
            .collect();
        let prefix = std::env::var("FACE_SWAP_OUT").unwrap_or_else(|_| "swap".into());
        save(&format!("{prefix}_before.png"), &base);
        save(&format!("{prefix}_after.png"), &composite);
        let mask_rgb: Vec<f32> = result
            .mask
            .iter()
            .flat_map(|&m| {
                let m = if is_raw { srgb_decode(m) } else { m };
                [m, m, m]
            })
            .collect();
        save(&format!("{prefix}_mask.png"), &mask_rgb);
    }
}
