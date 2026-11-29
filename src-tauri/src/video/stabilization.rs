use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::library::sidecars::parse_virtual_path;
use crate::video::blocking;
use crate::video::ffmpeg::MediaInfo;
use crate::video::jobs::{Cached, CachedJob, JobContext, JobManager, JobState, prepare_video};
use crate::video::media::GrayVideo;
use crate::video::proxy::{cache_root, read_json_cache, write_json_cache};
use crate::video::vision::{
    ANALYSIS_SIDE, GrayFrame, MotionFrame, Similarity, estimate_motion, stabilize,
};

pub(crate) const JOB: CachedJob = CachedJob {
    kind: "stabilize",
    dir: "motion",
    extension: "v3.json",
};
const BATCH: usize = 32;
const CHUNK_FRAMES: usize = 600;
const SEGMENTS: usize = 3;
const MARGIN_SECONDS: f64 = 1.0;
const STALE_SHARE: f64 = 0.5;
const LEVELS: [(f64, f64, f64); 4] = [
    (0.0, 1.0, 1.0),
    (0.34, 0.3, 1.06),
    (0.67, 0.1, 1.12),
    (1.0, 0.03, 1.25),
];
pub const MAX_ZOOM: f32 = LEVELS[LEVELS.len() - 1].2 as f32;

static REVISION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Bookkeeping {
    coverage: HashMap<PathBuf, Vec<[usize; 2]>>,
    running: HashMap<String, (String, Vec<[usize; 2]>)>,
    failed: HashSet<String>,
    declined: HashSet<String>,
}

static BOOKS: Mutex<Option<Bookkeeping>> = Mutex::new(None);

fn books<T>(use_books: impl FnOnce(&mut Bookkeeping) -> T) -> T {
    let mut books = BOOKS.lock().unwrap_or_else(PoisonError::into_inner);
    use_books(books.get_or_insert_with(Bookkeeping::default))
}

pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MotionSpan {
    pub first: usize,
    pub motions: Vec<Option<Similarity>>,
}

impl MotionSpan {
    fn end(&self) -> usize {
        self.first + self.motions.len()
    }
}

#[derive(Serialize, Deserialize)]
pub struct MotionAnalysis {
    pub fps: f64,
    pub frames: usize,
    pub spans: Vec<MotionSpan>,
}

impl MotionAnalysis {
    fn covered(&self) -> Vec<[usize; 2]> {
        self.spans
            .iter()
            .map(|span| [span.first, span.end()])
            .collect()
    }

    fn motions(&self, first: usize, last: usize) -> Option<&[Option<Similarity>]> {
        self.spans
            .iter()
            .find(|span| span.first <= first && last <= span.end())
            .map(|span| &span.motions[first - span.first..last - span.first])
    }

    fn merge(&mut self, added: MotionSpan) {
        let mut spans = std::mem::take(&mut self.spans);
        spans.push(added);
        spans.sort_by_key(|span| span.first);
        for span in spans {
            match self.spans.last_mut() {
                Some(last) if span.first <= last.end() => {
                    if span.end() > last.end() {
                        let skip = last.end() - span.first;
                        last.motions.extend_from_slice(&span.motions[skip..]);
                    }
                }
                _ => self.spans.push(span),
            }
        }
    }
}

pub struct ClipStabilization {
    first: i64,
    fps: f64,
    corrections: Vec<Similarity>,
}

impl ClipStabilization {
    fn position(&self, source_seconds: f64) -> Option<(f64, usize)> {
        let last = self.corrections.len().checked_sub(1)?;
        let position = (source_seconds * self.fps - self.first as f64).clamp(0.0, last as f64);
        Some((position, last))
    }

    pub fn frame_at(&self, source_seconds: f64) -> Option<Similarity> {
        let (position, _) = self.position(source_seconds)?;
        self.corrections.get(position.round() as usize).copied()
    }

    pub fn at(&self, source_seconds: f64) -> Option<Similarity> {
        let (position, last) = self.position(source_seconds)?;
        let index = position.floor() as usize;
        let (from, to) = (
            self.corrections[index],
            self.corrections[(index + 1).min(last)],
        );
        let t = (position - index as f64) as f32;
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Some(Similarity {
            dx: mix(from.dx, to.dx),
            dy: mix(from.dy, to.dy),
            angle: mix(from.angle, to.angle),
            scale: mix(from.scale, to.scale),
        })
    }
}

