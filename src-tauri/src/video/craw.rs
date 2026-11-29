//! Cinematic RAW Studio clips. Develop the decoder's lossless, in-memory
//! CinemaDNG frames through the same RAW pipeline used for stills.
use std::ffi::{CStr, c_char, c_void};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};

use image::{DynamicImage, imageops::FilterType};
use rayon::prelude::*;
use tempfile::NamedTempFile;

use crate::decode::raw_processing::develop_raw_image;
use crate::export::geometry::resize_unclamped;
use crate::video::ffmpeg::MediaInfo;
use crate::video::frames::FrameRange;
use crate::video::libav::path_cstring;

#[repr(C)]
#[derive(Default)]
struct ClipInfo {
    width: u32,
    height: u32,
    frames: u64,
    wav_bytes: u64,
    fps: f64,
}

unsafe extern "C" {
    fn rapidraw_craw_error() -> *const c_char;
    fn rapidraw_craw_open(path: *const c_char, info: *mut ClipInfo) -> *mut c_void;
    fn rapidraw_craw_close(clip: *mut c_void);
    fn rapidraw_craw_timestamps(clip: *const c_void, timestamps: *mut i64, count: usize);
    fn rapidraw_craw_frame(
        clip: *const c_void,
        index: usize,
        data: *mut *const u8,
        size: *mut usize,
    ) -> *mut c_void;
    fn rapidraw_craw_free_frame(frame: *mut c_void);
    fn rapidraw_craw_read_wav(
        clip: *const c_void,
        offset: u64,
        data: *mut u8,
        size: usize,
    ) -> usize;
}

fn decoder_error() -> String {
    // The bridge owns this thread-local NUL-terminated diagnostic.
    unsafe { CStr::from_ptr(rapidraw_craw_error()) }
        .to_string_lossy()
        .into_owned()
}

pub fn is_craw(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("craw"))
}

struct Clip {
    handle: NonNull<c_void>,
    info: ClipInfo,
}

// The native clip owns its mapping and has no thread-affine resources.
unsafe impl Send for Clip {}

impl Drop for Clip {
    fn drop(&mut self) {
        unsafe { rapidraw_craw_close(self.handle.as_ptr()) }
    }
}

struct Dng {
    handle: NonNull<c_void>,
    data: *const u8,
    size: usize,
}

impl Dng {
    fn bytes(&self) -> &[u8] {
        // The native vector owns these bytes until this Dng is dropped.
        unsafe { std::slice::from_raw_parts(self.data, self.size) }
    }
}

impl Drop for Dng {
    fn drop(&mut self) {
        unsafe { rapidraw_craw_free_frame(self.handle.as_ptr()) }
    }
}

impl Clip {
    fn open(path: &Path) -> Result<Self, String> {
        let name = path_cstring(path)?;
        let mut info = ClipInfo::default();
        let handle = NonNull::new(unsafe { rapidraw_craw_open(name.as_ptr(), &mut info) })
            .ok_or_else(decoder_error)?;
        let clip = Self { handle, info };
        let info = &clip.info;
        if info.frames == 0
            || info.width == 0
            || info.height == 0
            || !info.fps.is_finite()
            || !(0.001..=100_000.0).contains(&info.fps)
        {
            return Err(format!(
                "'{}' has invalid CRAW video metadata",
                path.display()
            ));
        }
        Ok(clip)
    }

    fn timeline(&self) -> Timeline {
        // The count comes from the native reader's size_t frame index.
        let count = self.info.frames as usize;
        let mut stamps = vec![0; count];
        unsafe { rapidraw_craw_timestamps(self.handle.as_ptr(), stamps.as_mut_ptr(), count) };
        Timeline::new(stamps, self.info.fps)
    }

    fn dng(&self, index: usize) -> Result<Dng, String> {
        let mut data = ptr::null();
        let mut size = 0;
        let handle = NonNull::new(unsafe {
            rapidraw_craw_frame(self.handle.as_ptr(), index, &mut data, &mut size)
        })
        .ok_or_else(decoder_error)?;
        Ok(Dng { handle, data, size })
    }
}

