use crate::ai::commands::detect_faces;
use crate::ai::models::{AiMaskModel, AiModels, get_or_init_ai_models};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AiTaskGuard, AiTaskToken, AppState};
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader;
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped};
use crate::library::sidecars::{parse_virtual_path, run_batch_workers};
use crate::library::thumbnails::{render_unedited, try_load_embedded_raw_preview};
use crate::masks::face::FittedFace;
use crate::metadata::exif_processing::try_get_exif_creation_date;
use crate::render::adjustment_utils::default_adjustments;
use crate::render::image_processing::{
    apply_working_display_to_srgb, downscale_f32_image_if_needed,
};
use chrono::{DateTime, Utc};
use image::{DynamicImage, GrayImage};
use image_hasher::{HashAlg, Hasher, HasherConfig, ImageHash};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::{AppHandle, Emitter};

const CULL_TASK_ID: &str = "culling";
const ANALYSIS_DIM: u32 = 720;
const FACE_DIM: u32 = 2048;
const FOCUS_TILE: u32 = 48;
const FOCUS_PEAK_SHARE: usize = 10;
const BURST_GAP_SECONDS: i64 = 30;
const MIN_FACE_SHARE: f32 = 0.04;
const MAIN_FACE_SHARE: f32 = 0.4;
const EYES_CLOSED_RATIO: f32 = 0.16;
const EYES_CLOSED_PENALTY: f64 = 0.5;
const WEIGHT_FOCUS: f64 = 0.40;
const WEIGHT_SUBJECT: f64 = 0.35;
const WEIGHT_EXPOSURE: f64 = 0.25;
const STAR_THRESHOLDS: [f64; 4] = [0.4, 0.55, 0.7, 0.85];

#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum Sensitivity {
    Low,
    Medium,
    High,
}

impl Sensitivity {
    fn similarity_distance(self) -> u32 {
        match self {
            Sensitivity::Low => 18,
            Sensitivity::Medium => 28,
            Sensitivity::High => 38,
        }
    }

