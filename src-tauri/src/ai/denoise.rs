use crate::adjustments::capture_sharpening;
use crate::ai::base_cache::{BaseCache, CachedBase, HALF_CHUNK, entry_key, source_string};
use crate::ai::shake_reduction;
use crate::app::state::{AppState, LoadedImage};
use crate::render::adjustment_utils::is_effect_enabled;
use crate::render::color_space::working_luma;
use half::f16;
use half::slice::HalfFloatSliceExt;
use image::{DynamicImage, GenericImageView, Rgb32FImage, imageops};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::Manager;

const MODEL_TAG: &str = "nind-v7";
const BM3D_TAG: &str = "bm3d-v4";
const RAWREFINERY_TAG: &str = "rawrefinery-v2";
const BM3D_INTENSITY: f32 = 0.15;

static CACHE: BaseCache = BaseCache::new(
    "ai_denoise",
    "rrdn",
    b"RRDN0003",
    b"RRDN0002",
    "ai-denoise",
    "AI denoise",
);

pub fn initialize_cache_dir(cache_dir: &Path) {
    CACHE.initialize_dir(cache_dir);
}

pub fn set_disk_cache_limit_gb(limit_gb: u32) {
    CACHE.set_disk_limit_gb(limit_gb);
}

pub fn is_enabled(adjustments: &serde_json::Value) -> bool {
    is_effect_enabled(adjustments, "noiseReduction", "aiDenoiseEnabled")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DenoiseMethod {
    Nind,
    Bm3d,
    RawRefinery,
}

impl DenoiseMethod {
    const ALL: [Self; 3] = [Self::Nind, Self::Bm3d, Self::RawRefinery];

    pub fn from_adjustments(adjustments: &serde_json::Value) -> Self {
        if let Some("bm3d") = adjustments["aiDenoiseMethod"].as_str() {
            return Self::Bm3d;
        }
        match crate::app::settings::current_ai_denoise_model().as_str() {
            "rawrefinery" => Self::RawRefinery,
            _ => Self::Nind,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Nind => MODEL_TAG,
            Self::Bm3d => BM3D_TAG,
            Self::RawRefinery => RAWREFINERY_TAG,
        }
    }
}

type Session = Arc<Mutex<ort::session::Session>>;

pub fn cache_epoch() -> u64 {
    CACHE.epoch()
}

fn key(source: &str, method: DenoiseMethod, steady: bool) -> String {
    let tag = shake_reduction::tag(method.tag(), steady);
    entry_key(source, &capture_sharpening::tag(&tag, source))
}

pub fn full_strength(path: &str, method: DenoiseMethod, steady: bool) -> Option<Arc<CachedBase>> {
    let source = source_string(path);
    CACHE.load(&key(&source, method, steady), &source)
}

pub fn blend_strength(adjustments: &serde_json::Value) -> (f32, f32) {
    let amount =
        (adjustments["aiDenoiseAmount"].as_f64().unwrap_or(100.0) as f32 / 100.0).clamp(0.0, 1.0);
    let detail =
        (adjustments["aiDenoiseDetail"].as_f64().unwrap_or(15.0) as f32 / 100.0).clamp(0.0, 1.0);
    (amount, detail)
}

pub fn blend_into(out: &mut [f32], denoised: &[f16], (amount, detail): (f32, f32)) {
    let luma_keep = 1.0 - amount * (1.0 - detail);
    let chroma_keep = 1.0 - amount;
    let [luma_r, luma_g, luma_b] = working_luma();

    out.par_chunks_mut(HALF_CHUNK)
        .zip(denoised.par_chunks(HALF_CHUNK))
        .for_each(|(chunk, dn_chunk)| {
            let mut dn_values = vec![0.0f32; dn_chunk.len()];
            dn_chunk.convert_to_f32_slice(&mut dn_values);
            for (px, dn) in chunk
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(dn_values.as_chunks::<3>().0)
            {
                let r = [px[0] - dn[0], px[1] - dn[1], px[2] - dn[2]];
                let r_luma = luma_r * r[0] + luma_g * r[1] + luma_b * r[2];
                for c in 0..3 {
                    px[c] = dn[c] + chroma_keep * (r[c] - r_luma) + luma_keep * r_luma;
                }
            }
        });
}

pub fn apply_ai_denoise<'a>(
    base: &'a DynamicImage,
    path: &str,
    adjustments: &serde_json::Value,
    steady: bool,
) -> Cow<'a, DynamicImage> {
    if !is_enabled(adjustments) {
        return Cow::Borrowed(base);
    }

    let strength = blend_strength(adjustments);
    if strength.0 <= 0.0 {
        return Cow::Borrowed(base);
    }

    let method = DenoiseMethod::from_adjustments(adjustments);
    let Some(entry) = full_strength(path, method, steady) else {
        return Cow::Borrowed(base);
    };

    let (w, h) = base.dimensions();
    let resized: Option<Vec<f16>> = ((entry.width, entry.height) != (w, h)).then(|| {
        let resized = imageops::resize(&entry.to_rgb32f(), w, h, imageops::FilterType::Triangle);
        resized
            .as_raw()
            .par_iter()
            .map(|v| f16::from_f32(*v))
            .collect()
    });
    let denoised: &[f16] = resized.as_deref().unwrap_or(&entry.data);

    let mut out = base.to_rgb32f();
    blend_into(&mut out, denoised, strength);

    Cow::Owned(DynamicImage::ImageRgb32F(out))
}

