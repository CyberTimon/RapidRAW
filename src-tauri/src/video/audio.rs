use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_4, SQRT_2};
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use serde::Serialize;
use tauri::ipc::Response;
use tauri::{AppHandle, Manager};

use crate::app::storage::mark_used;
use crate::library::sidecars::parse_virtual_path;
use crate::video::ffmpeg;
use crate::video::libav::Command;
use crate::video::model::{
    Animated, AudioItem, Ease, Equalizer, Item, Keyframe, MediaKind, Motion, MotionKind,
    SeparationModel, Sound, TICKS_PER_SECOND, Track, VideoProject, seconds, ticks,
};
use crate::video::proxy::{cache_file, fingerprint, write_cache_file};
use crate::video::retime::{self, Schedule};
use crate::video::{VideoState, blocking, hash_of, reverse, separation, speech};

pub const SAMPLE_RATE: u32 = 48000;
pub const CHANNELS: usize = 2;
const BYTES_PER_SAMPLE: usize = 4;
const NESTED_AUDIO_DIR: &str = "nested-audio";
const RETIMED_AUDIO_DIR: &str = "retimed-audio";
const RETIMED_AUDIO_VERSION: u32 = 3;
const EASED_VOLUME_STEPS: i64 = 16;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_FLOAT: u16 = 3;
const DECLICK_SECONDS: f64 = 0.005;
const RAMP_LEAD_SECONDS: f64 = 0.5;
const TEMPO_MARGIN_SECONDS: f64 = 0.1;
const JOIN_SECONDS: f64 = 0.001;
const JOIN_GAIN: f64 = 1e-4;

static CREATING: LazyLock<Mutex<HashMap<PathBuf, Arc<OnceLock<bool>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct Mix {
    outputs: Vec<Vec<usize>>,
    width: usize,
    levels: Vec<Animated>,
}

impl Mix {
    fn filter(&self, local: &str) -> String {
        let layout = if self.outputs.len() == 1 {
            "mono"
        } else {
            "stereo"
        };
        let animated = self.levels.iter().any(Animated::is_animated);
        let unit = [Animated {
            value: 1.0,
            keys: Vec::new(),
        }];
        let levels = if self.levels.is_empty() {
            &unit[..]
        } else {
            &self.levels[..]
        };
        let terms = self.outputs.iter().map(|sources| {
            let share = 1.0 / sources.len() as f64;
            sources
                .iter()
                .flat_map(|source| {
                    levels.iter().enumerate().map(move |(stem, level)| {
                        let index = stem * self.width + source;
                        if animated {
                            format!(
                                "({})*{:.5}*val({})",
                                volume_expression(&volume_pieces(level), local),
                                share,
                                index
                            )
                        } else {
                            format!("{:.5}*c{}", level.value * share, index)
                        }
                    })
                })
                .collect::<Vec<_>>()
                .join("+")
        });
        if animated {
            format!(
                "aeval=exprs='{}':c={}",
                terms.collect::<Vec<_>>().join("|"),
                layout
            )
        } else {
            let pan = format!(
                "pan={}|{}",
                layout,
                terms
                    .enumerate()
                    .map(|(index, terms)| format!("c{}={}", index, terms))
                    .collect::<Vec<_>>()
                    .join("|")
            );
            if self.levels.is_empty() {
                pan
            } else {
                format!("aformat=sample_fmts=flt,{}", pan)
            }
        }
    }

    fn joins(&self, next: &Self, end: f64) -> bool {
        self.outputs == next.outputs
            && self.width == next.width
            && self.levels.len() == next.levels.len()
            && self
                .levels
                .iter()
                .zip(&next.levels)
                .all(|(from, to)| (from.at(ticks(end)) - to.at(0)).abs() < JOIN_GAIN)
    }
}

struct Timing {
    path: PathBuf,
    speech: PathBuf,
    mix: Option<Mix>,
    source_in: f64,
    schedule: Schedule,
    origin: f64,
    range: (f64, f64),
}

struct Decoded {
    path: PathBuf,
    speech: PathBuf,
    source_in: f64,
    separated: bool,
}

impl Timing {
    fn source_at(&self, time: f64) -> f64 {
        self.source_in + self.schedule.source_at(time - self.origin)
    }

    fn playable(&self) -> Option<(PathBuf, f64, f64, Option<&Mix>)> {
        let schedule = &self.schedule;
        if schedule.varies() {
            let path = retimed_audio(
                &self.path,
                self.mix.is_some(),
                self.source_in,
                schedule,
                self.range,
            )?;
            return Some((path, 0.0, 1.0, self.mix.as_ref()));
        }
        Some((
            self.path.clone(),
            self.source_in + schedule.source_at(self.range.0),
            schedule.speed_at(0.0),
            self.mix.as_ref(),
        ))
    }
}

pub struct AudioSource {
    id: String,
    start: f64,
    duration: f64,
    volume: Animated,
    fade_in: f64,
    fade_out: f64,
    crossfade_in: f64,
    crossfade_out: f64,
    gain: f64,
    pan: f64,
    mono: bool,
    sound: Sound,
    duck: Option<Duck>,
    timing: Timing,
}

#[derive(Clone, Copy)]
struct Duck {
    amount: f64,
    fade: f64,
}

impl Duck {
    fn lookahead(self) -> f64 {
        self.fade * DUCK_LOOKAHEAD_SHARE
    }

    fn attack(self) -> f64 {
        self.fade * DUCK_ATTACK_SHARE
    }
}

const BASS_HZ: f64 = 110.0;
const LOW_MID_HZ: f64 = 330.0;
const MID_HZ: f64 = 1000.0;
const HIGH_MID_HZ: f64 = 2600.0;
const TREBLE_HZ: f64 = 7000.0;
const DENOISE_LATENCY_SAMPLES: u32 = 1200;
const CUT_POLES: u32 = 2;
const MIN_COMPRESS_THRESHOLD_DB: f64 = -12.0;
const MAX_COMPRESS_THRESHOLD_DB: f64 = -30.0;
const MAX_COMPRESS_RATIO: f64 = 6.0;
const PREVIEW_WARMUP_SECONDS: f64 = 0.25;
const MIN_NOISE_REDUCTION_DB: f64 = 12.0;
const MAX_NOISE_REDUCTION_DB: f64 = 40.0;
const QUIET_NOISE_FLOOR_DB: f64 = -50.0;
const LOUD_NOISE_FLOOR_DB: f64 = -25.0;
const DUCK_GRID_SECONDS: f64 = 0.01;
const DEFAULT_DUCK_FADE_SECONDS: f64 = 0.5;
const DUCK_LOOKAHEAD_SHARE: f64 = 0.2;
const DUCK_ATTACK_SHARE: f64 = 0.3;
const COMMAND_STEP_SECONDS: f64 = 0.02;
const OPEN_LOW_CUT_HZ: f64 = 10.0;
const OPEN_HIGH_CUT_HZ: f64 = 22000.0;
const NO_NOISE_REDUCTION_DB: f64 = 0.01;

