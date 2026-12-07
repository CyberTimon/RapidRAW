pub mod candidates;
pub mod hierarchy;

use anyhow::Result;
use image::{DynamicImage, imageops::FilterType};
use ndarray::{Array, Axis, Ix2};
use ort::value::Tensor;
use std::collections::HashSet;
use std::path::Path;
use walkdir::WalkDir;

use crate::ai::models::ClipModels;
use crate::catalog::keywords::{Moves, clean_name, path_key, rewrite_lists};
use crate::library::sidecars::update_metadata_for_paths;
const CLIP_INPUT_SIZE: usize = 224;

fn preprocess_clip_image(image: &DynamicImage) -> Array<f32, ndarray::Dim<[usize; 4]>> {
    let input_size = CLIP_INPUT_SIZE as u32;
    let resized = image.resize_to_fill(input_size, input_size, FilterType::Triangle);
    let rgb_image = resized.to_rgb8();

    let mean = [0.48145466, 0.4578275, 0.40821073];
    let std = [0.26862954, 0.261_302_6, 0.275_777_1];

    let mut array = Array::zeros((1, 3, input_size as usize, input_size as usize));
    for (x, y, pixel) in rgb_image.enumerate_pixels() {
        array[[0, 0, y as usize, x as usize]] = (pixel[0] as f32 / 255.0 - mean[0]) / std[0];
        array[[0, 1, y as usize, x as usize]] = (pixel[1] as f32 / 255.0 - mean[1]) / std[1];
        array[[0, 2, y as usize, x as usize]] = (pixel[2] as f32 / 255.0 - mean[2]) / std[2];
    }
    array
}

pub fn clip_embeddings(
    clip: &ClipModels,
    image: Option<&DynamicImage>,
    texts: &[String],
) -> Result<(Vec<f32>, Vec<Vec<f32>>)> {
    let image_input = match image {
        Some(image) => preprocess_clip_image(image),
        None => Array::zeros((1, 3, CLIP_INPUT_SIZE, CLIP_INPUT_SIZE)),
    };
    let text_inputs: Vec<String> = if texts.is_empty() {
        vec!["a photo".to_string()]
    } else {
        texts.to_vec()
    };

    let encodings = clip
        .tokenizer
        .encode_batch(text_inputs.clone(), true)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;

    let max_len = encodings
        .iter()
        .map(|e| e.get_ids().len())
        .max()
        .unwrap_or(0);

    let mut ids_data = Vec::new();
    let mut mask_data = Vec::new();
    for encoding in encodings {
        let mut ids = encoding
            .get_ids()
            .iter()
            .map(|&i| i as i64)
            .collect::<Vec<_>>();
        let mut mask = encoding
            .get_attention_mask()
            .iter()
            .map(|&m| m as i64)
            .collect::<Vec<_>>();
        ids.resize(max_len, 0);
        mask.resize(max_len, 0);
        ids_data.extend_from_slice(&ids);
        mask_data.extend_from_slice(&mask);
    }

    let ids_array = Array::from_shape_vec((text_inputs.len(), max_len), ids_data)?;
    let mask_array = Array::from_shape_vec((text_inputs.len(), max_len), mask_data)?;

    let image_val = Tensor::from_array(image_input.into_dyn().as_standard_layout().into_owned())?;
    let ids_val = Tensor::from_array(ids_array.into_dyn().as_standard_layout().into_owned())?;
    let mask_val = Tensor::from_array(mask_array.into_dyn().as_standard_layout().into_owned())?;

    let mut clip_session = clip.model.lock().unwrap();
    let outputs = crate::ai::models::gpu_inference(
        clip_session.run(ort::inputs![ids_val, image_val, mask_val]),
    )?;

    let image_embeds = outputs["image_embeds"]
        .try_extract_array::<f32>()?
        .to_owned()
        .into_dimensionality::<Ix2>()?;
    let text_embeds = outputs["text_embeds"]
        .try_extract_array::<f32>()?
        .to_owned()
        .into_dimensionality::<Ix2>()?;

    let image_embed = normalized(image_embeds.row(0).iter().copied());
    let text_embeds = if texts.is_empty() {
        Vec::new()
    } else {
        text_embeds
            .axis_iter(Axis(0))
            .map(|row| normalized(row.iter().copied()))
            .collect()
    };
    Ok((image_embed, text_embeds))
}

fn normalized(values: impl Iterator<Item = f32>) -> Vec<f32> {
    let values: Vec<f32> = values.collect();
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        values.iter().map(|v| v / norm).collect()
    } else {
        values
    }
}