const GRID_PERIOD: usize = 16;
const GRID_LATTICE: usize = 4;
const GRID_PHASES: usize = GRID_LATTICE * GRID_LATTICE;
const GRID_TAPS: usize = 7;
const GRID_CLIP: f32 = 1e-3;
const NYQUIST_STEP: usize = 4;
const NYQUIST_FULL: f32 = 1e-3;
const NYQUIST_NONE: f32 = 2e-3;

fn median_across_blocks(src: &[f32], dst: &mut [f32], count: usize, stride: usize) {
    const NETWORK: [(usize, usize); 16] = [
        (0, 6),
        (2, 3),
        (4, 5),
        (0, 2),
        (1, 4),
        (3, 6),
        (0, 1),
        (2, 5),
        (3, 4),
        (1, 2),
        (4, 6),
        (2, 3),
        (4, 5),
        (1, 2),
        (3, 4),
        (5, 6),
    ];
    let reach = (GRID_TAPS / 2) as isize;
    dst.par_chunks_exact_mut(GRID_PHASES)
        .enumerate()
        .for_each(|(block, out)| {
            let line = block / stride % count;
            let first = block - line * stride;
            let mut taps: [[f32; GRID_PHASES]; GRID_TAPS] = std::array::from_fn(|t| {
                let at = (line as isize + t as isize - reach).clamp(0, count as isize - 1) as usize;
                let b = first + at * stride;
                src[b * GRID_PHASES..(b + 1) * GRID_PHASES]
                    .try_into()
                    .expect("block holds every phase")
            });
            for (a, b) in NETWORK {
                let (lo, hi) = (taps[a], taps[b]);
                for p in 0..GRID_PHASES {
                    taps[a][p] = lo[p].min(hi[p]);
                    taps[b][p] = lo[p].max(hi[p]);
                }
            }
            out.copy_from_slice(&taps[GRID_TAPS / 2]);
        });
}

fn nyquist_signs(x: usize, y: usize) -> [f32; 3] {
    let sign = |n: usize| if n.is_multiple_of(2) { 1.0 } else { -1.0 };
    [sign(x + y), sign(y), sign(x)]
}

