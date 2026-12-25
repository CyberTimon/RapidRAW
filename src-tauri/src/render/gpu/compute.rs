use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::convert::Infallible;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use half::f16;
use half::slice::HalfFloatSliceExt;
use image::{DynamicImage, GenericImageView};
use rayon::prelude::*;
use wgpu::util::DeviceExt;

use crate::adjustments::lut_processing::Lut;
use crate::render::color_space::with_shader_prelude;
use crate::render::gpu::context::GpuContext;

pub const KEEP_ZW: u32 = 1;
pub const RGB_MODE: u32 = 2;
const GUIDE_CHANNEL: u32 = 4;
pub const IMAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const WORKGROUP: u32 = 8;
const POOL_SHARE: u64 = 12;
const MIN_POOL_KEEP_BYTES: u64 = 128 << 20;
const POOL_KEEP_BYTES: u64 = 768 << 20;
const POOL_LARGE_SLOT_BYTES: u64 = 96 << 20;
const POOL_KEEP_ENCODES: u64 = 8;
const POOL_LARGE_KEEP_ENCODES: u64 = 2;
const MAP_CACHE_ENTRIES: usize = 6;
const MAP_SHARE: u64 = 32;
const MIN_MAP_CACHE_BYTES: u64 = 64 << 20;
const MAP_CACHE_BYTES: u64 = 256 << 20;
const UPLOAD_STRIP_BYTES: usize = 16 << 20;
const LUT_TEXTURES: usize = 4;
const COMMON_SOURCE: &str = include_str!("../../shaders/compute_common.wgsl");

const COMMON_PARAMS: &str =
    "struct Params { grid: Grid }\n@group(0) @binding(7) var<uniform> params: Params;\n";

#[repr(C)]
#[derive(Debug, Default, Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Grid {
    pub dst: [u32; 2],
    pub src: [u32; 2],
    pub radius: u32,
    pub channel: u32,
    pub flags: u32,
    pub eps: f32,
}

impl Grid {
    pub fn new(dst: (u32, u32)) -> Self {
        Self {
            dst: [dst.0, dst.1],
            ..Default::default()
        }
    }

    pub fn with_src(self, src: (u32, u32)) -> Self {
        Self {
            src: [src.0, src.1],
            ..self
        }
    }
}

#[derive(Clone, Copy)]
pub enum Group {
    Common,
    Transform,
    Relight,
    Fog,
    LensBlur,
    Light,
    Video,
    VideoCompose,
    Pixelate,
    Flow,
    RangeMask,
    Live,
    Denoise,
    Viewpoint,
}

impl Group {
    const ALL: [Group; 14] = [
        Group::Common,
        Group::Transform,
        Group::Relight,
        Group::Fog,
        Group::LensBlur,
        Group::Light,
        Group::Video,
        Group::VideoCompose,
        Group::Pixelate,
        Group::Flow,
        Group::RangeMask,
        Group::Live,
        Group::Denoise,
        Group::Viewpoint,
    ];