type Settings = Vec<(&'static str, String)>;

struct Automation {
    tag: String,
    from: f64,
    to: f64,
    commands: Vec<Command>,
}

impl Automation {
    fn samples(&self, value: &Animated) -> Vec<(f64, f64)> {
        let (Some(first), Some(last)) = (value.keys.first(), value.keys.last()) else {
            return Vec::new();
        };
        let start = seconds(first.time).max(self.from) - self.from;
        let end = seconds(last.time).min(self.to) - self.from;
        if start > end {
            return Vec::new();
        }
        let steps =
            (start / COMMAND_STEP_SECONDS).ceil() as i64..=(end / COMMAND_STEP_SECONDS) as i64 + 1;
        steps
            .map(|step| {
                let time = step as f64 * COMMAND_STEP_SECONDS;
                (time, value.at(ticks(self.from + time)))
            })
            .collect()
    }

    fn filter(
        &mut self,
        filter: &str,
        name: &str,
        options: &str,
        value: &Animated,
        settings: impl Fn(f64) -> Settings,
    ) -> String {
        let target = format!("{}@{}_{}", filter, self.tag, name);
        let initial = settings(value.at(ticks(self.from)));
        let mut current = initial.clone();
        for (time, level) in self.samples(value) {
            for (setting, (command, arg)) in current.iter_mut().zip(settings(level)) {
                if setting.1 != arg {
                    self.commands.push(Command {
                        target: target.clone(),
                        command,
                        arg: arg.clone(),
                        time,
                    });
                    setting.1 = arg;
                }
            }
        }
        let arguments = initial
            .iter()
            .map(|(option, arg)| format!("{}={}", option, arg))
            .chain((!options.is_empty()).then(|| options.to_string()))
            .collect::<Vec<_>>()
            .join(":");
        format!("{}={}", target, arguments)
    }

    fn equalizer(&mut self, sound: &Sound) -> Vec<String> {
        let mut filters = Vec::new();
        let poles = format!("poles={}", CUT_POLES);
        if sound.low_cut.reaches(|hz| hz > 0.0) {
            filters.push(self.filter(
                "highpass",
                "lowcut",
                &poles,
                &sound.low_cut,
                cutoff(OPEN_LOW_CUT_HZ),
            ));
        }
        if sound.high_cut.reaches(|hz| hz > 0.0) {
            filters.push(self.filter(
                "lowpass",
                "highcut",
                &poles,
                &sound.high_cut,
                cutoff(OPEN_HIGH_CUT_HZ),
            ));
        }
        let flat = Equalizer::default();
        let eq = sound.eq.as_ref().unwrap_or(&flat);
        let bands = [
            ("bass", "low", format!("f={}:w=0.6", BASS_HZ), &eq.low),
            (
                "equalizer",
                "lowmid",
                format!("f={}:t=q:w=0.8", LOW_MID_HZ),
                &eq.low_mid,
            ),
            (
                "equalizer",
                "mid",
                format!("f={}:t=q:w=0.8", MID_HZ),
                &eq.mid,
            ),
            (
                "equalizer",
                "highmid",
                format!("f={}:t=q:w=0.8", HIGH_MID_HZ),
                &eq.high_mid,
            ),
            ("treble", "high", format!("f={}:w=0.6", TREBLE_HZ), &eq.high),
        ];
        for (filter, name, options, value) in bands {
            if value.reaches(|db| db != 0.0) {
                filters.push(self.filter(filter, name, &options, value, gain));
            }
        }
        filters
    }
}

fn cutoff(open: f64) -> impl Fn(f64) -> Settings {
    move |hz| vec![("f", format!("{:.1}", if hz > 0.0 { hz } else { open }))]
}

fn gain(db: f64) -> Settings {
    vec![("g", format!("{:.2}", db))]
}

fn noise_reduction(amount: f64) -> Settings {
    let amount = amount.clamp(0.0, 1.0);
    let reduction = if amount > 0.0 {
        MIN_NOISE_REDUCTION_DB + (MAX_NOISE_REDUCTION_DB - MIN_NOISE_REDUCTION_DB) * amount
    } else {
        NO_NOISE_REDUCTION_DB
    };
    vec![
        ("nr", format!("{:.2}", reduction)),
        (
            "nf",
            format!(
                "{:.1}",
                QUIET_NOISE_FLOOR_DB + (LOUD_NOISE_FLOOR_DB - QUIET_NOISE_FLOOR_DB) * amount
            ),
        ),
    ]
}

fn compression(amount: f64) -> Settings {
    let amount = amount.clamp(0.0, 1.0);
    let threshold = MIN_COMPRESS_THRESHOLD_DB
        + (MAX_COMPRESS_THRESHOLD_DB - MIN_COMPRESS_THRESHOLD_DB) * amount;
    let ratio = 1.0 + (MAX_COMPRESS_RATIO - 1.0) * amount;
    let makeup = -threshold * (1.0 - 1.0 / ratio) * 0.5;
    vec![
        ("threshold", format!("{:.5}", 10f64.powf(threshold / 20.0))),
        ("ratio", format!("{:.2}", ratio)),
        ("makeup", format!("{:.4}", 10f64.powf(makeup / 20.0))),
    ]
}

struct Input {
    seek: f64,
    path: PathBuf,
    chain: String,
    commands: Vec<Command>,
}

#[derive(Clone, Copy)]
pub struct Window {
    pub start: f64,
    pub duration: f64,
}

fn has_audio(path: &std::path::Path) -> bool {
    ffmpeg::probe(path).is_ok_and(|info| info.has_audio)
}

fn source_mix(
    project: &VideoProject,
    media: &str,
    sound: &Sound,
    separated: bool,
) -> (Option<Mix>, bool) {
    let channels = match project.media_path(media) {
        Some((_, MediaKind::Sequence)) => CHANNELS,
        Some((path, _)) => {
            ffmpeg::probe(&parse_virtual_path(path).0).map_or(0, |info| info.audio_channels)
        }
        None => 0,
    };
    let stems = sound.separation.as_ref().filter(|_| separated);
    let width = stems.map_or(channels, |separation| separation.model.channels(channels));
    let channel = sound.channel.filter(|channel| *channel < width);
    let outputs = match (channel, stems) {
        (Some(channel), _) => vec![vec![channel]],
        (None, _) if sound.mono => vec![(0..width).collect()],
        (None, None) => return (None, channels == 1),
        (None, Some(_)) => (0..width).map(|output| vec![output]).collect(),
    };
    let mix = Mix {
        outputs,
        width,
        levels: stems.map_or_else(Vec::new, |separation| {
            separation
                .levels
                .iter()
                .map(|level| level.scaled(separation::STEM_GAIN))
                .collect()
        }),
    };
    let mono = mix.outputs.len() == 1;
    (Some(mix), mono)
}

fn continues(from: &AudioSource, to: &AudioSource) -> bool {
    let end = from.start + from.duration;
    (end - to.start).abs() < JOIN_SECONDS
        && from.fade_out == 0.0
        && to.fade_in == 0.0
        && match (&from.timing.mix, &to.timing.mix) {
            (Some(mix), Some(next)) => mix.joins(next, from.duration),
            (mix, next) => mix.is_none() && next.is_none(),
        }
        && from.timing.path == to.timing.path
        && (from.timing.source_at(end) - to.timing.source_at(to.start)).abs() < JOIN_SECONDS
}

fn declick(lane: &mut [AudioSource]) {
    let joins: Vec<bool> = lane
        .windows(2)
        .map(|pair| continues(&pair[0], &pair[1]))
        .collect();
    for (index, source) in lane.iter_mut().enumerate() {
        let joined_in = index.checked_sub(1).is_some_and(|previous| joins[previous]);
        let joined_out = joins.get(index).copied().unwrap_or(false);
        if !joined_in && source.fade_in == 0.0 && source.crossfade_in == 0.0 {
            source.fade_in = DECLICK_SECONDS;
        }
        if !joined_out && source.fade_out == 0.0 && source.crossfade_out == 0.0 {
            source.fade_out = DECLICK_SECONDS;
        }
    }
}

fn audible_fade(duration: i64, motion: Option<Motion>) -> f64 {
    if motion.is_none_or(|motion| motion.kind == MotionKind::Fade) {
        seconds(duration)
    } else {
        0.0
    }
}

fn audible(track: &Track, soloing: bool) -> bool {
    !track.muted && track.volume > 0.0 && (!soloing || track.solo)
}

fn separation_of(sound: &Sound) -> Option<SeparationModel> {
    sound.separation.as_ref().map(|separation| separation.model)
}

fn source_of(
    path: &str,
    kind: MediaKind,
    reversed: bool,
    source_in: i64,
    separation: Option<SeparationModel>,
) -> Option<Decoded> {
    let media = parse_virtual_path(path).0;
    let reversed = reversed && kind == MediaKind::Video;
    let app = crate::render::gpu::context::app_handle();
    let (speech, source_in) = if reversed {
        let (path, duration) = reverse::audio_for(app?, &media)?;
        (path, duration - seconds(source_in))
    } else {
        (media.clone(), seconds(source_in))
    };
    let stems = separation
        .zip(app)
        .and_then(|(model, app)| separation::separated(app, &media, model));
    let stems = match (stems, separation) {
        (Some(stems), Some(model)) if reversed => Some(separation::reversed(app?, model, &stems)?),
        (stems, _) => stems,
    };
    Some(Decoded {
        separated: stems.is_some(),
        path: stems.unwrap_or_else(|| speech.clone()),
        speech,
        source_in,
    })
}

pub fn sources(project: &VideoProject) -> Vec<AudioSource> {
    let mut sources = Vec::new();
    let soloing = project
        .video_tracks
        .iter()
        .chain(&project.audio_tracks)
        .any(|track| track.solo);
    for (track_index, track) in project.video_tracks.iter().enumerate() {
        if !audible(track, soloing) {
            continue;
        }
        let clips: Vec<_> = track
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Clip(clip) => Some(clip),
                _ => None,
            })
            .collect();
        let mut lane = Vec::new();
        for (index, clip) in clips.iter().enumerate() {
            if clip.freeze || clip.muted || (clip.volume.value <= 0.0 && !clip.volume.is_animated())
            {
                continue;
            }
            let decoded = match project.media_path(&clip.media) {
                Some((path, MediaKind::Video)) => source_of(
                    path,
                    MediaKind::Video,
                    clip.reverse,
                    clip.source_in,
                    separation_of(&clip.sound),
                ),
                Some((_, MediaKind::Sequence)) => {
                    nested_audio(project, &clip.media).map(|path| Decoded {
                        speech: path.clone(),
                        path,
                        source_in: seconds(clip.source_in),
                        separated: false,
                    })
                }
                _ => None,
            };
            let Some(decoded) = decoded.filter(|decoded| has_audio(&decoded.path)) else {
                continue;
            };
            let overlap = |a: i64, b: i64| seconds((a - b).max(0));
            let (overlap_in, overlap_out) = if track_index == 0 {
                (
                    index.checked_sub(1).map_or(0.0, |previous| {
                        overlap(clips[previous].start + clips[previous].duration, clip.start)
                    }),
                    clips
                        .get(index + 1)
                        .map_or(0.0, |next| overlap(clip.start + clip.duration, next.start)),
                )
            } else {
                (0.0, 0.0)
            };
            let (mix, mono) = source_mix(project, &clip.media, &clip.sound, decoded.separated);
            lane.push(AudioSource {
                id: clip.id.clone(),
                start: seconds(clip.start),
                duration: seconds(clip.duration),
                volume: clip.volume.clone(),
                fade_in: audible_fade(clip.fade_in, clip.anim_in),
                fade_out: audible_fade(clip.fade_out, clip.anim_out),
                crossfade_in: overlap_in,
                crossfade_out: overlap_out,
                gain: track.volume,
                pan: track.pan,
                mono,
                sound: clip.sound.clone(),
                duck: None,
                timing: Timing {
                    path: decoded.path,
                    speech: decoded.speech,
                    mix,
                    source_in: decoded.source_in,
                    schedule: Schedule::new(clip.pace(), clip.duration, project.settings.fps),
                    origin: seconds(clip.start),
                    range: (0.0, seconds(clip.duration)),
                },
            });
        }
        declick(&mut lane);
        sources.append(&mut lane);
    }
    for track in project
        .audio_tracks
        .iter()
        .filter(|track| audible(track, soloing))
    {
        let mut items: Vec<&AudioItem> = track
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Audio(audio) => Some(audio),
                _ => None,
            })
            .collect();
        items.sort_by_key(|audio| audio.start);
        let overlaps: Vec<f64> = items
            .windows(2)
            .map(|pair| crossfade_overlap(project, pair[0], pair[1]))
            .collect();
        let mut lane = Vec::new();
        for (index, audio) in items.iter().enumerate() {
            let Some(decoded) = played(project, audio) else {
                continue;
            };
            if audio.muted
                || (audio.volume.value <= 0.0 && !audio.volume.is_animated())
                || !has_audio(&decoded.path)
            {
                continue;
            }
            let before = index
                .checked_sub(1)
                .map_or(0.0, |previous| overlaps[previous]);
            let after = overlaps.get(index).copied().unwrap_or(0.0);
            let (mix, mono) = source_mix(project, &audio.media, &audio.sound, decoded.separated);
            lane.push(AudioSource {
                id: audio.id.clone(),
                start: seconds(audio.start) - before,
                duration: seconds(audio.duration) + before + after,
                volume: shift_keys(&audio.volume, before),
                fade_in: if before > 0.0 {
                    0.0
                } else {
                    seconds(audio.fade_in)
                },
                fade_out: if after > 0.0 {
                    0.0
                } else {
                    seconds(audio.fade_out)
                },
                crossfade_in: before * 2.0,
                crossfade_out: after * 2.0,
                gain: track.volume,
                pan: track.pan,
                mono,
                sound: audio.sound.map(|value| shift_keys(value, before)),
                duck: audio
                    .duck
                    .filter(|amount| *amount < 0.0)
                    .map(|amount| Duck {
                        amount,
                        fade: audio.duck_fade.unwrap_or(DEFAULT_DUCK_FADE_SECONDS),
                    }),
                timing: Timing {
                    path: decoded.path,
                    speech: decoded.speech,
                    mix,
                    source_in: decoded.source_in,
                    schedule: schedule_of(project, audio),
                    origin: seconds(audio.start),
                    range: (-before, seconds(audio.duration) + after),
                },
            });
        }
        declick(&mut lane);
        sources.append(&mut lane);
    }
    sources
}

