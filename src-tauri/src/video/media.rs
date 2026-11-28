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

pub struct GrayVideo {
    frames: RawVideo,
    size: (u32, u32),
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
        let device = (size.0 * DEVICE_OVERSCAN, size.1 * DEVICE_OVERSCAN);
        let device_scale = info
            .color
            .layout
            .interleaved_format()
            .filter(|_| on_device && device.0 <= info.width && device.1 <= info.height)
            .map(|format| DeviceScale {
                size: device,
                format,
            });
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
            },
            None,
        )?;
        Ok(Self {
            frames,
            size,
            buffer: Vec::new(),
            raw: Vec::new(),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn read(&mut self, luma: &mut Vec<u8>) -> bool {
        if !self.frames.read(&mut self.raw) {
            return false;
        }
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        if self.raw.len() == width * height {
            std::mem::swap(luma, &mut self.raw);
            return true;
        }
        let across = width * DEVICE_OVERSCAN as usize;
        let down = height * DEVICE_OVERSCAN as usize;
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
        luma.resize(width * height, 0);
        for y in 0..height {
            for x in 0..width {
                let sum = sample(2 * x, 2 * y)
                    + sample(2 * x + 1, 2 * y)
                    + sample(2 * x, 2 * y + 1)
                    + sample(2 * x + 1, 2 * y + 1);
                luma[y * width + x] = if wide {
                    ((sum + 512) >> 10).min(255) as u8
                } else {
                    ((sum + 2) >> 2) as u8
                };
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