fn remove_nyquist_patterns(image: &mut Rgb32FImage, c: usize, detail: &mut [f32]) {
    const SPLINE: [f32; 10] = [1.0, 3.0, 6.0, 10.0, 12.0, 12.0, 10.0, 6.0, 3.0, 1.0];
    let w = image.width() as usize;
    let h = image.height() as usize;
    let (sw, sh) = (w.div_ceil(NYQUIST_STEP), h.div_ceil(NYQUIST_STEP));
    let reach = SPLINE.len() / 2 - NYQUIST_STEP / 2;
    let taps = |center: usize, len: usize| {
        let start = center * NYQUIST_STEP;
        SPLINE
            .iter()
            .enumerate()
            .map(move |(t, &k)| ((start + t).saturating_sub(reach).min(len - 1), k / 64.0))
    };

    let mut rows = vec![[0.0f32; 3]; h * sw];
    rows.par_chunks_exact_mut(sw)
        .enumerate()
        .for_each(|(y, out)| {
            let line = &detail[y * w..(y + 1) * w];
            for (sx, acc) in out.iter_mut().enumerate() {
                for (x, k) in taps(sx, w) {
                    let v = line[x] * k;
                    for (a, s) in acc.iter_mut().zip(nyquist_signs(x, y)) {
                        *a += v * s;
                    }
                }
            }
        });

    let mut amplitude = [
        vec![0.0f32; sw * sh],
        vec![0.0f32; sw * sh],
        vec![0.0f32; sw * sh],
    ];
    let [checker, across, along] = &mut amplitude;
    checker
        .par_chunks_exact_mut(sw)
        .zip(across.par_chunks_exact_mut(sw))
        .zip(along.par_chunks_exact_mut(sw))
        .enumerate()
        .for_each(|(sy, ((p0, p1), p2))| {
            for (y, k) in taps(sy, h) {
                for (sx, acc) in rows[y * sw..(y + 1) * sw].iter().enumerate() {
                    p0[sx] += acc[0] * k;
                    p1[sx] += acc[1] * k;
                    p2[sx] += acc[2] * k;
                }
            }
        });
    drop(rows);
    for plane in &mut amplitude {
        box_filter(plane, sw, sh, 1, 1, 1);
    }

    let (fw, fh) = ((sw * NYQUIST_STEP) as f32, (sh * NYQUIST_STEP) as f32);
    image
        .par_chunks_exact_mut(w * 3)
        .zip(detail.par_chunks_exact_mut(w))
        .enumerate()
        .for_each(|(y, (row, det))| {
            let v = (y as f32 + 0.5) / fh;
            for (x, px) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let tap = BilinearTap::new((x as f32 + 0.5) / fw, v, sw, sh);
                let mut pattern = 0.0;
                for (plane, s) in amplitude.iter().zip(nyquist_signs(x, y)) {
                    let a = tap.sample(plane);
                    let keep =
                        ((NYQUIST_NONE - a.abs()) / (NYQUIST_NONE - NYQUIST_FULL)).clamp(0.0, 1.0);
                    pattern += a * keep * s;
                }
                px[c] -= pattern;
                det[x] -= pattern;
            }
        });
}

fn remove_tile_grid(image: &mut Rgb32FImage) {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let (bw, bh) = (w.div_ceil(GRID_PERIOD), h.div_ceil(GRID_PERIOD));
    if bw < 2 || bh < 2 {
        return;
    }

    for c in 0..3 {
        let mut detail: Vec<f32> = image.as_raw().par_chunks_exact(3).map(|px| px[c]).collect();
        let mut low = detail.clone();
        box_filter(&mut low, w, h, 1, GRID_PERIOD / 2, GRID_PERIOD / 2 - 1);
        detail
            .par_iter_mut()
            .zip(low.par_iter())
            .for_each(|(d, &l)| *d -= l);
        drop(low);

        remove_nyquist_patterns(image, c, &mut detail);

        let mut blocks = vec![0.0f32; bw * bh * GRID_PHASES];
        let share = (GRID_PHASES as f32) / (GRID_PERIOD * GRID_PERIOD) as f32;
        blocks
            .par_chunks_exact_mut(bw * GRID_PHASES)
            .enumerate()
            .for_each(|(by, row)| {
                for py in 0..GRID_PERIOD {
                    let y = (by * GRID_PERIOD + py).min(h - 1);
                    let lane_y = py % GRID_LATTICE * GRID_LATTICE;
                    for bx in 0..bw {
                        for px in 0..GRID_PERIOD {
                            let i = y * w + (bx * GRID_PERIOD + px).min(w - 1);
                            row[bx * GRID_PHASES + lane_y + px % GRID_LATTICE] +=
                                detail[i].clamp(-GRID_CLIP, GRID_CLIP) * share;
                        }
                    }
                }
            });
        drop(detail);

        let mut across = vec![0.0f32; blocks.len()];
        median_across_blocks(&blocks, &mut across, bw, 1);
        median_across_blocks(&across, &mut blocks, bh, bw);
        drop(across);

        blocks
            .par_chunks_exact_mut(GRID_PHASES)
            .for_each(|pattern| {
                let mean = pattern.iter().sum::<f32>() / GRID_PHASES as f32;
                pattern.iter_mut().for_each(|v| *v -= mean);
            });

        image
            .par_chunks_exact_mut(w * 3)
            .enumerate()
            .for_each(|(y, row)| {
                let (by, lane_y) = (y / GRID_PERIOD, y % GRID_LATTICE * GRID_LATTICE);
                for (x, px) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    let block = by * bw + x / GRID_PERIOD;
                    let v = blocks[block * GRID_PHASES + lane_y + x % GRID_LATTICE];
                    px[c] = (px[c] - v).clamp(0.0, 1.0);
                }
            });
    }
}