fn bounds(window: Option<Window>) -> (f64, f64) {
    window.map_or((0.0, f64::INFINITY), |window| {
        (window.start, window.start + window.duration)
    })
}

fn overlaps(source: &AudioSource, (from, to): (f64, f64)) -> bool {
    source.start + source.duration > from && source.start < to
}

fn dialogue(sources: &[AudioSource], (start, end): (f64, f64)) -> Vec<(f64, f64)> {
    let Some(release) = sources
        .iter()
        .filter(|source| overlaps(source, (start, end)))
        .filter_map(|source| source.duck)
        .map(|duck| duck.fade)
        .reduce(f64::max)
    else {
        return Vec::new();
    };
    let lead = release * (1.0 + DUCK_LOOKAHEAD_SHARE);
    let cell = |time: f64| (time.max(0.0) / DUCK_GRID_SECONDS).round() as usize;
    let last = sources
        .iter()
        .map(|source| source.start + source.duration)
        .fold(0.0, f64::max);
    let mut active = vec![false; cell(last) + 1];
    let reach = cell(lead) + 1;
    let until = end + lead;
    let mut waiting: Vec<&AudioSource> = sources
        .iter()
        .filter(|source| source.duck.is_none())
        .collect();
    let mut first = cell(start - release).min(active.len());
    loop {
        let earliest = first.saturating_sub(reach);
        let (near, far): (Vec<_>, Vec<_>) = waiting
            .into_iter()
            .partition(|source| overlaps(source, (earliest as f64 * DUCK_GRID_SECONDS, until)));
        waiting = far;
        for source in near {
            let Some(segments) = speech::segments(&source.timing.speech).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let (from, to) = (cell(source.start), cell(source.start + source.duration));
            for (index, speaking) in active.iter_mut().enumerate().take(to).skip(from) {
                let at = source.timing.source_at(index as f64 * DUCK_GRID_SECONDS);
                let next = segments.partition_point(|(start, _)| *start <= at);
                *speaking |= next > 0 && at < segments[next - 1].1;
            }
        }
        match active[earliest..first]
            .iter()
            .position(|speaking| *speaking)
        {
            Some(offset) => first = earliest + offset,
            None => break,
        }
    }
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for (index, _) in active.iter().enumerate().filter(|(_, active)| **active) {
        let (start, end) = (
            index as f64 * DUCK_GRID_SECONDS,
            (index + 1) as f64 * DUCK_GRID_SECONDS,
        );
        match spans.last_mut() {
            Some(last) if last.1 >= start - DUCK_GRID_SECONDS / 2.0 => last.1 = end,
            _ => spans.push((start, end)),
        }
    }
    spans
}