struct Timeline {
    times: Option<Vec<f64>>,
    count: usize,
    frame_tick: f64,
    duration: f64,
}

impl Timeline {
    fn new(stamps: Vec<i64>, fps: f64) -> Self {
        let count = stamps.len();
        let frame_tick = 1.0 / fps;
        let mut timeline = Self {
            times: None,
            count,
            frame_tick,
            duration: count as f64 * frame_tick,
        };
        if count < 2 || stamps.windows(2).any(|pair| pair[0] >= pair[1]) {
            return timeline;
        }
        let first = stamps[0] as i128;
        let times: Vec<_> = stamps
            .iter()
            .map(|&stamp| (stamp as i128 - first) as f64 * 1e-9)
            .collect();
        if times
            .iter()
            .enumerate()
            .any(|(index, &time)| (time - index as f64 * frame_tick).abs() > frame_tick * 0.25)
        {
            timeline.duration = times[count - 1] + frame_tick;
            timeline.times = Some(times);
        }
        timeline
    }

    fn frame_at(&self, time: f64) -> Option<(usize, f64)> {
        if time >= self.duration {
            return None;
        }
        if let Some(times) = &self.times {
            let index = times
                .partition_point(|&pts| pts <= time + 1e-9)
                .saturating_sub(1);
            return Some((index, times[index]));
        }
        let index = ((time / self.frame_tick).round() as usize).min(self.count - 1);
        Some((index, index as f64 * self.frame_tick))
    }
}

pub fn probe(path: &Path) -> Result<MediaInfo, String> {
    let clip = Clip::open(path)?;
    let info = &clip.info;
    let has_audio = info.wav_bytes > 0;
    let timeline = clip.timeline();
    Ok(MediaInfo {
        duration: timeline.duration,
        fps: info.fps,
        variable_frame_rate: timeline.times.is_some(),
        codec: Some("craw".to_string()),
        has_audio,
        audio_codec: has_audio.then(|| "pcm".to_string()),
        is_still: false,
        ..MediaInfo::still(info.width, info.height, true)
    })
}

pub fn as_shot(path: &Path) -> Option<crate::decode::as_shot::AsShot> {
    let clip = Clip::open(path).ok()?;
    let dng = clip.dng(0).ok()?;
    crate::decode::raw_processing::read_as_shot(dng.bytes())
}

pub enum AudioFile {
    Cached(PathBuf),
    Temporary(NamedTempFile),
}

impl AudioFile {
    pub fn path(&self) -> &Path {
        match self {
            Self::Cached(path) => path,
            Self::Temporary(file) => file.path(),
        }
    }
}