    fn source(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Group::Common => (
                COMMON_PARAMS,
                &["box_h", "box_v", "area_down", "gf_pack", "gf_coeffs"],
            ),
            Group::Transform => (
                include_str!("../../shaders/transform.wgsl"),
                &["tf_warp", "tf_frame", "tf_downscale", "tf_grain"],
            ),
            Group::Relight => (
                include_str!("../../shaders/relight.wgsl"),
                &["rl_merge", "rl_depth", "rl_shadow", "rl_apply"],
            ),
            Group::Fog => (
                include_str!("../../shaders/fog.wgsl"),
                &["fog_noise_map", "fog_stats", "fog_bloom", "fog_apply"],
            ),
            Group::LensBlur => (
                include_str!("../../shaders/lens_blur.wgsl"),
                &[
                    "lb_luma",
                    "lb_guide",
                    "lb_pack",
                    "lb_coeffs",
                    "lb_coc",
                    "lb_median_h",
                    "lb_median_v",
                    "lb_down",
                    "lb_tiles",
                    "lb_gather",
                    "lb_accum",
                    "lb_lin",
                    "lb_bloom",
                    "lb_final",
                ],
            ),
            Group::Light => (
                include_str!("../../shaders/light_effects.wgsl"),
                &[
                    "lt_prefilter",
                    "lt_down",
                    "lt_up",
                    "lt_source",
                    "lt_aperture",
                    "lt_flare",
                ],
            ),
            Group::Pixelate => (include_str!("../../shaders/pixelate.wgsl"), &["px_apply"]),
            Group::Video => (
                concat!(
                    include_str!("../../shaders/video.wgsl"),
                    "\n",
                    include_str!("../../shaders/lut.wgsl")
                ),
                &[
                    "vd_to_working",
                    "vd_frame_to_working",
                    "vd_encode_hdr",
                    "vd_overlay_to_output",
                ],
            ),
            Group::VideoCompose => (
                include_str!("../../shaders/video_compose.wgsl"),
                &[
                    "vc_fill",
                    "vc_premultiply",
                    "vc_composite",
                    "vc_pin",
                    "vc_transition",
                    "vc_glitch",
                    "vc_wash",
                    "vc_half",
                    "vc_gauss",
                    "vc_blur_mix",
                    "vc_reveal",
                    "vc_round",
                    "vc_text_reveal",
                    "vc_text_highlight",
                    "vc_cutout",
                    "vc_matte",
                    "vc_window",
                    "vc_pack",
                ],
            ),
            Group::Flow => (
                include_str!("../../shaders/optical_flow.wgsl"),
                &[
                    "fl_luma",
                    "fl_down",
                    "fl_grad",
                    "fl_patch",
                    "fl_densify",
                    "fl_agree",
                    "fl_field",
                    "fl_trust",
                    "fl_pull",
                    "fl_push",
                    "fl_front",
                    "fl_select",
                    "fl_clean",
                    "fl_splat",
                    "fl_resolve",
                    "fl_fill",
                    "fl_synth",
                    "fl_link",
                    "fl_carry",
                    "fl_chain",
                    "fl_temporal",
                ],
            ),
            Group::RangeMask => (
                include_str!("../../shaders/range_mask.wgsl"),
                &[
                    "rm_eval",
                    "rm_grow",
                    "rm_blur",
                    "rm_combine",
                    "rm_pack",
                    "rm_cutout",
                ],
            ),
            Group::Live => (
                include_str!("../../shaders/live.wgsl"),
                &[
                    "lv_copy",
                    "lv_clone",
                    "lv_seed",
                    "lv_push",
                    "lv_pull",
                    "lv_relax",
                    "lv_heal",
                    "lv_gauss_h",
                    "lv_gauss_v",
                    "lv_retouch",
                    "lv_liquify",
                    "lv_fill_seed",
                    "lv_fill",
                ],
            ),
            Group::Denoise => (
                include_str!("../../shaders/denoise.wgsl"),
                &[
                    "dn_hard",
                    "dn_wiener",
                    "dn_hard3",
                    "dn_wiener3",
                    "dn_single",
                    "dn_hard4",
                    "dn_wiener4",
                    "dn_guided",
                    "dn_stab",
                    "dn_down",
                    "dn_strength",
                    "dn_resid",
                    "dn_fuse",
                    "dn_final",
                    "dn_floor",
                    "dn_activity",
                    "dn_coefs",
                    "dn_select",
                    "dn_opaque",
                    "dn_guide0",
                    "dn_da3d",
                    "dn_da3d_pick",
                    "dn_refine",
                ],
            ),
            Group::Viewpoint => (
                include_str!("../../shaders/viewpoint.wgsl"),
                &["vp_splat", "vp_resolve"],
            ),
        }
    }
}