pub(crate) const LOW_BLOCK: usize = 16;

pub(crate) fn restore_low_frequencies(denoised: &mut Rgb32FImage, source: &Rgb32FImage) {
    let (w, h) = (source.width() as usize, source.height() as usize);
    restore_means(denoised, w, h, block_means(source, w, h), |_| 1.0);
}

pub(crate) fn block_means(image: &[f32], w: usize, h: usize) -> Vec<Vec<f32>> {
    let (sw, sh) = (w.div_ceil(LOW_BLOCK), h.div_ceil(LOW_BLOCK));
    (0..3)
        .map(|c| {
            let mut plane = vec![0.0f32; sw * sh];
            plane
                .par_chunks_exact_mut(sw)
                .enumerate()
                .for_each(|(sy, row)| {
                    let y_range = sy * LOW_BLOCK..((sy + 1) * LOW_BLOCK).min(h);
                    for (sx, out) in row.iter_mut().enumerate() {
                        let x_range = sx * LOW_BLOCK..((sx + 1) * LOW_BLOCK).min(w);
                        let mut acc = 0.0f32;
                        for y in y_range.clone() {
                            for x in x_range.clone() {
                                acc += image[(y * w + x) * 3 + c];
                            }
                        }
                        *out = acc / (y_range.len() * x_range.len()) as f32;
                    }
                });
            plane
        })
        .collect()
}

pub(crate) fn restore_means(
    image: &mut [f32],
    w: usize,
    h: usize,
    before: Vec<Vec<f32>>,
    weight: impl Fn(&[f32]) -> f32 + Sync,
) {
    let after = block_means(image, w, h);
    let drift = before
        .into_iter()
        .zip(after)
        .map(|(mut b, a)| {
            b.iter_mut().zip(a).for_each(|(b, a)| *b -= a);
            b
        })
        .collect();
    add_low_frequencies(image, w, h, drift, weight);
}

pub(crate) fn add_low_frequencies(
    image: &mut [f32],
    w: usize,
    h: usize,
    mut planes: Vec<Vec<f32>>,
    weight: impl Fn(&[f32]) -> f32 + Sync,
) {
    let (sw, sh) = (w.div_ceil(LOW_BLOCK), h.div_ceil(LOW_BLOCK));
    if sw < 2 || sh < 2 {
        return;
    }
    for plane in &mut planes {
        for _ in 0..3 {
            box_filter(plane, sw, sh, 1, 1, 1);
        }
    }
    let taps = |n: usize, cells: usize| {
        (0..n)
            .map(|i| {
                let f = ((i as f32 + 0.5) / n as f32 * cells as f32 - 0.5)
                    .clamp(0.0, (cells - 1) as f32);
                let lo = f as usize;
                (lo, (lo + 1).min(cells - 1), f - lo as f32)
            })
            .collect::<Vec<_>>()
    };
    let (columns, rows) = (taps(w, sw), taps(h, sh));
    image
        .par_chunks_exact_mut(w * 3)
        .zip(rows)
        .for_each(|(row, (y0, y1, wy))| {
            let lines: Vec<Vec<f32>> = planes
                .iter()
                .map(|p| {
                    let (a, b) = (&p[y0 * sw..(y0 + 1) * sw], &p[y1 * sw..(y1 + 1) * sw]);
                    a.iter().zip(b).map(|(a, b)| a + (b - a) * wy).collect()
                })
                .collect();
            for (px, &(x0, x1, wx)) in row.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
                let k = weight(px);
                if k <= 0.0 {
                    continue;
                }
                for (v, line) in px.iter_mut().zip(&lines) {
                    *v += (line[x0] + (line[x1] - line[x0]) * wx) * k;
                }
            }
        });
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(crate = "serde")]
struct ConditioningParams {
    min_cond: f32,
    max_cond: f32,
    min_iso: f32,
    max_iso: f32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(crate = "serde")]