pub fn audio_file(path: &Path) -> Result<AudioFile, String> {
    let cached = crate::render::gpu::context::app_handle().and_then(|app| {
        let key = super::proxy::fingerprint(path).ok()?;
        super::proxy::cache_file(app, "craw-audio", &key, "wav").ok()
    });
    if let Some(cached) = &cached
        && cached.is_file()
    {
        crate::app::storage::mark_used(cached);
        return Ok(AudioFile::Cached(cached.clone()));
    }
    let clip = Clip::open(path)?;
    if clip.info.wav_bytes == 0 {
        return Err(format!("'{}' has no audio stream", path.display()));
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("craw-audio-").suffix(".tmp");
    let mut wav = if let Some(parent) = cached.as_deref().and_then(Path::parent) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        builder.tempfile_in(parent)
    } else {
        builder.tempfile()
    }
    .map_err(|e| e.to_string())?;
    let mut buffer = vec![0; 64 * 1024];
    let mut offset = 0;
    while offset < clip.info.wav_bytes {
        let length = unsafe {
            rapidraw_craw_read_wav(
                clip.handle.as_ptr(),
                offset,
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        if length == 0 {
            return Err(format!("Could not read audio from '{}'", path.display()));
        }
        wav.write_all(&buffer[..length])
            .map_err(|e| e.to_string())?;
        offset += length as u64;
    }
    wav.flush().map_err(|e| e.to_string())?;
    let Some(cached) = cached else {
        return Ok(AudioFile::Temporary(wav));
    };
    match wav.persist_noclobber(&cached) {
        Ok(_) => crate::app::storage::record_video_cache_write(offset),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    crate::app::storage::mark_used(&cached);
    Ok(AudioFile::Cached(cached))
}

pub struct Reader {
    clip: Clip,
    timeline: Timeline,
    origin: f64,
    step: f64,
    next: u64,
    remaining: u64,
    size: Option<(u32, u32)>,
    apply_gain_maps: bool,
    remove_hot_pixels: bool,
    time: Option<f64>,
}

impl Reader {
    pub fn open(path: &Path, range: &FrameRange, origin: f64) -> Result<Self, String> {
        let clip = Clip::open(path)?;
        let step = range.speed / range.fps.unwrap_or(clip.info.fps);
        if !step.is_finite() || step <= 0.0 || !range.start.is_finite() || !origin.is_finite() {
            return Err("Invalid CRAW frame range".to_string());
        }
        let origin = origin.min(range.start);
        let next = ((range.start - origin) / step).round() as u64;
        let settings = crate::render::gpu::context::app_handle()
            .and_then(|app| crate::app::settings::load_settings(app.clone()).ok())
            .unwrap_or_default();
        Ok(Self {
            timeline: clip.timeline(),
            clip,
            origin,
            step,
            next,
            remaining: range.frames.unwrap_or(u64::MAX),
            size: range.size,
            apply_gain_maps: settings.apply_dng_gain_maps.unwrap_or(true),
            remove_hot_pixels: settings.remove_hot_pixels.unwrap_or(true),
            time: None,
        })
    }

    fn advance(&mut self) -> Option<usize> {
        if self.remaining == 0 {
            return None;
        }
        let position = self.origin + self.next as f64 * self.step;
        let (index, time) = self.timeline.frame_at(position)?;
        self.time = Some(time);
        self.next = self.next.saturating_add(1);
        self.remaining -= 1;
        Some(index)
    }

    pub fn skip(&mut self) -> bool {
        self.advance().is_some()
    }

    pub fn source_time(&self) -> Option<f64> {
        self.time
    }

    pub fn source_tick(&self) -> f64 {
        self.timeline.frame_tick
    }

    pub fn read(&mut self) -> Result<Option<DynamicImage>, String> {
        let Some(index) = self.advance() else {
            return Ok(None);
        };
        let dng = self.clip.dng(index)?;
        let (image, _) = develop_raw_image(
            dng.bytes(),
            false,
            2.5,
            "default".to_owned(),
            0.0,
            self.remove_hot_pixels,
            self.apply_gain_maps,
            false,
            None,
        )
        .map_err(|e| format!("Could not develop CRAW frame {index}: {e}"))?;
        Ok(Some(match self.size {
            Some((width, height)) if (width, height) != (image.width(), image.height()) => {
                resize_unclamped(image, |image| {
                    image.resize_exact(width, height, FilterType::Triangle)
                })
            }
            _ => image,
        }))
    }
}

pub fn encode_display(image: &mut DynamicImage) {
    if let DynamicImage::ImageRgb32F(rgb) = image {
        let transfer = crate::render::color_space::srgb_transfer();
        rgb.par_iter_mut()
            .for_each(|value| *value = transfer.encode(value.max(0.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::Timeline;

    #[test]
    fn timeline_keeps_timestamp_gaps() {
        let timeline = Timeline::new(vec![1_000_000_000, 1_040_000_000, 1_120_000_000], 25.0);
        assert!(timeline.times.is_some());
        assert_eq!(timeline.frame_at(0.08).map(|frame| frame.0), Some(1));
        assert_eq!(timeline.frame_at(0.12).map(|frame| frame.0), Some(2));
        assert!(timeline.frame_at(0.17).is_none());
    }

    #[test]
    fn timeline_uses_nominal_rate_for_duplicate_timestamps() {
        let timeline = Timeline::new(vec![10, 10, 10], 25.0);
        assert!(timeline.times.is_none());
        assert_eq!(timeline.frame_at(0.04), Some((1, 0.04)));
    }
}