pub struct ComputePipelines {
    layout: wgpu::PipelineLayout,
    bgl: wgpu::BindGroupLayout,
    groups: [OnceLock<HashMap<&'static str, wgpu::ComputePipeline>>; Group::ALL.len()],
    dummy_view: wgpu::TextureView,
    dummy_layers: wgpu::TextureView,
    dummy_f32: wgpu::TextureView,
    dummy_f16: wgpu::TextureView,
    dummy_r32: wgpu::TextureView,
    dummy_scratch: wgpu::Buffer,
    dummy_data: wgpu::Buffer,
    dummy_lut: wgpu::TextureView,
    luts: Mutex<Vec<(Arc<Lut>, wgpu::TextureView)>>,
    pool: Mutex<Vec<Slot>>,
    buffers: Mutex<Vec<(wgpu::Buffer, u64)>>,
    maps: Mutex<Vec<(u64, u64, Slot)>>,
    encodes: AtomicU64,
}

impl ComputePipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let texture = |view_dimension| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension,
            multisampled: false,
        };
        let storage = |format| wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let flat = wgpu::TextureViewDimension::D2;

        let mut entries: Vec<wgpu::BindGroupLayoutEntry> = (0..6)
            .map(|binding| entry(binding, texture(flat)))
            .collect();
        entries.extend([
            entry(6, texture(wgpu::TextureViewDimension::D2Array)),
            entry(7, buffer(wgpu::BufferBindingType::Uniform)),
            entry(8, storage(wgpu::TextureFormat::Rgba32Float)),
            entry(9, storage(IMAGE_FORMAT)),
            entry(10, storage(wgpu::TextureFormat::R32Float)),
            entry(
                11,
                buffer(wgpu::BufferBindingType::Storage { read_only: false }),
            ),
            entry(
                12,
                buffer(wgpu::BufferBindingType::Storage { read_only: true }),
            ),
            entry(13, texture(wgpu::TextureViewDimension::D3)),
        ]);
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Compute BGL"),
            entries: &entries,
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Compute Layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

        let dummy = |format, usage, layers: wgpu::TextureViewDimension| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Compute Dummy"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: match layers {
                            wgpu::TextureViewDimension::D2Array => 2,
                            _ => 1,
                        },
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(layers),
                    ..Default::default()
                })
        };
        let dummy_buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Compute Dummy Buffer"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let sampled = wgpu::TextureUsages::TEXTURE_BINDING;
        let written = wgpu::TextureUsages::STORAGE_BINDING;

        Self {
            dummy_view: dummy(wgpu::TextureFormat::Rgba32Float, sampled, flat),
            dummy_layers: dummy(
                wgpu::TextureFormat::Rgba32Float,
                sampled,
                wgpu::TextureViewDimension::D2Array,
            ),
            dummy_f32: dummy(wgpu::TextureFormat::Rgba32Float, written, flat),
            dummy_f16: dummy(IMAGE_FORMAT, written, flat),
            dummy_r32: dummy(wgpu::TextureFormat::R32Float, written, flat),
            dummy_scratch: dummy_buffer(),
            dummy_data: dummy_buffer(),
            dummy_lut: device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Compute Dummy LUT"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: IMAGE_FORMAT,
                    usage: sampled,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default()),
            luts: Mutex::new(Vec::new()),
            groups: Default::default(),
            pool: Mutex::new(Vec::new()),
            buffers: Mutex::new(Vec::new()),
            maps: Mutex::new(Vec::new()),
            encodes: AtomicU64::new(0),
            layout,
            bgl,
        }
    }

    pub fn warm(&self, device: &wgpu::Device) {
        for group in Group::ALL.into_iter().filter(|group| {
            !matches!(
                group,
                Group::Video | Group::VideoCompose | Group::Flow | Group::RangeMask
            )
        }) {
            self.compiled(device, group);
        }
    }

    #[cfg(test)]
    pub fn warm_all(&self, device: &wgpu::Device) {
        for group in Group::ALL {
            self.compiled(device, group);
        }
    }

    fn lut_view(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        lut: &Arc<Lut>,
    ) -> wgpu::TextureView {
        let mut luts = self.luts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = luts.iter().position(|(cached, _)| Arc::ptr_eq(cached, lut)) {
            let used = luts.remove(index);
            let view = used.1.clone();
            luts.push(used);
            return view;
        }
        let texels: Vec<f16> = lut
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 1.0].map(f16::from_f32))
            .collect();
        let view = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("LUT 3D Texture"),
                    size: wgpu::Extent3d {
                        width: lut.size,
                        height: lut.size,
                        depth_or_array_layers: lut.size,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: IMAGE_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::MipMajor,
                bytemuck::cast_slice(&texels),
            )
            .create_view(&Default::default());
        if luts.len() >= LUT_TEXTURES {
            luts.remove(0);
        }
        luts.push((Arc::clone(lut), view.clone()));
        view
    }

    fn pipeline(&self, device: &wgpu::Device, group: Group, entry: &str) -> &wgpu::ComputePipeline {
        &self.compiled(device, group)[entry]
    }

    fn compiled(
        &self,
        device: &wgpu::Device,
        group: Group,
    ) -> &HashMap<&'static str, wgpu::ComputePipeline> {
        self.groups[group as usize].get_or_init(|| {
            let (source, entries) = group.source();
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Compute Shader"),
                source: wgpu::ShaderSource::Wgsl(
                    with_shader_prelude(&format!("{}\n{}", source, COMMON_SOURCE)).into(),
                ),
            });
            entries
                .iter()
                .map(|&name| {
                    let pipeline =
                        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                            label: Some(name),
                            layout: Some(&self.layout),
                            module: &shader,
                            entry_point: Some(name),
                            compilation_options: wgpu::PipelineCompilationOptions {
                                zero_initialize_workgroup_memory: !matches!(group, Group::Denoise),
                                ..Default::default()
                            },
                            cache: None,
                        });
                    (name, pipeline)
                })
                .collect()
        })
    }
}

#[derive(Clone)]
pub struct Slot {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
    format: wgpu::TextureFormat,
    layers: u32,
    last_encode: u64,
}

impl Slot {
    fn texel_bytes(&self) -> u32 {
        match self.format {
            wgpu::TextureFormat::Rgba32Float => 16,
            IMAGE_FORMAT => 8,
            _ => 4,
        }
    }

