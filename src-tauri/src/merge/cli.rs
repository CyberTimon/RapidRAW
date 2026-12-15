use super::hdr;
use super::output::save_output;
use super::source::natural_key;
use super::{MergeContext, MergeSession};
use crate::app::launch_request::{HeadlessMergeSession, MergeSource};
use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::metadata::exif_processing::read_exif_data_from_bytes;
use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use rayon::prelude::*;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const EV_TOLERANCE: f32 = 0.05;
const CYCLE_MATCH_RATIO: f64 = 0.8;
const RELATIVE_GAP_FACTOR: f64 = 3.0;
const MIN_SPLIT_GAP_MS: f64 = 500.0;

#[derive(Clone, Debug)]
pub struct Shot {
    pub path: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub ev: Option<f32>,
}

#[derive(Debug, Default)]
pub struct GroupingReport {
    pub groups: Vec<Vec<String>>,
    pub warnings: Vec<String>,
}

pub fn parse_exif_timestamp(
    map: &std::collections::HashMap<String, String>,
) -> Option<DateTime<Utc>> {
    let base = map
        .get("DateTimeOriginal")
        .or_else(|| map.get("CreateDate"))
        .map(|v| v.trim().trim_matches('"').to_string())
        .filter(|v| !v.is_empty())?;
    let base = base.replace('T', " ");
    let normalized = match base.split_once(' ') {
        Some((date, time)) => format!("{} {}", date.replace(':', "-"), time),
        None => base.clone(),
    };
    let subsec = map
        .get("SubSecTimeOriginal")
        .map(|v| {
            v.trim()
                .trim_matches('"')
                .trim_start_matches('.')
                .to_string()
        })
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()));

    let mut candidates: Vec<String> = Vec::new();
    if let Some(ref frac) = subsec {
        candidates.push(format!("{base}.{frac}"));
        candidates.push(format!("{normalized}.{frac}"));
    }
    candidates.push(base.clone());
    candidates.push(normalized.clone());

    let mut parsed = None;
    'outer: for candidate in &candidates {
        for format in ["%Y:%m:%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
            if let Ok(dt) = NaiveDateTime::parse_from_str(candidate, format) {
                parsed = Some(dt);
                break 'outer;
            }
        }
    }

    let dt = parsed?;
    Some(match Local.from_local_datetime(&dt) {
        LocalResult::Single(local_dt) | LocalResult::Ambiguous(local_dt, _) => {
            local_dt.with_timezone(&Utc)
        }
        LocalResult::None => DateTime::from_naive_utc_and_offset(dt, Utc),
    })
}

pub fn parse_exif_ev(map: &std::collections::HashMap<String, String>) -> Option<f32> {
    let raw = map
        .get("ExposureBiasValue")?
        .trim()
        .trim_matches('"')
        .to_string();
    let head = raw.split_whitespace().next()?;
    if let Some((num, den)) = head.split_once('/') {
        let num = num.parse::<f32>().ok()?;
        let den = den.parse::<f32>().ok()?;
        return (den != 0.0).then_some(num / den);
    }
    head.parse::<f32>().ok()
}

pub fn shot_from_path(path: &str) -> Shot {
    let (timestamp, ev) = crate::library::file_ops::read_file_mapped(Path::new(path))
        .ok()
        .map(|bytes| {
            let map = read_exif_data_from_bytes(path, &bytes[..]);
            (parse_exif_timestamp(&map), parse_exif_ev(&map))
        })
        .unwrap_or((None, None));
    Shot {
        path: path.to_string(),
        timestamp,
        ev,
    }
}

fn close_enough(a: f32, b: f32) -> bool {
    (a - b).abs() <= EV_TOLERANCE
}

fn has_distinct_cycle(ev: &[Option<f32>], period: usize) -> bool {
    ev.iter()
        .take(period)
        .flatten()
        .zip(ev.iter().skip(1).take(period).flatten())
        .any(|(a, b)| !close_enough(*a, *b))
}

fn detect_period(ev: &[Option<f32>], max_frames: usize) -> Option<usize> {
    let known = ev.iter().filter(|e| e.is_some()).count();
    if known < 2 {
        return None;
    }
    (2..=max_frames.min(ev.len())).find(|&p| {
        let mut matches = 0usize;
        let mut pairs = 0usize;
        for i in 0..ev.len().saturating_sub(p) {
            if let (Some(a), Some(b)) = (ev[i], ev[i + p]) {
                pairs += 1;
                if close_enough(a, b) {
                    matches += 1;
                }
            }
        }
        pairs > 0 && matches as f64 / pairs as f64 >= CYCLE_MATCH_RATIO && has_distinct_cycle(ev, p)
    })
}