fn duck_curve(spans: &[(f64, f64)], duck: Duck) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    let (mut time, mut depth) = (0.0, 0.0);
    for &(start, end) in spans {
        let start = (start - duck.lookahead()).max(time);
        if depth > 0.0 {
            let silent = time + depth * duck.fade;
            if silent <= start {
                points.push((silent, 0.0));
                depth = 0.0;
            } else {
                depth -= (start - time) / duck.fade;
            }
        }
        points.push((start, depth));
        let full = start + (1.0 - depth) * duck.attack();
        if full <= end {
            points.push((full, 1.0));
            depth = 1.0;
        } else {
            depth += (end - start) / duck.attack();
        }
        points.push((end, depth));
        time = end;
    }
    if depth > 0.0 {
        points.push((time + depth * duck.fade, 0.0));
    }
    points
}

fn depth_at(curve: &[(f64, f64)], time: f64) -> f64 {
    let next = curve.partition_point(|(at, _)| *at <= time);
    match (
        next.checked_sub(1).map(|index| curve[index]),
        curve.get(next).copied(),
    ) {
        (Some((x0, y0)), Some((x1, y1))) if x1 > x0 => y0 + (time - x0) * (y1 - y0) / (x1 - x0),
        (Some((_, y0)), _) => y0,
        _ => 0.0,
    }
}

type Piece = (f64, f64, f64, f64);

fn piecewise(pieces: &[Piece], time: &str, leaf: &dyn Fn(Piece, &str) -> String) -> String {
    if let [piece] = *pieces {
        return leaf(piece, time);
    }
    let (left, right) = pieces.split_at(pieces.len() / 2);
    format!(
        "if(lt({},{:.6}),{},{})",
        time,
        right[0].0,
        piecewise(left, "ld(0)", leaf),
        piecewise(right, "ld(0)", leaf)
    )
}