    pub fn bytes(&self) -> u64 {
        self.size.0 as u64
            * self.size.1 as u64
            * self.layers.max(1) as u64
            * self.texel_bytes() as u64
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MapKey {
    pub slot: u64,
    pub version: u64,
}

pub struct Tex {
    slot: Option<Slot>,
    free: Rc<RefCell<Vec<Slot>>>,
}

impl Tex {
    pub fn detach(mut self) -> Slot {
        self.slot.take().unwrap()
    }
}

impl std::ops::Deref for Tex {
    type Target = Slot;

    fn deref(&self) -> &Slot {
        self.slot.as_ref().unwrap()
    }
}

impl Drop for Tex {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            self.free.borrow_mut().push(slot);
        }
    }
}

#[derive(Clone, Copy)]
pub enum Out<'a> {
    F32(&'a wgpu::TextureView),
    F16(&'a wgpu::TextureView),
    R32(&'a wgpu::TextureView),
    Both(&'a wgpu::TextureView, &'a wgpu::TextureView),
    None,
}

#[derive(Clone, Copy, Default)]
pub struct Bind<'a> {
    pub layers: Option<&'a wgpu::TextureView>,
    pub scratch: Option<&'a wgpu::Buffer>,
    pub data: Option<&'a wgpu::Buffer>,
    pub lut: Option<&'a wgpu::TextureView>,
    pub groups: Option<(u32, u32)>,
}

pub struct ComputeEncoder<'a> {
    pub device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipelines: &'a ComputePipelines,
    encode_index: u64,
    map_budget: u64,
    pub encoder: wgpu::CommandEncoder,
    free: Rc<RefCell<Vec<Slot>>>,
    buffers: Vec<(wgpu::Buffer, u64)>,
}

pub fn lut_view(context: &GpuContext, lut: &Arc<Lut>) -> wgpu::TextureView {
    context
        .compute
        .get_or_init(|| ComputePipelines::new(&context.device))
        .lut_view(&context.device, &context.queue, lut)
}

pub fn encode<T>(
    context: &GpuContext,
    build: impl FnOnce(&mut ComputeEncoder) -> T,
) -> Result<T, String> {
    encode_submitted(context, build).map(|(output, _)| output)
}

fn should_retain_pool_slot(bytes: u64, last_encode: u64, encode_index: u64) -> bool {
    let keep_encodes = if bytes > POOL_LARGE_SLOT_BYTES {
        POOL_LARGE_KEEP_ENCODES
    } else {
        POOL_KEEP_ENCODES
    };
    encode_index - last_encode.min(encode_index) < keep_encodes
}

pub fn encode_submitted<T>(
    context: &GpuContext,
    build: impl FnOnce(&mut ComputeEncoder) -> T,
) -> Result<(T, Option<wgpu::SubmissionIndex>), String> {
    let device = &context.device;
    let pipelines = context
        .compute
        .get_or_init(|| ComputePipelines::new(device));
    let out_of_memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let invalid = device.push_error_scope(wgpu::ErrorFilter::Validation);

    let free = std::mem::take(&mut *pipelines.pool.lock().unwrap_or_else(|e| e.into_inner()));
    let buffers = std::mem::take(&mut *pipelines.buffers.lock().unwrap_or_else(|e| e.into_inner()));
    let encode_index = pipelines.encodes.fetch_add(1, Ordering::Relaxed) + 1;
    let mut enc = ComputeEncoder {
        device,
        queue: &context.queue,
        pipelines,
        encode_index,
        map_budget: memory_share(context, MAP_SHARE, MIN_MAP_CACHE_BYTES, MAP_CACHE_BYTES),
        encoder: device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Compute Encoder"),
        }),
        free: Rc::new(RefCell::new(free)),
        buffers,
    };
    let output = build(&mut enc);
    let ComputeEncoder {
        encoder,
        free,
        mut buffers,
        ..
    } = enc;
    let submission = context.queue.submit(Some(encoder.finish()));

    let invalid = pollster::block_on(invalid.pop());
    if let Some(error) = pollster::block_on(out_of_memory.pop()).or(invalid) {
        pipelines
            .maps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        return Err(error.to_string());
    }

    let free = Rc::try_unwrap(free)
        .map(RefCell::into_inner)
        .unwrap_or_default();
    let mut pool = pipelines.pool.lock().unwrap_or_else(|e| e.into_inner());
    pool.extend(free);
    pool.retain(|slot| should_retain_pool_slot(slot.bytes(), slot.last_encode, encode_index));
    let keep = memory_share(context, POOL_SHARE, MIN_POOL_KEEP_BYTES, POOL_KEEP_BYTES);
    let mut kept = 0u64;
    let mut index = pool.len();
    while index > 0 {
        index -= 1;
        let bytes = pool[index].bytes();
        if kept + bytes > keep {
            pool.remove(index);
        } else {
            kept += bytes;
        }
    }
    drop(pool);
    let mut pool = pipelines.buffers.lock().unwrap_or_else(|e| e.into_inner());
    pool.append(&mut buffers);
    pool.retain(|(_, last)| encode_index - last.min(&encode_index) < POOL_KEEP_ENCODES);
    pool.sort_by_key(|(_, last)| std::cmp::Reverse(*last));
    let mut kept = 0u64;
    pool.retain(|(buffer, _)| {
        kept += buffer.size();
        kept <= keep
    });
    drop(pool);
    Ok((output, submission))
}

