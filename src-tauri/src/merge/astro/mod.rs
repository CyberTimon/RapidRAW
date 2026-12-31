mod matte;
mod sky;
mod stars;

use crate::ai::models::{AiMaskModel, get_or_init_ai_models};
use crate::ai::processing::{
    ESAM3_SKY_REFINE_EPS, ESAM3_SKY_SCORE_THRESHOLD, run_esam3_decoder, run_esam3_image_encoder,
};
use crate::app::state::AppState;
use crate::decode::formats::is_raw_file;
use crate::merge::align::{AlignmentFeatures, align_series, apply};
use crate::merge::burst::{
    Frame, denoise, denoise_preview, load_frames, luminance_of, midtone_gain, place, sharpest,
};
use crate::merge::output::{MergeOutput, MergePreview, Rendition, encode_jpeg_base64};
use crate::merge::raster::{Interpolation, Raster};
use crate::merge::source::{Defect, SourceLoader, mend, natural_key};
use crate::merge::{MergeContext, MergeSession, parse_settings};
use image::{DynamicImage, RgbImage};
use matte::{find_defects, refine_mask, typical_frame};
use nalgebra::Matrix3;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use sky::{Estimate, SkyStack, StackedSky};
use stars::{Star, detect_stars, register};
use std::sync::Mutex;
use tauri::Manager;

const MIN_STARS: usize = 20;
const TYPICAL_FRAMES: usize = 15;
const STEADY_SHARE: f64 = 0.006;
const GROUND_SHARE: f32 = 0.002;

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AstroSettings {
    pub trails: bool,
    pub light_pollution: f32,
}

pub struct AstroSession {
    frames: Vec<Frame>,
    defects: Vec<Defect>,
    reference: usize,
    width: usize,
    height: usize,
    rendition: Rendition,
    has_ground: bool,
    name_source: String,
    stack: SkyStack,
    ground_preview: Raster,
    sky_preview: StackedSky,
    trails_preview: Option<StackedSky>,
}

fn find_sky(image: RgbImage, context: &MergeContext) -> Result<Option<Raster>, String> {
    let state = context.app_handle.state::<AppState>();
    let models = tauri::async_runtime::block_on(get_or_init_ai_models(
        context.app_handle,
        &state.ai_state,
        &state.ai_init_lock,
        AiMaskModel::Sky,
    ))
    .map_err(|e| e.to_string())?;
    let image = DynamicImage::ImageRgb8(image);
    let detect = || -> anyhow::Result<_> {
        let features = run_esam3_image_encoder(&image, &*models.esam3_image_encoder()?)?;
        run_esam3_decoder(
            &*models.esam3_decoder()?,
            &features,
            &*models.esam3_sky_prompt()?,
            &image,
            ESAM3_SKY_SCORE_THRESHOLD,
            ESAM3_SKY_REFINE_EPS,
        )
    };
    let mask = detect().map_err(|e| e.to_string())?;
    Ok(mask.map(|mask| {
        let (width, height) = (mask.width() as usize, mask.height() as usize);
        let data = mask.as_raw().iter().map(|&v| v as f32 / 255.0).collect();
        Raster::from_data(width, height, 1, data)
    }))
}

fn is_sky(mask: &Raster, x: f64, y: f64, width: usize, height: usize) -> bool {
    let column = (x * mask.width as f64 / width as f64) as usize;
    let row = (y * mask.height as f64 / height as f64) as usize;
    mask.get(column.min(mask.width - 1), row.min(mask.height - 1), 0) > 0.5
}

fn settled(
    frames: &[Frame],
    reference: usize,
    width: usize,
    height: usize,
) -> Vec<Option<Matrix3<f64>>> {
    let limit = STEADY_SHARE * width.max(height) as f64;
    let centre = (width as f64 * 0.5, height as f64 * 0.5);
    let shift = |t: &Matrix3<f64>| {
        apply(t, centre.0, centre.1).map_or(0.0, |(u, v)| (u - centre.0).hypot(v - centre.1))
    };
    let mut settled = vec![None; frames.len()];
    let after: Vec<usize> = (reference + 1..frames.len()).collect();
    let before: Vec<usize> = (0..reference).rev().collect();
    for side in [after, before] {
        let mut held: Option<Matrix3<f64>> = None;
        for index in side {
            if let Some(back) = frames[index].placement.transform.try_inverse() {
                let moved =
                    held.unwrap_or_else(Matrix3::identity) * frames[index].placement.transform;
                if shift(&moved) > limit {
                    held = Some(back);
                }
            }
            settled[index] = held;
        }
    }
    settled
}