fn split_by_cycle(shots: &[Shot], max_frames: usize, warnings: &mut Vec<String>) -> Vec<Vec<Shot>> {
    let ev: Vec<Option<f32>> = shots.iter().map(|s| s.ev).collect();
    let duplicate = ev.iter().enumerate().any(|(i, a)| {
        ev.iter()
            .skip(i + 1)
            .any(|b| matches!((a, b), (Some(x), Some(y)) if close_enough(*x, *y)))
    });
    if !duplicate {
        return vec![shots.to_vec()];
    }
    match detect_period(&ev, max_frames) {
        Some(period) => shots
            .chunks(period)
            .map(|chunk| chunk.to_vec())
            .filter(|chunk| chunk.len() >= 2)
            .inspect(|chunk| {
                if chunk.len() < period {
                    warnings.push(format!(
                        "Trailing partial bracket of {} frames kept as its own group.",
                        chunk.len()
                    ));
                }
            })
            .collect(),
        None => {
            warnings.push(
                "A group contains repeated exposure values without a detectable bracket cycle; merging it as one frame set."
                    .to_string(),
            );
            vec![shots.to_vec()]
        }
    }
}

fn median_gap(gaps: &[f64]) -> f64 {
    let mut sorted = gaps.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.is_empty() {
        0.0
    } else if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

fn split_run_by_gaps(run: &[Shot]) -> Vec<Vec<Shot>> {
    let gaps: Vec<f64> = run
        .windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0].timestamp?, w[1].timestamp?);
            Some((b - a).num_milliseconds() as f64)
        })
        .collect();
    if gaps.len() < 2 {
        return vec![run.to_vec()];
    }
    let threshold = (median_gap(&gaps) * RELATIVE_GAP_FACTOR).max(MIN_SPLIT_GAP_MS);
    let mut groups: Vec<Vec<Shot>> = vec![vec![run[0].clone()]];
    for window in run.windows(2) {
        let start_new = match (window[0].timestamp, window[1].timestamp) {
            (Some(a), Some(b)) => (b - a).num_milliseconds() as f64 > threshold,
            _ => false,
        };
        if start_new {
            groups.push(vec![window[1].clone()]);
        } else {
            groups.last_mut().unwrap().push(window[1].clone());
        }
    }
    groups
}

pub fn group_brackets(shots: &[Shot], min_frames: usize, max_frames: usize) -> GroupingReport {
    let mut report = GroupingReport::default();
    if shots.is_empty() {
        return report;
    }

    let mut ordered: Vec<Shot> = shots.to_vec();
    let all_timed = ordered.iter().all(|s| s.timestamp.is_some());
    ordered.sort_by(|a, b| match (a.timestamp, b.timestamp) {
        (Some(x), Some(y)) => x
            .cmp(&y)
            .then_with(|| natural_key(&a.path).cmp(&natural_key(&b.path))),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => natural_key(&a.path).cmp(&natural_key(&b.path)),
    });

    if !all_timed {
        let ev: Vec<Option<f32>> = ordered.iter().map(|s| s.ev).collect();
        if ordered.iter().any(|s| s.timestamp.is_none())
            && !ordered.iter().all(|s| s.timestamp.is_none())
        {
            report
                .warnings
                .push("Some shots have no readable capture timestamp; falling back to exposure-cycle grouping for the whole set.".to_string());
        }
        match detect_period(&ev, max_frames) {
            Some(period) => {
                for chunk in ordered.chunks(period) {
                    if chunk.len() >= min_frames {
                        report.groups.push(chunk.iter().map(|s| s.path.clone()).collect());
                    } else {
                        report.warnings.push(format!(
                            "Skipped a trailing partial bracket of {} frame(s) (< --min-frames {}).",
                            chunk.len(),
                            min_frames
                        ));
                    }
                }
            }
            None if ordered.len() >= min_frames && ordered.len() <= max_frames => {
                report.groups.push(ordered.iter().map(|s| s.path.clone()).collect());
            }
            None => report.warnings.push(format!(
                "Cannot detect bracket cycles without timestamps for {} shots; use explicit file mode or --max-frames.",
                ordered.len()
            )),
        }
        return report;
    }

    let mut runs: Vec<Vec<Shot>> = Vec::new();
    let mut current: Vec<Shot> = vec![ordered[0].clone()];
    for window in ordered.windows(2) {
        let (a, b) = (window[0].timestamp.unwrap(), window[1].timestamp.unwrap());
        if (b - a).num_milliseconds() > 1500 {
            runs.push(std::mem::take(&mut current));
        }
        current.push(window[1].clone());
    }
    runs.push(current);

    for run in runs {
        for group in split_run_by_gaps(&run) {
            for chunk in split_by_cycle(&group, max_frames, &mut report.warnings) {
                if chunk.len() < min_frames {
                    report.warnings.push(format!(
                        "Isolated anomaly: skipped a {}-frame group around '{}' (< --min-frames {}).",
                        chunk.len(),
                        chunk[0].path,
                        min_frames
                    ));
                    continue;
                }
                if chunk.len() > max_frames {
                    report.warnings.push(format!(
                        "Skipped a {}-frame group around '{}' (> --max-frames {}); raise the limit if intended.",
                        chunk.len(),
                        chunk[0].path,
                        max_frames
                    ));
                    continue;
                }
                report
                    .groups
                    .push(chunk.iter().map(|s| s.path.clone()).collect());
            }
        }
    }
    report
}