fn convert_rows_to_halves(src: &[f32], channels: usize, width: usize, halves: &mut [f16]) {
    halves
        .par_chunks_exact_mut(width * 4)
        .zip(src.par_chunks_exact(width * channels))
        .for_each(|(out, row)| {
            let mut rgba = vec![1.0f32; width * 4];
            for (dst, px) in rgba
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.chunks_exact(channels))
            {
                dst[..channels].copy_from_slice(px);
            }
            out.convert_from_f32_slice(&rgba);
        });
}

struct DeviceTag(Weak<wgpu::Device>);

impl DeviceTag {
    fn of(context: &GpuContext) -> Self {
        Self(Arc::downgrade(&context.device))
    }

    fn matches(&self, context: &GpuContext) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(&context.device))
    }
}

pub struct PerDevice<T> {
    device: DeviceTag,
    value: Option<T>,
}

impl<T> Default for PerDevice<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PerDevice<T> {
    pub const fn new() -> Self {
        Self {
            device: DeviceTag(Weak::new()),
            value: None,
        }
    }

    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    pub fn get_or_insert_with(&mut self, context: &GpuContext, make: impl FnOnce() -> T) -> &mut T {
        let Ok(value) = self.get_or_try_insert_with(context, || Ok::<T, Infallible>(make()));
        value
    }

    pub fn get_or_try_insert_with<E>(
        &mut self,
        context: &GpuContext,
        make: impl FnOnce() -> Result<T, E>,
    ) -> Result<&mut T, E> {
        let value = match self.value.take().filter(|_| self.device.matches(context)) {
            Some(value) => value,
            None => {
                let value = make()?;
                self.device = DeviceTag::of(context);
                value
            }
        };
        Ok(self.value.insert(value))
    }
}

const FALLBACK_ADAPTER_MEMORY: u64 = 2 << 30;
#[cfg(not(target_os = "macos"))]
const DEVICE_LOCAL_HEAP: u32 = 1;

#[cfg(target_os = "windows")]
fn dxgi_memory(context: &GpuContext) -> Option<u64> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
        IDXGIAdapter3, IDXGIFactory1,
    };
    use windows::core::Interface;

    let info = context.adapter.get_info();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        (0..)
            .map_while(|index| factory.EnumAdapters1(index).ok())
            .find_map(|adapter| {
                let desc = adapter.GetDesc1().ok()?;
                if desc.VendorId != info.vendor || desc.DeviceId != info.device {
                    return None;
                }
                let adapter: IDXGIAdapter3 = adapter.cast().ok()?;
                let mut memory = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                adapter
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut memory)
                    .ok()?;
                (memory.Budget > 0).then_some(memory.Budget)
            })
    }
}