struct DenoiseConfig {
    conditioning_parameters: ConditioningParams,
}

fn get_conditioning_params() -> ConditioningParams {
    load_or_default()
}

fn load_or_default() -> ConditioningParams {
    let config_path = get_config_path();

    // Try to read existing config
    if config_path.exists() {
        match std::fs::read_to_string(&config_path) {
            Ok(content) => match serde_json::from_str::<DenoiseConfig>(&content) {
                Ok(config) => return config.conditioning_parameters,
                Err(e) => {
                    log::warn!(
                        "Failed to parse denoise config from {:?}: {}. Using defaults.",
                        config_path,
                        e
                    );
                }
            },
            Err(e) => {
                log::warn!(
                    "Failed to read denoise config from {:?}: {}. Using defaults.",
                    config_path,
                    e
                );
            }
        }
    }

    // Use defaults
    let params = default_params();

    // Try to write defaults to file
    write_default_config(&config_path, &params);

    params
}

fn write_default_config(config_path: &PathBuf, params: &ConditioningParams) {
    // Create parent directory if it doesn't exist
    if let Some(parent) = config_path.parent()
        && !parent.exists()
        && let Err(_e) = std::fs::create_dir_all(parent)
    {
        return;
    }

    // Write default config to file
    let config = DenoiseConfig {
        conditioning_parameters: params.clone(),
    };

    match serde_json::to_string_pretty(&config) {
        Ok(json_content) => {
            if let Err(e) = std::fs::write(config_path, json_content) {
                log::debug!(
                    "Could not write default denoise config to {:?}: {}. Continuing without file.",
                    config_path,
                    e
                );
            } else {
                log::debug!("Created default denoise config at {:?}", config_path);
            }
        }
        Err(e) => {
            log::debug!(
                "Failed to serialize default denoise config: {}. Continuing without file.",
                e
            );
        }
    }
}

fn default_params() -> ConditioningParams {
    ConditioningParams {
        min_cond: 5.0,
        max_cond: 15.0,
        min_iso: 1600.0,
        max_iso: 12800.0,
    }
}

fn get_config_path() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(parent) = exe_path.parent()
    {
        return parent.join("resources/ai_denoise_config.json");
    }

    // Fallback: relative to current working directory
    PathBuf::from("resources/ai_denoise_config.json")
}

fn rr_cond_value(path: &str) -> f32 {
    let params = get_conditioning_params();

    let iso = crate::library::file_ops::read_file_mapped(std::path::Path::new(path))
        .ok()
        .and_then(|bytes| {
            crate::metadata::exif_processing::read_exposure_settings(path, &bytes).iso
        })
        .unwrap_or(0) as f32;

    if iso <= params.min_iso {
        params.min_cond
    } else if iso >= params.max_iso {
        params.max_cond
    } else {
        params.min_cond
            + (params.max_cond - params.min_cond) * (iso - params.min_iso)
                / (params.max_iso - params.min_iso)
    }
}

