use crate::app::state::{
    AnalyticsConfig, AnalyticsJob, AppState, GpuImageCache, GpuImageEntry, GpuProcessorState,
    PreviewTarget, UploadedSource,
};
use crate::render::analytics::{AnalyticsFrame, AnalyticsPixels};
use crate::render::gpu::compute::Slot;
use crate::render::gpu::context::{GpuContext, capture_errors, lock_or_reset, reset_render_state};
use crate::render::gpu::display::{DisplayLayer, DisplayOutput, align_texture_dimension};
use crate::render::gpu::pipelines::guided_needs;
use crate::render::gpu::processor::{
    AnalyticsReadback, GPU_IMAGE_CACHE_ENTRIES, GPU_IMAGE_CACHE_PIXELS, GPU_SOURCE_CACHE_ENTRIES,
    GpuProcessor, GuidedNeeds, NEXT_GPU_IMAGE_ID, RenderOutputPrecision, RenderRequest,
    RenderedPixels, analytics_readback_sender, copy_to_readback,
};
use crate::render::source::{RenderSource, SourcePixels};
use crate::video::compose;
use half::f16;
use image::{DynamicImage, ImageBuffer, Rgba};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

pub fn process_and_get_dynamic_image(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    request: RenderRequest,
    caller_id: &str,
) -> Result<DynamicImage, String> {
    checked(context, state, || {
        process_and_get_dynamic_image_inner(
            context,
            state,
            source,
            request,
            caller_id,
            RenderOutputPrecision::EightBit,
            None,
            None,
            None,
            None,
            Some(state.gpu_image_cache_for(PreviewTarget::Editor)),
        )
    })
}

pub fn process_and_get_dynamic_image_oneshot(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    request: RenderRequest,
    caller_id: &str,
) -> Result<DynamicImage, String> {
    checked(context, state, || {
        process_and_get_dynamic_image_inner(
            context,
            state,
            source,
            request,
            caller_id,
            RenderOutputPrecision::EightBit,
            None,
            None,
            None,
            None,
            None,
        )
    })
}

pub fn process_and_get_dynamic_image_with_precision(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    request: RenderRequest,
    caller_id: &str,
    output_precision: RenderOutputPrecision,
) -> Result<DynamicImage, String> {
    checked(context, state, || {
        process_and_get_dynamic_image_inner(
            context,
            state,
            source,
            request,
            caller_id,
            output_precision,
            None,
            None,
            None,
            None,
            None,
        )
    })
}

fn checked(
    context: &GpuContext,
    state: &AppState,
    render: impl FnOnce() -> Result<DynamicImage, String>,
) -> Result<DynamicImage, String> {
    match capture_errors(&context.device, render) {
        (_, Some(error)) => {
            log::error!("Discarding a GPU render that failed: {}", error);
            reset_render_state(state);
            Err(error.to_string())
        }
        (result, None) => result,
    }
}

pub fn process_and_get_dynamic_image_with_analytics(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    request: RenderRequest,
    caller_id: &str,
    display_output: Option<DisplayOutput>,
    analytics_config: Option<AnalyticsConfig>,
) -> Result<DynamicImage, String> {
    let output_precision =
        display_output.map_or(RenderOutputPrecision::EightBit, |output| output.precision);
    let cache_target = display_output.map_or(PreviewTarget::Editor, |output| output.target);
    process_and_get_dynamic_image_inner(
        context,
        state,
        source,
        request,
        caller_id,
        output_precision,
        display_output,
        analytics_config,
        None,
        None,
        Some(state.gpu_image_cache_for(cache_target)),
    )
}

pub type MaskPass<'a> = dyn Fn(&wgpu::TextureView, &wgpu::TextureView) -> Result<(), String> + 'a;

#[allow(clippy::too_many_arguments)]
pub fn process_to_texture(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    request: RenderRequest,
    caller_id: &str,
    output_precision: RenderOutputPrecision,
    mask_pass: Option<&MaskPass>,
    image_cache: &std::sync::Mutex<Option<GpuImageCache>>,
) -> Result<Slot, String> {
    let mut output = None;
    process_and_get_dynamic_image_inner(
        context,
        state,
        source,
        request,
        caller_id,
        output_precision,
        None,
        None,
        Some(&mut output),
        mask_pass,
        Some(image_cache),
    )?;
    output.ok_or_else(|| "The GPU render produced no texture".to_string())
}

