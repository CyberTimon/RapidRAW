use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use tauri::AppHandle;

use crate::ai::models::{
    get_or_download_stems_model, get_or_download_voice_model, gpu_acceleration_enabled,
};
use crate::ai::separation::{
    STEM_COUNT, STEM_SEGMENT, STEMS_RATE, StemModel, VOICE_RATE, VoiceChannel, VoiceModel,
};
use crate::app::storage::mark_used;
use crate::library::sidecars::parse_virtual_path;
use crate::video::audio::{WavWriter, cached_once, decode_tracks, samples};
use crate::video::blocking;
use crate::video::ffmpeg::{self, MediaInfo};
use crate::video::jobs::{CacheTask, CachedJob, JobContext, prepare_audio};
use crate::video::libav::audio::{AudioInput, AudioMix};
use crate::video::model::{Item, MediaKind, SeparationModel, VideoProject};
use crate::video::proxy::{cache_file, write_atomically};
use crate::video::stabilization::{AnalysisState, job_state};

const VOICE_JOB: CachedJob = CachedJob {
    kind: "voice",
    dir: "voice-dfn3-s16",
    extension: "wav",
};
const INSTRUMENTS_JOB: CachedJob = CachedJob {
    kind: "instruments",
    dir: "stems-htdemucs4-s16",
    extension: "wav",
};
pub const KINDS: [&str; 2] = [VOICE_JOB.kind, INSTRUMENTS_JOB.kind];
const MODELS: [SeparationModel; 2] = [SeparationModel::Voice, SeparationModel::Instruments];
const REVERSED_DIR: &str = "reversed-stems";
const WAV_HEADER_BYTES: u64 = 44;
const BLOCK_FRAMES: usize = 1 << 16;
const STEM_STRIDE: usize = STEM_SEGMENT * 3 / 4;
const RESIDUAL_STEM: usize = 2;
const MIN_STD: f64 = 1e-5;
const CANCELLED: &str = "Separation cancelled";
pub const STEM_GAIN: f64 = 4.0;

impl SeparationModel {
    pub fn channels(self, media: usize) -> usize {
        match self {
            Self::Voice if media == 1 => 1,
            _ => 2,
        }
    }

    pub fn stems(self) -> usize {
        match self {
            Self::Voice => 2,
            Self::Instruments => STEM_COUNT,
        }
    }

    pub fn tag(self) -> &'static str {
        self.job().dir
    }

    fn job(self) -> &'static CachedJob {
        match self {
            Self::Voice => &VOICE_JOB,
            Self::Instruments => &INSTRUMENTS_JOB,
        }
    }

    fn task(self) -> CacheTask {
        match self {
            Self::Voice => separate_voice,
            Self::Instruments => separate_instruments,
        }
    }
}

fn model_dir(model: SeparationModel, job: &JobContext) -> Result<PathBuf, String> {
    let app = crate::render::gpu::context::app_handle().ok_or("The app is not ready")?;
    let cancelled = || job.is_cancelled();
    let dir = match model {
        SeparationModel::Voice => {
            tauri::async_runtime::block_on(get_or_download_voice_model(app, &cancelled))
        }
        SeparationModel::Instruments => {
            tauri::async_runtime::block_on(get_or_download_stems_model(app, &cancelled))
        }
    };
    dir.map_err(|e| format!("Could not download the separation model: {}", e))
}

fn decoder(source: &Path, rate: u32, channels: usize) -> Result<AudioMix, String> {
    AudioMix::open(
        &[AudioInput {
            path: source,
            seek: 0.0,
        }],
        &format!(
            "[in0]aresample={}:async=1:first_pts=0,aformat=sample_fmts=flt:channel_layouts={}[out]",
            rate,
            if channels == 1 { "mono" } else { "stereo" }
        ),
        &[],
        Some(BLOCK_FRAMES as u32),
    )
}

fn quantize(samples: &[f32]) -> Vec<i16> {
    let scale = (-(i16::MIN as f64) / STEM_GAIN) as f32;
    samples
        .iter()
        .map(|sample| {
            (sample * scale)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16
        })
        .collect()
}

