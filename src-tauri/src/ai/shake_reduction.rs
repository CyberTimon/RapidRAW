use crate::ai::base_cache::{BaseCache, CachedBase, entry_key, source_string};
use crate::ai::guided_filter::box_mean;
use crate::app::state::{AppState, LoadedImage};
use crate::render::adjustment_utils::is_effect_enabled;
use crate::render::color_space::working_luma;
use image::{DynamicImage, GenericImageView, Rgb32FImage, imageops};
use rayon::prelude::*;
use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tauri::Manager;

pub const SHARPEN_RADIUS: f32 = 1.0;

const MODEL_TAG: &str = "fftformer-v6";
const GAMMA: f32 = 2.2;
const COLOUR_RADIUS: usize = 2;
const CONTRAST_RADIUS: usize = 8;
const HIGHLIGHT: f32 = 0.89;
const HIGHLIGHT_REACH: usize = 3;
const HIGHLIGHT_FEATHER: usize = 2;
const CATMULL_ROM: [f32; 4] = [-0.0703125, 0.8671875, 0.2265625, -0.0234375];
const WHITE: f32 = 0.4;
const WHITE_SHARE: f32 = 0.999;
const MIN_GAIN: f32 = 0.25;
const MAX_GAIN: f32 = 64.0;
const SAMPLE_STEP: usize = 7;

static CACHE: BaseCache = BaseCache::new(
    "ai_shake_reduction",
    "rrsr",
    b"RRSR0001",
    b"RRSR0000",
    "ai-shake-reduction",
    "Shake reduction",
);

type Session = Mutex<crate::ai::models::ModelSession>;

pub fn initialize_cache_dir(cache_dir: &Path) {
    CACHE.initialize_dir(cache_dir);
}

pub fn set_disk_cache_limit_gb(limit_gb: u32) {
    CACHE.set_disk_limit_gb(limit_gb);
}

pub fn cache_epoch() -> u64 {
    CACHE.epoch()
}

pub fn is_enabled(adjustments: &serde_json::Value) -> bool {
    is_effect_enabled(adjustments, "shakeReduction", "shakeReductionEnabled")
}

pub fn tag(input: &str, steady: bool) -> Cow<'_, str> {
    if steady {
        Cow::Owned(format!("{input}+{MODEL_TAG}"))
    } else {
        Cow::Borrowed(input)
    }
}

fn key(path: &str) -> String {
    entry_key(&source_string(path), MODEL_TAG)
}

fn full_strength(path: &str) -> Option<Arc<CachedBase>> {
    CACHE.load(&key(path), &source_string(path))
}

pub fn apply_shake_reduction<'a>(
    base: &'a DynamicImage,
    path: &str,
    adjustments: &serde_json::Value,
) -> Cow<'a, DynamicImage> {
    if !is_enabled(adjustments) {
        return Cow::Borrowed(base);
    }
    let Some(entry) = full_strength(path) else {
        return Cow::Borrowed(base);
    };
    let (w, h) = base.dimensions();
    let steadied = DynamicImage::ImageRgb32F(entry.to_rgb32f());
    if steadied.dimensions() == (w, h) {
        return Cow::Owned(steadied);
    }
    Cow::Owned(crate::export::geometry::resize_unclamped(
        steadied,
        |image| image.resize_exact(w, h, imageops::FilterType::Triangle),
    ))
}

pub fn steadied<'a>(
    base: &'a DynamicImage,
    path: &str,
    steady: bool,
) -> Result<Cow<'a, DynamicImage>, String> {
    if !steady {
        return Ok(Cow::Borrowed(base));
    }
    full_strength(path)
        .filter(|entry| (entry.width, entry.height) == base.dimensions())
        .map(|entry| Cow::Owned(DynamicImage::ImageRgb32F(entry.to_rgb32f())))
        .ok_or_else(|| "Shake reduction result is not available".to_string())
}

pub fn is_waiting(path: &str, steady: bool) -> bool {
    steady && (is_generating(path) || !has_cached_entry(path))
}

pub fn wait(path: &str, steady: bool) -> Option<Result<bool, String>> {
    is_waiting(path, steady).then(|| {
        if is_generating(path) {
            Ok(false)
        } else {
            Err("Shake reduction result is not available".to_string())
        }
    })
}

fn exposure_gain(image: &Rgb32FImage) -> f32 {
    let mut peaks: Vec<f32> = image
        .as_raw()
        .par_chunks_exact(3)
        .step_by(SAMPLE_STEP)
        .map(|px| px[0].max(px[1]).max(px[2]))
        .collect();
    if peaks.is_empty() {
        return 1.0;
    }
    let at = ((peaks.len() - 1) as f32 * WHITE_SHARE) as usize;
    let (_, white, _) = peaks.select_nth_unstable_by(at, f32::total_cmp);
    (WHITE / white.max(f32::EPSILON)).clamp(MIN_GAIN, MAX_GAIN)
}

