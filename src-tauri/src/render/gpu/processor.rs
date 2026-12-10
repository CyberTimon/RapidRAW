use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use half::f16;
use image::{ImageBuffer, Luma};

use wgpu::util::{DeviceExt, TextureDataOrder};

use crate::adjustments::lut_processing::Lut;
use crate::app::state::{AnalyticsConfig, AnalyticsJob, GpuImageEntry};
use crate::render::analytics::{AnalyticsFrame, AnalyticsPixels};
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::pipelines::{
    ALL_SHADER_FEATURES, GpuPipelines, HighPrecisionPipeline, output_shader_source, shader_features,
};
use crate::render::uniforms::{AllAdjustments, MAX_MASKS};

#[derive(Clone, Copy, Debug)]
pub struct Roi {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Roi {
    /// Pixel region covering a normalized `(x, y, width, height)` rectangle.
    /// Rounding the origin and size separately could reach one pixel past the
    /// image edge or collapse to zero pixels at high zoom, and either makes the
    /// region copy fail validation so the frame never shows.
    pub fn from_normalized(
        (nx, ny, nw, nh): (f32, f32, f32, f32),
        width: u32,
        height: u32,
    ) -> Option<Self> {
        if width == 0 || height == 0 || ![nx, ny, nw, nh].iter().all(|v| v.is_finite()) {
            return None;
        }
        let span = |start: f32, size: f32, len: u32| {
            let lo = ((start.max(0.0) * len as f32).floor() as u32).min(len - 1);
            let hi = (((start + size.max(0.0)) * len as f32).ceil() as u32).clamp(lo + 1, len);
            (lo, hi - lo)
        };
        let (x, roi_width) = span(nx, nw, width);
        let (y, roi_height) = span(ny, nh, height);
        Some(Roi {
            x,
            y,
            width: roi_width,
            height: roi_height,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderOutputPrecision {
    #[default]
    EightBit,
    SixteenBit,
    Float,
}

impl RenderOutputPrecision {
    pub fn is_high(self) -> bool {
        self != Self::EightBit
    }

    pub fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::EightBit => wgpu::TextureFormat::Rgba8Unorm,
            Self::SixteenBit => wgpu::TextureFormat::Rgba16Uint,
            Self::Float => wgpu::TextureFormat::Rgba16Float,
        }
    }
}

pub struct RenderRequest<'a> {
    pub adjustments: AllAdjustments,
    pub mask_bitmaps: &'a [ImageBuffer<Luma<u8>, Vec<u8>>],
    pub mask_cache_key: Option<u64>,
    pub lut: Option<Arc<Lut>>,
    pub roi: Option<Roi>,
    pub hsl_probe: bool,
    pub motion_blur: crate::effects::motion_blur::MotionBlurs,
}

fn read_texture_data_roi(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    origin: wgpu::Origin3d,
    size: wgpu::Extent3d,
    bytes_per_pixel: u32,
) -> Result<Vec<u8>, String> {
    let unpadded_bytes_per_row = (bytes_per_pixel * size.width) as usize;
    read_texture_rows(
        device,
        queue,
        texture,
        origin,
        size,
        bytes_per_pixel,
        |mapped, padded_bytes_per_row| {
            if padded_bytes_per_row == unpadded_bytes_per_row {
                mapped.to_vec()
            } else {
                let mut unpadded_data =
                    Vec::with_capacity(unpadded_bytes_per_row * size.height as usize);
                for chunk in mapped.chunks(padded_bytes_per_row) {
                    unpadded_data.extend_from_slice(&chunk[..unpadded_bytes_per_row]);
                }
                unpadded_data
            }
        },
    )
}

const READBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const READBACK_POLL_STEP: std::time::Duration = std::time::Duration::from_millis(500);

/// Waits for a submission for up to a minute in short steps. Some drivers
/// (PowerVR on the Pixel 10 and 11) end a long wait after a few seconds and
/// report a timeout, which failed every export that took longer than that.
pub fn wait_for_submission(
    device: &wgpu::Device,
    submission: &wgpu::SubmissionIndex,
) -> Result<(), wgpu::PollError> {
    wait_in_steps(READBACK_TIMEOUT, READBACK_POLL_STEP, |timeout| {
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission.clone()),
                timeout: Some(timeout),
            })
            .map(|_| ())
    })
}

pub fn wait_in_steps(
    total: std::time::Duration,
    step: std::time::Duration,
    mut wait: impl FnMut(std::time::Duration) -> Result<(), wgpu::PollError>,
) -> Result<(), wgpu::PollError> {
    let start = std::time::Instant::now();
    loop {
        let remaining = total.saturating_sub(start.elapsed());
        match wait(remaining.min(step)) {
            Err(wgpu::PollError::Timeout) if start.elapsed() < total => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

/// Row pitch of a texture-to-buffer copy, which wgpu requires to be a
/// multiple of 256 bytes.
pub fn padded_bytes_per_row(width: u32, bytes_per_pixel: u32) -> u32 {
    (width * bytes_per_pixel).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

pub(crate) fn read_buffer<T>(
    context: &GpuContext,
    buffer: &wgpu::Buffer,
    consume: impl FnOnce(&[u8]) -> T,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    wait_in_steps(
        std::time::Duration::from_secs(10),
        READBACK_POLL_STEP,
        |timeout| {
            context
                .device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(timeout),
                })
                .map(|_| ())
        },
    )
    .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let data = consume(&buffer.slice(..).get_mapped_range());
    buffer.unmap();
    Ok(data)
}

pub(crate) fn read_texture_rows<T>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    origin: wgpu::Origin3d,
    size: wgpu::Extent3d,
    bytes_per_pixel: u32,
    consume: impl FnOnce(&[u8], usize) -> T,
) -> Result<T, String> {
    let padded_bytes_per_row = padded_bytes_per_row(size.width, bytes_per_pixel);
    let output_buffer_size = (padded_bytes_per_row * size.height) as u64;

    let output_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Readback Buffer"),
        size: output_buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &output_buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );

    let submission = queue.submit(Some(encoder.finish()));
    let buffer_slice = output_buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer_slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    wait_for_submission(device, &submission)
        .map_err(|e| format!("Failed while polling mapped GPU buffer: {}", e))?;
    let map_result = rx
        .recv()
        .map_err(|e| format!("Failed receiving GPU map result: {}", e))?;
    map_result.map_err(|e| e.to_string())?;

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mapped = buffer_slice.get_mapped_range();
        let data = consume(&mapped, padded_bytes_per_row as usize);
        drop(mapped);
        output_buffer.unmap();
        data
    }))
    .map_err(|_| "GPU device was lost while reading back the image".to_string())
}

#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurParams {
    radius: u32,
    tile_offset_x: u32,
    tile_offset_y: u32,
    input_width: u32,
    input_height: u32,
    _pad1: u32,
    _pad2: u32,
    _pad3: u32,
}

pub static NEXT_GPU_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

const BLUR_H_GROUP_WIDTH: u32 = 256;
const BLUR_V_GROUP_SIZE: (u32, u32) = (8, 64);
const DIRECT_BLUR_MAX_RADIUS: u32 = 8;

const GF_SHORT_EDGE: u32 = 1080;
const GF_COARSE_DIV: u32 = 4;
const TB_FINE_DIV: u32 = 2;
const TB_FINE_RADIUS: f32 = 8.0;
const TB_FINE_RANGE: f32 = 0.3;
const TB_FINE_ITERATIONS: usize = 3;
const TB_BROAD_DIV: u32 = 8;
const TB_BROAD_RADIUS: f32 = 64.0;
const TB_CLIP_RADIUS: f32 = 48.0;
const GF_TONAL_RADIUS: f32 = 10.0;
const GF_TONAL_EPS: f32 = 0.25;
const HZ_DIV: u32 = 2;
const HZ_PATCH_RADIUS: f32 = 12.0;
const HZ_GF_RADIUS: f32 = 48.0;
const HZ_GF_EPS: f32 = 1.0e-3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GuidedNeeds {
    pub sharpen: bool,
    pub dehaze: bool,
}