fn run_denoiser(
    base: &DynamicImage,
    session: Option<&Session>,
    method: DenoiseMethod,
    cond_value: f32,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> Result<Rgb32FImage, String> {
    let source = base.to_rgb32f();
    let mut output = match method {
        DenoiseMethod::RawRefinery => {
            let session = session.expect("RawRefinery always loads a session");
            crate::ai::tiling::run_ai_denoise_rr(&source, session, cond_value, on_progress)
                .map_err(|e| e.to_string())?
                .into_rgb32f()
        }
        DenoiseMethod::Nind => match session {
            Some(session) => {
                let mut output = crate::ai::tiling::run_ai_denoise(&source, session, on_progress)
                    .map_err(|e| e.to_string())?
                    .into_rgb32f();
                remove_tile_grid(&mut output);
                output
            }
            None => crate::ai::bm3d::denoise(&source, BM3D_INTENSITY, on_progress)
                .ok_or("Denoise was cancelled")?,
        },
        DenoiseMethod::Bm3d => crate::ai::bm3d::denoise(&source, BM3D_INTENSITY, on_progress)
            .ok_or("Denoise was cancelled")?,
    };

    output
        .par_iter_mut()
        .zip(source.as_raw().par_iter())
        .for_each(|(dn, &src)| *dn += (src - 1.0).max(0.0));

    restore_low_frequencies(&mut output, &source);
    Ok(output)
}

async fn load_session(
    app_handle: tauri::AppHandle,
    method: DenoiseMethod,
) -> Result<Option<Session>, String> {
    let state = app_handle.state::<AppState>();
    match method {
        DenoiseMethod::Bm3d => Ok(None),
        DenoiseMethod::Nind => crate::ai::models::get_or_init_denoise_model(
            &app_handle,
            &state.ai_state,
            &state.ai_init_lock,
        )
        .await
        .map(Some)
        .map_err(|e| e.to_string()),
        DenoiseMethod::RawRefinery => crate::ai::models::get_or_init_denoise_model_rr(
            &app_handle,
            &state.ai_state,
            &state.ai_init_lock,
        )
        .await
        .map(Some)
        .map_err(|e| e.to_string()),
    }
}

pub fn ensure_generated(
    app_handle: &tauri::AppHandle,
    loaded_image: &LoadedImage,
    adjustments: &serde_json::Value,
) {
    if !is_enabled(adjustments) {
        return;
    }

    let path = loaded_image.path.clone();
    let steady = shake_reduction::is_enabled(adjustments);
    if shake_reduction::is_waiting(&path, steady) {
        return;
    }
    let source = source_string(&path);
    let method = DenoiseMethod::from_adjustments(adjustments);
    let Some(job) = CACHE.job(key(&source, method, steady), &loaded_image.image, source) else {
        return;
    };
    let session = load_session(app_handle.clone(), method);
    let cond_value = rr_cond_value(&loaded_image.path);
    CACHE.spawn(
        app_handle,
        loaded_image,
        job,
        true,
        session,
        move |session, base, progress| {
            let input = capture_sharpening::ai_input(base, &path, steady)?;
            run_denoiser(&input, session.as_ref(), method, cond_value, progress)
        },
    );
}

pub fn has_cached_entry(path: &str, method: DenoiseMethod, steady: bool) -> bool {
    let source = source_string(path);
    CACHE.has_entry(&key(&source, method, steady), &source)
}

pub fn is_generating(path: &str) -> bool {
    let source = source_string(path);
    DenoiseMethod::ALL.iter().any(|&method| {
        [false, true]
            .into_iter()
            .any(|steady| CACHE.is_pending(&key(&source, method, steady)))
    })
}

pub fn wanted_keys(path: &str, adjustments: &serde_json::Value) -> Vec<String> {
    let steady = shake_reduction::is_enabled(adjustments);
    let method = DenoiseMethod::from_adjustments(adjustments);
    is_enabled(adjustments)
        .then(|| key(&source_string(path), method, steady))
        .into_iter()
        .collect()
}

pub fn cancel(path: &str, keys: Option<&[String]>) {
    CACHE.cancel(path, keys);
}

pub fn generate_for_base(
    app_handle: &tauri::AppHandle,
    path: &str,
    base: &DynamicImage,
    method: DenoiseMethod,
    steady: bool,
) -> Result<bool, String> {
    if let Some(waiting) = shake_reduction::wait(path, steady) {
        return waiting;
    }
    let cond_value = rr_cond_value(path);
    CACHE.generate_blocking(
        app_handle,
        path,
        base,
        key(&source_string(path), method, steady),
        load_session(app_handle.clone(), method),
        move |session, base, progress| {
            let input = capture_sharpening::ai_input(base, path, steady)?;
            run_denoiser(&input, session.as_ref(), method, cond_value, progress)
        },
    )
}

#[tauri::command]
pub fn clear_ai_denoise_cache() -> Result<(), String> {
    CACHE.clear()
}

#[tauri::command]
pub fn clear_ai_denoise_cache_for_path(path: String) -> Result<(), String> {
    let source = source_string(&path);
    CACHE.clear_for_source(&source)
}

struct BilinearTap {
    i00: usize,
    i10: usize,
    i01: usize,
    i11: usize,
    wx: f32,
    wy: f32,
}

impl BilinearTap {
    #[inline(always)]
    fn new(u: f32, v: f32, w: usize, h: usize) -> Self {
        let fx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let fy = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        Self {
            i00: y0 * w + x0,
            i10: y0 * w + x1,
            i01: y1 * w + x0,
            i11: y1 * w + x1,
            wx: fx - x0 as f32,
            wy: fy - y0 as f32,
        }
    }

    #[inline(always)]
    fn sample(&self, buf: &[f32]) -> f32 {
        let top = buf[self.i00] + (buf[self.i10] - buf[self.i00]) * self.wx;
        let bot = buf[self.i01] + (buf[self.i11] - buf[self.i01]) * self.wx;
        top + (bot - top) * self.wy
    }
}

fn box_filter(buf: &mut [f32], w: usize, h: usize, ch: usize, before: usize, after: usize) {
    if before + after == 0 || w < 2 || h < 2 {
        return;
    }
    let (rb, ra) = (before as isize, after as isize);
    let inv = 1.0 / (before + after + 1) as f32;
    let wi = w as isize;
    let hi = h as isize;
    let stride = w * ch;

    buf.par_chunks_exact_mut(stride).for_each(|row| {
        let src = row.to_vec();
        let mut sums = vec![0.0f32; ch];
        for i in -rb..=ra {
            let ix = i.clamp(0, wi - 1) as usize;
            for (c, s) in sums.iter_mut().enumerate() {
                *s += src[ix * ch + c];
            }
        }
        for x in 0..w {
            for (c, s) in sums.iter().enumerate() {
                row[x * ch + c] = *s * inv;
            }
            let add = ((x as isize + ra + 1).clamp(0, wi - 1)) as usize;
            let sub = ((x as isize - rb).clamp(0, wi - 1)) as usize;
            for (c, s) in sums.iter_mut().enumerate() {
                *s += src[add * ch + c] - src[sub * ch + c];
            }
        }
    });

    let src = buf.to_vec();
    let threads = rayon::current_num_threads().max(1);
    let block_rows = h.div_ceil(threads).max(1);

    buf.par_chunks_mut(block_rows * stride)
        .enumerate()
        .for_each(|(bi, block)| {
            let y_start = bi * block_rows;
            let rows_here = block.len() / stride;
            let mut sums = vec![0.0f32; stride];

            for i in -rb..=ra {
                let iy = (y_start as isize + i).clamp(0, hi - 1) as usize * stride;
                for (j, s) in sums.iter_mut().enumerate() {
                    *s += src[iy + j];
                }
            }

            for yy in 0..rows_here {
                let y = y_start + yy;
                let base = yy * stride;
                for (j, s) in sums.iter().enumerate() {
                    block[base + j] = *s * inv;
                }
                let add = ((y as isize + ra + 1).clamp(0, hi - 1)) as usize * stride;
                let sub = ((y as isize - rb).clamp(0, hi - 1)) as usize * stride;
                for (j, s) in sums.iter_mut().enumerate() {
                    *s += src[add + j] - src[sub + j];
                }
            }
        });
}
