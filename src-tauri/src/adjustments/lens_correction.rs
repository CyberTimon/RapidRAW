use crate::decode::raw_processing::{EmbeddedLens, embedded_lens};
use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use fuzzy_matcher::FuzzyMatcher;
use glam::{DMat3, DVec3, Mat3, Vec3};
#[cfg(target_os = "android")]
use include_dir::{Dir, include_dir};
use rawler::decoders::Orientation;
use rawler::dng::opcodes::{FixVignetteRadial, GainMap as DngGainMap, Opcode, WarpRectilinear};
use rawler::imgop::Dim2;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
#[cfg(not(target_os = "android"))]
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(not(target_os = "android"))]
use tauri::Manager;
#[cfg(not(target_os = "android"))]
use walkdir::WalkDir;
#[cfg(target_os = "android")]
static LENS_DB_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/lensfun_db");

const MAX_CACHED_PROFILES: usize = 1024;
const MAX_CACHED_SHOTS: usize = 1 << 16;
const DEFAULT_ASPECT_RATIO: f64 = 1.5;
const DEFAULT_DISTANCE: f32 = 1000.0;
const TCA_FOCAL_SCALED: [bool; 6] = [false, false, true, true, true, true];
const TCA_FIT_SAMPLES: usize = 64;
const GAIN_MAP_POINTS: usize = 65;