pub(crate) fn halve(image: &Rgb32FImage) -> Rgb32FImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let (half_w, half_h) = (w.div_ceil(2), h.div_ceil(2));
    let src = image.as_raw();
    let mut out = vec![0.0f32; half_w * half_h * 3];
    out.par_chunks_exact_mut(half_w * 3)
        .enumerate()
        .for_each(|(y, row)| {
            let rows = [(2 * y).min(h - 1), (2 * y + 1).min(h - 1)];
            for (x, px) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                for sy in rows {
                    for sx in [(2 * x).min(w - 1), (2 * x + 1).min(w - 1)] {
                        let at = (sy * w + sx) * 3;
                        for c in 0..3 {
                            px[c] += src[at + c] * 0.25;
                        }
                    }
                }
            }
        });
    Rgb32FImage::from_raw(half_w as u32, half_h as u32, out)
        .expect("halved buffer matches its shape")
}

fn doubling_taps(o: usize, len: usize) -> [(usize, f32); 4] {
    let i = (o / 2) as isize;
    let (start, flip) = if o.is_multiple_of(2) {
        (i - 2, true)
    } else {
        (i - 1, false)
    };
    std::array::from_fn(|k| {
        let at = (start + k as isize).clamp(0, len as isize - 1) as usize;
        (at, CATMULL_ROM[if flip { 3 - k } else { k }])
    })
}

fn add_doubled(dst: &mut [f32], src: &[f32], w: usize, (half_w, half_h): (usize, usize)) {
    let columns: Vec<_> = (0..w).map(|x| doubling_taps(x, half_w)).collect();
    let mut wide = vec![0.0f32; w * half_h * 3];
    wide.par_chunks_exact_mut(w * 3)
        .zip(src.par_chunks_exact(half_w * 3))
        .for_each(|(out, row)| {
            for (px, taps) in out.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
                for &(x, k) in taps {
                    for c in 0..3 {
                        px[c] += row[x * 3 + c] * k;
                    }
                }
            }
        });
    dst.par_chunks_exact_mut(w * 3)
        .enumerate()
        .for_each(|(y, out)| {
            for (row, k) in doubling_taps(y, half_h) {
                for (v, &add) in out.iter_mut().zip(&wide[row * w * 3..(row + 1) * w * 3]) {
                    *v += add * k;
                }
            }
        });
}

fn highlight_trust(small: &[f32], gain: f32, w: usize, h: usize) -> Vec<f32> {
    let clipped: Vec<f32> = small
        .par_chunks_exact(3)
        .map(|px| {
            ((px[0].max(px[1]).max(px[2]) * gain - HIGHLIGHT) / (1.0 - HIGHLIGHT)).clamp(0.0, 1.0)
        })
        .collect();
    let window = ((2 * HIGHLIGHT_REACH + 1) * (2 * HIGHLIGHT_REACH + 1)) as f32;
    let near: Vec<f32> = box_mean(&clipped, w, h, HIGHLIGHT_REACH)
        .par_iter()
        .map(|v| (v * window).min(1.0))
        .collect();
    box_mean(&near, w, h, HIGHLIGHT_FEATHER)
        .par_iter()
        .map(|v| 1.0 - v)
        .collect()
}

fn restore_colour(source: &[f32], steadied: &mut [f32], w: usize, h: usize) {
    let [lr, lg, lb] = working_luma();
    let luma = |px: &[f32]| lr * px[0] + lg * px[1] + lb * px[2];
    let drift: Vec<Vec<f32>> = (0..3)
        .map(|c| {
            let plane: Vec<f32> = source
                .par_chunks_exact(3)
                .zip(steadied.par_chunks_exact(3))
                .map(|(i, o)| (o[c] - luma(o)) - (i[c] - luma(i)))
                .collect();
            box_mean(&box_mean(&plane, w, h, COLOUR_RADIUS), w, h, COLOUR_RADIUS)
        })
        .collect();
    steadied
        .par_chunks_exact_mut(3)
        .enumerate()
        .for_each(|(i, px)| {
            for (v, drift) in px.iter_mut().zip(&drift) {
                *v = (*v - drift[i]).clamp(0.0, 1.0);
            }
        });
}

fn local_contrast(plane: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mean = box_mean(plane, w, h, CONTRAST_RADIUS);
    let detail: Vec<f32> = plane
        .par_iter()
        .zip(&mean)
        .map(|(v, m)| (v - m) * (v - m))
        .collect();
    box_mean(&detail, w, h, CONTRAST_RADIUS)
}

