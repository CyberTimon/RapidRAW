use super::white_balance_picker::read_linear_rgb;
use crate::app::state::{AppState, PreviewTarget};
use crate::render::color_space::working_to_oklab;
use image::{DynamicImage, GenericImageView};
use std::sync::Arc;

#[tauri::command]
pub async fn sample_color_harmony_histogram(
    image_path: String,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<f32>, String> {
    let loaded = state
        .original_image
        .lock()
        .unwrap()
        .as_ref()
        .cloned()
        .ok_or("No image loaded")?;
    if loaded.path != image_path {
        return Err("Requested image is not loaded yet".into());
    }
    let preview = state
        .cached_preview_for(PreviewTarget::Editor)
        .lock()
        .unwrap()
        .as_ref()
        .cloned()
        .ok_or("Preview not ready")?;
    if preview.source != Arc::as_ptr(&loaded.image) as usize {
        return Err("Preview for requested image is not ready yet".into());
    }
    let image = preview.preview.image;
    tokio::task::spawn_blocking(move || color_harmony_histogram(&image, loaded.is_raw))
        .await
        .map_err(|error| error.to_string())?
}

fn color_harmony_histogram(image: &DynamicImage, is_raw: bool) -> Result<Vec<f32>, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("Empty preview".into());
    }

    let stride = (((width as f64 * height as f64) / 65_000.0).sqrt().ceil() as u32).max(1);
    let mut histogram = vec![0.0_f32; 72];
    for y in (0..height).step_by(stride as usize) {
        for x in (0..width).step_by(stride as usize) {
            let Some(rgb) = read_linear_rgb(image, x, y, is_raw) else {
                continue;
            };
            let [_, a, b2] = working_to_oklab(rgb);
            let chroma = a.hypot(b2);
            if chroma <= 0.01 {
                continue;
            }
            let hue = b2.atan2(a).to_degrees().rem_euclid(360.0);
            let idx = (hue / 5.0) as usize % 72;
            histogram[idx] += chroma;
        }
    }
    let max = histogram.iter().copied().fold(0.0_f32, f32::max);
    if max > 0.0 {
        histogram
            .iter_mut()
            .for_each(|value| *value = (*value / max).sqrt());
    }
    Ok(histogram)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::color_space::{srgb_encode, srgb_to_working};
    use glam::Vec3;
    use image::{ImageBuffer, Rgb};

    #[test]
    fn histogram_matches_source_hues_in_the_working_space() {
        for (srgb, expected_bin) in [
            ([1.0, 0.0, 0.0], 5),
            ([0.0, 1.0, 0.0], 28),
            ([0.0, 0.0, 1.0], 52),
        ] {
            let working = (srgb_to_working() * Vec3::from_array(srgb)).to_array();
            let linear = DynamicImage::ImageRgb32F(ImageBuffer::from_pixel(1, 1, Rgb(working)));
            let encoded = DynamicImage::ImageRgb32F(ImageBuffer::from_pixel(
                1,
                1,
                Rgb(working.map(srgb_encode)),
            ));
            let linear_bins = color_harmony_histogram(&linear, true).unwrap();
            let encoded_bins = color_harmony_histogram(&encoded, false).unwrap();

            assert_eq!(linear_bins[expected_bin], 1.0);
            assert_eq!(linear_bins.iter().sum::<f32>(), 1.0);
            assert_eq!(linear_bins, encoded_bins);
        }
    }

    #[test]
    fn neutral_working_colors_have_no_dominant_hue() {
        let image = DynamicImage::ImageRgb32F(ImageBuffer::from_pixel(1, 1, Rgb([0.5; 3])));
        assert!(
            color_harmony_histogram(&image, true)
                .unwrap()
                .iter()
                .all(|&bin| bin == 0.0)
        );
    }
}