static DATABASE: OnceLock<LensDatabase> = OnceLock::new();

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Distortion {
    #[serde(rename = "@model")]
    pub model: String,
    #[serde(rename = "@focal")]
    pub focal: f32,
    #[serde(rename = "@k1")]
    pub k1: Option<f32>,
    #[serde(rename = "@k2")]
    pub k2: Option<f32>,
    #[serde(rename = "@a")]
    pub a: Option<f32>,
    #[serde(rename = "@b")]
    pub b: Option<f32>,
    #[serde(rename = "@c")]
    pub c: Option<f32>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Tca {
    #[serde(rename = "@model")]
    pub model: String,
    #[serde(rename = "@focal")]
    pub focal: f32,
    #[serde(rename = "@kr")]
    pub kr: Option<f32>,
    #[serde(rename = "@kb")]
    pub kb: Option<f32>,
    #[serde(rename = "@vr")]
    pub vr: Option<f32>,
    #[serde(rename = "@vb")]
    pub vb: Option<f32>,
    #[serde(rename = "@cr")]
    pub cr: Option<f32>,
    #[serde(rename = "@cb")]
    pub cb: Option<f32>,
    #[serde(rename = "@br")]
    pub br: Option<f32>,
    #[serde(rename = "@bb")]
    pub bb: Option<f32>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Vignetting {
    #[serde(rename = "@model")]
    pub model: String,
    #[serde(rename = "@focal")]
    pub focal: f32,
    #[serde(rename = "@aperture")]
    pub aperture: f32,
    #[serde(rename = "@distance")]
    pub distance: Option<f32>,
    #[serde(rename = "@k1")]
    pub k1: Option<f32>,
    #[serde(rename = "@k2")]
    pub k2: Option<f32>,
    #[serde(rename = "@k3")]
    pub k3: Option<f32>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum CalibrationElement {
    Distortion(Distortion),
    Tca(Tca),
    Vignetting(Vignetting),
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Calibration {
    #[serde(rename = "$value", default)]
    pub elements: Vec<CalibrationElement>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct Focal {
    #[serde(rename = "@value")]
    pub value: Option<f32>,
    #[serde(rename = "@min")]
    pub min: Option<f32>,
    #[serde(rename = "@max")]
    pub max: Option<f32>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Lens {
    #[serde(default)]
    pub maker: Vec<MultiName>,
    #[serde(default)]
    pub model: Vec<MultiName>,
    #[serde(default)]
    pub mount: Vec<String>,
    pub cropfactor: Option<f32>,
    pub calibration: Option<Calibration>,
    pub focal: Option<Focal>,
    pub aspect_ratio: Option<String>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct Camera {
    pub maker: Vec<MultiName>,
    pub model: Vec<MultiName>,
    pub mount: String,
    pub cropfactor: f32,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct LensDatabase {
    #[serde(rename = "camera", default)]
    pub cameras: Vec<Camera>,
    #[serde(rename = "lens", default)]
    pub lenses: Vec<Lens>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct MultiName {
    #[serde(rename = "@lang")]
    lang: Option<String>,
    #[serde(rename = "$value")]
    value: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LensProfile {
    pub distortion: Option<[f64; 7]>,
    pub tca: Option<[f64; 6]>,
    pub vignetting: Option<[f64; 3]>,
    pub gain_map: Option<GainMap>,
    pub distortion_scale: f64,
    pub vignetting_scale: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GainMap {
    pub size: [usize; 2],
    pub gains: Vec<[f32; 3]>,
    pub camera: [[f32; 3]; 3],
    pub camera_inverse: [[f32; 3]; 3],
}

impl GainMap {
    pub fn apply(&self, rgb: &mut [f32], u: f32, v: f32, amount: f32) {
        let gain = 1.0 + (Vec3::from(self.gain(u, v)) - 1.0) * amount;
        let camera = Mat3::from_cols_array_2d(&self.camera_inverse) * Vec3::from_slice(rgb) * gain;
        rgb[..3].copy_from_slice(&(Mat3::from_cols_array_2d(&self.camera) * camera).to_array());
    }

    fn gain(&self, u: f32, v: f32) -> [f32; 3] {
        let axis = |t: f32, n: usize| {
            let q = (t * (n - 1) as f32).clamp(0.0, (n - 1) as f32);
            let i = q.floor() as usize;
            (i, (i + 1).min(n - 1), q - i as f32)
        };
        let (x0, x1, wx) = axis(u, self.size[0]);
        let (y0, y1, wy) = axis(v, self.size[1]);
        let at = |x: usize, y: usize| self.gains[y * self.size[0] + x];
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * wx;
            let bottom = c[i] + (d[i] - c[i]) * wx;
            top + (bottom - top) * wy
        })
    }
}

#[derive(Serialize, Clone)]
pub struct LensCorrectionInfo {
    maker: String,
    model: String,
    distortion: bool,
    tca: bool,
    vignetting: bool,
}

struct ResolvedLens {
    info: LensCorrectionInfo,
    profile: LensProfile,
}

type ShotKey = (String, String, String, [Option<u32>; 3]);
type ProfileKey = (ShotKey, Option<(String, String)>);

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Shot {
    make: String,
    model: String,
    lens_model: String,
    focal: Option<f32>,
    aperture: Option<f32>,
    distance: Option<f32>,
}

fn strip_maker_prefix(name: &str, maker: &str) -> String {
    if name.to_lowercase().starts_with(&maker.to_lowercase())
        && let Some(rest) = name.get(maker.len()..)
    {
        let trimmed = rest.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    name.to_string()
}

fn pick_name(names: &[MultiName], fallback: &str) -> String {
    names
        .iter()
        .find(|n| n.lang.as_deref() == Some("en"))
        .or_else(|| names.first())
        .map(|n| n.value.clone())
        .unwrap_or_else(|| fallback.to_string())
}

fn compact_name(name: &str) -> impl Iterator<Item = char> {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
}

fn name_words(name: &str) -> HashSet<String> {
    name.to_lowercase()
        .split(|c: char| c.is_whitespace() || "/()".contains(c))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn any_name_matches(names: &[MultiName], needle: &str) -> bool {
    names
        .iter()
        .any(|n| compact_name(&n.value).eq(compact_name(needle)))
}

fn clean_exif_text(value: &str) -> &str {
    value.trim().trim_matches('"')
}

fn parse_aspect_ratio(value: &str) -> Option<f64> {
    match value.split_once(':') {
        Some((w, h)) => Some(w.trim().parse::<f64>().ok()? / h.trim().parse::<f64>().ok()?),
        None => value.trim().parse().ok(),
    }
}

fn exif_number(exif: &HashMap<String, String>, key: &str) -> Option<f32> {
    let text = exif.get(key)?.trim();
    let text = text.strip_prefix("f/").unwrap_or(text);
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    text[..end]
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn hermite(p0: f64, m0: f64, p1: f64, m1: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    (2.0 * t3 - 3.0 * t2 + 1.0) * p0
        + (t3 - 2.0 * t2 + t) * m0
        + (-2.0 * t3 + 3.0 * t2) * p1
        + (t3 - t2) * m1
}

fn interpolate_by_focal<const N: usize>(
    mut samples: Vec<(f32, [f64; N])>,
    focal: f32,
    focal_scaled: [bool; N],
) -> Option<[f64; N]> {
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some(exact) = samples.iter().find(|s| (s.0 - focal).abs() < 1e-4) {
        return Some(exact.1);
    }
    let upper = samples.partition_point(|s| s.0 < focal);
    if upper == 0 || upper == samples.len() {
        return samples
            .get(upper.min(samples.len().saturating_sub(1)))
            .map(|s| s.1);
    }

    let (lo, hi) = (&samples[upper - 1], &samples[upper]);
    let before = upper.checked_sub(2).map(|i| &samples[i]);
    let after = samples.get(upper + 1);
    let t = ((focal - lo.0) / (hi.0 - lo.0)) as f64;

    Some(std::array::from_fn(|i| {
        let value = |s: &(f32, [f64; N])| {
            if focal_scaled[i] {
                s.1[i] * s.0 as f64
            } else {
                s.1[i]
            }
        };
        let (y_lo, y_hi) = (value(lo), value(hi));
        let tangent_lo = before.map_or(y_hi - y_lo, |s| (y_hi - value(s)) * 0.5);
        let tangent_hi = after.map_or(y_hi - y_lo, |s| (value(s) - y_lo) * 0.5);
        let y = hermite(y_lo, tangent_lo, y_hi, tangent_hi, t);
        if focal_scaled[i] { y / focal as f64 } else { y }
    }))
}

fn distortion_terms(d: &Distortion) -> Option<[f64; 3]> {
    let v = |x: Option<f32>| x.unwrap_or(0.0) as f64;
    match d.model.as_str() {
        "poly3" => Some([v(d.k1), 0.0, 0.0]),
        "poly5" => Some([v(d.k1), v(d.k2), 0.0]),
        "ptlens" => Some([v(d.a), v(d.b), v(d.c)]),
        _ => None,
    }
}

fn distortion_polynomial(model: &str, [t0, t1, t2]: [f64; 3]) -> [f64; 7] {
    match model {
        "poly3" => [1.0 - t0, 0.0, t0, 0.0, 0.0, 0.0, 0.0],
        "poly5" => [1.0, 0.0, t0, 0.0, t1, 0.0, 0.0],
        _ => [1.0 - t0 - t1 - t2, t2, t1, t0, 0.0, 0.0, 0.0],
    }
}

fn significant_distortion(polynomial: [f64; 7]) -> Option<[f64; 7]> {
    (polynomial[0].abs() > 1e-6 && polynomial[1..].iter().any(|c| c.abs() > 1e-9))
        .then_some(polynomial)
}

fn significant_tca(terms: [f64; 6]) -> Option<[f64; 6]> {
    let identity = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    terms
        .iter()
        .zip(identity)
        .any(|(t, i)| (t - i).abs() > 1e-9)
        .then_some(terms)
}

fn tca_terms(t: &Tca) -> Option<[f64; 6]> {
    let v = |x: Option<f32>, default: f32| x.unwrap_or(default) as f64;
    match t.model.as_str() {
        "linear" => Some([v(t.kr, 1.0), v(t.kb, 1.0), 0.0, 0.0, 0.0, 0.0]),
        "poly3" => Some([
            v(t.vr, 1.0),
            v(t.vb, 1.0),
            v(t.cr, 0.0),
            v(t.cb, 0.0),
            v(t.br, 0.0),
            v(t.bb, 0.0),
        ]),
        _ => None,
    }
}

fn vignetting_terms(v: &Vignetting) -> [f64; 3] {
    [v.k1, v.k2, v.k3].map(|k| k.unwrap_or(0.0) as f64)
}

fn crop_score(lens_crop: f32, camera_crop: Option<f32>) -> Option<i64> {
    let Some(camera_crop) = camera_crop else {
        return Some(0);
    };
    let ratio = camera_crop / lens_crop;
    match ratio {
        r if r < 0.96 => None,
        r if r >= 1.41 => Some(2),
        r if r >= 1.31 => Some(4),
        r if r >= 1.21 => Some(6),
        r if r >= 1.11 => Some(8),
        r if r >= 1.01 => Some(10),
        r if r >= 1.0 => Some(5),
        _ => Some(3),
    }
}

impl Shot {
    pub fn from_exif(exif: &HashMap<String, String>) -> Self {
        let text = |key: &str| exif.get(key).map_or("", |v| clean_exif_text(v)).to_string();
        Self {
            make: text("Make"),
            model: text("Model"),
            lens_model: text("LensModel"),
            focal: exif_number(exif, "FocalLength"),
            aperture: exif_number(exif, "FNumber")
                .or_else(|| exif_number(exif, "ApertureValue").map(|av| 2f32.powf(av / 2.0))),
            distance: exif_number(exif, "SubjectDistance"),
        }
    }

    fn read(source_path: &str) -> Self {
        let path = std::path::Path::new(source_path);
        crate::metadata::exif_processing::read_rrexif_sidecar(path)
            .or_else(|| {
                let bytes = read_file_mapped(path).ok()?;
                Some(crate::metadata::exif_processing::read_exif_data_from_bytes(
                    source_path,
                    &bytes,
                ))
            })
            .map(|exif| Self::from_exif(&exif))
            .unwrap_or_default()
    }

    fn key(&self) -> ShotKey {
        (
            self.make.clone(),
            self.model.clone(),
            self.lens_model.clone(),
            [self.focal, self.aperture, self.distance].map(|value| value.map(f32::to_bits)),
        )
    }
}

impl Lens {
    pub fn get_full_model_name(&self) -> String {
        pick_name(&self.model, "Unknown Model")
    }

    pub fn get_canonical_model_name(&self) -> String {
        self.model
            .iter()
            .find(|m| m.lang.is_none())
            .or_else(|| self.model.first())
            .map(|m| m.value.clone())
            .unwrap_or_else(|| "Unknown Model".to_string())
    }

    pub fn get_name(&self) -> String {
        strip_maker_prefix(&self.get_full_model_name(), &self.get_maker())
    }

    pub fn get_maker(&self) -> String {
        pick_name(&self.maker, "Misc")
    }

    pub fn get_display_name(&self, all_maker_lenses: &[&Lens]) -> String {
        let my_short = self.get_name();
        let short_count = all_maker_lenses
            .iter()
            .filter(|l| l.get_name() == my_short)
            .count();

        if short_count <= 1 {
            return my_short;
        }

        let maker = self.get_maker();
        let my_canonical_short = strip_maker_prefix(&self.get_canonical_model_name(), &maker);

        let canonical_short_count = all_maker_lenses
            .iter()
            .filter(|l| {
                strip_maker_prefix(&l.get_canonical_model_name(), &l.get_maker())
                    == my_canonical_short
            })
            .count();

        if canonical_short_count <= 1 {
            return my_canonical_short;
        }

        let my_canonical = self.get_canonical_model_name();
        let canonical_count = all_maker_lenses
            .iter()
            .filter(|l| l.get_canonical_model_name() == my_canonical)
            .count();

        if canonical_count <= 1 {
            return my_canonical;
        }

        if let Some(cf) = self.cropfactor {
            format!("{} (crop {:.1}x)", my_canonical_short, cf)
        } else {
            my_canonical_short
        }
    }

    fn calibration_crop(&self) -> f32 {
        self.cropfactor.filter(|c| *c > 0.0).unwrap_or(1.0)
    }

    fn aspect_ratio(&self) -> f64 {
        self.aspect_ratio
            .as_deref()
            .and_then(parse_aspect_ratio)
            .filter(|r| *r >= 1.0)
            .unwrap_or(DEFAULT_ASPECT_RATIO)
    }

    fn calibrations(&self) -> impl Iterator<Item = &CalibrationElement> {
        self.calibration.iter().flat_map(|c| &c.elements)
    }

    fn focal_range(&self) -> (f32, f32) {
        let declared = self.focal.as_ref().and_then(|f| {
            let min = f.min.or(f.value)?;
            Some((min, f.max.or(f.value).unwrap_or(min)))
        });
        declared.unwrap_or_else(|| {
            self.calibrations()
                .map(|c| match c {
                    CalibrationElement::Distortion(d) => d.focal,
                    CalibrationElement::Tca(t) => t.focal,
                    CalibrationElement::Vignetting(v) => v.focal,
                })
                .fold((f32::MAX, f32::MIN), |(lo, hi), f| (lo.min(f), hi.max(f)))
        })
    }

    fn distortion_at(&self, focal: f32) -> Option<[f64; 7]> {
        let mut model = None;
        let samples = self
            .calibrations()
            .filter_map(|c| match c {
                CalibrationElement::Distortion(d) => Some(d),
                _ => None,
            })
            .filter_map(|d| {
                let terms = distortion_terms(d)?;
                (*model.get_or_insert(d.model.as_str()) == d.model).then_some((d.focal, terms))
            })
            .collect();
        let terms = interpolate_by_focal(samples, focal, [true; 3])?;
        significant_distortion(distortion_polynomial(model?, terms))
    }

    fn tca_at(&self, focal: f32) -> Option<[f64; 6]> {
        let mut model = None;
        let samples = self
            .calibrations()
            .filter_map(|c| match c {
                CalibrationElement::Tca(t) => Some(t),
                _ => None,
            })
            .filter_map(|t| {
                let terms = tca_terms(t)?;
                (*model.get_or_insert(t.model.as_str()) == t.model).then_some((t.focal, terms))
            })
            .collect();
        significant_tca(interpolate_by_focal(samples, focal, TCA_FOCAL_SCALED)?)
    }

    fn vignetting_at(&self, focal: f32, aperture: f32, distance: f32) -> Option<[f64; 3]> {
        let (min_focal, max_focal) = self.focal_range();
        let focal_span = max_focal - min_focal;
        let normalized = |f: f32| {
            let offset = (f - min_focal) as f64;
            if focal_span != 0.0 {
                offset / focal_span as f64
            } else {
                offset
            }
        };

        let mut weighted = [0.0f64; 3];
        let mut total_weight = 0.0f64;
        let mut nearest = f64::MAX;
        for v in self.calibrations().filter_map(|c| match c {
            CalibrationElement::Vignetting(v) if v.model == "pa" => Some(v),
            _ => None,
        }) {
            let calibration_distance = v.distance.unwrap_or(0.0) as f64;
            let separation = ((normalized(v.focal) - normalized(focal)).powi(2)
                + (4.0 / v.aperture as f64 - 4.0 / aperture as f64).powi(2)
                + (0.1 / calibration_distance - 0.1 / distance as f64).powi(2))
            .sqrt();
            if separation < 1e-4 {
                return Some(vignetting_terms(v));
            }
            nearest = nearest.min(separation);
            let weight = 1.0 / separation.powf(3.5);
            if weight.is_finite() && weight > 0.0 {
                for (acc, term) in weighted.iter_mut().zip(vignetting_terms(v)) {
                    *acc += weight * term;
                }
                total_weight += weight;
            }
        }

        (nearest <= 1.0 && total_weight > 0.0)
            .then(|| weighted.map(|t| t / total_weight))
            .filter(|terms| terms.iter().any(|k| k.abs() > 1e-9))
    }

    fn profile(&self, shot: &Shot, camera_crop: Option<f32>) -> LensProfile {
        let focal = shot.focal.unwrap_or_else(|| self.focal_range().0);
        let crop_ratio = camera_crop.map_or(1.0, |crop| (self.calibration_crop() / crop) as f64);
        LensProfile {
            distortion: self.distortion_at(focal),
            tca: self.tca_at(focal),
            vignetting: shot.aperture.and_then(|aperture| {
                self.vignetting_at(focal, aperture, shot.distance.unwrap_or(DEFAULT_DISTANCE))
            }),
            gain_map: None,
            distortion_scale: self.aspect_ratio().hypot(1.0) * crop_ratio,
            vignetting_scale: crop_ratio,
        }
    }
}

impl LensDatabase {
    fn lenses_for_maker(&self, maker: &str) -> Vec<&Lens> {
        self.lenses
            .iter()
            .filter(|l| l.get_maker() == maker)
            .collect()
    }

    fn lens_by_name(&self, maker: &str, model: &str) -> Option<&Lens> {
        let maker_lenses = self.lenses_for_maker(maker);
        maker_lenses
            .iter()
            .find(|l| l.get_display_name(&maker_lenses) == model)
            .copied()
    }

    fn camera_crop(&self, make: &str, model: &str) -> Option<f32> {
        self.cameras
            .iter()
            .find(|c| any_name_matches(&c.maker, make) && any_name_matches(&c.model, model))
            .map(|c| c.cropfactor)
            .filter(|c| *c > 0.01)
    }

    fn lens_on_camera_mount(&self, make: &str, model: &str) -> Option<&Lens> {
        if make.is_empty() || model.is_empty() {
            return None;
        }

        let mounts: Vec<&str> = self
            .cameras
            .iter()
            .filter(|c| any_name_matches(&c.maker, make) && any_name_matches(&c.model, model))
            .map(|c| c.mount.trim())
            .filter(|m| !m.is_empty())
            .collect();

        let mut hits = self.lenses.iter().filter(|lens| {
            lens.mount
                .iter()
                .any(|m| mounts.iter().any(|c| m.trim().eq_ignore_ascii_case(c)))
        });
        let lens = hits.next()?;
        if hits.next().is_some() {
            log::info!(
                "Mount fallback for {} {}: more than one lens on mount, giving up.",
                make,
                model
            );
            return None;
        }
        log::info!(
            "Mount fallback for {} {}: using fixed lens {} {}",
            make,
            model,
            lens.get_maker(),
            lens.get_full_model_name()
        );
        Some(lens)
    }

    fn lens_by_fuzzy_model<'a>(
        &'a self,
        maker: &str,
        model: &str,
        camera_crop: Option<f32>,
    ) -> Option<&'a Lens> {
        let matcher = fuzzy_matcher::skim::SkimMatcherV2::default().ignore_case();
        let score = |lens: &Lens, penalize_length: bool| {
            let crop = crop_score(lens.calibration_crop(), camera_crop)?;
            let english_name = lens.get_full_model_name();
            let canonical_name = lens.get_canonical_model_name();
            let score_english = matcher.fuzzy_match(&english_name, model).unwrap_or(0);
            let score_canonical = matcher.fuzzy_match(&canonical_name, model).unwrap_or(0);
            let score = score_english.max(score_canonical);
            if score <= 0 {
                return None;
            }
            let penalty = if penalize_length {
                let best_name = if score_canonical > score_english {
                    &canonical_name
                } else {
                    &english_name
                };
                (best_name.len() as i64 - model.len() as i64).max(0) / 2
            } else {
                0
            };
            Some(score - penalty + crop)
        };
        let best = |penalize_length: bool, lenses: Vec<&'a Lens>| {
            lenses
                .into_iter()
                .filter_map(|lens| Some((score(lens, penalize_length)?, lens)))
                .max_by_key(|(score, _)| *score)
                .map(|(_, lens)| lens)
        };

        best(
            true,
            self.lenses
                .iter()
                .filter(|lens| lens.get_maker().eq_ignore_ascii_case(maker))
                .collect(),
        )
        .or_else(|| best(false, self.lenses.iter().collect()))
    }

    fn lens_by_words(&self, model: &str, camera_crop: Option<f32>) -> Option<&Lens> {
        let wanted = name_words(model);
        self.lenses
            .iter()
            .filter_map(|lens| {
                let crop = crop_score(lens.calibration_crop(), camera_crop)?;
                let extra_words = [lens.get_full_model_name(), lens.get_canonical_model_name()]
                    .iter()
                    .map(|name| name_words(name))
                    .filter(|words| {
                        wanted.is_subset(words) && words.contains("+") == wanted.contains("+")
                    })
                    .map(|words| words.len() - wanted.len())
                    .min()?;
                Some(((extra_words, Reverse(crop)), lens))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, lens)| lens)
    }

    fn detect_lens(&self, shot: &Shot, camera_crop: Option<f32>) -> Option<&Lens> {
        shot.lens_model
            .contains(|c: char| c.is_ascii_digit())
            .then(|| {
                self.lens_by_fuzzy_model(&shot.make, &shot.lens_model, camera_crop)
                    .or_else(|| self.lens_by_words(&shot.lens_model, camera_crop))
            })
            .flatten()
            .or_else(|| self.lens_on_camera_mount(&shot.make, &shot.model))
    }

    fn resolve(&self, shot: &Shot, selection: &Option<(String, String)>) -> Option<ResolvedLens> {
        let camera_crop = self.camera_crop(&shot.make, &shot.model);
        let lens = match selection {
            Some((maker, model)) => self.lens_by_name(maker, model),
            None => self.detect_lens(shot, camera_crop),
        }?;
        let profile = lens.profile(shot, camera_crop);
        let maker = lens.get_maker();
        let info = LensCorrectionInfo {
            model: lens.get_display_name(&self.lenses_for_maker(&maker)),
            maker,
            distortion: profile.distortion.is_some(),
            tca: profile.tca.is_some(),
            vignetting: profile.vignetting.is_some(),
        };
        Some(ResolvedLens { info, profile })
    }
}

fn database() -> Option<&'static LensDatabase> {
    DATABASE.get()
}

fn profile_cache() -> &'static Mutex<HashMap<ProfileKey, Option<Arc<ResolvedLens>>>> {
    static CACHE: OnceLock<Mutex<HashMap<ProfileKey, Option<Arc<ResolvedLens>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn shot_cache() -> &'static Mutex<HashMap<String, Arc<Shot>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Shot>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn source_key(path: &str) -> String {
    parse_virtual_path(path).0.to_string_lossy().into_owned()
}

fn store_shot(source: String, shot: Arc<Shot>) {
    let mut cache = shot_cache().lock().unwrap();
    if cache.len() >= MAX_CACHED_SHOTS {
        cache.clear();
    }
    cache.insert(source, shot);
}

fn shot_of(source: &str) -> Arc<Shot> {
    if let Some(shot) = shot_cache().lock().unwrap().get(source) {
        return Arc::clone(shot);
    }
    let shot = Arc::new(Shot::read(source));
    store_shot(source.to_string(), Arc::clone(&shot));
    shot
}

pub fn remember_shot(path: &str, shot: Shot) {
    store_shot(source_key(path), Arc::new(shot));
}

fn lens_selection(adjustments: &Value) -> Option<Option<(String, String)>> {
    if adjustments
        .get("lensCorrectionMode")
        .and_then(Value::as_str)
        == Some("auto")
    {
        return Some(None);
    }
    let name = |key: &str| {
        adjustments
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(Some((name("lensMaker")?, name("lensModel")?)))
}

fn plane_tca(plane: [f64; 7], green: [f64; 7], warped: bool) -> [f64; 3] {
    let at = |p: &[f64; 7], u: f64| p.iter().rev().fold(0.0, |sum, c| sum * u + c);
    let (mut normal, mut target) = (DMat3::ZERO, DVec3::ZERO);
    for i in 0..=TCA_FIT_SAMPLES {
        let u = i as f64 / TCA_FIT_SAMPLES as f64;
        let g = at(&green, u);
        let r = if warped { u * g } else { u };
        let basis = DVec3::new(1.0, r, r * r);
        normal += DMat3::from_cols(basis * basis.x, basis * basis.y, basis * basis.z);
        target += basis * (at(&plane, u) / g);
    }
    (normal.inverse() * target).to_array()
}

fn warp_terms(warp: &WarpRectilinear) -> (Option<[f64; 7]>, Option<[f64; 6]>) {
    let planes = match warp.coeffs.as_slice() {
        [plane] => [plane; 3],
        [red, green, blue] => [red, green, blue],
        _ => return (None, None),
    };
    let [red, green, blue] = planes.map(|c| [c.k_r0, 0.0, c.k_r1, 0.0, c.k_r2, 0.0, c.k_r3]);
    let distortion = significant_distortion(green);
    let warped = distortion.is_some();
    let [r, b] = [red, blue].map(|plane| plane_tca(plane, green, warped));
    let tca = significant_tca([r[0], b[0], r[1], b[1], r[2], b[2]]);
    (distortion, tca)
}

fn map_gain(map: &DngGainMap, x: f64, y: f64) -> [f64; 3] {
    let axis = |t: f64, points: u32, spacing: f64, origin: f64| {
        let last = points as usize - 1;
        if last == 0 {
            return (0, 0, 0.0);
        }
        let index = ((t - origin) / spacing).clamp(0.0, last as f64);
        let i = (index as usize).min(last - 1);
        (i, i + 1, index - i as f64)
    };
    let (v0, v1, fv) = axis(y, map.map_points_v, map.map_spacing_v, map.map_origin_v);
    let (h0, h1, fh) = axis(x, map.map_points_h, map.map_spacing_h, map.map_origin_h);
    let planes = map.area.plane_range(3);
    let map_planes = map.map_planes as usize;
    std::array::from_fn(|c| {
        if !planes.contains(&c) {
            return 1.0;
        }
        let plane = (c - planes.start).min(map_planes - 1);
        let at = |v: usize, h: usize| {
            map.gain_map[(v * map.map_points_h as usize + h) * map_planes + plane] as f64
        };
        let top = at(v0, h0) + (at(v0, h1) - at(v0, h0)) * fh;
        let bottom = at(v1, h0) + (at(v1, h1) - at(v1, h0)) * fh;
        top + (bottom - top) * fv
    })
}

fn radial_gain(vignette: &FixVignetteRadial, (w, h): (f64, f64), x: f64, y: f64) -> f64 {
    let (cx, cy) = (vignette.c_x * w, vignette.c_y * h);
    let radius = cx.max(w - cx).hypot(cy.max(h - cy));
    let r2 = ((x - cx).powi(2) + (y - cy).powi(2)) / (radius * radius);
    let [k0, k1, k2, k3, k4] = vignette.k;
    1.0 + r2 * (k0 + r2 * (k1 + r2 * (k2 + r2 * (k3 + r2 * k4))))
}

fn embedded_gain_map(lens: &EmbeddedLens) -> Option<GainMap> {
    let (stage, crop) = (lens.stage, lens.crop);
    let maps: Vec<&DngGainMap> = lens
        .opcodes
        .iter()
        .filter_map(|op| match op {
            Opcode::GainMap(map)
                if map.area.top == 0
                    && map.area.left == 0
                    && map.area.bottom as usize >= stage.h
                    && map.area.right as usize >= stage.w
                    && map.area.row_pitch == 1
                    && map.area.col_pitch == 1 =>
            {
                Some(map)
            }
            _ => None,
        })
        .collect();
    let vignettes: Vec<&FixVignetteRadial> = lens
        .opcodes
        .iter()
        .filter_map(|op| match op {
            Opcode::FixVignetteRadial(vignette) => Some(vignette),
            _ => None,
        })
        .collect();
    if maps.is_empty() && vignettes.is_empty() {
        return None;
    }
    let full = (stage.w as f64, stage.h as f64);
    let raw = |u: f64, v: f64| match lens.orientation {
        Orientation::Normal => (u, v),
        Orientation::HorizontalFlip => (1.0 - u, v),
        Orientation::Rotate180 => (1.0 - u, 1.0 - v),
        Orientation::VerticalFlip => (u, 1.0 - v),
        Orientation::Transpose => (v, u),
        Orientation::Rotate90 => (v, 1.0 - u),
        Orientation::Transverse => (1.0 - v, 1.0 - u),
        Orientation::Rotate270 => (1.0 - v, u),
    };
    let last = (GAIN_MAP_POINTS - 1) as f64;
    let gains: Vec<[f32; 3]> = (0..GAIN_MAP_POINTS * GAIN_MAP_POINTS)
        .map(|n| {
            let (u, v) = raw(
                (n % GAIN_MAP_POINTS) as f64 / last,
                (n / GAIN_MAP_POINTS) as f64 / last,
            );
            let x = crop.p.x as f64 + u * crop.d.w as f64;
            let y = crop.p.y as f64 + v * crop.d.h as f64;
            let radial: f64 = vignettes
                .iter()
                .map(|vignette| radial_gain(vignette, full, x, y))
                .product();
            let mut gain = [radial; 3];
            for map in &maps {
                let map = map_gain(map, x / full.0, y / full.1);
                gain.iter_mut().zip(map).for_each(|(g, m)| *g *= m);
            }
            gain.map(|g| g as f32)
        })
        .collect();
    if gains.iter().flatten().all(|&g| g == 1.0) {
        return None;
    }
    let camera = Mat3::from_cols_array_2d(&lens.camera).transpose();
    Some(GainMap {
        size: [GAIN_MAP_POINTS; 2],
        gains,
        camera: camera.to_cols_array_2d(),
        camera_inverse: camera.inverse().to_cols_array_2d(),
    })
}

fn embedded_profile(lens: &EmbeddedLens) -> Option<LensProfile> {
    let (distortion, tca) = lens
        .opcodes
        .iter()
        .find_map(|op| match op {
            Opcode::WarpRectilinear(warp) => Some(warp_terms(warp)),
            _ => None,
        })
        .unwrap_or_default();
    let gain_map = embedded_gain_map(lens);
    if distortion.is_none() && tca.is_none() && gain_map.is_none() {
        return None;
    }
    let diagonal = |d: Dim2| (d.w as f64).hypot(d.h as f64);
    Some(LensProfile {
        distortion,
        tca,
        vignetting: None,
        gain_map,
        distortion_scale: diagonal(lens.crop.d) / diagonal(lens.stage),
        vignetting_scale: 1.0,
    })
}

fn embedded_cache() -> &'static Mutex<HashMap<String, Option<Arc<ResolvedLens>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<ResolvedLens>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn embedded(source: &str) -> Option<Arc<ResolvedLens>> {
    if let Some(cached) = embedded_cache().lock().unwrap().get(source) {
        return cached.clone();
    }
    let resolved = read_file_mapped(std::path::Path::new(source))
        .ok()
        .and_then(|bytes| embedded_lens(&bytes))
        .and_then(|lens| embedded_profile(&lens))
        .map(|profile| {
            let shot = shot_of(source);
            Arc::new(ResolvedLens {
                info: LensCorrectionInfo {
                    maker: shot.make.clone(),
                    model: shot.model.clone(),
                    distortion: profile.distortion.is_some(),
                    tca: profile.tca.is_some(),
                    vignetting: profile.gain_map.is_some(),
                },
                profile,
            })
        });
    let mut cache = embedded_cache().lock().unwrap();
    if cache.len() >= MAX_CACHED_PROFILES {
        cache.clear();
    }
    cache.insert(source.to_string(), resolved.clone());
    resolved
}

fn resolve(path: &str, adjustments: &Value) -> Option<Arc<ResolvedLens>> {
    let selection = lens_selection(adjustments)?;
    let source = source_key(path);
    let auto = selection.is_none();
    lensfun(&source, selection).or_else(|| auto.then(|| embedded(&source)).flatten())
}

fn lensfun(source: &str, selection: Option<(String, String)>) -> Option<Arc<ResolvedLens>> {
    let db = database()?;
    let shot = shot_of(source);
    let key = (shot.key(), selection);
    if let Some(cached) = profile_cache().lock().unwrap().get(&key) {
        return cached.clone();
    }
    let resolved = db.resolve(&shot, &key.1).map(Arc::new);
    let mut cache = profile_cache().lock().unwrap();
    if cache.len() >= MAX_CACHED_PROFILES {
        cache.clear();
    }
    cache.insert(key, resolved.clone());
    resolved
}

pub fn has_lens_selection(adjustments: &Value) -> bool {
    lens_selection(adjustments).is_some()
}

pub const LENS_NO_ZOOM_OUT_KEY: &str = "lensNoZoomOut";

pub fn corrects_distortion(adjustments: &Value) -> bool {
    has_lens_selection(adjustments)
        && adjustments["lensDistortionEnabled"]
            .as_bool()
            .unwrap_or(true)
}

pub fn keep_lens_scale(adjustments: &mut Value) {
    if corrects_distortion(adjustments) {
        adjustments[LENS_NO_ZOOM_OUT_KEY] = Value::Bool(true);
    }
}

pub fn same_lens_selection(a: &Value, b: &Value) -> bool {
    lens_selection(a) == lens_selection(b)
}

pub fn lens_profile(path: &str, adjustments: &Value) -> Option<LensProfile> {
    resolve(path, adjustments).map(|r| r.profile.clone())
}

pub fn forget_lens_profiles(path: &str) {
    let source = source_key(path);
    shot_cache().lock().unwrap().remove(&source);
    embedded_cache().lock().unwrap().remove(&source);
}

pub fn init_lensfun_db(app_handle: &tauri::AppHandle) {
    let _ = DATABASE.set(load_lensfun_db(app_handle));
}

fn load_lensfun_db(app_handle: &tauri::AppHandle) -> LensDatabase {
    let mut combined_db = LensDatabase {
        cameras: Vec::new(),
        lenses: Vec::new(),
    };

    #[cfg(target_os = "android")]
    {
        let _ = app_handle;
        log::info!("Loading Lensfun DB from embedded assets (Android path)");

        for file in LENS_DB_DIR.files() {
            let is_xml = file
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("xml"))
                .unwrap_or(false);

            if is_xml {
                if let Some(xml_content) = file.contents_utf8() {
                    match quick_xml::de::from_str::<LensDatabase>(xml_content) {
                        Ok(mut db) => {
                            combined_db.cameras.append(&mut db.cameras);
                            combined_db.lenses.append(&mut db.lenses);
                        }
                        Err(e) => {
                            log::error!("Failed to parse embedded XML {:?}: {}", file.path(), e)
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let resource_path = app_handle
            .path()
            .resolve("lensfun_db", tauri::path::BaseDirectory::Resource)
            .expect("failed to resolve lensfun_db directory");

        if !resource_path.exists() {
            log::error!("Lensfun DB directory not found at: {:?}", resource_path);
            return combined_db;
        }

        for entry in WalkDir::new(resource_path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "xml"))
        {
            let path = entry.path();
            log::info!("Processing file: {:?}", path);
            match fs::read_to_string(path) {
                Ok(xml_content) => match quick_xml::de::from_str::<LensDatabase>(&xml_content) {
                    Ok(mut db) => {
                        combined_db.cameras.append(&mut db.cameras);
                        combined_db.lenses.append(&mut db.lenses);
                    }
                    Err(e) => {
                        log::error!("Failed to parse Lensfun XML file {:?}: {}", path, e);
                    }
                },
                Err(e) => log::error!("Failed to read Lensfun XML file {:?}: {}", path, e),
            }
        }
    }

    log::info!(
        "Loaded {} lenses and {} cameras from Lensfun database.",
        combined_db.lenses.len(),
        combined_db.cameras.len()
    );
    combined_db
}

#[tauri::command]
pub fn get_lensfun_makers() -> Result<Vec<String>, String> {
    let db = database().ok_or("Lens database not loaded")?;
    let mut makers: Vec<String> = db.lenses.iter().map(|lens| lens.get_maker()).collect();
    makers.sort_unstable();
    makers.dedup();
    Ok(makers)
}

#[tauri::command]
pub fn get_lensfun_lenses_for_maker(maker: String) -> Result<Vec<String>, String> {
    let db = database().ok_or("Lens database not loaded")?;
    let maker_lenses = db.lenses_for_maker(&maker);
    let mut models: Vec<String> = maker_lenses
        .iter()
        .map(|lens| lens.get_display_name(&maker_lenses))
        .collect();
    models.sort_unstable();
    models.dedup();
    Ok(models)
}

#[tauri::command]
pub fn get_lens_correction_info(path: String, selection: Value) -> Option<LensCorrectionInfo> {
    let reference = crate::video::timelapse::frame_path(&parse_virtual_path(&path).0, None);
    resolve(reference.as_deref().unwrap_or(&path), &selection).map(|r| r.info.clone())
}
