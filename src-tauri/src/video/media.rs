use std::path::Path;

use crate::video::ffmpeg::MediaInfo;
use crate::video::libav::video::{Demand, DeviceScale, FrameShape, Grid, VideoPipe, VideoSpec};
use crate::video::vision::GrayFrame;

const MIN_ANALYSIS_SIDE: u32 = 16;
const DEVICE_OVERSCAN: u32 = 2;

pub fn even_fit(size: (u32, u32), longest: u32, minimum: u32) -> (u32, u32) {
    let scale = (longest as f64 / size.0.max(size.1).max(1) as f64).min(1.0);
    let even = |value: u32| ((value as f64 * scale / 2.0).round() as u32 * 2).max(minimum);
    (even(size.0), even(size.1))
}

pub struct RawVideo(VideoPipe);

impl RawVideo {
    pub fn open(spec: &VideoSpec, grid: Option<Grid>) -> Result<Self, String> {
        VideoPipe::open_at(spec, grid).map(Self)
    }

    pub fn next_shape(&mut self) -> Option<FrameShape> {
        self.0
            .next_shape()
            .inspect_err(|e| log::warn!("Video decoding stopped: {}", e))
            .ok()
            .flatten()
    }

    pub fn demand(&mut self, demand: Demand) {
        self.0.demand(demand);
    }

    pub fn skip(&mut self) -> bool {
        self.0
            .skip()
            .inspect_err(|e| log::warn!("Video decoding stopped: {}", e))
            .unwrap_or(false)
    }

    pub fn read_into(&mut self, destination: &mut [u8]) -> bool {
        self.0
            .read_into(destination)
            .inspect_err(|e| log::warn!("Video decoding stopped: {}", e))
            .ok()
            .flatten()
            .is_some()
    }

    pub fn keyframe_before(&self) -> bool {
        self.0.keyframe_before()
    }

    pub fn source_time(&self) -> Option<f64> {
        self.0.source_time()
    }

    pub fn source_tick(&self) -> f64 {
        self.0.source_tick()
    }

    pub fn read(&mut self, buffer: &mut Vec<u8>) -> bool {
        self.0
            .read(buffer)
            .inspect_err(|e| log::warn!("Video decoding stopped: {}", e))
            .ok()
            .flatten()
            .is_some()
    }
}

enum GraySource {
    Video(RawVideo),
    Craw(super::craw::Reader),
}

pub struct GrayVideo {
    frames: GraySource,
    size: (u32, u32),
    overscan: usize,
    limited: bool,
    buffer: Vec<u8>,
    raw: Vec<u8>,
}

impl GrayVideo {
    pub fn open(
        path: &Path,
        info: &MediaInfo,
        longest: u32,
        start: f64,
        frames: Option<u64>,
        on_device: bool,
    ) -> Result<Self, String> {
        let size = even_fit((info.width, info.height), longest, MIN_ANALYSIS_SIDE);
        let shrinks = |factor: u32| {
            let device = (size.0 * factor, size.1 * factor);
            device.0 <= info.width && device.1 <= info.height && device != (info.width, info.height)
        };
        let overscan = [DEVICE_OVERSCAN, 1]
            .into_iter()
            .find(|&factor| shrinks(factor))
            .unwrap_or(1);
        let device_scale = info
            .color
            .layout
            .interleaved_format()
            .filter(|_| on_device && shrinks(overscan))
            .map(|format| DeviceScale {
                size: (size.0 * overscan, size.1 * overscan),
                format,
                finish: None,
                gpu_resizes: false,
            });
        if super::craw::is_craw(path) {
            let frames = super::craw::Reader::open(
                path,
                &super::frames::FrameRange {
                    size: Some(size),
                    frames,
                    ..super::frames::FrameRange::single(start)
                },
                start,
            )?;
            return Ok(Self {
                frames: GraySource::Craw(frames),
                size,
                overscan: 1,
                limited: false,
                buffer: Vec::new(),
                raw: Vec::new(),
            });
        }
        let frames = RawVideo::open(
            &VideoSpec {
                path,
                start,
                timing: &format!("fps={:.6}:start_time=0", info.fps),
                filters: &format!("scale={}:{}:flags=area", size.0, size.1),
                pixel_format: "gray",
                frames,
                hwaccel: true,
                keyframes_only: false,
                low_delay: false,
                device_scale,
                gpu_orients: false,
            },
            None,
        )?;
        Ok(Self {
            frames: GraySource::Video(frames),
            size,
            overscan: overscan as usize,
            limited: !info.color.full_range,
            buffer: Vec::new(),
            raw: Vec::new(),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn read(&mut self, luma: &mut Vec<u8>) -> bool {
        match &mut self.frames {
            GraySource::Video(frames) => {
                if !frames.read(&mut self.raw) {
                    return false;
                }
            }
            GraySource::Craw(frames) => {
                let Ok(Some(mut frame)) = frames.read() else {
                    return false;
                };
                super::craw::encode_display(&mut frame);
                *luma = frame.into_luma8().into_raw();
                return true;
            }
        }
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        if self.raw.len() == width * height {
            std::mem::swap(luma, &mut self.raw);
            return true;
        }
        let factor = self.overscan;
        let across = width * factor;
        let down = height * factor;
        let wide = self.raw.len() >= across * down * 2;
        let raw = &self.raw;
        let sample = |x: usize, y: usize| -> u32 {
            let index = y * across + x;
            if wide {
                u16::from_le_bytes([raw[2 * index], raw[2 * index + 1]]) as u32
            } else {
                raw[index] as u32
            }
        };
        let unit = (factor * factor) as f32 * if wide { 256.0 } else { 1.0 };
        let limited = self.limited;
        luma.resize(width * height, 0);
        for y in 0..height {
            for x in 0..width {
                let sum: u32 = (0..factor * factor)
                    .map(|index| sample(factor * x + index % factor, factor * y + index / factor))
                    .sum();
                let value = sum as f32 / unit;
                let level = if limited {
                    (value - 16.0) * (255.0 / 219.0)
                } else {
                    value
                };
                luma[y * width + x] = level.round().clamp(0.0, 255.0) as u8;
            }
        }
        true
    }

    pub fn next_frame(&mut self) -> Option<GrayFrame> {
        let mut luma = std::mem::take(&mut self.buffer);
        let frame = self
            .read(&mut luma)
            .then(|| GrayFrame::from_luma8(self.size.0, self.size.1, &luma));
        self.buffer = luma;
        frame
    }
}