impl GuidedNeeds {
    pub const ALL: Self = Self {
        sharpen: true,
        dehaze: true,
    };

    pub fn covers(self, other: Self) -> bool {
        (self.sharpen || !other.sharpen) && (self.dehaze || !other.dehaze)
    }
}

pub struct GuidedTextures {
    pub coeffs: wgpu::TextureView,
    pub tone_base: wgpu::TextureView,
    pub haze: wgpu::TextureView,
    pub airlight: wgpu::TextureView,
}

#[repr(C)]
#[derive(Debug, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct GfParams {
    radius: u32,
    is_raw: u32,
    eps: f32,
    footage: u32,
}

pub struct GpuProcessor {
    context: GpuContext,
    pipelines: Arc<GpuPipelines>,
    blur_params_buffer: wgpu::Buffer,
    light_cache: std::sync::Mutex<
        Option<(
            crate::effects::light::LightJob,
            Arc<crate::effects::light::LightMaps>,
        )>,
    >,

    high_precision_tile: std::sync::Mutex<Option<Arc<HighPrecisionTile>>>,
    tile_output_size: wgpu::Extent3d,
    adjustments_buffer: wgpu::Buffer,
    mask_cache: std::sync::Mutex<Option<MaskCache>>,
    motion_cache: std::sync::Mutex<Vec<(u64, Arc<MotionBlurred>)>>,
    pixelate_cache: std::sync::Mutex<Vec<(u64, Arc<GpuImageEntry>)>>,
    denoise_cache: std::sync::Mutex<Vec<(u64, Arc<GpuImageEntry>)>>,
    noise_profiles: std::sync::Mutex<Vec<(u64, Arc<crate::effects::denoise::NoiseProfile>)>>,
    motion_grain: std::sync::Mutex<Vec<(u64, f32)>>,
    ping_pong_view: wgpu::TextureView,
    sharpness_blur_view: wgpu::TextureView,
    blur_source: std::sync::Mutex<Option<(u64, BlurParams)>>,
    guided_scratch:
        std::sync::Mutex<std::collections::HashMap<(&'static str, u32, u32), wgpu::TextureView>>,

    pub tile_output_texture: wgpu::Texture,
    pub tile_output_texture_view: wgpu::TextureView,
    full_image_size: wgpu::Extent3d,
    display_textures: std::sync::Mutex<Option<Arc<DisplayTextures>>>,
    pub readback_pool: ReadbackPool,
}

pub type ReadbackPool = Arc<std::sync::Mutex<Vec<wgpu::Buffer>>>;

const READBACK_POOL_SIZE: usize = 3;

fn recycle_readback_buffer(pool: &ReadbackPool, buffer: wgpu::Buffer) {
    let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() >= READBACK_POOL_SIZE {
        pool.remove(0);
    }
    pool.push(buffer);
}

pub fn copy_to_readback(
    device: &wgpu::Device,
    pool: &ReadbackPool,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    origin: (u32, u32),
    size: (u32, u32),
    bytes_per_pixel: u32,
) -> (wgpu::Buffer, usize) {
    let padded_bytes_per_row = padded_bytes_per_row(size.0, bytes_per_pixel);
    let buffer_size = (padded_bytes_per_row * size.1) as u64;
    let pooled = {
        let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
        pool.iter()
            .position(|buffer| buffer.size() == buffer_size)
            .map(|index| pool.swap_remove(index))
    };
    let buffer = pooled.unwrap_or_else(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Async Analytics Readback Buffer"),
            size: buffer_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: origin.0,
                y: origin.1,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    (buffer, padded_bytes_per_row as usize)
}

pub struct PooledReadback {
    view: Option<wgpu::BufferView>,
    buffer: wgpu::Buffer,
    pool: ReadbackPool,
}

impl std::ops::Deref for PooledReadback {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.view.as_deref().unwrap_or(&[])
    }
}

impl Drop for PooledReadback {
    fn drop(&mut self) {
        drop(self.view.take());
        self.buffer.unmap();
        recycle_readback_buffer(&self.pool, self.buffer.clone());
    }
}

pub struct AnalyticsReadback {
    pub device: Arc<wgpu::Device>,
    pub buffer: wgpu::Buffer,
    pub pool: ReadbackPool,
    pub submission: wgpu::SubmissionIndex,
    pub analytics: AnalyticsConfig,
    pub width: u32,
    pub height: u32,
    pub row_stride: usize,
    pub half_float: bool,
    pub peak: f32,
}

pub fn analytics_readback_sender() -> &'static std::sync::mpsc::Sender<AnalyticsReadback> {
    static SENDER: std::sync::OnceLock<std::sync::mpsc::Sender<AnalyticsReadback>> =
        std::sync::OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<AnalyticsReadback>();
        std::thread::spawn(move || {
            while let Ok(mut readback) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    recycle_readback_buffer(&readback.pool, readback.buffer);
                    readback = newer;
                }
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    complete_analytics_readback(readback)
                }));
            }
        });
        tx
    })
}

fn complete_analytics_readback(readback: AnalyticsReadback) {
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), wgpu::BufferAsyncError>>();
    readback
        .buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });

    if let Err(e) = wait_for_submission(&readback.device, &readback.submission) {
        log::error!("Async analytics readback poll failed: {}", e);
        return;
    }

    if let Ok(Ok(())) = rx.recv() {
        let analytics = readback.analytics;
        let mapped = PooledReadback {
            view: Some(readback.buffer.slice(..).get_mapped_range()),
            buffer: readback.buffer,
            pool: readback.pool,
        };
        let (data, row_stride) = if readback.half_float {
            let row_samples = readback.width as usize * 4;
            let pixels = mapped
                .chunks(readback.row_stride)
                .take(readback.height as usize)
                .flat_map(|row| bytemuck::cast_slice::<u8, f16>(&row[..row_samples * 2]))
                .map(|sample| {
                    ((sample.to_f32() / readback.peak).clamp(0.0, 1.0) * 255.0).round() as u8
                })
                .collect();
            (AnalyticsPixels::Owned(pixels), row_samples)
        } else {
            (AnalyticsPixels::Mapped(mapped), readback.row_stride)
        };
        let _ = analytics.sender.send(AnalyticsJob {
            path: analytics.path,
            frame: AnalyticsFrame {
                data,
                width: readback.width,
                height: readback.height,
                row_stride,
                peak: readback.peak,
                space: analytics.space,
            },
            compute_waveform: analytics.compute_waveform,
            active_waveform_channel: analytics.active_waveform_channel,
        });
    }
}