#[cfg(not(target_os = "macos"))]
fn vulkan_memory(context: &GpuContext) -> Option<u64> {
    let adapter = unsafe { context.adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let properties = unsafe {
        adapter
            .shared_instance()
            .raw_instance()
            .get_physical_device_memory_properties(adapter.raw_physical_device())
    };
    properties.memory_heaps[..properties.memory_heap_count as usize]
        .iter()
        .filter(|heap| heap.flags.as_raw() & DEVICE_LOCAL_HEAP != 0)
        .map(|heap| heap.size)
        .max()
        .filter(|size| *size > 0)
}

#[cfg(target_os = "macos")]
fn metal_memory(context: &GpuContext) -> Option<u64> {
    let device = unsafe { context.device.as_hal::<wgpu::hal::api::Metal>() }?;
    let raw = &**device.raw_device();
    let size: u64 = unsafe { objc2::msg_send![raw, recommendedMaxWorkingSetSize] };
    (size > 0).then_some(size)
}

#[cfg(target_os = "windows")]
fn queried_memory(context: &GpuContext) -> Option<u64> {
    dxgi_memory(context).or_else(|| vulkan_memory(context))
}

#[cfg(target_os = "macos")]
fn queried_memory(context: &GpuContext) -> Option<u64> {
    metal_memory(context)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn queried_memory(context: &GpuContext) -> Option<u64> {
    vulkan_memory(context)
}

pub fn adapter_memory(context: &GpuContext) -> u64 {
    static KNOWN: Mutex<PerDevice<u64>> = Mutex::new(PerDevice::new());
    *KNOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(context, || {
            queried_memory(context).unwrap_or(FALLBACK_ADAPTER_MEMORY)
        })
}

pub fn memory_share(context: &GpuContext, share: u64, floor: u64, ceiling: u64) -> u64 {
    (adapter_memory(context) / share).clamp(floor, ceiling)
}

const UPLOADED_FRAMES: usize = 4;

type UploadedFrame = (Weak<DynamicImage>, DeviceTag, Slot);

static UPLOADED: Mutex<Vec<UploadedFrame>> = Mutex::new(Vec::new());

pub fn register_upload(context: &GpuContext, image: &Arc<DynamicImage>, slot: Slot) {
    let mut uploaded = UPLOADED.lock().unwrap_or_else(|e| e.into_inner());
    uploaded.retain(|(frame, device, _)| frame.strong_count() > 0 && device.matches(context));
    uploaded.push((Arc::downgrade(image), DeviceTag::of(context), slot));
    let excess = uploaded.len().saturating_sub(UPLOADED_FRAMES);
    uploaded.drain(..excess);
}

fn registered_upload(context: &GpuContext, image: &DynamicImage) -> Option<Slot> {
    UPLOADED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(frame, device, slot)| {
            std::ptr::eq(frame.as_ptr(), image)
                && frame.strong_count() > 0
                && device.matches(context)
                && slot.size == image.dimensions()
        })
        .map(|(_, _, slot)| slot.clone())
}

pub fn upload_image(context: &GpuContext, image: &DynamicImage) -> Slot {
    if let Some(slot) = registered_upload(context, image) {
        return slot;
    }
    let size = image.dimensions();
    let texture = context.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Source Image"),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: IMAGE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    let width = size.0 as usize;
    let strip_rows = (UPLOAD_STRIP_BYTES / (width * 8).max(1)).clamp(1, size.1.max(1) as usize);
    let mut halves = vec![f16::ZERO; width * 4 * strip_rows];
    for y in (0..size.1).step_by(strip_rows) {
        let rows = strip_rows.min((size.1 - y) as usize);
        let strip = &mut halves[..width * 4 * rows];
        let start = y as usize * width;
        let end = start + rows * width;
        match image {
            DynamicImage::ImageRgba32F(buffer) => {
                convert_rows_to_halves(&buffer.as_raw()[start * 4..end * 4], 4, width, strip)
            }
            DynamicImage::ImageRgb32F(buffer) => {
                convert_rows_to_halves(&buffer.as_raw()[start * 3..end * 3], 3, width, strip)
            }
            other => {
                let part = other.crop_imm(0, y, size.0, rows as u32);
                if part.color().has_alpha() {
                    convert_rows_to_halves(part.to_rgba32f().as_raw(), 4, width, strip)
                } else {
                    convert_rows_to_halves(part.to_rgb32f().as_raw(), 3, width, strip)
                }
            }
        }
        context.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(strip),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.0 * 8),
                rows_per_image: Some(rows as u32),
            },
            wgpu::Extent3d {
                width: size.0,
                height: rows as u32,
                depth_or_array_layers: 1,
            },
        );
        context.queue.submit([]);
    }

    let view = texture.create_view(&Default::default());
    Slot {
        texture,
        view,
        size,
        format: IMAGE_FORMAT,
        layers: 0,
        last_encode: 0,
    }
}

impl<'a> ComputeEncoder<'a> {
    pub fn texture(
        &self,
        label: &'static str,
        size: (u32, u32),
        format: wgpu::TextureFormat,
    ) -> Tex {
        self.allocate(label, size, 0, format)
    }

    pub fn layered(&self, label: &'static str, size: (u32, u32), layers: u32) -> Tex {
        self.allocate(label, size, layers.max(2), wgpu::TextureFormat::Rgba32Float)
    }

    pub fn lut(&self, lut: &Arc<Lut>) -> wgpu::TextureView {
        self.pipelines.lut_view(self.device, self.queue, lut)
    }