pub fn build_session(paths: &[String], context: &MergeContext) -> Result<AstroSession, String> {
    let mut paths = paths.to_vec();
    paths.sort_by_cached_key(|p| natural_key(p));
    let scene = paths.iter().all(is_raw_file);
    let loader = context.loader(scene);
    context.report("Loading images...");
    let mends = scene && context.settings.remove_hot_pixels.unwrap_or(true);
    let sensor = Mutex::new(None::<Raster>);
    let loaded = load_frames(&loader, &paths, context, |image| {
        if mends {
            let mut sensor = sensor.lock().unwrap();
            let sum = sensor.get_or_insert_with(|| Raster::new(image.width, image.height, 3));
            sum.data
                .par_iter_mut()
                .zip(&image.data)
                .for_each(|(sum, value)| *sum += value);
        }
        detect_stars(&luminance_of(image))
    })?;
    let mut defects = sensor
        .into_inner()
        .unwrap()
        .map_or_else(Vec::new, |sum| find_defects(&sum));
    let (width, height) = (loaded[0].width, loaded[0].height);
    let reference = sharpest(&loaded);
    let rendition = Rendition::for_sources(scene, &loaded[reference].path, context.settings);

    context.ensure_active()?;
    context.report("Finding the sky...");
    let reference_preview = &loaded[reference].preview;
    let mut mask = find_sky(rendition.to_srgb8(reference_preview), context)?.unwrap_or_else(|| {
        let (width, height) = (reference_preview.width, reference_preview.height);
        Raster::from_data(width, height, 1, vec![1.0; width * height])
    });
    let ground_share =
        mask.data.iter().filter(|&&v| v < 0.5).count() as f32 / mask.data.len() as f32;
    context.ensure_active()?;
    let has_ground = ground_share > GROUND_SHARE;
    let ground = if has_ground {
        let features: Vec<AlignmentFeatures> = loaded
            .iter()
            .map(|l| {
                l.features
                    .filtered(|x, y| !is_sky(&mask, x, y, width, height))
            })
            .collect();
        align_series(&features.iter().collect::<Vec<_>>(), reference)
    } else {
        loaded.iter().map(|_| None).collect()
    };
    let mut frames = Vec::with_capacity(loaded.len());
    let mut previews: Vec<Raster> = Vec::with_capacity(loaded.len());
    let mut stars: Vec<Vec<Star>> = Vec::with_capacity(loaded.len());
    for (loaded, placement) in loaded.into_iter().zip(ground) {
        frames.push(Frame {
            path: loaded.path,
            placement: placement.unwrap_or_default(),
        });
        previews.push(loaded.preview);
        stars.push(loaded.details);
    }

    let mut ground_preview = previews[reference].clone();
    let gain = midtone_gain(&luminance_of(&ground_preview));
    if has_ground {
        context.report("Stacking the foreground...");
        let preview_scale = width as f64 / ground_preview.width as f64;
        ground_preview = denoise_preview(&previews, &frames, reference, preview_scale);
        let typical = typical_frame(
            &(0..previews.len())
                .step_by(previews.len().div_ceil(TYPICAL_FRAMES))
                .map(|i| {
                    place(
                        previews[i].clone(),
                        &frames[i].placement,
                        preview_scale,
                        Interpolation::Bilinear,
                    )
                    .0
                })
                .collect::<Vec<_>>(),
        );
        mask = refine_mask(&mask, &ground_preview, &typical, gain);
    }

    context.ensure_active()?;
    context.report("Aligning the stars...");
    let grounds = settled(&frames, reference, width, height);
    for (stars, ground) in stars.iter_mut().zip(&grounds) {
        stars.retain(|s| {
            ground
                .map_or(Some((s.x, s.y)), |ground| apply(&ground, s.x, s.y))
                .is_some_and(|(x, y)| is_sky(&mask, x, y, width, height))
        });
    }
    if stars[reference].len() < MIN_STARS {
        return Err("Not enough stars were found to align the images.".to_string());
    }
    let transforms = register(&stars, reference, width, height);
    if transforms.iter().flatten().count() < 2 {
        return Err("The stars in these images couldn't be matched.".to_string());
    }
    let stack = SkyStack::new(&previews, transforms, &grounds, mask, (width, height), gain);
    defects.retain(|&(x, y, _)| {
        let (x, y) = (x as f64, y as f64);
        !is_sky(&stack.mask, x, y, width, height) || stack.moves(x, y)
    });
    context.report("Stacking the sky...");
    let mut estimate = Estimate::new(stack.canvas(previews[0].width, previews[0].height, true));
    for &index in &stack.frames() {
        context.ensure_active()?;
        estimate.add(&stack, index, &previews[index]);
    }
    let mut merge = estimate.finish();
    for &index in &stack.frames() {
        context.ensure_active()?;
        merge.add(&stack, index, &previews[index]);
    }
    let sky_preview = merge.finish();

    Ok(AstroSession {
        frames,
        defects,
        reference,
        width,
        height,
        rendition,
        has_ground,
        name_source: paths[0].clone(),
        stack,
        ground_preview,
        sky_preview,
        trails_preview: None,
    })
}