struct HighPrecisionTile {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct MaskCache {
    width: u32,
    height: u32,
    layers: u32,
    key: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

pub struct MotionBlurred {
    pub entry: GpuImageEntry,
    pub mask_view: Option<wgpu::TextureView>,
}

pub enum RenderedPixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

pub const GPU_IMAGE_CACHE_ENTRIES: usize = 3;
pub const GPU_IMAGE_CACHE_PIXELS: u64 = 50_000_000;
pub const GPU_SOURCE_CACHE_ENTRIES: usize = 2;

impl GpuProcessor {
    pub fn new(context: GpuContext, max_width: u32, max_height: u32) -> Result<Self, String> {
        let device = &context.device;
        let pipelines = Arc::clone(
            context
                .pipelines
                .get_or_init(|| Arc::new(GpuPipelines::new(device))),
        );
        crate::render::gpu::fallback::gpu_started(context.backend);

        let blur_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Blur Params Buffer"),
            size: std::mem::size_of::<BlurParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let adjustments_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Adjustments Buffer"),
            size: std::mem::size_of::<AllAdjustments>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        const TILE_SIZE: u32 = 2048;
        const TILE_OVERLAP: u32 = 128;

        let clamped_tile_width = max_width.min(TILE_SIZE + TILE_OVERLAP * 2);
        let clamped_tile_height = max_height.min(TILE_SIZE + TILE_OVERLAP * 2);

        let clamped_tile_size = wgpu::Extent3d {
            width: clamped_tile_width,
            height: clamped_tile_height,
            depth_or_array_layers: 1,
        };

        let full_image_size = wgpu::Extent3d {
            width: max_width,
            height: max_height,
            depth_or_array_layers: 1,
        };

        let reusable_texture_desc = wgpu::TextureDescriptor {
            label: None,
            size: clamped_tile_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        };

        let ping_pong_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Ping Pong Texture"),
            ..reusable_texture_desc
        });
        let ping_pong_view = ping_pong_texture.create_view(&Default::default());