fn pieces_of(points: impl IntoIterator<Item = (f64, f64)>) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut previous: Option<(f64, f64)> = None;
    for (x, y) in points {
        if let Some((x0, y0)) = previous.filter(|(x0, _)| x > *x0) {
            pieces.push((x0, y0, x, y));
        }
        previous = Some((x, y));
    }
    pieces
}

fn duck_filter(curve: &[(f64, f64)], amount: f64, from: f64, to: f64) -> Option<String> {
    let pieces: Vec<Piece> = pieces_of(
        std::iter::once((f64::NEG_INFINITY, 0.0))
            .chain(curve.iter().copied())
            .chain([(f64::INFINITY, 0.0)]),
    )
    .into_iter()
    .filter(|(x0, _, x1, _)| *x1 > from && *x0 < to)
    .collect();
    if pieces.iter().all(|piece| piece.1 == 0.0 && piece.3 == 0.0) {
        return None;
    }
    let time = format!("st(0,n/{}+{:.9})", SAMPLE_RATE, from);
    let scale = amount * std::f64::consts::LN_10 / 20.0;
    let gain = piecewise(&pieces, &time, &|(x0, y0, x1, y1), time| {
        if y0 == y1 {
            return format!("{:.9}", (scale * y0).exp());
        }
        let slope = scale * (y1 - y0) / (x1 - x0);
        format!("exp({:.9}+{:.9}*({}-{:.6}))", scale * y0, slope, time, x0)
    });
    Some(format!("aeval=exprs='val(ch)*({})':c=same", gain))
}

fn played(project: &VideoProject, audio: &AudioItem) -> Option<Decoded> {
    let (path, kind) = project.media_path(&audio.media)?;
    source_of(
        path,
        kind,
        audio.reverse,
        audio.source_in,
        separation_of(&audio.sound),
    )
}

fn schedule_of(project: &VideoProject, audio: &AudioItem) -> Schedule {
    Schedule::new(audio.pace(), audio.duration, project.settings.fps)
}

fn crossfade_overlap(project: &VideoProject, from: &AudioItem, to: &AudioItem) -> f64 {
    let frame = TICKS_PER_SECOND as f64 / project.fps();
    if to.crossfade <= 0 || ((from.start + from.duration - to.start) as f64).abs() > frame / 2.0 {
        return 0.0;
    }
    let tail = played(project, from)
        .and_then(|decoded| {
            let (path, start) = (decoded.path, decoded.source_in);
            let info = ffmpeg::probe(&path).ok()?;
            let schedule = schedule_of(project, from);
            let end = seconds(from.duration);
            Some((info.duration - start - schedule.source_at(end)) / schedule.speed_at(end))
        })
        .unwrap_or(0.0);
    let head = played(project, to).map_or(0.0, |decoded| {
        decoded.source_in / schedule_of(project, to).speed_at(0.0)
    });
    (seconds(to.crossfade) / 2.0).min(tail).min(head).max(0.0)
}

pub fn cached_once(path: PathBuf, create: impl FnOnce(&Path) -> bool) -> Option<PathBuf> {
    let slot = Arc::clone(
        CREATING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(path.clone())
            .or_default(),
    );
    let ready = *slot.get_or_init(|| path.is_file() || create(&path));
    let mut creating = CREATING.lock().unwrap_or_else(PoisonError::into_inner);
    if creating
        .get(&path)
        .is_some_and(|current| Arc::ptr_eq(current, &slot))
    {
        creating.remove(&path);
    }
    ready.then(|| {
        mark_used(&path);
        path
    })
}

fn retimed_audio(
    source: &Path,
    mixed: bool,
    source_in: f64,
    schedule: &Schedule,
    (from, to): (f64, f64),
) -> Option<PathBuf> {
    let app = crate::render::gpu::context::app_handle()?;
    let sample = |seconds: f64| (seconds * SAMPLE_RATE as f64).round() as i64;
    let key = hash_of((
        RETIMED_AUDIO_VERSION,
        fingerprint(source).ok()?,
        mixed,
        sample(source_in),
        sample(from),
        sample(to),
        schedule,
    ));
    let path = cache_file(app, RETIMED_AUDIO_DIR, &format!("{:016x}", key), "wav").ok()?;
    cached_once(path, |path| {
        write_retimed(path, source, mixed, source_in, schedule, (from, to)).is_some()
    })
}

fn write_retimed(
    path: &Path,
    source: &Path,
    mixed: bool,
    source_in: f64,
    schedule: &Schedule,
    (from, to): (f64, f64),
) -> Option<()> {
    let start = (source_in + schedule.source_at(from) - retime::MARGIN_SECONDS).max(0.0);
    let end = source_in + schedule.source_at(to) + retime::MARGIN_SECONDS;
    let length = ((to - from) * SAMPLE_RATE as f64).round() as usize;
    let channels = if mixed {
        ffmpeg::probe(source).ok()?.audio_channels
    } else {
        CHANNELS
    };
    let layout = if mixed {
        format!("{}c", channels)
    } else {
        "stereo".to_string()
    };
    let samples = decode(
        source,
        SAMPLE_RATE,
        &layout,
        None,
        Some((start, end - start)),
    )
    .inspect_err(|e| log::warn!("Could not decode the audio of a speed ramp: {}", e))
    .ok()?;
    let stretched = retime::stretch(&samples, channels, length, |local| {
        source_in + schedule.source_at(from + local) - start
    });
    write_cache_file(
        path,
        &wav(channels, bytemuck::cast_slice(&stretched).to_vec()),
    )
    .inspect_err(|e| log::warn!("Could not save the audio of a speed ramp: {}", e))
    .ok()
}

fn shift_keys(value: &Animated, by: f64) -> Animated {
    let offset = ticks(by);
    Animated {
        value: value.value,
        keys: value
            .keys
            .iter()
            .map(|key| Keyframe {
                time: key.time + offset,
                ..*key
            })
            .collect(),
    }
}

fn volume_pieces(volume: &Animated) -> Vec<Piece> {
    let (Some(first), Some(last)) = (volume.keys.first(), volume.keys.last()) else {
        return vec![(f64::NEG_INFINITY, volume.value, f64::INFINITY, volume.value)];
    };
    let inner = volume.keys.windows(2).flat_map(|pair| {
        let (from, to) = (&pair[0], &pair[1]);
        let steps = match from.ease {
            Ease::Hold => vec![(seconds(to.time), from.value)],
            Ease::Linear if from.handle_out.is_none() && to.handle_in.is_none() => Vec::new(),
            _ => (1..EASED_VOLUME_STEPS)
                .map(|step| {
                    let time = from.time + (to.time - from.time) * step / EASED_VOLUME_STEPS;
                    (seconds(time), volume.at(time))
                })
                .collect(),
        };
        std::iter::once((seconds(from.time), from.value)).chain(steps)
    });
    pieces_of(
        std::iter::once((f64::NEG_INFINITY, first.value))
            .chain(inner)
            .chain([
                (seconds(last.time), last.value),
                (f64::INFINITY, last.value),
            ]),
    )
}