#[allow(clippy::too_many_arguments)]
fn process_and_get_dynamic_image_inner(
    context: &GpuContext,
    state: &tauri::State<AppState>,
    source: &RenderSource,
    mut request: RenderRequest,
    caller_id: &str,
    output_precision: RenderOutputPrecision,
    display_output: Option<DisplayOutput>,
    analytics_config: Option<AnalyticsConfig>,
    texture_output: Option<&mut Option<Slot>>,
    mask_pass: Option<&MaskPass>,
    image_cache: Option<&std::sync::Mutex<Option<GpuImageCache>>>,
) -> Result<DynamicImage, String> {
    let start_time = Instant::now();
    let display_layer = display_output
        .filter(|output| output.target == PreviewTarget::Editor)
        .map(|output| output.layer);
    let output_to_display = display_output.is_some() || texture_output.is_some();
    let (width, height) = source.size();
    let source_size = source.pixels.dimensions();
    let device = &context.device;
    let queue = &context.queue;

    let max_dim = context.limits.max_texture_dimension_2d;
    if width.max(source_size.0) > max_dim || height.max(source_size.1) > max_dim {
        return Err(format!(
            "Image dimensions ({}x{}) exceed the GPU texture limit ({}). The image could not be processed; try reducing its dimensions.",
            source_size.0, source_size.1, max_dim
        ));
    }

    let is_raw = request.adjustments.global.is_raw_image;
    let needs = match source.footage {
        true => guided_needs(&request.adjustments),
        false => GuidedNeeds::ALL,
    };
    let identity = source.identity();
    let transform_key = source.key();
    let matches = |e: &GpuImageEntry| {
        e.transform_key == transform_key
            && e.width == width
            && e.height == height
            && e.is_raw == is_raw
            && e.source_identity == identity
            && e.needs.covers(needs)
    };
    let local_cache;
    let image_cache = match image_cache {
        Some(cache) => cache,
        None => {
            local_cache = std::sync::Mutex::new(None);
            &local_cache
        }
    };
    let mut processor_lock = lock_or_reset(&state.gpu_processor, "GPU processor");
    let mut cache_lock = lock_or_reset(image_cache, "GPU image cache");

    let needs_new_processor = processor_lock
        .as_ref()
        .is_none_or(|p| p.width < width || p.height < height);

    if needs_new_processor {
        let (old_width, old_height) = processor_lock
            .as_ref()
            .map_or((0, 0), |p| (p.width, p.height));
        let new_width = align_texture_dimension(width).max(old_width);
        let new_height = align_texture_dimension(height).max(old_height);
        log::info!(
            "Creating new GPU Processor for dimensions up to {}x{}",
            new_width,
            new_height
        );

        let old_processor = processor_lock.take();
        drop(old_processor);

        let _ = context.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(500)),
        });

        let new_processor = GpuProcessor::new(context.clone(), new_width, new_height)?;

        *processor_lock = Some(GpuProcessorState {
            processor: new_processor,
            width: new_width,
            height: new_height,
        });
    }

    let processor_state = processor_lock.as_ref().unwrap();
    let processor = &processor_state.processor;

    let cache = cache_lock.get_or_insert_with(GpuImageCache::default);

    let upload = || match source.pixels {
        SourcePixels::Cpu(image) => crate::render::gpu::compute::upload_image(context, image),
        SourcePixels::Gpu(slot) => slot.clone(),
    };
    if let Some(index) = cache.entries.iter().position(matches) {
        let entry = cache.entries.remove(index);
        cache.entries.push(entry);
    } else {
        let uploaded = match cache.sources.iter().position(|s| s.identity == identity) {
            Some(index) => cache.sources.remove(index),
            None => {
                let pixels = |size: (u32, u32)| size.0 as u64 * size.1 as u64;
                let cached = |s: &UploadedSource| pixels(s.slot.size);
                while cache.sources.len() >= GPU_SOURCE_CACHE_ENTRIES
                    || (!cache.sources.is_empty()
                        && cache.sources.iter().map(cached).sum::<u64>() + pixels(source_size)
                            > GPU_IMAGE_CACHE_PIXELS)
                {
                    cache.sources.remove(0);
                }
                UploadedSource {
                    identity,
                    slot: upload(),
                }
            }
        };
        let input = source.render(context, &uploaded.slot)?;
        cache.sources.push(uploaded);

        let guided = processor.build_guided_coeffs(
            &input.view,
            width,
            height,
            is_raw,
            source.footage,
            needs,
        );

        cache.entries.push(GpuImageEntry {
            id: NEXT_GPU_IMAGE_ID.fetch_add(1, Ordering::Relaxed),
            texture: input.texture,
            texture_view: input.view,
            gf_coeffs_view: guided.coeffs,
            tone_base_view: guided.tone_base,
            haze_view: guided.haze,
            airlight_view: guided.airlight,
            is_raw,
            footage: source.footage,
            needs,
            width,
            height,
            scale: source.texel_scale(),
            transform_key,
            source_identity: identity,
            noise_key: source.noise_key,
        });

        let pixels = |e: &GpuImageEntry| e.width as u64 * e.height as u64;
        while cache.entries.len() > GPU_IMAGE_CACHE_ENTRIES
            || (cache.entries.len() > 1
                && cache.entries.iter().map(pixels).sum::<u64>() > GPU_IMAGE_CACHE_PIXELS)
        {
            cache.entries.remove(0);
        }
    }

    let sources = &cache.sources;
    let cache = cache.entries.last().unwrap();
    let mask_view =
        processor.mask_view(request.mask_bitmaps, width, height, request.mask_cache_key);
    if let Some(pass) = mask_pass {
        pass(&cache.texture_view, &mask_view)?;
    }
    let denoised = processor.denoised(cache, &request, &mask_view, || {
        if !source.transform.effects || !crate::effects::lens_blur::is_enabled(source.adjustments) {
            return Ok(cache.texture_view.clone());
        }
        let slot = sources
            .iter()
            .find(|s| s.identity == identity)
            .map_or_else(upload, |s| s.slot.clone());
        source
            .render_with_lens_blur(context, &slot, false)
            .map(|input| input.view)
    })?;
    let source_entry = denoised.as_deref().unwrap_or(cache);
    let motion = processor.motion_blurred(source_entry, &request, &mask_view)?;
    let (input, mask_view) = match &motion {
        Some(blurred) => (
            &blurred.entry,
            blurred.mask_view.clone().unwrap_or(mask_view),
        ),
        None => (source_entry, mask_view),
    };
    let pixelated = processor.pixelated(input, &request, &mask_view)?;
    let input = pixelated.as_deref().unwrap_or(input);

    let skip_readback = output_to_display;
    let display_textures =
        output_to_display.then(|| processor.display_textures(output_precision.texture_format()));
    let shows_edited = display_layer == Some(DisplayLayer::Edited);
    if shows_edited
        && display_textures
            .as_ref()
            .is_some_and(|textures| !textures.has_edited_frame())
    {
        request.roi = None;
    }

    let output_peak = if output_precision.is_high() {
        request.adjustments.global.output_peak.max(1.0)
    } else {
        1.0
    };
    let (processed_pixels, out_w, out_h, out_x, out_y) = processor.run(
        input,
        &mask_view,
        request,
        output_to_display,
        output_precision,
    )?;

    let mut final_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Final Passes Encoder"),
    });
    let mut submit_final_encoder = false;

    let mut async_readback = None;

    if let (true, Some(display_textures)) = (analytics_config.is_some(), &display_textures) {
        async_readback = Some(copy_to_readback(
            device,
            &processor.readback_pool,
            &mut final_encoder,
            &display_textures.working_texture,
            (out_x, out_y),
            (out_w, out_h),
            if output_precision.is_high() { 8 } else { 4 },
        ));
        submit_final_encoder = true;
    }

    let mut display_lock =
        output_to_display.then(|| context.display.lock().unwrap_or_else(|e| e.into_inner()));
    let mut display = display_lock.as_mut().and_then(|d| d.as_mut());

    let display_target = match display_layer {
        Some(DisplayLayer::Edited) => display_textures.as_ref().map(|t| &t.output_texture),
        Some(DisplayLayer::Original) => display.as_deref_mut().map(|display| {
            display.original_texture(device, width, height, output_precision.texture_format())
        }),
        None => None,
    };

    if let (Some(target), Some(display_textures)) = (display_target, &display_textures) {
        final_encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &display_textures.working_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: out_x,
                    y: out_y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: out_x,
                    y: out_y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: out_w,
                height: out_h,
                depth_or_array_layers: 1,
            },
        );
        submit_final_encoder = true;
    }

    let final_submission = submit_final_encoder.then(|| queue.submit(Some(final_encoder.finish())));
    if shows_edited
        && (out_w, out_h) == (width, height)
        && let Some(textures) = &display_textures
    {
        textures.mark_edited_frame();
    }

    let cut = match (
        display_output.and_then(|output| output.cutout),
        &display_textures,
    ) {
        (Some(cutout), Some(textures)) => {
            let edited = match display_layer {
                Some(_) => textures.output_texture_view.clone(),
                None => textures.working_texture.create_view(&Default::default()),
            };
            Some(crate::render::gpu::compute::encode(context, |enc| {
                let premultiplied = compose::premultiply(enc, &edited, (width, height));
                compose::cutout(
                    enc,
                    &premultiplied.view,
                    (width, height),
                    &cutout.masks,
                    cutout.key,
                )
                .detach()
            })?)
        }
        _ => None,
    };

    if let Some(analytics) = analytics_config {
        if let (Some((output_buffer, row_stride)), Some(submission)) =
            (async_readback, final_submission)
        {
            let _ = analytics_readback_sender().send(AnalyticsReadback {
                device: Arc::clone(&context.device),
                buffer: output_buffer,
                pool: Arc::clone(&processor.readback_pool),
                submission,
                analytics,
                width: out_w,
                height: out_h,
                row_stride,
                half_float: output_precision.is_high(),
                peak: output_peak,
            });
        } else {
            if let RenderedPixels::U8(pixels) = &processed_pixels {
                let _ = analytics.sender.send(AnalyticsJob {
                    path: analytics.path,
                    frame: AnalyticsFrame {
                        data: AnalyticsPixels::Owned(pixels.clone()),
                        width: out_w,
                        height: out_h,
                        row_stride: out_w as usize * 4,
                        peak: 1.0,
                        space: analytics.space,
                    },
                    compute_waveform: analytics.compute_waveform,
                    active_waveform_channel: analytics.active_waveform_channel,
                });
            } else {
                log::warn!("Skipping analytics for a high-precision CPU readback");
            }
        }
    }

    let image_size = [width as f32, height as f32];
    let texture_size = [processor_state.width as f32, processor_state.height as f32];
    if let (Some(layer), Some(display), Some(display_textures)) =
        (display_layer, display, &display_textures)
    {
        let (edited, edited_size) = cut.as_ref().map_or(
            (&display_textures.output_texture_view, texture_size),
            |cut| (&cut.view, image_size),
        );
        match layer {
            DisplayLayer::Edited => display.show_texture(
                device,
                queue,
                edited,
                image_size,
                edited_size,
                display_output.map(|output| output.content),
            ),
            DisplayLayer::Original => {
                display.latest_transform.original_size = image_size;
                display.rebind(device);
                display.flush(device, queue);
            }
        }
    }
    drop(display_lock);

    if display_output.is_some_and(|output| output.to_viewer)
        && let Some(display_textures) = &display_textures
        && let Some(display) = context
            .viewer_display
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
    {
        display.show_frame(
            device,
            queue,
            cut.as_ref()
                .map_or(&display_textures.working_texture, |cut| &cut.texture),
            [width, height],
            context.limits.max_texture_dimension_2d,
        );
    }
    if let (Some(output), Some(textures)) = (texture_output, &display_textures) {
        let format = output_precision.texture_format();
        *output = Some(crate::render::gpu::compute::encode(context, |enc| {
            let slot = enc.texture("Look Output", (out_w, out_h), format);
            enc.encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &textures.working_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: out_x,
                        y: out_y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &slot.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: out_w,
                    height: out_h,
                    depth_or_array_layers: 1,
                },
            );
            slot.detach()
        })?);
    }
    if skip_readback {
        let duration = start_time.elapsed();
        let fps = 1.0 / duration.as_secs_f64();
        log::info!(
            "[{}] {}x{} native WGPU display updated in {:?} ({:.2} FPS)",
            caller_id,
            width,
            height,
            duration,
            fps
        );
        return Ok(DynamicImage::new_rgba8(0, 0));
    }

    let duration = start_time.elapsed();
    let fps = 1.0 / duration.as_secs_f64();
    log::info!(
        "[{}] {}x{} processed (ROI: {}x{}) on GPU in {:?} ({:.2} FPS)",
        caller_id,
        width,
        height,
        out_w,
        out_h,
        duration,
        fps
    );

    drop(cache_lock);
    drop(processor_lock);

    match processed_pixels {
        RenderedPixels::U8(pixels) => {
            let img_buf = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(out_w, out_h, pixels)
                .ok_or("Failed to create 8-bit image buffer from GPU data")?;
            Ok(DynamicImage::ImageRgba8(img_buf))
        }
        RenderedPixels::U16(pixels) if output_precision == RenderOutputPrecision::Float => {
            use rayon::prelude::*;
            let samples = pixels
                .par_iter()
                .map(|sample| {
                    let value = f16::from_bits(*sample).to_f32();
                    if value.is_finite() { value } else { 0.0 }
                })
                .collect();
            let img_buf = ImageBuffer::<Rgba<f32>, Vec<f32>>::from_raw(out_w, out_h, samples)
                .ok_or("Failed to create float image buffer from GPU data")?;
            Ok(DynamicImage::ImageRgba32F(img_buf))
        }
        RenderedPixels::U16(pixels) => {
            let img_buf = ImageBuffer::<Rgba<u16>, Vec<u16>>::from_raw(out_w, out_h, pixels)
                .ok_or("Failed to create 16-bit image buffer from GPU data")?;
            Ok(DynamicImage::ImageRgba16(img_buf))
        }
    }
}
