use anyhow::Result;
use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, GrayImage, ImageBuffer, Luma, RgbImage};

pub const TILE: u32 = 518;
const MAX_LONG_SIDE: u32 = TILE * 3;
const MIN_TILED_LONG_SIDE: u32 = TILE * 5 / 4;
const OVERLAP: f32 = 0.3;
const MAX_STRETCH: f32 = 2.0;
const LOW_PASS_CELL: u32 = 31;
const FIT_BLOCK: u32 = 8;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

type Plane = ImageBuffer<Luma<f32>, Vec<f32>>;

fn mirrored(i: u32, offset: u32, length: u32) -> u32 {
    let period = 2 * length as i64;
    let m = (i as i64 - offset as i64).rem_euclid(period);
    (if m >= length as i64 {
        period - 1 - m
    } else {
        m
    }) as u32
}

/// Builds the normalized CHW tensor with `rgb` placed at `offset`. Whatever
/// the image does not cover is filled with its mirror image, because the model
/// reads a flat border as a surface and raises a ridge of depth along it.
fn model_input(rgb: &RgbImage, (ox, oy): (u32, u32)) -> Vec<f32> {
    let n = (TILE * TILE) as usize;
    let (w, h) = rgb.dimensions();
    let mut input = vec![0.0f32; 3 * n];
    for y in 0..TILE {
        let sy = mirrored(y, oy, h);
        for x in 0..TILE {
            let pixel = rgb.get_pixel(mirrored(x, ox, w), sy);
            let i = (y * TILE + x) as usize;
            for c in 0..3 {
                input[c * n + i] = (pixel[c] as f32 / 255.0 - MEAN[c]) / STD[c];
            }
        }
    }
    input
}

fn tile_starts(length: u32) -> Vec<u32> {
    if length <= TILE {
        return vec![0];
    }
    let free = (length - TILE) as f32;
    let count = (free / (TILE as f32 * (1.0 - OVERLAP))).ceil() as u32 + 1;
    (0..count)
        .map(|i| (i as f32 * free / (count - 1) as f32).round() as u32)
        .collect()
}

fn feather(i: u32) -> f32 {
    let edge = (i + 1).min(TILE - i) as f32;
    (edge / (TILE as f32 * OVERLAP * 0.5)).min(1.0)
}

fn quantize(plane: &Plane) -> GrayImage {
    let (min, max) = plane
        .as_raw()
        .iter()
        .filter(|v| v.is_finite())
        .fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    let range = max - min;
    let scale = if range > 1e-6 { 255.0 / range } else { 0.0 };
    GrayImage::from_fn(plane.width(), plane.height(), |x, y| {
        let v = plane.get_pixel(x, y)[0];
        Luma([((v - min) * scale).round().clamp(0.0, 255.0) as u8])
    })
}