fn keep_contrast(source: &[f32], steadied: &mut [f32], w: usize, h: usize) {
    let [lr, lg, lb] = working_luma();
    let luma = |px: &[f32]| lr * px[0] + lg * px[1] + lb * px[2];
    let before: Vec<f32> = source.par_chunks_exact(3).map(luma).collect();
    let after: Vec<f32> = steadied.par_chunks_exact(3).map(luma).collect();
    let (before, after) = (local_contrast(&before, w, h), local_contrast(&after, w, h));
    steadied
        .par_chunks_exact_mut(3)
        .zip(source.par_chunks_exact(3))
        .enumerate()
        .for_each(|(i, (px, src))| {
            let trust = (after[i] / before[i].max(1e-10)).min(1.0);
            for (v, &s) in px.iter_mut().zip(src) {
                *v = s + (*v - s) * trust;
            }
        });
}

fn run_shake_reduction(
    base: &DynamicImage,
    session: &Session,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> Result<Rgb32FImage, String> {
    let mut source = base.to_rgb32f();
    let gain = exposure_gain(&source);
    let small = halve(&source);
    let (half_w, half_h) = small.dimensions();
    let encoded: Vec<f32> = small
        .as_raw()
        .par_iter()
        .map(|&v| (v * gain).clamp(0.0, 1.0).powf(1.0 / GAMMA))
        .collect();
    let encoded = Rgb32FImage::from_raw(half_w, half_h, encoded)
        .ok_or_else(|| "Shake reduction input does not match its dimensions".to_string())?;

    let mut steadied = crate::ai::tiling::run_ai_shake_reduction(&encoded, session, on_progress)
        .map_err(|e| e.to_string())?;
    let half = (half_w as usize, half_h as usize);
    restore_colour(encoded.as_raw(), &mut steadied, half.0, half.1);
    crate::ai::denoise::restore_low_frequencies(&mut steadied, &encoded);
    keep_contrast(encoded.as_raw(), &mut steadied, half.0, half.1);
    drop(encoded);

    let ceiling = 1.0 / gain;
    steadied
        .par_iter_mut()
        .zip(small.as_raw().par_iter())
        .for_each(|(v, &src)| *v = v.max(0.0).powf(GAMMA) * ceiling + (src - ceiling).max(0.0));
    crate::ai::denoise::restore_low_frequencies(&mut steadied, &small);
    let trust = highlight_trust(small.as_raw(), gain, half.0, half.1);
    let correction: Vec<f32> = steadied
        .as_raw()
        .par_chunks_exact(3)
        .zip(small.as_raw().par_chunks_exact(3))
        .zip(trust.par_iter())
        .flat_map_iter(|((s, b), &t)| (0..3).map(move |c| (s[c] - b[c]) * t))
        .collect();
    drop(steadied);
    add_doubled(&mut source, &correction, base.width() as usize, half);
    Ok(source)
}

async fn load_session(app_handle: tauri::AppHandle) -> Result<Session, String> {
    let state = app_handle.state::<AppState>();
    crate::ai::models::load_shake_reduction_model(&app_handle, &state.ai_init_lock)
        .await
        .map(Mutex::new)
        .map_err(|e| e.to_string())
}

pub fn ensure_generated(
    app_handle: &tauri::AppHandle,
    loaded_image: &LoadedImage,
    adjustments: &serde_json::Value,
) {
    if !is_enabled(adjustments) {
        return;
    }
    let source = source_string(&loaded_image.path);
    let Some(job) = CACHE.job(entry_key(&source, MODEL_TAG), &loaded_image.image, source) else {
        return;
    };
    CACHE.spawn(
        app_handle,
        loaded_image,
        job,
        true,
        load_session(app_handle.clone()),
        |session, base, progress| run_shake_reduction(base, &session, progress),
    );
}

pub fn has_cached_entry(path: &str) -> bool {
    CACHE.has_entry(&key(path), &source_string(path))
}

pub fn is_generating(path: &str) -> bool {
    CACHE.is_pending(&key(path))
}

pub fn wanted_keys(path: &str, adjustments: &serde_json::Value) -> Vec<String> {
    is_enabled(adjustments)
        .then(|| key(path))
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
) -> Result<bool, String> {
    CACHE.generate_blocking(
        app_handle,
        path,
        base,
        key(path),
        load_session(app_handle.clone()),
        |session, base, progress| run_shake_reduction(base, &session, progress),
    )
}

#[tauri::command]
pub fn clear_ai_shake_reduction_cache() -> Result<(), String> {
    CACHE.clear()
}