fn volume_expression(pieces: &[Piece], local: &str) -> String {
    let time = format!("st(0,{})", local);
    piecewise(pieces, &time, &|(x0, y0, x1, y1), time| {
        if y0 == y1 {
            return format!("{:.5}", y0);
        }
        format!(
            "{:.5}+{:.9}*({}-{:.6})",
            y0,
            (y1 - y0) / (x1 - x0),
            time,
            x0
        )
    })
}

fn ramps(source: &AudioSource, volume: &[Piece]) -> Vec<(f64, f64)> {
    let duration = source.duration;
    let opening = |length: f64| (0.0, length.min(duration));
    let closing = |length: f64| (duration - length.min(duration), duration);
    let jumps = volume
        .windows(2)
        .filter(|pair| pair[0].3 != pair[1].1)
        .map(|pair| (pair[1].0, pair[1].0))
        .filter(|(at, _)| (0.0..=duration).contains(at));
    let mut spans: Vec<(f64, f64)> = [
        opening(source.fade_in),
        opening(source.crossfade_in),
        closing(source.fade_out),
        closing(source.crossfade_out),
    ]
    .into_iter()
    .chain(
        volume
            .iter()
            .filter(|(_, y0, _, y1)| y0 != y1)
            .map(|(x0, _, x1, _)| (x0.max(0.0), x1.min(duration))),
    )
    .filter(|(from, to)| from < to)
    .chain(jumps)
    .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans
        .into_iter()
        .fold(Vec::new(), |mut merged, (from, to)| {
            match merged.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => merged.push((from, to)),
            }
            merged
        })
}

fn gain_filters(
    source: &AudioSource,
    volume: &[Piece],
    gain: &str,
    local_start: f64,
    lead: f64,
) -> Vec<String> {
    let level = format!("({})*{:.5}", gain, source.gain);
    let ramping = ramps(source, volume)
        .iter()
        .map(|(from, to)| {
            format!(
                "between(t,{:.6},{:.6})",
                from - lead - local_start,
                to - local_start
            )
        })
        .collect::<Vec<_>>()
        .join("+");
    if ramping.is_empty() {
        return vec![format!("volume=eval=frame:volume='{}'", level)];
    }
    vec![
        format!(
            "volume=eval=frame:volume='{}':enable='not({})'",
            level, ramping
        ),
        format!(
            "aeval=exprs='val(ch)*{}':c=same:enable='{}'",
            level, ramping
        ),
    ]
}

fn pan_gains(pan: f64, mono: bool) -> (f64, f64) {
    let pan = pan.clamp(-1.0, 1.0);
    if mono {
        let angle = (pan + 1.0) * FRAC_PI_4;
        (SQRT_2 * angle.cos(), SQRT_2 * angle.sin())
    } else {
        ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
    }
}

fn input_for(
    source: &AudioSource,
    window: Option<Window>,
    speech: &[(f64, f64)],
    index: usize,
) -> Option<Input> {
    let (window_start, window_end) = bounds(window);
    if !overlaps(source, (window_start, window_end)) {
        return None;
    }
    let (path, source_in, speed, mix) = source.timing.playable()?;
    let end = source.start + source.duration;
    let local_start = (window_start - source.start).max(0.0);
    let take = end.min(window_end) - source.start.max(window_start);
    let seek = source_in + local_start * speed;
    let local = format!("(t+{:.6})", local_start);
    let volume = volume_pieces(&source.volume);
    let mut gain = volume_expression(&volume, &local);
    if source.fade_in > 0.0 {
        gain = format!(
            "{}*clip({}/{:.6},0,1)",
            gain,
            local,
            source.fade_in.min(source.duration)
        );
    }
    if source.fade_out > 0.0 {
        gain = format!(
            "{}*clip(({:.6}-{})/{:.6},0,1)",
            gain,
            source.duration,
            local,
            source.fade_out.min(source.duration)
        );
    }
    if source.crossfade_in > 0.0 {
        gain = format!(
            "{}*sin(PI/2*clip({}/{:.6},0,1))",
            gain,
            local,
            source.crossfade_in.min(source.duration)
        );
    }
    if source.crossfade_out > 0.0 {
        gain = format!(
            "{}*sin(PI/2*clip(({:.6}-{})/{:.6},0,1))",
            gain,
            source.duration,
            local,
            source.crossfade_out.min(source.duration)
        );
    }
    let sound = &source.sound;
    let denoising = sound.denoise.reaches(|amount| amount > 0.0);
    let latency = if denoising {
        DENOISE_LATENCY_SAMPLES as f64 / SAMPLE_RATE as f64
    } else {
        0.0
    };
    let tempo = ffmpeg::atempo_filters(speed);
    let margin = if tempo.is_empty() {
        0.0
    } else {
        TEMPO_MARGIN_SECONDS
    };
    let mut filters = vec![
        format!("atrim=duration={:.6}", (take + latency) * speed + margin),
        "asetpts=PTS-STARTPTS".to_string(),
    ];
    filters.extend(mix.map(|mix| mix.filter(&format!("(t/{:.6}+{:.6})", speed, local_start))));
    if !tempo.is_empty() {
        filters.extend(tempo);
        filters.push(format!("atrim=duration={:.6}", take + latency));
    }
    filters.push(format!(
        "aformat=sample_rates={}:channel_layouts=stereo",
        SAMPLE_RATE
    ));
    let mut automation = Automation {
        tag: format!("s{}", index),
        from: local_start,
        to: local_start + take,
        commands: Vec::new(),
    };
    filters.extend(automation.equalizer(sound));
    if denoising {
        let start = DENOISE_LATENCY_SAMPLES as u64;
        let end = start + (take * SAMPLE_RATE as f64).round() as u64;
        filters.push(format!("apad=whole_len={}", end));
        filters.push(automation.filter("afftdn", "denoise", "", &sound.denoise, noise_reduction));
        filters.push(format!(
            "atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS",
            start, end
        ));
    }
    if sound.compress.reaches(|amount| amount > 0.0) {
        filters.push(automation.filter(
            "acompressor",
            "compress",
            "attack=10:release=200",
            &sound.compress,
            compression,
        ));
    }
    let from = source.start + local_start;
    filters.extend(
        source.duck.and_then(|duck| {
            duck_filter(&duck_curve(speech, duck), duck.amount, from, from + take)
        }),
    );
    filters.extend(gain_filters(
        source,
        &volume,
        &gain,
        local_start,
        RAMP_LEAD_SECONDS / speed.min(1.0),
    ));
    let delay = ((source.start - window_start).max(0.0) * 1000.0).round() as u64;
    filters.push(format!("adelay={}:all=1", delay));
    if source.pan != 0.0 {
        let (left, right) = pan_gains(source.pan, source.mono);
        filters.push(format!("pan=stereo|c0={:.4}*c0|c1={:.4}*c1", left, right));
    }
    Some(Input {
        seek,
        path,
        chain: filters.join(","),
        commands: automation.commands,
    })
}