fn read_block(
    audio: &mut AudioMix,
    channels: usize,
    bytes: &mut Vec<u8>,
) -> Result<(Vec<f32>, bool), String> {
    bytes.clear();
    let wanted = BLOCK_FRAMES * channels * size_of::<f32>();
    let read = audio.read_interleaved(bytes, wanted)?;
    Ok((samples(&bytes[..read]).collect(), read < wanted))
}

fn separate_voice(
    source: &Path,
    info: &MediaInfo,
    target: &Path,
    job: &JobContext,
) -> Result<(), String> {
    let mut model = VoiceModel::load(&model_dir(SeparationModel::Voice, job)?)
        .map_err(|e| format!("Could not load the voice model: {}", e))?;
    let channels = SeparationModel::Voice.channels(info.audio_channels);
    let total = (info.duration * VOICE_RATE as f64).max(1.0);
    write_atomically(target, |temp| {
        let mut writer = WavWriter::create(temp, channels * 2, VOICE_RATE)?;
        let mut audio = decoder(source, VOICE_RATE, channels)?;
        let mut states: Vec<VoiceChannel> =
            (0..channels).map(|_| VoiceChannel::default()).collect();
        let mut inputs = vec![Vec::new(); channels];
        let mut voices = vec![Vec::new(); channels];
        let (mut bytes, mut read) = (Vec::new(), 0);
        loop {
            if job.is_cancelled() {
                return Err(CANCELLED.to_string());
            }
            let (block, ended) = read_block(&mut audio, channels, &mut bytes)?;
            read += block.len() / channels;
            for (channel, state) in states.iter_mut().enumerate() {
                let signal: Vec<f32> = block
                    .iter()
                    .skip(channel)
                    .step_by(channels)
                    .copied()
                    .collect();
                inputs[channel].extend_from_slice(&signal);
                state
                    .push(&mut model, &signal, &mut voices[channel])
                    .map_err(|e| e.to_string())?;
                if ended {
                    state
                        .finish(&mut model, &mut voices[channel])
                        .map_err(|e| e.to_string())?;
                }
            }
            let ready = voices
                .iter()
                .zip(&inputs)
                .map(|(voice, input)| voice.len().min(input.len()))
                .min()
                .unwrap_or(0);
            let mut frames = Vec::with_capacity(ready * channels * 2);
            for index in 0..ready {
                frames.extend(voices.iter().map(|voice| voice[index]));
                frames.extend(
                    inputs
                        .iter()
                        .zip(&voices)
                        .map(|(input, voice)| input[index] - voice[index]),
                );
            }
            writer.write(&quantize(&frames))?;
            for (input, voice) in inputs.iter_mut().zip(&mut voices) {
                input.drain(..ready);
                voice.drain(..ready);
            }
            job.progress((read as f64 / total) as f32);
            if ended {
                return writer.finish();
            }
        }
    })
}

fn track_moments(source: &Path, job: &JobContext) -> Result<(f64, f64), String> {
    let mut audio = decoder(source, STEMS_RATE, 2)?;
    let (mut sum, mut squares, mut count) = (0f64, 0f64, 0f64);
    let mut bytes = Vec::new();
    loop {
        if job.is_cancelled() {
            return Err(CANCELLED.to_string());
        }
        let (block, ended) = read_block(&mut audio, 2, &mut bytes)?;
        for frame in block.as_chunks::<2>().0 {
            let mono = (frame[0] as f64 + frame[1] as f64) / 2.0;
            sum += mono;
            squares += mono * mono;
            count += 1.0;
        }
        if ended {
            break;
        }
    }
    let mean = sum / count.max(1.0);
    let variance = (squares - count * mean * mean) / (count - 1.0).max(1.0);
    Ok((mean, variance.max(0.0).sqrt().max(MIN_STD)))
}