fn resolve_output_dir(output: &str) -> Option<PathBuf> {
    if output.is_empty() {
        return None;
    }
    let path = Path::new(output);
    let dir = if path.extension().is_some() && !path.is_dir() {
        path.parent().unwrap_or(path).to_path_buf()
    } else {
        path.to_path_buf()
    };
    Some(dir)
}

pub async fn run_headless_merge(
    session: HeadlessMergeSession,
    app_handle: AppHandle,
) -> Result<(), String> {
    cli_println!("Starting headless HDR merge...");
    let state = app_handle.state::<AppState>();

    let shots: Vec<Shot> = match &session.source {
        MergeSource::Files(files) => {
            for file in files {
                if !Path::new(file).is_file() {
                    return Err(format!("File does not exist: {}", file));
                }
            }
            files.iter().map(|f| shot_from_path(f)).collect()
        }
        MergeSource::Directory(dir) => {
            if !Path::new(dir).is_dir() {
                return Err(format!("Directory does not exist: {}", dir));
            }
            let images =
                crate::library::listing::list_images_recursive(dir.clone(), app_handle.clone())
                    .await?;
            if images.is_empty() {
                return Err("No supported images found in the directory.".to_string());
            }
            images
                .par_iter()
                .map(|img| shot_from_path(&img.path))
                .collect()
        }
    };

    let groups: Vec<Vec<String>> = match &session.source {
        MergeSource::Files(_) => vec![shots.iter().map(|s| s.path.clone()).collect()],
        MergeSource::Directory(_) => {
            if session.auto_group {
                let report = group_brackets(&shots, session.min_frames, session.max_frames);
                for warning in &report.warnings {
                    cli_eprintln!("Warning: {}", warning);
                }
                if report.groups.is_empty() {
                    return Err("No bracket groups matched --min-frames/--max-frames.".to_string());
                }
                cli_println!("Detected {} bracket group(s).", report.groups.len());
                report.groups
            } else if shots.len() <= session.max_frames {
                if shots.len() < 2 {
                    return Err("At least two images are required to merge.".to_string());
                }
                vec![shots.iter().map(|s| s.path.clone()).collect()]
            } else {
                return Err(format!(
                    "Found {} images, more than --max-frames ({}). Use --auto-group to split them into brackets.",
                    shots.len(),
                    session.max_frames
                ));
            }
        }
    };

    let output_dir = resolve_output_dir(&session.output);
    if let Some(dir) = &output_dir {
        fs::create_dir_all(dir).map_err(|e| format!("Failed to create output directory: {}", e))?;
    }

    let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let memory_budget = state.memory_budget.clone();
    let progress = |message: String| cli_println!("{}", message);
    let cancelled = || false;
    let context = MergeContext {
        settings: &app_settings,
        memory_budget: &memory_budget,
        progress: &progress,
        cancelled: &cancelled,
    };

    let settings = json!({ "autoCrop": true });
    let total = groups.len();
    for (index, group) in groups.iter().enumerate() {
        cli_println!(
            "Merging group {}/{} ({} frames)...",
            index + 1,
            total,
            group.len()
        );
        let result = (|| -> Result<String, String> {
            let mut hdr_session = hdr::build_session(group, &context)?;
            let output = hdr_session.render(&settings, &context)?;
            drop(hdr_session);
            save_output(output, output_dir.as_deref())
        })();
        match result {
            Ok(path) => cli_println!("Saved: {}", path),
            Err(error) => {
                cli_eprintln!("Group {} failed: {}", index + 1, error);
                crate::app::launch_request::set_process_exit_code(1);
            }
        }
    }
    cli_println!("Processed {} group(s).", total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn ts(seconds: i64) -> Option<DateTime<Utc>> {
        Some(DateTime::from_timestamp(seconds, 0).unwrap())
    }

    fn shot(path: &str, timestamp: Option<DateTime<Utc>>, ev: Option<f32>) -> Shot {
        Shot {
            path: path.to_string(),
            timestamp,
            ev,
        }
    }

    fn parse_map(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn parses_raw_and_jpeg_timestamp_styles() {
        let raw = parse_map(&[("DateTimeOriginal", "2026-12-08 01:23:45")]);
        assert!(parse_exif_timestamp(&raw).is_some());
        let jpeg = parse_map(&[("DateTimeOriginal", "2026:12:08 01:23:45")]);
        assert_eq!(
            parse_exif_timestamp(&raw),
            parse_exif_timestamp(&jpeg),
            "both EXIF spellings must agree"
        );
        let with_subsec = parse_map(&[
            ("DateTimeOriginal", "2026-12-08 01:23:45"),
            ("SubSecTimeOriginal", ".250"),
        ]);
        let base = parse_exif_timestamp(&raw).unwrap();
        assert!(parse_exif_timestamp(&with_subsec) > Some(base));
    }

    #[test]
    fn parses_ev_formats() {
        assert_eq!(
            parse_exif_ev(&parse_map(&[("ExposureBiasValue", "-2")])),
            Some(-2.0)
        );
        assert_eq!(
            parse_exif_ev(&parse_map(&[("ExposureBiasValue", "-2/1 EV")])),
            Some(-2.0)
        );
        assert_eq!(
            parse_exif_ev(&parse_map(&[("ExposureBiasValue", "0.7")])),
            Some(0.7)
        );
        assert_eq!(parse_exif_ev(&parse_map(&[])), None);
    }

    #[test]
    fn groups_timed_brackets_by_burst_gap() {
        let mut shots = Vec::new();
        for group in 0..3i64 {
            for (slot, ev) in [-2.0f32, 0.0, 2.0].into_iter().enumerate() {
                shots.push(shot(
                    &format!("DSC_{}.ARW", group * 10 + slot as i64),
                    ts(100 + group * 5 + slot as i64 * 15 / 100),
                    Some(ev),
                ));
            }
        }
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 3);
        for group in &report.groups {
            assert_eq!(group.len(), 3);
        }
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn isolates_dropped_frame_at_group_edge() {
        let shots = vec![
            shot("a1", ts(0), Some(-2.0)),
            shot("a2", ts(1), Some(0.0)),
            shot("a3", ts(2), Some(2.0)),
            shot("b1", ts(10), Some(-2.0)),
            shot("b3", ts(11), Some(2.0)),
        ];
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[1].len(), 2);
    }

    #[test]
    fn skips_groups_below_min_frames() {
        let shots = vec![
            shot("a1", ts(0), Some(-2.0)),
            shot("a2", ts(1), Some(0.0)),
            shot("a3", ts(2), Some(2.0)),
            shot("orphan", ts(30), Some(0.0)),
        ];
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].len(), 3);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("orphan") || w.contains("Isolated anomaly"))
        );
    }

    #[test]
    fn splits_without_timestamps_via_cycle() {
        let shots = vec![
            shot("x1", None, Some(-2.0)),
            shot("x2", None, Some(0.0)),
            shot("x3", None, Some(2.0)),
            shot("y1", None, Some(-2.0)),
            shot("y2", None, Some(0.0)),
            shot("y3", None, Some(2.0)),
        ];
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[0], vec!["x1", "x2", "x3"]);
        assert_eq!(report.groups[1], vec!["y1", "y2", "y3"]);
    }

    #[test]
    fn splits_same_burst_groups_by_cycle_when_gaps_are_small() {
        let shots = vec![
            shot("a1", ts(0), Some(-2.0)),
            shot("a2", ts(1), Some(0.0)),
            shot("a3", ts(2), Some(2.0)),
            shot("b1", ts(3), Some(-2.0)),
            shot("b2", ts(4), Some(0.0)),
            shot("b3", ts(5), Some(2.0)),
        ];
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[0], vec!["a1", "a2", "a3"]);
    }

    #[test]
    fn keeps_uniform_exposure_run_together() {
        let shots = vec![
            shot("n1", ts(0), None),
            shot("n2", ts(1), None),
            shot("n3", ts(2), None),
        ];
        let report = group_brackets(&shots, 2, 9);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].len(), 3);
    }
}