pub struct MixGraph {
    pub inputs: Vec<(f64, PathBuf)>,
    pub filters: Vec<String>,
    commands: Vec<Command>,
    master: f64,
    limit: bool,
}

impl MixGraph {
    pub fn new(project: &VideoProject, window: Option<Window>) -> Self {
        let mut inputs = Vec::new();
        let mut chains = Vec::new();
        let mut commands = Vec::new();
        let sources = sources(project);
        let speech = dialogue(&sources, bounds(window));
        for source in sources {
            if let Some(input) = input_for(&source, window, &speech, inputs.len()) {
                inputs.push((input.seek, input.path));
                chains.push(input.chain);
                commands.extend(input.commands);
            }
        }
        Self {
            inputs,
            filters: chains,
            commands,
            master: project.master_volume.max(0.0),
            limit: false,
        }
    }

    pub fn normalized(self, gain: f64) -> Self {
        Self {
            master: self.master * gain,
            limit: true,
            ..self
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }

    fn mix(&self) -> String {
        let labels: String = (0..self.filters.len())
            .map(|index| format!("[a{}]", index))
            .collect();
        let master = if self.master == 1.0 {
            String::new()
        } else {
            format!(",volume={:.5}", self.master)
        };
        let limiter = if self.limit {
            format!(",{}", crate::video::loudness::limiter())
        } else {
            String::new()
        };
        format!(
            "{}amix=inputs={}:normalize=0:dropout_transition=0{}{},apad",
            labels,
            self.filters.len(),
            master,
            limiter
        )
    }

    pub fn open_libav(
        &self,
        sample_format: &str,
        sample_rate: u32,
        channel_layout: &str,
        frame_size: Option<u32>,
    ) -> Result<crate::video::libav::audio::AudioMix, String> {
        let inputs: Vec<crate::video::libav::audio::AudioInput> = self
            .inputs
            .iter()
            .map(|(seek, path)| crate::video::libav::audio::AudioInput { path, seek: *seek })
            .collect();
        let mut graph: Vec<String> = self
            .inputs
            .iter()
            .zip(&self.filters)
            .enumerate()
            .map(|(index, ((seek, _), chain))| {
                format!(
                    "[in{}]atrim=start={:.6},asetpts=PTS-STARTPTS,{}[a{}]",
                    index, seek, chain, index
                )
            })
            .collect();
        let resample = if sample_rate == SAMPLE_RATE {
            String::new()
        } else {
            format!(",aresample={}", sample_rate)
        };
        graph.push(format!(
            "{}{},aformat=sample_fmts={}:sample_rates={}:channel_layouts={}[out]",
            self.mix(),
            resample,
            sample_format,
            sample_rate,
            channel_layout
        ));
        crate::video::libav::audio::AudioMix::open(
            &inputs,
            &graph.join(";"),
            &self.commands,
            frame_size,
        )
    }
}

fn decode_bytes(
    path: &Path,
    sample_rate: u32,
    layout: &str,
    mix: Option<&str>,
    span: Option<(f64, f64)>,
) -> Result<Vec<u8>, String> {
    let (seek, trim) = span.map_or((0.0, String::new()), |(start, duration)| {
        (
            start,
            format!(
                "atrim=start={:.6}:duration={:.6},asetpts=PTS-STARTPTS,",
                start, duration
            ),
        )
    });
    let pick = mix.map_or(String::new(), |mix| format!("{},", mix));
    crate::video::libav::audio::AudioMix::open(
        &[crate::video::libav::audio::AudioInput { path, seek }],
        &format!(
            "[in0]{}{}aresample={},aformat=sample_fmts=flt:channel_layouts={}[out]",
            trim, pick, sample_rate, layout
        ),
        &[],
        None,
    )?
    .read_all()
}

fn decode(
    path: &Path,
    sample_rate: u32,
    layout: &str,
    mix: Option<&str>,
    span: Option<(f64, f64)>,
) -> Result<Vec<f32>, String> {
    Ok(samples(&decode_bytes(path, sample_rate, layout, mix, span)?).collect())
}

pub fn decode_mono(
    path: &Path,
    sample_rate: u32,
    channel: Option<usize>,
) -> Result<Vec<f32>, String> {
    let pick = channel.map(|channel| format!("pan=mono|c0=c{}", channel));
    decode(path, sample_rate, "mono", pick.as_deref(), None)
}

pub fn decode_tracks(
    path: &Path,
    sample_rate: u32,
    tracks: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    let count = tracks.len();
    let mix = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| format!("c{}={}", index, track))
        .collect::<Vec<_>>()
        .join("|");
    let samples = decode(
        path,
        sample_rate,
        &format!("{}c", count),
        Some(&format!("pan={}c|{}", count, mix)),
        None,
    )?;
    Ok((0..count)
        .map(|track| samples.iter().skip(track).step_by(count).copied().collect())
        .collect())
}

pub fn reversed_wav(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = decode_bytes(path, SAMPLE_RATE, "stereo", None, None)?;
    bytes
        .as_chunks_mut::<{ CHANNELS * BYTES_PER_SAMPLE }>()
        .0
        .reverse();
    Ok(wav(CHANNELS, bytes))
}

pub fn samples(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
    bytes
        .as_chunks::<BYTES_PER_SAMPLE>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes(*sample))
}

fn silence(duration: f64) -> Vec<u8> {
    vec![0; (duration * SAMPLE_RATE as f64).round() as usize * CHANNELS * BYTES_PER_SAMPLE]
}