        let sharpness_blur_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Sharpness Blur Texture"),
            ..reusable_texture_desc
        });
        let sharpness_blur_view = sharpness_blur_texture.create_view(&Default::default());

        let tile_output_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Tile Output Texture"),
            size: clamped_tile_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let tile_output_texture_view = tile_output_texture.create_view(&Default::default());

        Ok(Self {
            context,
            pipelines,
            blur_params_buffer,
            light_cache: std::sync::Mutex::new(None),
            high_precision_tile: std::sync::Mutex::new(None),
            tile_output_size: clamped_tile_size,
            adjustments_buffer,
            mask_cache: std::sync::Mutex::new(None),
            motion_cache: std::sync::Mutex::new(Vec::new()),
            pixelate_cache: std::sync::Mutex::new(Vec::new()),
            denoise_cache: std::sync::Mutex::new(Vec::new()),
            noise_profiles: std::sync::Mutex::new(Vec::new()),
            motion_grain: std::sync::Mutex::new(Vec::new()),
            ping_pong_view,
            sharpness_blur_view,
            blur_source: std::sync::Mutex::new(None),
            guided_scratch: std::sync::Mutex::new(std::collections::HashMap::new()),
            tile_output_texture,
            tile_output_texture_view,
            full_image_size,
            display_textures: std::sync::Mutex::new(None),
            readback_pool: Arc::new(std::sync::Mutex::new(Vec::new())),
        })
    }

    pub fn build_guided_coeffs(
        &self,
        input_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        is_raw: u32,
        footage: bool,
        needs: GuidedNeeds,
    ) -> GuidedTextures {
        let device = &self.context.device;
        let queue = &self.context.queue;

        let short = width.min(height).max(1);
        let k = (GF_SHORT_EDGE as f32 / short as f32).min(1.0);
        let lw = ((width as f32 * k).round() as u32).max(1);
        let lh = ((height as f32 * k).round() as u32).max(1);
        let low_short = lw.min(lh) as f32;
        let tonal = needs.sharpen || needs.dehaze;
        let (hw, hh) = match needs.dehaze {
            true => (lw.div_ceil(HZ_DIV).max(1), lh.div_ceil(HZ_DIV).max(1)),
            false => (1, 1),
        };
        let hcw = hw.div_ceil(GF_COARSE_DIV).max(1);
        let hch = hh.div_ceil(GF_COARSE_DIV).max(1);

        let make_view = |label: &'static str, w: u32, h: u32| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };

        let make_params = |base_radius: f32, eps: f32, div: f32| {
            let radius = (base_radius * low_short / 1080.0 / div).ceil().max(1.0) as u32;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Guided Filter Params"),
                contents: bytemuck::bytes_of(&GfParams {
                    radius,
                    is_raw,
                    eps,
                    footage: footage as u32,
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };

        let mut scratch = self
            .guided_scratch
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !scratch.contains_key(&("GF Ping Pong", lw, lh)) {
            scratch.clear();
        }
        let mut reuse = |label: &'static str, w: u32, h: u32| {
            scratch
                .entry((label, w, h))
                .or_insert_with(|| make_view(label, w, h))
                .clone()
        };

        let moments = make_view("GF Moments", lw, lh);
        let tmp = reuse("GF Ping Pong", lw, lh);
        let blurred = match (tonal, needs.sharpen) {
            (false, _) => make_view("GF Blurred", 1, 1),
            (true, false) => make_view("GF Blurred", lw, lh),
            (true, true) => reuse("GF Blurred", lw, lh),
        };
        let ab = match needs.sharpen {
            true => make_view("GF Coeffs", lw, lh),
            false => reuse("GF Coeffs", lw, lh),
        };
        let tw = lw.div_ceil(TB_FINE_DIV).max(1);
        let th = lh.div_ceil(TB_FINE_DIV).max(1);
        let bw = lw.div_ceil(TB_BROAD_DIV).max(1);
        let bh = lh.div_ceil(TB_BROAD_DIV).max(1);
        let tb_luma = reuse("Tone Base Luma", tw, th);
        let mut tb_ping = reuse("Tone Base Ping", tw, th);
        let mut tb_pong = reuse("Tone Base Pong", tw, th);
        let tb_coarse = reuse("Tone Base Coarse", bw, bh);
        let tb_wide = reuse("Tone Base Wide", bw, bh);
        let tb_fit = reuse("Tone Base Fit", bw, bh);
        let hz_a = reuse("Haze Ping", hw, hh);
        let hz_b = reuse("Haze Pong", hw, hh);
        let hz_coarse = reuse("Haze Coarse", hcw, hch);
        drop(scratch);
        let haze = make_view("Haze Coeffs", hw, hh);
        let airlight = make_view("Haze Airlight", 3, 1);

        let params_tonal = make_params(GF_TONAL_RADIUS, GF_TONAL_EPS, 1.0);
        let params_tb_fine = make_params(TB_FINE_RADIUS, TB_FINE_RANGE, TB_FINE_DIV as f32);
        let params_tb_broad = make_params(TB_BROAD_RADIUS, 0.0, TB_BROAD_DIV as f32);
        let params_tb_clip = make_params(TB_CLIP_RADIUS, 0.0, TB_BROAD_DIV as f32);
        let params_hz_patch = make_params(HZ_PATCH_RADIUS, HZ_GF_EPS, HZ_DIV as f32);
        let params_hz_gf = make_params(HZ_GF_RADIUS, HZ_GF_EPS, HZ_DIV as f32);

        let mut encoder = device.create_command_encoder(&Default::default());

        let mut pass = |pipeline: &wgpu::ComputePipeline,
                        src_a: &wgpu::TextureView,
                        src_b: &wgpu::TextureView,
                        dst: &wgpu::TextureView,
                        params: &wgpu::Buffer,
                        (w, h): (u32, u32)| {
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Guided Filter BG"),
                layout: &self.pipelines.gf_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_a),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src_b),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(dst),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: params.as_entire_binding(),
                    },
                ],
            });
            let mut cpass = encoder.begin_compute_pass(&Default::default());
            cpass.set_pipeline(pipeline);
            cpass.set_bind_group(0, &bind_group, &[]);
            cpass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        };
        let fine = (lw, lh);
        let half = (hw, hh);

        pass(
            &self.pipelines.gf_downsample_pipeline,
            input_view,
            input_view,
            &moments,
            &params_tonal,
            fine,
        );
        if tonal {
            pass(
                &self.pipelines.gf_blur_h_pipeline,
                &moments,
                &moments,
                &tmp,
                &params_tonal,
                fine,
            );
            pass(
                &self.pipelines.gf_blur_v_pipeline,
                &tmp,
                &tmp,
                &blurred,
                &params_tonal,
                fine,
            );
            pass(
                &self.pipelines.gf_coeffs_pipeline,
                &blurred,
                &blurred,
                &ab,
                &params_tonal,
                fine,
            );
            pass(
                &self.pipelines.gf_blur_h_pipeline,
                &ab,
                &ab,
                &tmp,
                &params_tonal,
                fine,
            );
            pass(
                &self.pipelines.gf_blur_v_pipeline,
                &tmp,
                &tmp,
                &blurred,
                &params_tonal,
                fine,
            );
        }

        if needs.dehaze {
            pass(
                &self.pipelines.hz_downsample_pipeline,
                input_view,
                input_view,
                &hz_a,
                &params_hz_patch,
                half,
            );
            pass(
                &self.pipelines.gf_box_down_pipeline,
                &hz_a,
                &hz_a,
                &hz_coarse,
                &params_hz_patch,
                (hcw, hch),
            );
            pass(
                &self.pipelines.hz_airlight_pipeline,
                &hz_coarse,
                &hz_coarse,
                &airlight,
                &params_hz_patch,
                (1, 1),
            );
            pass(
                &self.pipelines.hz_min_h_pipeline,
                &hz_a,
                &airlight,
                &hz_b,
                &params_hz_patch,
                half,
            );
            pass(
                &self.pipelines.hz_min_v_pipeline,
                &hz_b,
                &hz_b,
                &hz_a,
                &params_hz_patch,
                half,
            );
            pass(
                &self.pipelines.hz_max_h_pipeline,
                &hz_a,
                &hz_a,
                &hz_b,
                &params_hz_patch,
                half,
            );
            pass(
                &self.pipelines.hz_max_v_pipeline,
                &hz_b,
                &hz_b,
                &hz_a,
                &params_hz_patch,
                half,
            );
            pass(
                &self.pipelines.gf_blur_h_pipeline,
                &hz_a,
                &hz_a,
                &hz_b,
                &params_hz_gf,
                half,
            );
            pass(
                &self.pipelines.gf_blur_v_pipeline,
                &hz_b,
                &hz_b,
                &hz_a,
                &params_hz_gf,
                half,
            );
            pass(
                &self.pipelines.hz_coeffs_pipeline,
                &hz_a,
                &hz_a,
                &hz_b,
                &params_hz_gf,
                half,
            );
            pass(
                &self.pipelines.gf_blur_h_pipeline,
                &hz_b,
                &hz_b,
                &hz_a,
                &params_hz_gf,
                half,
            );
            pass(
                &self.pipelines.gf_blur_v_pipeline,
                &hz_a,
                &hz_a,
                &haze,
                &params_hz_gf,
                half,
            );
        }

        pass(
            &self.pipelines.gf_box_down_pipeline,
            &moments,
            &moments,
            &tb_luma,
            &params_tb_fine,
            (tw, th),
        );
        pass(
            &self.pipelines.gf_blur_h_pipeline,
            &tb_luma,
            &tb_luma,
            &tb_ping,
            &params_tb_fine,
            (tw, th),
        );
        pass(
            &self.pipelines.gf_blur_v_pipeline,
            &tb_ping,
            &tb_ping,
            &tb_pong,
            &params_tb_fine,
            (tw, th),
        );
        for _ in 0..TB_FINE_ITERATIONS {
            pass(
                &self.pipelines.tb_bilateral_pipeline,
                &tb_luma,
                &tb_pong,
                &tb_ping,
                &params_tb_fine,
                (tw, th),
            );
            std::mem::swap(&mut tb_ping, &mut tb_pong);
        }
        pass(
            &self.pipelines.tb_refine_pipeline,
            &tb_pong,
            &moments,
            &tmp,
            &params_tb_fine,
            fine,
        );
        pass(
            &self.pipelines.tb_decimate_pipeline,
            &tmp,
            &tmp,
            &tb_coarse,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_box_down_pipeline,
            &tmp,
            &tmp,
            &tb_wide,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_h_pipeline,
            &tb_wide,
            &tb_wide,
            &tb_fit,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_v_pipeline,
            &tb_fit,
            &tb_fit,
            &tb_wide,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.tb_fit_pipeline,
            &tb_wide,
            &tb_wide,
            &tb_fit,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_h_pipeline,
            &tb_fit,
            &tb_fit,
            &tb_wide,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_v_pipeline,
            &tb_wide,
            &tb_wide,
            &tb_fit,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.tb_merge_pipeline,
            &tb_fit,
            &tb_coarse,
            &tb_wide,
            &params_tb_broad,
            (bw, bh),
        );
        pass(
            &self.pipelines.tb_pack_pipeline,
            &tb_wide,
            &tmp,
            &ab,
            &params_tb_broad,
            fine,
        );
        pass(
            &self.pipelines.tb_tone_pipeline,
            &tb_fit,
            &ab,
            &tmp,
            &params_tb_broad,
            fine,
        );
        pass(
            &self.pipelines.tb_peak_pipeline,
            &tb_coarse,
            &tb_coarse,
            &airlight,
            &params_tb_broad,
            (1, 1),
        );
        pass(
            &self.pipelines.tb_clip_pipeline,
            &tb_coarse,
            &airlight,
            &tb_wide,
            &params_tb_clip,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_h_pipeline,
            &tb_wide,
            &tb_wide,
            &tb_fit,
            &params_tb_clip,
            (bw, bh),
        );
        pass(
            &self.pipelines.gf_blur_v_pipeline,
            &tb_fit,
            &tb_fit,
            &tb_wide,
            &params_tb_clip,
            (bw, bh),
        );
        pass(
            &self.pipelines.tb_stamp_pipeline,
            &tmp,
            &tb_wide,
            &moments,
            &params_tb_broad,
            fine,
        );
        if needs.sharpen {
            pass(
                &self.pipelines.sh_level_pipeline,
                input_view,
                input_view,
                &tmp,
                &params_tonal,
                fine,
            );
            pass(
                &self.pipelines.sh_band_pipeline,
                &tmp,
                &blurred,
                &ab,
                &params_tonal,
                fine,
            );
        }

        queue.submit(Some(encoder.finish()));
        GuidedTextures {
            coeffs: if needs.sharpen { ab } else { blurred },
            tone_base: moments,
            haze,
            airlight,
        }
    }

    pub fn mask_view(
        &self,
        mask_bitmaps: &[ImageBuffer<Luma<u8>, Vec<u8>>],
        width: u32,
        height: u32,
        cache_key: Option<u64>,
    ) -> wgpu::TextureView {
        if mask_bitmaps.is_empty() {
            return self.pipelines.dummy_mask_view.clone();
        }

        let device = &self.context.device;
        let queue = &self.context.queue;
        let layers = mask_bitmaps.len().clamp(2, MAX_MASKS) as u32;
        let buffer_size = (width as usize) * (height as usize) * (layers as usize);

        let mut cache = self.mask_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(c), Some(key)) = (cache.as_ref(), cache_key)
            && c.width == width
            && c.height == height
            && c.layers == layers
            && c.key == key
        {
            return c.view.clone();
        }

        let mut data = Vec::with_capacity(buffer_size);
        for mask_bitmap in mask_bitmaps.iter().take(MAX_MASKS) {
            data.extend_from_slice(mask_bitmap.as_raw());
        }
        data.resize(buffer_size, 0);

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        };
        let reusable = cache_key.and_then(|_| {
            cache
                .take()
                .filter(|c| c.width == width && c.height == height && c.layers == layers)
        });
        let texture = match reusable {
            Some(c) => {
                queue.write_texture(
                    c.texture.as_image_copy(),
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width),
                        rows_per_image: Some(height),
                    },
                    size,
                );
                c.texture
            }
            None => device.create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("Full Mask Texture Array"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
                TextureDataOrder::MipMajor,
                &data,
            ),
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        if let Some(key) = cache_key {
            *cache = Some(MaskCache {
                width,
                height,
                layers,
                key,
                texture,
                view: view.clone(),
            });
        }
        view
    }

    pub fn motion_blurred(
        &self,
        input: &GpuImageEntry,
        request: &RenderRequest,
        mask_view: &wgpu::TextureView,
    ) -> Result<Option<Arc<MotionBlurred>>, String> {
        let mut cache = self.motion_cache.lock().unwrap_or_else(|e| e.into_inner());
        let motion = &request.motion_blur;
        if motion.blurs.is_empty() {
            if request.mask_cache_key.is_some() {
                cache.clear();
            }
            return Ok(None);
        }

        let key = request
            .mask_cache_key
            .filter(|_| !input.footage)
            .map(|mask_key| {
                crate::effects::motion_blur::cache_key(
                    input.id,
                    mask_key,
                    motion.depth.as_deref(),
                    &motion.blurs,
                )
            });
        if let Some((_, blurred)) = key.and_then(|key| cache.iter().find(|(k, _)| *k == key)) {
            return Ok(Some(Arc::clone(blurred)));
        }

        let grain = {
            let mut grains = self.motion_grain.lock().unwrap_or_else(|e| e.into_inner());
            match grains.iter().find(|(id, _)| *id == input.id) {
                Some((_, grain)) => *grain,
                None => {
                    let grain = crate::effects::motion_blur::estimate_grain(
                        &self.context,
                        &input.texture_view,
                        (input.width, input.height),
                        input.is_raw == 1,
                    )
                    .unwrap_or_else(|error| {
                        log::warn!("Motion blur grain estimate failed: {}", error);
                        0.0
                    });
                    if grains.len() >= GPU_IMAGE_CACHE_ENTRIES {
                        grains.remove(0);
                    }
                    grains.push((input.id, grain));
                    grain
                }
            }
        };
        let pipelines = self.context.motion_blur.get_or_init(|| {
            crate::effects::motion_blur::MotionBlurPipelines::new(&self.context.device)
        });
        let depth = motion.depth.as_deref().map(|map| {
            (
                pipelines.upload_depth(&self.context.device, &self.context.queue, map),
                map,
            )
        });

        let Some(output) = crate::effects::motion_blur::render(
            &self.context,
            pipelines,
            &input.texture_view,
            (input.width, input.height),
            input.is_raw,
            grain,
            &motion.blurs,
            request.mask_bitmaps,
            mask_view,
            depth.as_ref().map(|(view, map)| (view, *map)),
        )?
        else {
            return Ok(None);
        };
        let guided = self.build_guided_coeffs(
            &output.view,
            input.width,
            input.height,
            input.is_raw,
            input.footage,
            input.needs,
        );
        let blurred = Arc::new(MotionBlurred {
            entry: GpuImageEntry {
                id: NEXT_GPU_IMAGE_ID.fetch_add(1, Ordering::Relaxed),
                texture: output.texture,
                texture_view: output.view,
                gf_coeffs_view: guided.coeffs,
                tone_base_view: guided.tone_base,
                haze_view: guided.haze,
                airlight_view: guided.airlight,
                is_raw: input.is_raw,
                footage: input.footage,
                needs: input.needs,
                width: input.width,
                height: input.height,
                scale: input.scale,
                transform_key: input.transform_key,
                source_identity: input.source_identity,
                noise_key: input.noise_key,
            },
            mask_view: output.mask_view,
        });
        if let Some(key) = key {
            if cache.len() >= GPU_IMAGE_CACHE_ENTRIES {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&blurred)));
        }
        Ok(Some(blurred))
    }

    fn noise_profile(
        &self,
        input: &GpuImageEntry,
    ) -> Result<Arc<crate::effects::denoise::NoiseProfile>, String> {
        let key = match input.footage {
            true => crate::video::hash_of((input.noise_key, input.width, input.height)),
            false => input.id,
        };
        let mut profiles = self
            .noise_profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, profile)) = profiles.iter().find(|(k, _)| *k == key) {
            return Ok(Arc::clone(profile));
        }
        let profile = Arc::new(crate::effects::denoise::estimate(
            &self.context,
            &input.texture_view,
            (input.width, input.height),
            input.is_raw == 1,
        )?);
        if profiles.len() >= GPU_IMAGE_CACHE_ENTRIES {
            profiles.remove(0);
        }
        profiles.push((key, Arc::clone(&profile)));
        Ok(profile)
    }

    pub fn denoised(
        &self,
        input: &GpuImageEntry,
        request: &RenderRequest,
        mask_view: &wgpu::TextureView,
    ) -> Result<Option<Arc<GpuImageEntry>>, String> {
        let layers =
            (request.mask_bitmaps.len() as u32).min(mask_view.texture().depth_or_array_layers());
        let Some(denoise) = crate::effects::denoise::Denoise::new(&request.adjustments, layers)
        else {
            return Ok(None);
        };
        let mask_key = match denoise.masked() {
            true => request.mask_cache_key,
            false => Some(0),
        };
        let key = mask_key
            .filter(|_| !input.footage)
            .map(|mask_key| denoise.cache_key(input.id, mask_key));
        let mut cache = self.denoise_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, entry)) = key.and_then(|key| cache.iter().find(|(k, _)| *k == key)) {
            return Ok(Some(Arc::clone(entry)));
        }
        let profile = self.noise_profile(input)?;
        if !profile.usable() && !input.footage {
            return Ok(None);
        }
        let size = (input.width, input.height);
        let output =
            crate::render::gpu::compute::encode(&self.context, |enc| match profile.usable() {
                true => denoise.encode(
                    enc,
                    &input.texture_view,
                    size,
                    input.scale,
                    input.is_raw == 1,
                    mask_view,
                    &profile,
                ),
                false => crate::effects::denoise::opaque(enc, &input.texture_view, size),
            })?;
        let entry = Arc::new(GpuImageEntry {
            id: NEXT_GPU_IMAGE_ID.fetch_add(1, Ordering::Relaxed),
            texture: output.texture.clone(),
            texture_view: output.view.clone(),
            gf_coeffs_view: input.gf_coeffs_view.clone(),
            tone_base_view: input.tone_base_view.clone(),
            haze_view: input.haze_view.clone(),
            airlight_view: input.airlight_view.clone(),
            is_raw: input.is_raw,
            footage: input.footage,
            needs: input.needs,
            width: input.width,
            height: input.height,
            scale: input.scale,
            transform_key: input.transform_key,
            source_identity: input.source_identity,
            noise_key: input.noise_key,
        });
        if let Some(key) = key {
            if cache.len() >= GPU_IMAGE_CACHE_ENTRIES {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&entry)));
        }
        Ok(Some(entry))
    }

    pub fn pixelated(
        &self,
        input: &GpuImageEntry,
        request: &RenderRequest,
        mask_view: &wgpu::TextureView,
    ) -> Result<Option<Arc<GpuImageEntry>>, String> {
        let layers =
            (request.mask_bitmaps.len() as u32).min(mask_view.texture().depth_or_array_layers());
        let size = (input.width, input.height);
        let Some(pixelation) =
            crate::effects::pixelate::Pixelation::new(&request.adjustments, size, layers)
        else {
            return Ok(None);
        };
        let key = request
            .mask_cache_key
            .filter(|_| !input.footage)
            .map(|mask_key| pixelation.cache_key(input.id, mask_key));
        let mut cache = self
            .pixelate_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, entry)) = key.and_then(|key| cache.iter().find(|(k, _)| *k == key)) {
            return Ok(Some(Arc::clone(entry)));
        }
        let output = crate::render::gpu::compute::encode(&self.context, |enc| {
            pixelation.encode(enc, &input.texture_view, size, mask_view)
        })?;
        let guided = self.build_guided_coeffs(
            &output.view,
            input.width,
            input.height,
            input.is_raw,
            input.footage,
            input.needs,
        );
        let entry = Arc::new(GpuImageEntry {
            id: NEXT_GPU_IMAGE_ID.fetch_add(1, Ordering::Relaxed),
            texture: output.texture.clone(),
            texture_view: output.view.clone(),
            gf_coeffs_view: guided.coeffs,
            tone_base_view: guided.tone_base,
            haze_view: guided.haze,
            airlight_view: guided.airlight,
            is_raw: input.is_raw,
            footage: input.footage,
            needs: input.needs,
            width: input.width,
            height: input.height,
            scale: input.scale,
            transform_key: input.transform_key,
            source_identity: input.source_identity,
            noise_key: input.noise_key,
        });
        if let Some(key) = key {
            if cache.len() >= GPU_IMAGE_CACHE_ENTRIES {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&entry)));
        }
        Ok(Some(entry))
    }

    fn main_pipeline_for(
        &self,
        precision: RenderOutputPrecision,
        features: u32,
    ) -> wgpu::ComputePipeline {
        let (generic, shader, layout) = if precision.is_high() {
            let hp = self.high_precision_pipeline(precision);
            (&hp.pipeline, &hp.shader, &hp.layout)
        } else {
            (
                &self.pipelines.main_pipeline,
                &self.pipelines.main_shader_module,
                &self.pipelines.main_pipeline_layout,
            )
        };
        if features == ALL_SHADER_FEATURES || self.context.shares_one_gl_context() {
            return generic.clone();
        }

        let key = (precision, features);
        let mut pipelines = self
            .pipelines
            .specialized_pipelines
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match pipelines.get(&key) {
            Some(Some(pipeline)) => return pipeline.clone(),
            Some(None) => return generic.clone(),
            None => {}
        }
        pipelines.insert(key, None);
        drop(pipelines);

        let device = self.context.device.clone();
        let shader = shader.clone();
        let layout = layout.clone();
        let specialized_pipelines = Arc::clone(&self.pipelines.specialized_pipelines);
        std::thread::spawn(move || {
            let mut constants = vec![("FEATURES", features as f64)];
            if precision.is_high() {
                constants.push(("HIGH_PRECISION_OUTPUT", 1.0));
            }
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Specialized Compute Pipeline"),
                layout: Some(&layout),
                module: &shader,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    ..Default::default()
                },
                cache: None,
            });
            specialized_pipelines
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, Some(pipeline));
        });
        generic.clone()
    }

    pub fn display_textures(&self, format: wgpu::TextureFormat) -> Arc<DisplayTextures> {
        let mut textures = self
            .display_textures
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = textures.as_ref().filter(|t| t.format == format) {
            return Arc::clone(existing);
        }
        let descriptor = |label| wgpu::TextureDescriptor {
            label: Some(label),
            size: self.full_image_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        };
        let device = &self.context.device;
        let working_texture = device.create_texture(&descriptor("Working Output Texture"));
        let output_texture = device.create_texture(&descriptor("Full Output Texture"));
        let output_texture_view = output_texture.create_view(&Default::default());
        let created = Arc::new(DisplayTextures {
            edited_frame_ready: std::sync::atomic::AtomicBool::new(false),
            format,
            working_texture,
            output_texture,
            output_texture_view,
        });
        *textures = Some(Arc::clone(&created));
        created
    }

    #[cfg(test)]
    pub(crate) fn warm_all_shaders(&self) {
        let sixteen_bit = self.high_precision_pipeline(RenderOutputPrecision::SixteenBit);
        let float = self.high_precision_pipeline(RenderOutputPrecision::Float);
        self.hsl_probe_pipeline();
        self.context.motion_blur.get_or_init(|| {
            crate::effects::motion_blur::MotionBlurPipelines::new(&self.context.device)
        });
        if self.context.shares_one_gl_context() {
            return;
        }
        let variants = [
            (
                false,
                &self.pipelines.main_shader_module,
                &self.pipelines.main_pipeline_layout,
            ),
            (true, &sixteen_bit.shader, &sixteen_bit.layout),
            (true, &float.shader, &float.layout),
        ];
        let feature_sets = std::iter::once(0).chain(crate::render::gpu::pipelines::SHADER_FEATURES);
        for (is_high_precision, shader, layout) in variants {
            for features in feature_sets.clone() {
                let mut constants = vec![("FEATURES", features as f64)];
                if is_high_precision {
                    constants.push(("HIGH_PRECISION_OUTPUT", 1.0));
                }
                let _ =
                    self.context
                        .device
                        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                            label: Some("Specialized Compute Pipeline"),
                            layout: Some(layout),
                            module: shader,
                            entry_point: Some("main"),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                constants: &constants,
                                ..Default::default()
                            },
                            cache: None,
                        });
            }
        }
    }

    fn high_precision_pipeline(&self, precision: RenderOutputPrecision) -> &HighPrecisionPipeline {
        let slot = if precision == RenderOutputPrecision::SixteenBit {
            &self.pipelines.sixteen_bit_pipeline
        } else {
            &self.pipelines.float_pipeline
        };
        slot.get_or_init(|| {
            let device = &self.context.device;
            let mut entries = self.pipelines.main_bgl_entries.clone();
            entries[1].ty = wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: precision.texture_format(),
                view_dimension: wgpu::TextureViewDimension::D2,
            };
            let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("High Precision Main BGL"),
                entries: &entries,
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("High Precision Pipeline Layout"),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("High Precision Image Processing Shader"),
                source: wgpu::ShaderSource::Wgsl(output_shader_source(precision).into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("High Precision Compute Pipeline"),
                layout: Some(&layout),
                module: &shader,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("HIGH_PRECISION_OUTPUT", 1.0)],
                    ..Default::default()
                },
                cache: None,
            });
            HighPrecisionPipeline {
                bgl,
                pipeline,
                shader,
                layout,
            }
        })
    }

    fn hsl_probe_pipeline(&self) -> &wgpu::ComputePipeline {
        self.pipelines.hsl_probe_pipeline.get_or_init(|| {
            self.context
                .device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("HSL Probe Pipeline"),
                    layout: Some(&self.pipelines.main_pipeline_layout),
                    module: &self.pipelines.main_shader_module,
                    entry_point: Some("main"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("HSL_PROBE", 1.0)],
                        ..Default::default()
                    },
                    cache: None,
                })
        })
    }

    fn high_precision_tile(&self, format: wgpu::TextureFormat) -> Arc<HighPrecisionTile> {
        let mut tile = self
            .high_precision_tile
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = tile.as_ref().filter(|t| t.texture.format() == format) {
            return Arc::clone(existing);
        }
        *tile = None;
        let texture = self
            .context
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("High Precision Tile Output Texture"),
                size: self.tile_output_size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
        let view = texture.create_view(&Default::default());
        let created = Arc::new(HighPrecisionTile { texture, view });
        *tile = Some(Arc::clone(&created));
        created
    }

    fn light_maps(
        &self,
        input: &GpuImageEntry,
        job: crate::effects::light::LightJob,
    ) -> Result<Arc<crate::effects::light::LightMaps>, String> {
        let mut cache = self.light_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((key, maps)) = cache.as_ref()
            && *key == job
        {
            return Ok(Arc::clone(maps));
        }
        *cache = None;
        let maps = Arc::new(crate::effects::light::render(
            &self.context,
            &input.texture_view,
            (input.width, input.height),
            &job,
        )?);
        *cache = Some((job, Arc::clone(&maps)));
        Ok(maps)
    }

    pub fn run(
        &self,
        input: &GpuImageEntry,
        mask_texture_view: &wgpu::TextureView,
        mut request: RenderRequest,
        output_to_display: bool,
        output_precision: RenderOutputPrecision,
    ) -> Result<(RenderedPixels, u32, u32, u32, u32), String> {
        if request.lut.is_none() {
            request.adjustments.global.has_lut = 0;
        }
        request.adjustments.global.texel_scale = input.scale;
        let input_texture_view = &input.texture_view;
        let gf_coeffs_view = &input.gf_coeffs_view;
        let tone_base_view = &input.tone_base_view;
        let haze_view = &input.haze_view;
        let airlight_view = &input.airlight_view;
        let (width, height) = (input.width, input.height);
        let device = &self.context.device;
        let queue = &self.context.queue;
        let scale = (width.min(height) as f32) / 1080.0;
        const MAX_MASK_BINDINGS: u32 = 1;

        let display_textures =
            output_to_display.then(|| self.display_textures(output_precision.texture_format()));

        let high_precision_tile = output_precision
            .is_high()
            .then(|| self.high_precision_tile(output_precision.texture_format()));
        let output_pipeline = if request.hsl_probe {
            self.hsl_probe_pipeline().clone()
        } else {
            self.main_pipeline_for(output_precision, shader_features(&request.adjustments))
        };
        let (output_bgl, output_tile_texture, output_tile_view, bytes_per_pixel) =
            if let Some(high_precision_tile) = &high_precision_tile {
                let hp = self.high_precision_pipeline(output_precision);
                (
                    &hp.bgl,
                    &high_precision_tile.texture,
                    &high_precision_tile.view,
                    8,
                )
            } else {
                (
                    &self.pipelines.main_bgl,
                    &self.tile_output_texture,
                    &self.tile_output_texture_view,
                    4,
                )
            };

        let bounds = request.roi.unwrap_or(Roi {
            x: 0,
            y: 0,
            width,
            height,
        });
        let out_width = bounds.width;
        let out_height = bounds.height;
        let lut_texture_view = match &request.lut {
            Some(lut) => crate::render::gpu::compute::lut_view(&self.context, lut),
            None => self.pipelines.dummy_lut_view.clone(),
        };

        let adjustments = request.adjustments;
        let light = match crate::effects::light::LightJob::new(input.id, &adjustments) {
            Some(job) => Some(self.light_maps(input, job)?),
            None => None,
        };
        let light_view = |pick: fn(
            &crate::effects::light::LightMaps,
        ) -> Option<&crate::render::gpu::compute::Slot>| {
            light
                .as_deref()
                .and_then(pick)
                .map_or(&self.pipelines.dummy_blur_view, |slot| &slot.view)
        };

        const TILE_SIZE: u32 = 2048;
        const TILE_OVERLAP: u32 = 128;

        let output_len = if output_to_display {
            0
        } else {
            (out_width * out_height * 4) as usize
        };
        let mut final_pixels = if output_precision.is_high() {
            RenderedPixels::U16(vec![0u16; output_len])
        } else {
            RenderedPixels::U8(vec![0u8; output_len])
        };

        let start_tile_x = bounds.x / TILE_SIZE;
        let start_tile_y = bounds.y / TILE_SIZE;
        let end_tile_x = (bounds.x + bounds.width).div_ceil(TILE_SIZE);
        let end_tile_y = (bounds.y + bounds.height).div_ceil(TILE_SIZE);

        for tile_y in start_tile_y..end_tile_y {
            for tile_x in start_tile_x..end_tile_x {
                let x_start_unclamped = tile_x * TILE_SIZE;
                let y_start_unclamped = tile_y * TILE_SIZE;

                let x_start = x_start_unclamped.max(bounds.x);
                let y_start = y_start_unclamped.max(bounds.y);
                let x_end = (x_start_unclamped + TILE_SIZE)
                    .min(bounds.x + bounds.width)
                    .min(width);
                let y_end = (y_start_unclamped + TILE_SIZE)
                    .min(bounds.y + bounds.height)
                    .min(height);

                let tile_width = x_end - x_start;
                let tile_height = y_end - y_start;

                let input_x_start = (x_start as i32 - TILE_OVERLAP as i32).max(0) as u32;
                let input_y_start = (y_start as i32 - TILE_OVERLAP as i32).max(0) as u32;
                let input_x_end = (x_end + TILE_OVERLAP).min(width);
                let input_y_end = (y_end + TILE_OVERLAP).min(height);
                let input_width = input_x_end - input_x_start;
                let input_height = input_y_end - input_y_start;

                let run_blur = |base_radius: f32, output_view: &wgpu::TextureView| -> bool {
                    let radius = (base_radius * scale).ceil().max(1.0) as u32;
                    if radius == 0 {
                        return false;
                    }

                    let params = BlurParams {
                        radius,
                        tile_offset_x: input_x_start,
                        tile_offset_y: input_y_start,
                        input_width,
                        input_height,
                        _pad1: 0,
                        _pad2: 0,
                        _pad3: 0,
                    };

                    let source = Some((input.id, params));
                    if *self.blur_source.lock().unwrap_or_else(|e| e.into_inner()) == source {
                        return true;
                    }

                    queue.write_buffer(&self.blur_params_buffer, 0, bytemuck::bytes_of(&params));

                    let mut blur_encoder = device.create_command_encoder(&Default::default());

                    let h_blur_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("H-Blur BG"),
                        layout: &self.pipelines.blur_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(input_texture_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&self.ping_pong_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: self.blur_params_buffer.as_entire_binding(),
                            },
                        ],
                    });

                    let direct = radius <= DIRECT_BLUR_MAX_RADIUS;

                    {
                        let mut cpass = blur_encoder.begin_compute_pass(&Default::default());
                        cpass.set_pipeline(if direct {
                            &self.pipelines.h_blur_direct_pipeline
                        } else {
                            &self.pipelines.h_blur_pipeline
                        });
                        cpass.set_bind_group(0, &h_blur_bg, &[]);
                        cpass.dispatch_workgroups(
                            input_width.div_ceil(BLUR_H_GROUP_WIDTH),
                            input_height,
                            1,
                        );
                    }

                    let v_blur_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("V-Blur BG"),
                        layout: &self.pipelines.blur_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&self.ping_pong_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(output_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: self.blur_params_buffer.as_entire_binding(),
                            },
                        ],
                    });

                    {
                        let mut cpass = blur_encoder.begin_compute_pass(&Default::default());
                        cpass.set_bind_group(0, &v_blur_bg, &[]);
                        if direct {
                            cpass.set_pipeline(&self.pipelines.v_blur_direct_pipeline);
                            cpass.dispatch_workgroups(input_width, input_height.div_ceil(256), 1);
                        } else {
                            cpass.set_pipeline(&self.pipelines.v_blur_pipeline);
                            cpass.dispatch_workgroups(
                                input_width.div_ceil(BLUR_V_GROUP_SIZE.0),
                                input_height.div_ceil(BLUR_V_GROUP_SIZE.1),
                                1,
                            );
                        }
                    }

                    queue.submit(Some(blur_encoder.finish()));
                    *self.blur_source.lock().unwrap_or_else(|e| e.into_inner()) = source;
                    true
                };

                let need_sharpen = adjustments.global.sharpness != 0.0
                    || adjustments
                        .mask_adjustments
                        .iter()
                        .take(adjustments.mask_count as usize)
                        .any(|m| m.sharpness != 0.0);

                let need_grain_softness = adjustments.global.grain_softness > 0.0;
                let did_create_sharpness_blur = (need_sharpen || need_grain_softness)
                    && run_blur(1.0, &self.sharpness_blur_view);

                let mut main_encoder = device.create_command_encoder(&Default::default());

                let mut tile_adjustments = adjustments;
                tile_adjustments.tile_offset_x = input_x_start;
                tile_adjustments.tile_offset_y = input_y_start;
                queue.write_buffer(
                    &self.adjustments_buffer,
                    0,
                    bytemuck::bytes_of(&tile_adjustments),
                );

                let mut bind_group_entries = vec![
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(input_texture_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(output_tile_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.adjustments_buffer.as_entire_binding(),
                    },
                ];
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(mask_texture_view),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 3 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(&lut_texture_view),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 4 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.lut_sampler),
                });

                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 5 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(if did_create_sharpness_blur {
                        &self.sharpness_blur_view
                    } else {
                        &self.pipelines.dummy_blur_view
                    }),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 8 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(light_view(|maps| {
                        maps.bloom.as_ref()
                    })),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 9 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(light_view(|maps| {
                        maps.flare.as_ref()
                    })),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 10 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.light_sampler),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 11 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(gf_coeffs_view),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 12 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(tone_base_view),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 13 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(haze_view),
                });
                bind_group_entries.push(wgpu::BindGroupEntry {
                    binding: 14 + MAX_MASK_BINDINGS,
                    resource: wgpu::BindingResource::TextureView(airlight_view),
                });

                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Tile Bind Group"),
                    layout: output_bgl,
                    entries: &bind_group_entries,
                });

                {
                    let mut compute_pass = main_encoder.begin_compute_pass(&Default::default());
                    compute_pass.set_pipeline(&output_pipeline);
                    compute_pass.set_bind_group(0, &bind_group, &[]);
                    compute_pass.dispatch_workgroups(
                        input_width.div_ceil(8),
                        input_height.div_ceil(8),
                        1,
                    );
                }

                let crop_x_start = x_start - input_x_start;
                let crop_y_start = y_start - input_y_start;

                if let Some(display_textures) = &display_textures {
                    main_encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: output_tile_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: crop_x_start,
                                y: crop_y_start,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &display_textures.working_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: x_start,
                                y: y_start,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: tile_width,
                            height: tile_height,
                            depth_or_array_layers: 1,
                        },
                    );
                }

                queue.submit(Some(main_encoder.finish()));

                if !output_to_display {
                    let processed_tile_data = read_texture_data_roi(
                        device,
                        queue,
                        output_tile_texture,
                        wgpu::Origin3d {
                            x: crop_x_start,
                            y: crop_y_start,
                            z: 0,
                        },
                        wgpu::Extent3d {
                            width: tile_width,
                            height: tile_height,
                            depth_or_array_layers: 1,
                        },
                        bytes_per_pixel,
                    )?;

                    match &mut final_pixels {
                        RenderedPixels::U8(final_pixels) => {
                            for row in 0..tile_height {
                                let final_y = y_start + row - bounds.y;
                                let final_x = x_start - bounds.x;
                                let final_row_offset = (final_y * out_width + final_x) as usize * 4;
                                let source_row_offset = (row * tile_width) as usize * 4;
                                let copy_bytes = (tile_width * 4) as usize;

                                final_pixels[final_row_offset..final_row_offset + copy_bytes]
                                    .copy_from_slice(
                                        &processed_tile_data
                                            [source_row_offset..source_row_offset + copy_bytes],
                                    );
                            }
                        }
                        RenderedPixels::U16(final_pixels) => {
                            for row in 0..tile_height {
                                let final_y = y_start + row - bounds.y;
                                let final_x = x_start - bounds.x;
                                let final_row_offset = (final_y * out_width + final_x) as usize * 4;
                                let source_pixel_offset = (row * tile_width) as usize;

                                for sample in 0..(tile_width as usize * 4) {
                                    let source_byte_offset = (source_pixel_offset * 4 + sample) * 2;
                                    final_pixels[final_row_offset + sample] = u16::from_ne_bytes([
                                        processed_tile_data[source_byte_offset],
                                        processed_tile_data[source_byte_offset + 1],
                                    ]);
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok((final_pixels, out_width, out_height, bounds.x, bounds.y))
    }
}

impl DisplayTextures {
    pub fn has_edited_frame(&self) -> bool {
        self.edited_frame_ready.load(Ordering::Acquire)
    }

    pub fn mark_edited_frame(&self) {
        self.edited_frame_ready.store(true, Ordering::Release);
    }
}

pub struct DisplayTextures {
    edited_frame_ready: std::sync::atomic::AtomicBool,
    pub format: wgpu::TextureFormat,
    pub working_texture: wgpu::Texture,
    pub output_texture: wgpu::Texture,
    pub output_texture_view: wgpu::TextureView,
}

#[cfg(test)]
mod readback_tests {
    use super::{Roi, padded_bytes_per_row, wait_in_steps};
    use std::time::Duration;

    fn edges(roi: Roi) -> (u32, u32, u32, u32) {
        (roi.x, roi.y, roi.x + roi.width, roi.y + roi.height)
    }

    #[test]
    fn roi_stays_inside_the_image() {
        let roi = Roi::from_normalized((0.5003, 0.25, 0.4999, 0.75), 1000, 600).unwrap();
        assert_eq!(edges(roi), (500, 150, 1000, 600));
        let roi = Roi::from_normalized((0.875, 0.875, 0.5, 0.5), 100, 100).unwrap();
        assert_eq!(edges(roi), (87, 87, 100, 100));
    }

    #[test]
    fn roi_never_collapses_to_zero_pixels() {
        let roi = Roi::from_normalized((0.5, 0.5, 0.0001, 0.0), 960, 640).unwrap();
        assert_eq!((roi.width, roi.height), (1, 1));
        let roi = Roi::from_normalized((1.0, 1.0, 0.1, 0.1), 960, 640).unwrap();
        assert_eq!(edges(roi), (959, 639, 960, 640));
    }

    #[test]
    fn roi_rejects_empty_images_and_nan() {
        assert!(Roi::from_normalized((0.0, 0.0, 1.0, 1.0), 0, 10).is_none());
        assert!(Roi::from_normalized((f32::NAN, 0.0, 1.0, 1.0), 10, 10).is_none());
    }

    #[test]
    fn rows_are_padded_to_the_copy_alignment() {
        assert_eq!(padded_bytes_per_row(64, 4), 256);
        assert_eq!(padded_bytes_per_row(65, 4), 512);
        assert_eq!(padded_bytes_per_row(1, 8), 256);
        assert_eq!(padded_bytes_per_row(6000, 4), 24064);
        assert_eq!(padded_bytes_per_row(0, 4), 0);
    }

    #[test]
    fn early_timeouts_are_retried_until_the_work_finishes() {
        let mut calls = 0;
        let result = wait_in_steps(Duration::from_secs(5), Duration::from_millis(10), |_| {
            calls += 1;
            if calls < 4 {
                Err(wgpu::PollError::Timeout)
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok());
        assert_eq!(calls, 4);
    }

    #[test]
    fn gives_up_after_the_total_timeout() {
        let result = wait_in_steps(
            Duration::from_millis(20),
            Duration::from_millis(5),
            |step| {
                assert!(step <= Duration::from_millis(5));
                std::thread::sleep(step);
                Err(wgpu::PollError::Timeout)
            },
        );
        assert!(matches!(result, Err(wgpu::PollError::Timeout)));
    }

    #[test]
    fn other_errors_are_returned_at_once() {
        let mut calls = 0;
        let result = wait_in_steps(Duration::from_secs(5), Duration::from_millis(10), |_| {
            calls += 1;
            Err(wgpu::PollError::WrongSubmissionIndex(2, 1))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}