/// Estimates relative depth with a model that only accepts `TILE`x`TILE` input.
///
/// One pass over the whole frame fixes the scene layout. Overlapping
/// full-resolution tiles then add the detail that pass cannot resolve: each
/// tile is fitted to the whole-frame estimate with a scale and offset, tiles
/// that disagree with it are dropped, and only what remains above the
/// low-pass cutoff is kept from the tiles.
///
/// `infer` takes a normalized CHW tensor of `3 * TILE * TILE` values and
/// returns `TILE * TILE` depth values.
pub fn estimate(
    image: &DynamicImage,
    mut infer: impl FnMut(Vec<f32>) -> Result<Vec<f32>>,
) -> Result<GrayImage> {
    let (w, h) = image.dimensions();
    // The whole-frame pass fills the square input, stretching the short side
    // up to MAX_STRETCH so that no border has to be invented.
    let fit = TILE as f32 / w.max(h) as f32;
    let side =
        |length: u32, stretch: f32| ((length as f32 * fit * stretch).round() as u32).clamp(1, TILE);
    let (gw, gh) = if w >= h {
        (TILE, side(h, MAX_STRETCH))
    } else {
        (side(w, MAX_STRETCH), TILE)
    };
    let fitted = image.resize_exact(gw, gh, FilterType::Triangle).into_rgb8();
    let (ox, oy) = ((TILE - gw) / 2, (TILE - gh) / 2);
    let out = infer(model_input(&fitted, (ox, oy)))?;
    // Resizing clamps float samples to 0..=1, so every plane stays inside it.
    let raw = |x: u32, y: u32| out[((y + oy) * TILE + x + ox) as usize];
    let (min, max) = (0..gh)
        .flat_map(|y| (0..gw).map(move |x| (x, y)))
        .map(|(x, y)| raw(x, y))
        .filter(|v| v.is_finite())
        .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let span = (max - min).max(1e-6);
    let global = Plane::from_fn(gw, gh, |x, y| {
        let v = raw(x, y);
        Luma([if v.is_finite() { (v - min) / span } else { 0.0 }])
    });

    let long_side = w.max(h).min(MAX_LONG_SIDE);
    if long_side < MIN_TILED_LONG_SIDE {
        let (fw, fh) = (side(w, 1.0), side(h, 1.0));
        return Ok(quantize(&imageops::resize(
            &global,
            fw,
            fh,
            FilterType::CatmullRom,
        )));
    }
    let scale = long_side as f32 / w.max(h) as f32;
    let ww = ((w as f32 * scale).round() as u32).max(1);
    let wh = ((h as f32 * scale).round() as u32).max(1);
    let work = image.resize_exact(ww, wh, FilterType::Triangle).into_rgb8();
    let base = imageops::resize(&global, ww, wh, FilterType::CatmullRom);

    let pixels = (ww * wh) as usize;
    let mut acc = vec![0.0f32; pixels];
    let mut weight = vec![0.0f32; pixels];
    for &ty in &tile_starts(wh) {
        for &tx in &tile_starts(ww) {
            let (tw, th) = (TILE.min(ww - tx), TILE.min(wh - ty));
            let crop = imageops::crop_imm(&work, tx, ty, tw, th).to_image();
            let tile = infer(model_input(&crop, (0, 0)))?;

            // Fit on block means: detail only the tile can see would otherwise
            // count as noise and pull the scale towards zero.
            let (bw, bh) = (tw.div_ceil(FIT_BLOCK), th.div_ceil(FIT_BLOCK));
            let mut blocks = vec![[0.0f64; 3]; (bw * bh) as usize];
            for y in 0..th {
                for x in 0..tw {
                    let block = &mut blocks[((y / FIT_BLOCK) * bw + x / FIT_BLOCK) as usize];
                    block[0] += tile[(y * TILE + x) as usize] as f64;
                    block[1] += base.get_pixel(tx + x, ty + y)[0] as f64;
                    block[2] += 1.0;
                }
            }
            let (mut sd, mut sr, mut sdd, mut srr, mut sdr) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0);
            for [d, r, count] in &blocks {
                let (d, r) = (d / count, r / count);
                sd += d;
                sr += r;
                sdd += d * d;
                srr += r * r;
                sdr += d * r;
            }
            let n = blocks.len() as f64;
            let var_d = sdd / n - (sd / n) * (sd / n);
            let var_r = srr / n - (sr / n) * (sr / n);
            let cov = sdr / n - (sd / n) * (sr / n);
            let (slope, trust) = if var_d > 1e-12 && var_r > 1e-12 && cov > 0.0 {
                let corr = cov / (var_d * var_r).sqrt();
                (cov / var_d, ((corr - 0.5) / 0.4).clamp(0.0, 1.0))
            } else {
                (0.0, 0.0)
            };
            let (slope, trust) = (slope as f32, trust as f32);
            let offset = (sr / n) as f32 - slope * (sd / n) as f32;

            for y in 0..th {
                let wy = feather(y);
                for x in 0..tw {
                    let r = base.get_pixel(tx + x, ty + y)[0];
                    let aligned = slope * tile[(y * TILE + x) as usize] + offset;
                    let wgt = wy * feather(x);
                    let i = ((ty + y) * ww + tx + x) as usize;
                    acc[i] += (r + (aligned - r) * trust) * wgt;
                    weight[i] += wgt;
                }
            }
        }
    }

    let detail = Plane::from_fn(ww, wh, |x, y| {
        let i = (y * ww + x) as usize;
        let r = base.get_pixel(x, y)[0];
        Luma([if weight[i] > 1e-6 {
            acc[i] / weight[i]
        } else {
            r
        }])
    });
    let drift = Plane::from_fn(ww, wh, |x, y| {
        Luma([0.5 + 0.5 * (base.get_pixel(x, y)[0] - detail.get_pixel(x, y)[0])])
    });
    let coarse = imageops::resize(
        &drift,
        (ww / LOW_PASS_CELL).max(2),
        (wh / LOW_PASS_CELL).max(2),
        FilterType::Triangle,
    );
    let drift = imageops::resize(&coarse, ww, wh, FilterType::CatmullRom);
    let merged = Plane::from_fn(ww, wh, |x, y| {
        Luma([detail.get_pixel(x, y)[0] + 2.0 * drift.get_pixel(x, y)[0] - 1.0])
    });
    Ok(quantize(&merged))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn fake_model(calls: &mut u32, input: Vec<f32>) -> Vec<f32> {
        let n = (TILE * TILE) as usize;
        *calls += 1;
        let (gain, bias) = (0.5 + *calls as f32 * 0.37, *calls as f32 * 3.0 - 7.0);
        input[..n]
            .iter()
            .map(|v| (v * STD[0] + MEAN[0]) * gain + bias)
            .collect()
    }

    fn scene(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            let ramp = 40.0 + 150.0 * y as f32 / h as f32;
            let stripe = if (x / 2) % 2 == 0 { 30.0 } else { 0.0 };
            let v = (ramp + stripe) as u8;
            Rgb([v, v, v])
        }))
    }

    #[test]
    fn small_images_use_a_single_pass() {
        let mut calls = 0;
        let depth = estimate(&scene(600, 400), |input| Ok(fake_model(&mut calls, input))).unwrap();
        assert_eq!(calls, 1);
        assert_eq!(depth.dimensions(), (518, 345));
    }

    #[test]
    fn uncovered_input_is_mirrored_not_blank() {
        assert_eq!(
            (0..8).map(|i| mirrored(i, 3, 2)).collect::<Vec<_>>(),
            [1, 1, 0, 0, 1, 1, 0, 0]
        );
        let depth = estimate(&scene(1500, 300), |input| {
            assert!(
                input.iter().all(|v| *v > -1.9),
                "blank padding reached the model"
            );
            Ok(input[..(TILE * TILE) as usize].to_vec())
        })
        .unwrap();
        assert_eq!(depth.dimensions(), (1500, 300));
    }

    #[test]
    fn tiles_restore_detail_without_seams() {
        let image = scene(1554, 1036);
        let mut calls = 0;
        let depth = estimate(&image, |input| Ok(fake_model(&mut calls, input))).unwrap();
        assert_eq!(depth.dimensions(), (1554, 1036));
        assert_eq!(calls, 13);

        let truth = image.to_luma8();
        let (lo, hi) = truth
            .pixels()
            .fold((255u8, 0u8), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
        let (mut worst, mut total, mut count) = (0.0f32, 0.0f64, 0u32);
        for (x, y, p) in depth.enumerate_pixels() {
            if x < 8 || y < 8 || x >= 1546 || y >= 1028 {
                continue;
            }
            let expected = (truth.get_pixel(x, y)[0] - lo) as f32 * 255.0 / (hi - lo) as f32;
            let error = (p[0] as f32 - expected).abs();
            worst = worst.max(error);
            total += error as f64;
            count += 1;
        }
        let mean = total / count as f64;
        assert!(
            mean < 3.0 && worst < 26.0,
            "mean error {mean}, worst {worst}"
        );
        let stripe = depth.get_pixel(700, 500)[0] as i32 - depth.get_pixel(702, 500)[0] as i32;
        assert!(stripe.abs() > 25, "stripes flattened: {stripe}");
    }

    #[test]
    fn tiles_that_contradict_the_layout_are_ignored() {
        let image = scene(1554, 1036);
        let mut calls = 0;
        let depth = estimate(&image, |input| {
            calls += 1;
            let n = (TILE * TILE) as usize;
            Ok(if calls == 1 {
                input[..n].to_vec()
            } else {
                (0..n).map(|i| ((i * 7919) % 101) as f32).collect()
            })
        })
        .unwrap();
        let top = depth.get_pixel(700, 100)[0] as i32;
        let bottom = depth.get_pixel(700, 900)[0] as i32;
        assert!(bottom - top > 120, "layout lost: {top} -> {bottom}");
    }

    /// Runs the real model. Set `DEPTH_TEST_MODEL` to the Depth Anything ONNX
    /// file and `DEPTH_TEST_IMAGE` to a photo; `DEPTH_TEST_OUT` saves the map.
    #[test]
    #[ignore]
    fn estimates_depth_for_a_real_photo() {
        let _ = ort::init().with_name("depth-test").commit();
        let session = std::sync::Mutex::new(
            ort::session::Session::builder()
                .unwrap()
                .commit_from_file(std::env::var("DEPTH_TEST_MODEL").unwrap())
                .unwrap(),
        );
        let image = image::open(std::env::var("DEPTH_TEST_IMAGE").unwrap()).unwrap();
        let started = std::time::Instant::now();
        let depth = crate::ai::processing::run_depth_anything_model(&image, &session).unwrap();
        println!("{:?} in {:?}", depth.dimensions(), started.elapsed());
        assert_eq!(
            depth.width().max(depth.height()),
            MAX_LONG_SIDE.min(image.width().max(image.height()))
        );
        if let Ok(out) = std::env::var("DEPTH_TEST_OUT") {
            depth.save(out).unwrap();
        }
    }
}