fn wav_header(channels: usize, rate: u32, sample_bytes: usize, size: u64) -> Vec<u8> {
    let size = u32::try_from(size + 36).map_or(u32::MAX, |_| size as u32);
    let block = (channels * sample_bytes) as u16;
    let format = if sample_bytes == size_of::<i16>() {
        WAVE_FORMAT_PCM
    } else {
        WAVE_FORMAT_FLOAT
    };
    [
        b"RIFF".as_slice(),
        &size.saturating_add(36).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &format.to_le_bytes(),
        &(channels as u16).to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * block as u32).to_le_bytes(),
        &block.to_le_bytes(),
        &((sample_bytes * 8) as u16).to_le_bytes(),
        b"data",
        &size.to_le_bytes(),
    ]
    .concat()
}

fn wav(channels: usize, mut samples: Vec<u8>) -> Vec<u8> {
    let header = wav_header(
        channels,
        SAMPLE_RATE,
        BYTES_PER_SAMPLE,
        samples.len() as u64,
    );
    samples.splice(0..0, header);
    samples
}

pub struct WavWriter {
    file: BufWriter<File>,
    channels: usize,
    rate: u32,
    size: u64,
}

impl WavWriter {
    pub fn create(path: &Path, channels: usize, rate: u32) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut file = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
        file.write_all(&wav_header(channels, rate, size_of::<i16>(), 0))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            channels,
            rate,
            size: 0,
        })
    }

    pub fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let bytes: &[u8] = bytemuck::cast_slice(samples);
        self.size += bytes.len() as u64;
        self.file.write_all(bytes).map_err(|e| e.to_string())
    }

    pub fn finish(self) -> Result<(), String> {
        let mut file = self.file.into_inner().map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        file.write_all(&wav_header(
            self.channels,
            self.rate,
            size_of::<i16>(),
            self.size,
        ))
        .map_err(|e| e.to_string())
    }
}

fn nested_audio(project: &VideoProject, id: &str) -> Option<PathBuf> {
    let nested = project.sequence_audio(id)?;
    let mut sequences: Vec<_> = nested.sequences.iter().collect();
    sequences.sort_by_key(|(key, _)| key.as_str());
    let app = crate::render::gpu::context::app_handle()?;
    let key = hash_of(format!(
        "{:?}{:?}{:?}{:?}{}:{}",
        nested.media,
        nested.video_tracks,
        nested.audio_tracks,
        sequences,
        reverse::pending_audio(app, &nested),
        separation::pending(app, &nested)
    ));
    let path = cache_file(app, NESTED_AUDIO_DIR, &format!("{:016x}", key), "wav").ok()?;
    if path.is_file() {
        mark_used(&path);
        return Some(path);
    }
    if MixGraph::new(&nested, None).is_empty() {
        return None;
    }
    let duration = seconds(nested.end_ticks());
    let samples = render_chunk(
        &nested,
        Window {
            start: 0.0,
            duration,
        },
    )
    .inspect_err(|e| log::warn!("Could not mix a nested sequence: {}", e))
    .ok()?;
    write_cache_file(&path, &wav(CHANNELS, samples))
        .inspect_err(|e| log::warn!("Could not save a nested sequence mix: {}", e))
        .ok()?;
    Some(path)
}

pub fn render_chunk(project: &VideoProject, window: Window) -> Result<Vec<u8>, String> {
    let warmup = window.start.min(PREVIEW_WARMUP_SECONDS);
    let skip = silence(warmup).len();
    let mix = MixGraph::new(
        project,
        Some(Window {
            start: window.start - warmup,
            duration: window.duration + warmup,
        }),
    );
    let length = silence(window.duration + warmup).len();
    if mix.is_empty() {
        return Ok(silence(window.duration));
    }
    let mut bytes = Vec::with_capacity(length);
    mix.open_libav("flt", SAMPLE_RATE, "stereo", None)?
        .read_interleaved(&mut bytes, length)?;
    Ok(bytes.split_off(skip))
}

#[derive(Serialize)]
pub struct DuckCurve {
    id: String,
    points: Vec<(f64, f64)>,
}

#[tauri::command]
pub async fn video_duck_curves(
    revision: u64,
    app_handle: AppHandle,
) -> Result<Vec<DuckCurve>, String> {
    blocking(move || {
        let revision = app_handle.state::<VideoState>().revisions.get(revision)?;
        let sources = sources(&revision.project);
        let speech = dialogue(&sources, bounds(None));
        Ok(sources
            .iter()
            .filter_map(|source| Some((source, source.duck?)))
            .map(|(source, duck)| {
                let curve = duck_curve(&speech, duck);
                let (from, to) = (source.start, source.start + source.duration);
                let inside = curve.iter().filter(|(at, _)| *at > from && *at < to);
                DuckCurve {
                    id: source.id.clone(),
                    points: std::iter::once((from, depth_at(&curve, from)))
                        .chain(inside.copied())
                        .chain([(to, depth_at(&curve, to))])
                        .collect(),
                }
            })
            .collect())
    })
    .await?
}

fn item_loudness(project: &VideoProject, id: &str) -> Result<Option<f64>, String> {
    let Some((start, end)) = project.items().find(|item| item.id() == id).map(Item::span) else {
        return Ok(None);
    };
    let project = project.solo_audio(id);
    let window = Window {
        start: seconds(start),
        duration: seconds(end - start),
    };
    let mix = MixGraph::new(&project, Some(window));
    if mix.is_empty() {
        return Ok(None);
    }
    crate::video::loudness::integrated(&mix, window.duration, |_| Ok(()))
}

#[tauri::command]
pub async fn video_item_loudness(
    revision: u64,
    id: String,
    app_handle: AppHandle,
) -> Result<Option<f64>, String> {
    blocking(move || {
        let revision = app_handle.state::<VideoState>().revisions.get(revision)?;
        item_loudness(&revision.project, &id)
    })
    .await?
}

#[tauri::command]
pub async fn video_audio_chunk(
    revision: u64,
    start: f64,
    duration: f64,
    solo: Option<String>,
    app_handle: AppHandle,
) -> Result<Response, String> {
    blocking(move || {
        let revision = app_handle.state::<VideoState>().revisions.get(revision)?;
        let window = Window {
            start: start.max(0.0),
            duration: duration.clamp(0.05, 30.0),
        };
        let rendered = match solo {
            Some(id) => render_chunk(&revision.project.solo_audio(&id), window),
            None => render_chunk(&revision.project, window),
        };
        let bytes = rendered.unwrap_or_else(|e| {
            log::warn!("Could not mix the timeline audio: {}", e);
            silence(window.duration)
        });
        Ok(Response::new(bytes))
    })
    .await?
}