    fn allocate(
        &self,
        label: &'static str,
        size: (u32, u32),
        layers: u32,
        format: wgpu::TextureFormat,
    ) -> Tex {
        let reused = {
            let mut free = self.free.borrow_mut();
            free.iter()
                .rposition(|s| s.size == size && s.layers == layers && s.format == format)
                .map(|index| free.swap_remove(index))
        };
        let mut slot = reused.unwrap_or_else(|| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: layers.max(1),
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(if layers > 0 {
                    wgpu::TextureViewDimension::D2Array
                } else {
                    wgpu::TextureViewDimension::D2
                }),
                ..Default::default()
            });
            Slot {
                texture,
                view,
                size,
                format,
                layers,
                last_encode: 0,
            }
        });
        slot.last_encode = self.encode_index;
        Tex {
            slot: Some(slot),
            free: Rc::clone(&self.free),
        }
    }

    pub fn cached_map(
        &self,
        name: &'static str,
        map_key: MapKey,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        values: impl FnOnce() -> Vec<f32>,
    ) -> Slot {
        let key = {
            let mut hasher = DefaultHasher::new();
            (name, map_key.slot).hash(&mut hasher);
            hasher.finish()
        };
        let mut maps = self
            .pipelines
            .maps
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(index) = maps.iter().position(|(k, ..)| *k == key) {
            let (key, version, slot) = maps.remove(index);
            if version == map_key.version {
                maps.push((key, version, slot.clone()));
                return slot;
            }
            if slot.size == size && slot.format == format {
                self.queue.write_texture(
                    slot.texture.as_image_copy(),
                    bytemuck::cast_slice(&values()),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size.0 * slot.texel_bytes()),
                        rows_per_image: Some(size.1),
                    },
                    slot.texture.size(),
                );
                maps.push((key, map_key.version, slot.clone()));
                return slot;
            }
        }
        let slot = self.map(name, size, format, &values());
        let mut bytes: u64 = maps.iter().map(|(.., map)| map.bytes()).sum();
        while !maps.is_empty()
            && (maps.len() >= MAP_CACHE_ENTRIES || bytes + slot.bytes() > self.map_budget)
        {
            bytes -= maps.remove(0).2.bytes();
        }
        maps.push((key, map_key.version, slot.clone()));
        slot
    }

    pub fn map(
        &self,
        name: &'static str,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        values: &[f32],
    ) -> Slot {
        self.map_bytes(name, size, format, bytemuck::cast_slice(values))
    }

    pub fn map_bytes(
        &self,
        name: &'static str,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        bytes: &[u8],
    ) -> Slot {
        let texture = self.device.create_texture_with_data(
            self.queue,
            &wgpu::TextureDescriptor {
                label: Some(name),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::MipMajor,
            bytes,
        );
        let view = texture.create_view(&Default::default());
        Slot {
            texture,
            view,
            size,
            format,
            layers: 0,
            last_encode: 0,
        }
    }

    pub fn scratch(&mut self, label: &'static str, bytes: u64) -> wgpu::Buffer {
        let reused = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(_, (buffer, last))| *last != self.encode_index && buffer.size() >= bytes)
            .min_by_key(|(_, (buffer, _))| buffer.size())
            .map(|(index, _)| index);
        let buffer = match reused {
            Some(index) => self.buffers.swap_remove(index).0,
            None => self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
        };
        self.encoder.clear_buffer(&buffer, 0, Some(bytes));
        self.buffers.push((buffer.clone(), self.encode_index));
        buffer
    }

    pub fn buffer(&self, label: &'static str, bytes: &[u8]) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            })
    }

    fn uniform<P: bytemuck::Pod>(&self, params: &P) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Compute Params"),
                contents: bytemuck::bytes_of(params),
                usage: wgpu::BufferUsages::UNIFORM,
            })
    }

    fn bind_group(
        &self,
        uniform: &wgpu::Buffer,
        inputs: &[&wgpu::TextureView],
        out: Out,
        bind: Bind,
    ) -> wgpu::BindGroup {
        let pipes = self.pipelines;
        fn view(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        }
        let mut entries: Vec<wgpu::BindGroupEntry> = (0..6)
            .map(|i| {
                view(
                    i as u32,
                    inputs.get(i).copied().unwrap_or(&pipes.dummy_view),
                )
            })
            .collect();
        let (f32_out, f16_out, r32_out) = match out {
            Out::F32(v) => (v, &pipes.dummy_f16, &pipes.dummy_r32),
            Out::F16(v) => (&pipes.dummy_f32, v, &pipes.dummy_r32),
            Out::R32(v) => (&pipes.dummy_f32, &pipes.dummy_f16, v),
            Out::Both(f32_view, f16_view) => (f32_view, f16_view, &pipes.dummy_r32),
            Out::None => (&pipes.dummy_f32, &pipes.dummy_f16, &pipes.dummy_r32),
        };
        entries.extend([
            view(6, bind.layers.unwrap_or(&pipes.dummy_layers)),
            wgpu::BindGroupEntry {
                binding: 7,
                resource: uniform.as_entire_binding(),
            },
            view(8, f32_out),
            view(9, f16_out),
            view(10, r32_out),
            wgpu::BindGroupEntry {
                binding: 11,
                resource: bind
                    .scratch
                    .unwrap_or(&pipes.dummy_scratch)
                    .as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: bind.data.unwrap_or(&pipes.dummy_data).as_entire_binding(),
            },
            view(13, bind.lut.unwrap_or(&pipes.dummy_lut)),
        ]);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Compute BG"),
            layout: &pipes.bgl,
            entries: &entries,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run<P: bytemuck::Pod>(
        &mut self,
        group: Group,
        entry: &str,
        params: &P,
        dst: (u32, u32),
        inputs: &[&wgpu::TextureView],
        out: Out,
        bind: Bind,
    ) {
        let uniform = self.uniform(params);
        let bind_group = self.bind_group(&uniform, inputs, out, bind);
        let groups = bind
            .groups
            .unwrap_or((dst.0.div_ceil(WORKGROUP), dst.1.div_ceil(WORKGROUP)));
        let mut pass = self.encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(self.pipelines.pipeline(self.device, group, entry));
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
    }

    pub fn iterate<P: bytemuck::Pod>(
        &mut self,
        group: Group,
        entry: &str,
        params: &P,
        dst: (u32, u32),
        pair: [&Slot; 2],
        iterations: usize,
    ) -> usize {
        let uniform = self.uniform(params);
        let steps = [(0, 1), (1, 0)].map(|(from, to)| {
            self.bind_group(
                &uniform,
                &[&pair[from].view],
                Out::F32(&pair[to].view),
                Bind::default(),
            )
        });
        let mut pass = self.encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(self.pipelines.pipeline(self.device, group, entry));
        for step in 0..iterations {
            pass.set_bind_group(0, &steps[step % 2], &[]);
            pass.dispatch_workgroups(dst.0.div_ceil(WORKGROUP), dst.1.div_ceil(WORKGROUP), 1);
        }
        iterations % 2
    }

    pub fn blur(&mut self, src: Tex, radius: u32, passes: u32, flags: u32) -> Tex {
        let size = src.size;
        if radius == 0 || size.0 < 2 || size.1 < 2 {
            return src;
        }
        let grid = Grid {
            radius,
            flags,
            ..Grid::new(size)
        };
        let mut current = src;
        for _ in 0..passes {
            let tmp = self.texture("Compute Box", size, wgpu::TextureFormat::Rgba32Float);
            let out = self.texture("Compute Box", size, wgpu::TextureFormat::Rgba32Float);
            self.run(
                Group::Common,
                "box_h",
                &grid,
                size,
                &[&current.view],
                Out::F32(&tmp.view),
                Bind::default(),
            );
            self.run(
                Group::Common,
                "box_v",
                &grid,
                size,
                &[&tmp.view],
                Out::F32(&out.view),
                Bind::default(),
            );
            current = out;
        }
        current
    }

    pub fn area_down(&mut self, src: &Slot, size: (u32, u32), flags: u32) -> Tex {
        let out = self.texture("Compute Area", size, wgpu::TextureFormat::Rgba32Float);
        let grid = Grid {
            flags,
            ..Grid::new(size).with_src(src.size)
        };
        self.run(
            Group::Common,
            "area_down",
            &grid,
            size,
            &[&src.view],
            Out::F32(&out.view),
            Bind::default(),
        );
        out
    }

    pub fn guided_model(
        &mut self,
        guide: &Slot,
        p: &Slot,
        channel: u32,
        radius: u32,
        eps: f32,
    ) -> Tex {
        self.guided(guide, p, channel, radius, eps, 0)
    }

    pub fn self_guided_model(&mut self, p: &Slot, channel: u32, radius: u32, eps: f32) -> Tex {
        self.guided(p, p, channel, radius, eps, GUIDE_CHANNEL)
    }

    fn guided(
        &mut self,
        guide: &Slot,
        p: &Slot,
        channel: u32,
        radius: u32,
        eps: f32,
        flags: u32,
    ) -> Tex {
        let size = guide.size;
        let grid = Grid {
            channel,
            eps,
            flags,
            ..Grid::new(size)
        };
        let packed = self.texture("Compute Guided", size, wgpu::TextureFormat::Rgba32Float);
        self.run(
            Group::Common,
            "gf_pack",
            &grid,
            size,
            &[&guide.view, &p.view],
            Out::F32(&packed.view),
            Bind::default(),
        );
        let means = self.blur(packed, radius, 1, 0);
        let coeffs = self.texture("Compute Guided", size, wgpu::TextureFormat::Rgba32Float);
        self.run(
            Group::Common,
            "gf_coeffs",
            &grid,
            size,
            &[&means.view],
            Out::F32(&coeffs.view),
            Bind::default(),
        );
        self.blur(coeffs, radius, 1, 0)
    }
}