    fn blur_focus(self) -> f64 {
        match self {
            Sensitivity::Low => 350.0,
            Sensitivity::Medium => 850.0,
            Sensitivity::High => 1150.0,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CullingSettings {
    pub group_similar: bool,
    pub similarity: Sensitivity,
    pub filter_blurry: bool,
    pub blur: Sensitivity,
    pub detect_closed_eyes: bool,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImageAnalysisResult {
    pub path: String,
    pub quality_score: f64,
    pub sharpness: f64,
    pub exposure: f64,
    pub eyes_closed: bool,
    #[serde(skip)]
    focus: f64,
}

#[derive(Serialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CullingSuggestions {
    pub similar_groups: Vec<Vec<ImageAnalysisResult>>,
    pub blurry_images: Vec<ImageAnalysisResult>,
    pub closed_eyes: Vec<ImageAnalysisResult>,
    pub ratings: HashMap<String, u8>,
    pub failed_paths: Vec<String>,
}

#[derive(Serialize, Clone)]
struct CullingProgress {
    current: usize,
    total: usize,
    stage: &'static str,
}

struct Analysis {
    hash: ImageHash,
    source: PathBuf,
    captured: Option<DateTime<Utc>>,
    result: ImageAnalysisResult,
}

fn laplacian_variance(image: &GrayImage, x0: u32, y0: u32, width: u32, height: u32) -> f64 {
    if width < 3 || height < 3 {
        return 0.0;
    }
    let stride = image.width() as usize;
    let pixels = image.as_raw();
    let (mut sum, mut sum_sq) = (0i64, 0i64);
    for y in (y0 + 1) as usize..(y0 + height - 1) as usize {
        let row = y * stride;
        for i in row + x0 as usize + 1..row + (x0 + width) as usize - 1 {
            let value = pixels[i - stride] as i64
                + pixels[i + stride] as i64
                + pixels[i - 1] as i64
                + pixels[i + 1] as i64
                - 4 * pixels[i] as i64;
            sum += value;
            sum_sq += value * value;
        }
    }
    let count = ((width - 2) * (height - 2)) as f64;
    let mean = sum as f64 / count;
    sum_sq as f64 / count - mean * mean
}

fn peak_focus(image: &GrayImage) -> f64 {
    let (width, height) = image.dimensions();
    let tile = FOCUS_TILE.min(width).min(height).max(1);
    let mut tiles: Vec<f64> = (0..height / tile)
        .flat_map(|ty| {
            (0..width / tile)
                .map(move |tx| laplacian_variance(image, tx * tile, ty * tile, tile, tile))
        })
        .collect();
    if tiles.is_empty() {
        return 0.0;
    }
    tiles.sort_by(|a, b| b.total_cmp(a));
    let peak = (tiles.len() / FOCUS_PEAK_SHARE).max(1);
    tiles[..peak].iter().sum::<f64>() / peak as f64
}

fn exposure_metric(image: &GrayImage) -> f64 {
    let pixels = image.as_raw();
    if pixels.is_empty() {
        return 0.0;
    }
    let clipped = pixels.iter().filter(|p| !(5..250).contains(*p)).count();
    (1.0 - clipped as f64 / pixels.len() as f64 * 5.0).max(0.0)
}

fn normalized_focus(variance: f64) -> f64 {
    ((variance + 1.0).log10() / 3.5).min(1.0)
}

fn analysis_image(
    path: &str,
    settings: &AppSettings,
    max_dim: u32,
) -> Result<DynamicImage, String> {
    let (source_path, _) = parse_virtual_path(path);
    if is_cloud_placeholder(&source_path) {
        return Err(format!("'{}' is stored in iCloud and not downloaded", path));
    }
    let fit = |image: DynamicImage| {
        downscale_f32_image_if_needed(&image, max_dim, max_dim).unwrap_or(image)
    };
    let is_raw = is_raw_file(&source_path);
    if is_raw && let Some(preview) = try_load_embedded_raw_preview(&source_path, ANALYSIS_DIM) {
        return Ok(fit(preview));
    }
    let source = source_path.to_string_lossy();
    let bytes = read_file_mapped(&source_path).map_err(|e| e.to_string())?;
    if !is_raw {
        return image_loader::load_display_image(&bytes, &source, None)
            .map(fit)
            .map_err(|e| e.to_string());
    }
    let image = image_loader::load_base_image_from_bytes(&bytes, &source, true, settings, None)
        .map_err(|e| e.to_string())?;
    let adjustments = default_adjustments(&source_path);
    let mut image = render_unedited(fit(image), &source, &adjustments, settings, true);
    apply_working_display_to_srgb(&mut image, true);
    Ok(image)
}

fn main_faces(faces: &[FittedFace], short_side: f32) -> Vec<&FittedFace> {
    let largest = faces.iter().map(FittedFace::size).fold(0.0, f32::max);
    faces
        .iter()
        .filter(|face| {
            face.size() >= MIN_FACE_SHARE * short_side && face.size() >= MAIN_FACE_SHARE * largest
        })
        .collect()
}

fn eye_focus(gray: &GrayImage, face: &FittedFace) -> f64 {
    let (min, max) = face.eye_bounds();
    let (width, height) = gray.dimensions();
    let clamp = |v: f32, limit: u32| (v.max(0.0) as u32).min(limit);
    let (x0, y0) = (clamp(min[0], width), clamp(min[1], height));
    let (x1, y1) = (clamp(max[0], width), clamp(max[1], height));
    laplacian_variance(gray, x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

fn analyze_image(
    path: &str,
    hasher: &Hasher,
    settings: &AppSettings,
    models: Option<&AiModels>,
) -> Result<Analysis, String> {
    let image = analysis_image(path, settings, models.map_or(ANALYSIS_DIM, |_| FACE_DIM))?;
    let gray = downscale_f32_image_if_needed(&image, ANALYSIS_DIM, ANALYSIS_DIM)
        .map_or_else(|| image.to_luma8(), |small| small.to_luma8());
    let focus = peak_focus(&gray);
    let exposure = exposure_metric(&gray);

    let faces = models.map_or_else(Vec::new, |models| {
        detect_faces(models, &image).unwrap_or_else(|e| {
            log::warn!("Face detection failed for {}: {}", path, e);
            Vec::new()
        })
    });
    let main = main_faces(&faces, image.width().min(image.height()) as f32);
    let eyes_closed = main
        .iter()
        .any(|face| face.eye_openness() < EYES_CLOSED_RATIO);
    let subject = if main.is_empty() {
        normalized_focus(focus)
    } else {
        let face_gray = image.to_luma8();
        main.iter()
            .map(|face| normalized_focus(eye_focus(&face_gray, face)))
            .fold(0.0, f64::max)
    };

    let quality_score = normalized_focus(focus) * WEIGHT_FOCUS
        + subject * WEIGHT_SUBJECT
        + exposure * WEIGHT_EXPOSURE
        - if eyes_closed {
            EYES_CLOSED_PENALTY
        } else {
            0.0
        };

    let (source, _) = parse_virtual_path(path);
    Ok(Analysis {
        hash: hasher.hash_image(&gray),
        captured: try_get_exif_creation_date(&source),
        source,
        result: ImageAnalysisResult {
            path: path.to_string(),
            quality_score,
            sharpness: normalized_focus(focus) * 100.0,
            exposure,
            eyes_closed,
            focus,
        },
    })
}

fn star_rating(quality_score: f64) -> u8 {
    1 + STAR_THRESHOLDS
        .iter()
        .filter(|&&threshold| quality_score >= threshold)
        .count() as u8
}

fn same_moment(a: &Analysis, b: &Analysis, distance: u32) -> bool {
    let close_in_time = match (a.captured, b.captured) {
        (Some(a), Some(b)) => (b - a).num_seconds().abs() <= BURST_GAP_SECONDS,
        _ => true,
    };
    a.source != b.source && close_in_time && a.hash.dist(&b.hash) <= distance
}

fn similar_groups(analyses: &[Analysis], distance: u32) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..analyses.len()).collect();
    order.sort_by(|&a, &b| {
        (analyses[a].captured, &analyses[a].result.path)
            .cmp(&(analyses[b].captured, &analyses[b].result.path))
    });
    let mut groups = Vec::new();
    let mut group: Vec<usize> = Vec::new();
    for index in order {
        if let Some(&previous) = group.last()
            && !same_moment(&analyses[previous], &analyses[index], distance)
        {
            if group.len() > 1 {
                groups.push(std::mem::take(&mut group));
            } else {
                group.clear();
            }
        }
        group.push(index);
    }
    if group.len() > 1 {
        groups.push(group);
    }
    groups
}

fn cull(
    paths: Vec<String>,
    protected: HashSet<String>,
    settings: CullingSettings,
    models: Option<&AiModels>,
    token: &AiTaskToken,
    app_handle: &AppHandle,
) -> Result<CullingSuggestions, String> {
    let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let total = paths.len();
    let completed = AtomicUsize::new(0);
    let emit_progress = |current: usize, stage: &'static str| {
        let _ = app_handle.emit(
            "culling-progress",
            CullingProgress {
                current,
                total,
                stage,
            },
        );
    };
    emit_progress(0, "analyzing");

    let hasher = HasherConfig::new()
        .hash_alg(HashAlg::DoubleGradient)
        .hash_size(16, 16)
        .to_hasher();

    let outcomes = std::sync::Mutex::new((0..paths.len()).map(|_| None).collect::<Vec<_>>());
    run_batch_workers(paths.into_iter().enumerate(), |(slot, path)| {
        if token.is_cancelled() {
            return;
        }
        let outcome = analyze_image(&path, &hasher, &app_settings, models).map_err(|e| {
            log::warn!("Failed to analyze image {}: {}", path, e);
            path
        });
        emit_progress(completed.fetch_add(1, Ordering::Relaxed) + 1, "analyzing");
        outcomes.lock().unwrap_or_else(|e| e.into_inner())[slot] = Some(outcome);
    });
    let outcomes = outcomes.into_inner().unwrap_or_else(|e| e.into_inner());
    if token.is_cancelled() {
        return Err("Culling cancelled".to_string());
    }

    let mut suggestions = CullingSuggestions::default();
    let mut analyses = Vec::with_capacity(outcomes.len());
    for outcome in outcomes.into_iter().flatten() {
        match outcome {
            Ok(analysis) => analyses.push(analysis),
            Err(path) => suggestions.failed_paths.push(path),
        }
    }

    suggestions.ratings = analyses
        .iter()
        .map(|analysis| {
            (
                analysis.result.path.clone(),
                star_rating(analysis.result.quality_score),
            )
        })
        .collect();

    let is_protected = |result: &ImageAnalysisResult| protected.contains(&result.path);
    let mut duplicate = vec![false; analyses.len()];
    if settings.group_similar {
        emit_progress(total, "grouping");
        for group in similar_groups(&analyses, settings.similarity.similarity_distance()) {
            let mut members: Vec<ImageAnalysisResult> =
                group.iter().map(|&i| analyses[i].result.clone()).collect();
            members.sort_by(|a, b| {
                is_protected(b)
                    .cmp(&is_protected(a))
                    .then(b.quality_score.total_cmp(&a.quality_score))
            });
            for &i in &group {
                duplicate[i] = analyses[i].result.path != members[0].path;
            }
            suggestions.similar_groups.push(members);
        }
    }

    let flaggable: Vec<&ImageAnalysisResult> = analyses
        .iter()
        .zip(&duplicate)
        .filter(|(analysis, duplicate)| !**duplicate && !is_protected(&analysis.result))
        .map(|(analysis, _)| &analysis.result)
        .collect();
    if settings.filter_blurry {
        let threshold = settings.blur.blur_focus();
        suggestions.blurry_images = flaggable
            .iter()
            .filter(|result| result.focus < threshold)
            .map(|&result| result.clone())
            .collect();
        suggestions
            .blurry_images
            .sort_by(|a, b| a.focus.total_cmp(&b.focus));
    }
    if settings.detect_closed_eyes {
        suggestions.closed_eyes = flaggable
            .iter()
            .filter(|result| result.eyes_closed)
            .map(|&result| result.clone())
            .collect();
    }

    Ok(suggestions)
}

#[tauri::command]
pub async fn cull_images(
    paths: Vec<String>,
    protected_paths: Vec<String>,
    settings: CullingSettings,
    state: tauri::State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<CullingSuggestions, String> {
    if paths.is_empty() {
        return Ok(CullingSuggestions::default());
    }
    let guard = AiTaskGuard::new(&state.active_ai_tasks, CULL_TASK_ID.to_string());
    let models = if settings.detect_closed_eyes {
        let _ = app_handle.emit(
            "culling-progress",
            CullingProgress {
                current: 0,
                total: paths.len(),
                stage: "preparing",
            },
        );
        Some(
            get_or_init_ai_models(
                &app_handle,
                &state.ai_state,
                &state.ai_init_lock,
                AiMaskModel::Face,
            )
            .await
            .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let token = guard.token.clone();
    let handle = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        cull(
            paths,
            protected_paths.into_iter().collect(),
            settings,
            models.as_deref(),
            &token,
            &handle,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::star_rating;

    #[test]
    fn star_rating_spans_one_to_five() {
        assert_eq!(star_rating(-0.5), 1);
        assert_eq!(star_rating(0.39), 1);
        assert_eq!(star_rating(0.4), 2);
        assert_eq!(star_rating(0.6), 3);
        assert_eq!(star_rating(0.7), 4);
        assert_eq!(star_rating(0.85), 5);
        assert_eq!(star_rating(1.0), 5);
    }
}