fn separate_instruments(
    source: &Path,
    info: &MediaInfo,
    target: &Path,
    job: &JobContext,
) -> Result<(), String> {
    let use_gpu = crate::render::gpu::context::app_handle().is_some_and(gpu_acceleration_enabled);
    let mut model = StemModel::load(&model_dir(SeparationModel::Instruments, job)?, use_gpu)
        .map_err(|e| format!("Could not load the instrument model: {}", e))?;
    let (mean, std) = track_moments(source, job)?;
    let half = STEM_SEGMENT / 2;
    let weight: Vec<f32> = (0..STEM_SEGMENT)
        .map(|index| {
            (if index < half {
                index + 1
            } else {
                STEM_SEGMENT - index
            }) as f32
                / half as f32
        })
        .collect();
    let segments = (info.duration * STEMS_RATE as f64 / STEM_STRIDE as f64)
        .ceil()
        .max(1.0);
    write_atomically(target, |temp| {
        let mut writer = WavWriter::create(temp, STEM_COUNT * 2, STEMS_RATE)?;
        let mut audio = decoder(source, STEMS_RATE, 2)?;
        let mut input: [Vec<f32>; 2] = Default::default();
        let mut sums = vec![vec![0f32; STEM_SEGMENT]; STEM_COUNT * 2];
        let mut weights = vec![0f32; STEM_SEGMENT];
        let (mut bytes, mut ended, mut done) = (Vec::new(), false, 0.0);
        loop {
            while !ended && input[0].len() < STEM_SEGMENT {
                if job.is_cancelled() {
                    return Err(CANCELLED.to_string());
                }
                let (block, end) = read_block(&mut audio, 2, &mut bytes)?;
                for frame in block.as_chunks::<2>().0 {
                    for (channel, sample) in input.iter_mut().zip(frame) {
                        channel.push(*sample);
                    }
                }
                ended = end;
            }
            let available = input[0].len();
            if available == 0 {
                return writer.finish();
            }
            let segment = input.each_ref().map(|channel| {
                let mut padded: Vec<f32> = channel[..available.min(STEM_SEGMENT)]
                    .iter()
                    .map(|sample| ((*sample as f64 - mean) / std) as f32)
                    .collect();
                padded.resize(STEM_SEGMENT, 0.0);
                padded
            });
            let stems = model
                .separate([&segment[0], &segment[1]])
                .map_err(|e| format!("Instrument separation failed: {}", e))?;
            for (sum, stem) in sums.iter_mut().zip(stems.as_chunks::<STEM_SEGMENT>().0) {
                for ((total, value), weight) in sum.iter_mut().zip(stem).zip(&weight) {
                    *total += value * weight;
                }
            }
            for (total, weight) in weights.iter_mut().zip(&weight) {
                *total += weight;
            }
            let last = ended && available <= STEM_STRIDE;
            let finished = if last { available } else { STEM_STRIDE };
            let mut frames = Vec::with_capacity(finished * STEM_COUNT * 2);
            for index in 0..finished {
                let start = frames.len();
                frames
                    .extend(sums.iter().map(|sum| {
                        (sum[index] as f64 / weights[index] as f64 * std + mean) as f32
                    }));
                for (channel, samples) in input.iter().enumerate() {
                    let separated: f32 = (0..STEM_COUNT)
                        .filter(|stem| *stem != RESIDUAL_STEM)
                        .map(|stem| frames[start + stem * 2 + channel])
                        .sum();
                    frames[start + RESIDUAL_STEM * 2 + channel] = samples[index] - separated;
                }
            }
            writer.write(&quantize(&frames))?;
            if last {
                return writer.finish();
            }
            for channel in &mut input {
                channel.drain(..STEM_STRIDE);
            }
            for sum in sums.iter_mut().chain([&mut weights]) {
                sum.drain(..STEM_STRIDE);
                sum.resize(STEM_SEGMENT, 0.0);
            }
            done += 1.0;
            job.progress((done / segments) as f32);
        }
    })
}

fn reverse_stems(source: &Path, target: &Path) -> Result<(), String> {
    let mut file = File::open(source).map_err(|e| e.to_string())?;
    let mut header = [0u8; WAV_HEADER_BYTES as usize];
    file.read_exact(&mut header).map_err(|e| e.to_string())?;
    let channels = u16::from_le_bytes([header[22], header[23]]) as usize;
    let rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
    let frame = (channels * size_of::<i16>()) as u64;
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let mut end = (length - WAV_HEADER_BYTES) / frame;
    let mut writer = WavWriter::create(target, channels, rate)?;
    let mut bytes = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(BLOCK_FRAMES as u64);
        file.seek(SeekFrom::Start(WAV_HEADER_BYTES + start * frame))
            .map_err(|e| e.to_string())?;
        bytes.resize(((end - start) * frame) as usize, 0);
        file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        let block: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes(*sample))
            .collect();
        let reversed: Vec<i16> = block
            .chunks_exact(channels)
            .rev()
            .flatten()
            .copied()
            .collect();
        writer.write(&reversed)?;
        end = start;
    }
    writer.finish()
}