fn normalize_keywords(keywords: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut normalized: Vec<Vec<String>> = Vec::new();
    for keyword in keywords {
        let path: Vec<String> = keyword.iter().filter_map(|name| clean_name(name)).collect();
        if !path.is_empty() && !normalized.iter().any(|p| path_key(p) == path_key(&path)) {
            normalized.push(path);
        }
    }
    normalized
}

#[tauri::command]
pub fn add_keywords_for_paths(
    paths: Vec<String>,
    keywords: Vec<Vec<String>>,
    from_ai: Option<bool>,
) -> Result<Vec<String>, String> {
    let keywords = normalize_keywords(keywords);
    let keys: HashSet<String> = keywords.iter().map(|k| path_key(k)).collect();
    let from_ai = from_ai.unwrap_or(false);
    let failed = update_metadata_for_paths(&paths, |metadata| {
        let meta = &mut metadata.meta;
        let present: HashSet<String> = meta.keywords.iter().map(|k| path_key(k)).collect();
        let fresh: Vec<Vec<String>> = keywords
            .iter()
            .filter(|keyword| !present.contains(&path_key(keyword)))
            .cloned()
            .collect();
        if from_ai {
            rewrite_lists(
                &mut meta.keywords,
                &mut meta.from_ai,
                &Moves::default(),
                &[],
                &fresh,
            );
        } else {
            meta.keywords.extend(fresh);
            meta.from_ai
                .retain(|keyword| !keys.contains(&path_key(keyword)));
        }
    });
    if failed.len() < paths.len() {
        crate::catalog::keywords::note_added(keywords);
    }
    Ok(failed)
}

#[tauri::command]
pub fn remove_keywords_for_paths(
    paths: Vec<String>,
    keywords: Vec<Vec<String>>,
) -> Result<Vec<String>, String> {
    let keywords = normalize_keywords(keywords);
    let keys: HashSet<String> = keywords.iter().map(|k| path_key(k)).collect();
    let failed = update_metadata_for_paths(&paths, |metadata| {
        metadata
            .meta
            .keywords
            .retain(|keyword| !keys.contains(&path_key(keyword)));
        metadata
            .meta
            .from_ai
            .retain(|keyword| !keys.contains(&path_key(keyword)));
    });
    Ok(failed)
}

fn retain_tags_under(
    root_path: &str,
    keep: impl Fn(&crate::metadata::sidecar::Meta, &Vec<String>) -> bool,
) -> Result<usize, String> {
    if !Path::new(root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }

    let mut updated_count = 0;
    let walker = WalkDir::new(root_path)
        .into_iter()
        .filter_map(|e| e.ok())
        .map(|entry| entry.into_path())
        .filter(|path| {
            path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("rrdata")
        })
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            let (source_name, _) = crate::library::sidecars::parse_sidecar_name(&name)?;
            let source = path.with_file_name(source_name);
            Some((path, source))
        });

    for (path, source_path) in walker {
        let path = path.as_path();

        let loaded = crate::metadata::sidecar::load_sidecar(path);
        let removable: Vec<Vec<String>> = loaded
            .meta
            .keywords
            .iter()
            .filter(|keyword| !keep(&loaded.meta, keyword))
            .cloned()
            .collect();
        if removable.is_empty() {
            continue;
        }

        let updated = crate::metadata::sidecar::update_sidecar(path, &source_path, |metadata| {
            let meta = metadata.meta.clone();
            metadata
                .meta
                .keywords
                .retain(|keyword| keep(&meta, keyword));
            let keywords = metadata.meta.keywords.clone();
            metadata.meta.from_ai.retain(|path| keywords.contains(path));
        });
        if updated.is_ok() {
            updated_count += 1;
        }
    }
    Ok(updated_count)
}

#[tauri::command]
pub fn clear_ai_tags(root_path: String) -> Result<usize, String> {
    retain_tags_under(&root_path, |meta, keyword| !meta.from_ai.contains(keyword))
}

#[tauri::command]
pub fn remove_ai_keywords(paths: Vec<String>) -> Result<(), String> {
    update_metadata_for_paths(&paths, |metadata| {
        let from_ai = std::mem::take(&mut metadata.meta.from_ai);
        metadata
            .meta
            .keywords
            .retain(|keyword| !from_ai.contains(keyword));
    });
    Ok(())
}

#[tauri::command]
pub fn clear_all_tags(root_path: String) -> Result<usize, String> {
    retain_tags_under(&root_path, |_, _| false)
}