impl AstroSession {
    fn render_sky(
        &self,
        trails: bool,
        loader: &SourceLoader,
        context: &MergeContext,
    ) -> Result<StackedSky, String> {
        let indices = self.stack.frames();
        let paths: Vec<String> = indices
            .iter()
            .map(|&i| self.frames[i].path.clone())
            .collect();
        let count = indices.len();
        let pass = |label: &str, add: &(dyn Fn(usize, &Raster) + Sync)| {
            let finished = Mutex::new(0);
            loader.load_all(&paths, |slot, path| {
                let image = loader.decode(path)?.image;
                let mut finished = finished.lock().unwrap();
                context.ensure_active()?;
                add(indices[slot], &image);
                *finished += 1;
                context.report(format!("{label} ({finished}/{count})"));
                Ok(())
            })
        };
        let canvas = self.stack.canvas(self.width, self.height, trails);
        let estimate = Mutex::new(Estimate::new(canvas));
        pass("Aligning the sky", &|index, image| {
            estimate.lock().unwrap().add(&self.stack, index, image)
        })?;
        let merge = Mutex::new(estimate.into_inner().unwrap().finish());
        pass("Stacking the sky", &|index, image| {
            merge.lock().unwrap().add(&self.stack, index, image)
        })?;
        let sky = merge.into_inner().unwrap().finish();
        if trails {
            context.report("Drawing the star trails...");
            return Ok(self.stack.trails(&sky, self.width, self.height));
        }
        Ok(sky)
    }
}

impl MergeSession for AstroSession {
    fn preview(&mut self, settings: &Value) -> Result<MergePreview, String> {
        let settings: AstroSettings = parse_settings(settings)?;
        let sky = if settings.trails {
            self.trails_preview.get_or_insert_with(|| {
                let (width, height) = (self.ground_preview.width, self.ground_preview.height);
                self.stack.trails(&self.sky_preview, width, height)
            })
        } else {
            &self.sky_preview
        };
        let merged =
            self.stack
                .compose(&self.ground_preview, sky, settings.light_pollution / 100.0);
        Ok(MergePreview {
            base64: encode_jpeg_base64(&self.rendition.to_srgb8(&merged))?,
            overlay_base64: Some(encode_jpeg_base64(&self.stack.mask_image())?),
            width: self.width,
            height: self.height,
            image_count: self.stack.frames().len(),
            excluded_count: self.frames.len() - self.stack.frames().len(),
            ..Default::default()
        })
    }

    fn render(&mut self, settings: &Value, context: &MergeContext) -> Result<MergeOutput, String> {
        let settings: AstroSettings = parse_settings(settings)?;
        let mut loader = context.loader(matches!(self.rendition, Rendition::Scene { .. }));
        loader.defects = &self.defects;
        let sky = self.render_sky(settings.trails, &loader, context)?;
        let ground = if self.has_ground {
            let mut ground = denoise(&self.frames, self.reference, &loader, context)?;
            if !self.defects.is_empty() {
                let defects = find_defects(&ground);
                mend(&mut ground, &defects);
            }
            ground
        } else {
            loader.decode(&self.frames[self.reference].path)?.image
        };
        Ok(MergeOutput {
            image: self
                .stack
                .compose(&ground, &sky, settings.light_pollution / 100.0),
            rendition: self.rendition,
            suffix: if settings.trails {
                "StarTrails"
            } else {
                "Astro"
            },
            name_source: self.name_source.clone(),
            metadata_source: self.frames[self.reference].path.clone(),
            keeps_lens_geometry: true,
            tone_mapper: None,
        })
    }
}