pub fn load_analysis(app: &AppHandle, source: &Path) -> Option<MotionAnalysis> {
    read_json_cache(&JOB.file_for(app, source)?)
}

fn level(strength: f64) -> (f64, f64) {
    let strength = strength.clamp(0.0, 1.0);
    let upper = LEVELS
        .iter()
        .position(|&(at, _, _)| at >= strength)
        .unwrap_or(LEVELS.len() - 1)
        .max(1);
    let (a, b) = (LEVELS[upper - 1], LEVELS[upper]);
    let t = ((strength - a.0) / (b.0 - a.0).max(1e-6)).clamp(0.0, 1.0);
    (a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

fn motion_range(fps: f64, frames: usize, start: f64, end: f64) -> Option<[usize; 2]> {
    let limit = frames.checked_sub(1)?;
    let first = ((start * fps).floor().max(0.0) as usize).min(limit);
    let last = ((end * fps).ceil().max(0.0) as usize).min(limit);
    (last > first).then_some([first, last])
}

pub fn for_clip(
    analysis: &MotionAnalysis,
    source_start: f64,
    source_end: f64,
    strength: f64,
    aspect: f32,
) -> Option<ClipStabilization> {
    let [first, last] = motion_range(analysis.fps, analysis.frames, source_start, source_end)?;
    let motions = analysis.motions(first, last)?;
    let (follow, max_zoom) = level(strength);
    let result = stabilize(
        motions,
        analysis.fps as f32,
        follow,
        max_zoom as f32,
        aspect,
    );
    Some(ClipStabilization {
        first: first as i64,
        fps: analysis.fps,
        corrections: result
            .corrections
            .iter()
            .map(|correction| Similarity {
                scale: correction.scale * result.zoom,
                angle: correction.angle,
                dx: correction.dx * result.zoom,
                dy: correction.dy * result.zoom,
            })
            .collect(),
    })
}

fn segment_motions(
    source: &Path,
    info: &MediaInfo,
    [first, last]: [usize; 2],
    job: &JobContext,
    report: &(impl Fn(usize) + Sync),
) -> Result<Vec<Option<Similarity>>, String> {
    let start = first as f64 / info.fps;
    let frames = (last - first + 1) as u64;
    let mut video = GrayVideo::open(source, info, ANALYSIS_SIDE, start, Some(frames), true)?;
    let (width, height) = video.size();
    std::thread::scope(|scope| {
        let (sender, decoded) = mpsc::sync_channel::<Vec<u8>>(2 * BATCH);
        let (recycle, buffers) = mpsc::channel::<Vec<u8>>();
        scope.spawn(move || {
            loop {
                let mut luma = buffers.try_recv().unwrap_or_default();
                if !video.read(&mut luma) || sender.send(luma).is_err() {
                    break;
                }
            }
        });
        let mut motions = Vec::new();
        let mut previous: Option<MotionFrame> = None;
        loop {
            let batch: Vec<Vec<u8>> = decoded.iter().take(BATCH).collect();
            if batch.is_empty() {
                break;
            }
            if job.is_cancelled() {
                return Err("Stabilization cancelled".to_string());
            }
            let prepared: Vec<MotionFrame> = batch
                .par_iter()
                .map(|luma| MotionFrame::new(GrayFrame::from_luma8(width, height, luma)))
                .collect();
            for luma in batch {
                let _ = recycle.send(luma);
            }
            let before = motions.len();
            motions.extend(
                previous
                    .as_ref()
                    .map(|previous| estimate_motion(previous, &prepared[0])),
            );
            motions.par_extend(
                prepared
                    .par_windows(2)
                    .map(|pair| estimate_motion(&pair[0], &pair[1])),
            );
            previous = prepared.into_iter().last();
            report(motions.len() - before);
        }
        motions.resize(last - first, None);
        Ok(motions)
    })
}

fn chunks(missing: &[[usize; 2]]) -> Vec<[usize; 2]> {
    missing
        .iter()
        .flat_map(|&[first, last]| {
            let count = (last - first).div_ceil(CHUNK_FRAMES).max(1);
            (0..count).map(move |index| {
                [
                    first + index * (last - first) / count,
                    first + (index + 1) * (last - first) / count,
                ]
            })
        })
        .collect()
}

fn save(target: &Path, analysis: &Mutex<MotionAnalysis>, span: MotionSpan) -> Result<(), String> {
    let mut analysis = analysis.lock().unwrap_or_else(PoisonError::into_inner);
    analysis.merge(span);
    write_json_cache(target, &*analysis)
        .map_err(|e| format!("Could not save the motion analysis: {}", e))?;
    books(|books| {
        books
            .coverage
            .insert(target.to_path_buf(), analysis.covered())
    });
    REVISION.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn analyze(
    source: &Path,
    info: &MediaInfo,
    target: &Path,
    missing: &[[usize; 2]],
    job: &JobContext,
) -> Result<(), String> {
    let chunks = chunks(missing);
    let frames = frame_count(info);
    let analysis = Mutex::new(
        read_json_cache::<MotionAnalysis>(target)
            .filter(|analysis| analysis.fps == info.fps && analysis.frames == frames)
            .unwrap_or(MotionAnalysis {
                fps: info.fps,
                frames,
                spans: Vec::new(),
            }),
    );
    let total: usize = missing.iter().map(|[first, last]| last - first).sum();
    let done = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    let failure = Mutex::new(None);
    let report = |added: usize| {
        let finished = done.fetch_add(added, Ordering::Relaxed) + added;
        job.progress(finished as f32 / total.max(1) as f32);
    };
    std::thread::scope(|scope| {
        for _ in 0..SEGMENTS.min(chunks.len()) {
            scope.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result =
                        segment_motions(source, info, chunk, job, &report).and_then(|motions| {
                            save(
                                target,
                                &analysis,
                                MotionSpan {
                                    first: chunk[0],
                                    motions,
                                },
                            )
                        });
                    if let Err(error) = result {
                        failure
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .get_or_insert(error);
                        next.store(chunks.len(), Ordering::Relaxed);
                    }
                }
            });
        }
    });
    match failure.into_inner().unwrap_or_else(PoisonError::into_inner) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn frame_count(info: &MediaInfo) -> usize {
    (info.duration * info.fps).round().max(0.0) as usize
}

fn coverage(target: &Path) -> Vec<[usize; 2]> {
    if !target.is_file() {
        books(|books| books.coverage.remove(target));
        return Vec::new();
    }
    if let Some(covered) = books(|books| books.coverage.get(target).cloned()) {
        return covered;
    }
    let covered = read_json_cache::<MotionAnalysis>(target)
        .map(|analysis| analysis.covered())
        .unwrap_or_default();
    books(|books| books.coverage.insert(target.to_path_buf(), covered.clone()));
    covered
}

fn merged(mut ranges: Vec<[usize; 2]>) -> Vec<[usize; 2]> {
    ranges.sort_unstable();
    let mut result: Vec<[usize; 2]> = Vec::new();
    for [first, last] in ranges {
        match result.last_mut() {
            Some(previous) if first <= previous[1] => previous[1] = previous[1].max(last),
            _ => result.push([first, last]),
        }
    }
    result
}

fn subtract(needed: &[[usize; 2]], covered: &[[usize; 2]]) -> Vec<[usize; 2]> {
    let mut missing = Vec::new();
    for &[first, last] in needed {
        let mut start = first;
        for &[from, to] in covered {
            if to <= start || from >= last {
                continue;
            }
            if from > start {
                missing.push([start, from]);
            }
            start = start.max(to);
        }
        if start < last {
            missing.push([start, last]);
        }
    }
    missing
}

fn overlap(a: &[[usize; 2]], b: &[[usize; 2]]) -> usize {
    a.iter()
        .flat_map(|&[a0, a1]| {
            b.iter()
                .map(move |&[b0, b1]| a1.min(b1).saturating_sub(a0.max(b0)))
        })
        .sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AnalysisState {
    None,
    Running { progress: f32 },
    Failed,
    Cancelled,
    Ready,
}

pub fn job_state(cached: Cached) -> AnalysisState {
    match cached {
        Cached::Ready => AnalysisState::Ready,
        Cached::Job(JobState::Queued, _) => AnalysisState::Running { progress: 0.0 },
        Cached::Job(JobState::Running, progress) => AnalysisState::Running { progress },
        Cached::Job(JobState::Failed, _) => AnalysisState::Failed,
        _ => AnalysisState::None,
    }
}

#[derive(Deserialize)]
pub struct StabilizeRequest {
    path: String,
    ranges: Vec<[f64; 2]>,
}

fn ensure(
    app: &AppHandle,
    requests: &[StabilizeRequest],
    retry: bool,
    exclusive: bool,
) -> Result<HashMap<String, AnalysisState>, String> {
    crate::video::libav::require()?;
    std::fs::create_dir_all(cache_root(app)?.join(JOB.dir)).map_err(|e| e.to_string())?;
    let jobs = app.state::<JobManager>();
    let statuses: Vec<_> = jobs
        .list()
        .into_iter()
        .filter(|status| status.kind == JOB.kind)
        .collect();
    let active: HashMap<String, f32> = statuses
        .iter()
        .filter(|status| matches!(status.state, JobState::Queued | JobState::Running))
        .map(|status| (status.id.clone(), status.progress))
        .collect();
    let cancelled: HashSet<&str> = statuses
        .iter()
        .filter(|status| status.state == JobState::Cancelled)
        .map(|status| status.id.as_str())
        .collect();
    books(|books| {
        let declined: Vec<String> = books
            .running
            .iter()
            .filter(|(_, (id, _))| cancelled.contains(id.as_str()))
            .map(|(key, _)| key.clone())
            .collect();
        books.declined.extend(declined);
        books.running.retain(|_, (id, _)| active.contains_key(id));
    });
    let mut wanted = HashSet::new();
    let mut states = HashMap::new();
    for request in requests {
        let source = parse_virtual_path(&request.path).0;
        let Some((info, key)) = prepare_video(&source).ok().flatten() else {
            states.insert(request.path.clone(), AnalysisState::None);
            continue;
        };
        let frames = frame_count(&info);
        let needed = merged(
            request
                .ranges
                .iter()
                .filter_map(|&[start, end]| {
                    motion_range(
                        info.fps,
                        frames,
                        start - MARGIN_SECONDS,
                        end + MARGIN_SECONDS,
                    )
                })
                .collect(),
        );
        let target = JOB.file(app, &key)?;
        let missing = subtract(&needed, &coverage(&target));
        if missing.is_empty() {
            books(|books| {
                books.failed.remove(&key);
                books.declined.remove(&key);
            });
            states.insert(request.path.clone(), AnalysisState::Ready);
            continue;
        }
        if retry {
            books(|books| {
                books.failed.remove(&key);
                books.declined.remove(&key);
            });
        } else if books(|books| books.declined.contains(&key)) {
            states.insert(request.path.clone(), AnalysisState::Cancelled);
            continue;
        }
        wanted.insert(key.clone());
        let running = books(|books| books.running.get(&key).cloned());
        if let Some((id, ranges)) = running {
            let remaining = subtract(&ranges, &coverage(&target));
            let left: usize = remaining.iter().map(|[first, last]| last - first).sum();
            if left == 0 || overlap(&remaining, &missing) as f64 >= STALE_SHARE * left as f64 {
                let progress = active.get(&id).copied().unwrap_or(0.0);
                states.insert(request.path.clone(), AnalysisState::Running { progress });
                continue;
            }
            books(|books| books.running.remove(&key));
            jobs.cancel(&id);
        }
        if books(|books| books.failed.contains(&key)) {
            states.insert(request.path.clone(), AnalysisState::Failed);
            continue;
        }
        let label = source
            .file_name()
            .unwrap_or(source.as_os_str())
            .to_string_lossy()
            .into_owned();
        let job_key = key.clone();
        let job_missing = missing.clone();
        let id = jobs.submit(app, JOB.kind, &key, &label, move |job| {
            let result = analyze(&source, &info, &target, &job_missing, job);
            if result.is_err() && !job.is_cancelled() {
                books(|books| books.failed.insert(job_key));
            }
            result
        });
        books(|books| books.running.insert(key, (id, missing)));
        states.insert(
            request.path.clone(),
            AnalysisState::Running { progress: 0.0 },
        );
    }
    if exclusive {
        let stale: Vec<String> = books(|books| {
            let stale = books
                .running
                .iter()
                .filter(|(key, _)| !wanted.contains(*key))
                .map(|(_, (id, _))| id.clone())
                .collect();
            books.running.retain(|key, _| wanted.contains(key));
            stale
        });
        for id in stale {
            jobs.cancel(&id);
        }
    }
    Ok(states)
}

#[tauri::command]
pub async fn video_stabilize(
    requests: Vec<StabilizeRequest>,
    retry: bool,
    exclusive: bool,
    app_handle: AppHandle,
) -> Result<HashMap<String, AnalysisState>, String> {
    blocking(move || ensure(&app_handle, &requests, retry, exclusive)).await?
}