pub fn separated(app: &AppHandle, source: &Path, model: SeparationModel) -> Option<PathBuf> {
    let path = model.job().file_for(app, source)?;
    path.is_file().then(|| {
        mark_used(&path);
        path
    })
}

pub fn decode_stems(
    app: &AppHandle,
    source: &Path,
    model: SeparationModel,
    channel: Option<usize>,
    rate: u32,
) -> Result<Vec<Vec<f32>>, String> {
    let stems = separated(app, source, model).ok_or("The audio is not separated yet")?;
    let width = model.channels(ffmpeg::probe(source)?.audio_channels);
    let tracks: Vec<String> = (0..model.stems())
        .map(|stem| match channel.filter(|channel| *channel < width) {
            Some(channel) => format!("c{}", stem * width + channel),
            None => (0..width)
                .map(|output| format!("{:.6}*c{}", 1.0 / width as f64, stem * width + output))
                .collect::<Vec<_>>()
                .join("+"),
        })
        .collect();
    decode_tracks(&stems, rate, &tracks)
}

pub fn reversed(app: &AppHandle, model: SeparationModel, stems: &Path) -> Option<PathBuf> {
    let key = format!("{}-{}", model.tag(), stems.file_stem()?.to_str()?);
    let target = cache_file(app, REVERSED_DIR, &key, "wav").ok()?;
    cached_once(target, |path| {
        write_atomically(path, |temp| reverse_stems(stems, temp))
            .inspect_err(|e| log::warn!("Could not reverse the separated audio: {}", e))
            .is_ok()
    })
}

fn separated_sources(project: &VideoProject, model: SeparationModel) -> Vec<String> {
    let mut paths: Vec<String> = project
        .items()
        .filter_map(|item| match item {
            Item::Clip(clip) if !clip.freeze && !clip.muted => Some((&clip.media, &clip.sound)),
            Item::Audio(audio) if !audio.muted => Some((&audio.media, &audio.sound)),
            _ => None,
        })
        .filter(|(_, sound)| {
            sound
                .separation
                .as_ref()
                .is_some_and(|separation| separation.model == model)
        })
        .filter_map(|(media, _)| project.media_path(media))
        .filter(|(_, kind)| matches!(kind, MediaKind::Video | MediaKind::Audio))
        .map(|(path, _)| path.to_string())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

pub fn pending(app: &AppHandle, project: &VideoProject) -> usize {
    MODELS
        .iter()
        .map(|model| {
            separated_sources(project, *model)
                .iter()
                .filter(|path| separated(app, &parse_virtual_path(path).0, *model).is_none())
                .count()
        })
        .sum()
}

fn submit(app: &AppHandle, paths: &[String], model: SeparationModel) -> Result<(), String> {
    model.job().submit(app, paths, prepare_audio, model.task())
}

pub fn ensure(app: &AppHandle, project: &VideoProject, cancel: &AtomicBool) -> Result<(), String> {
    let work = MODELS.map(|model| (model, separated_sources(project, model)));
    for (model, paths) in &work {
        submit(app, paths, *model)?;
    }
    for (model, paths) in work {
        model
            .job()
            .wait(app, paths, cancel, "The audio could not be separated")?;
    }
    Ok(())
}

#[tauri::command]
pub async fn video_separate(
    paths: Vec<String>,
    model: SeparationModel,
    app_handle: AppHandle,
) -> Result<(), String> {
    blocking(move || submit(&app_handle, &paths, model)).await?
}

#[tauri::command]
pub async fn video_separation_status(
    paths: Vec<String>,
    model: SeparationModel,
    app_handle: AppHandle,
) -> Result<HashMap<String, AnalysisState>, String> {
    blocking(move || model.job().states(&app_handle, paths, job_state)).await
}
