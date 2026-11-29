use rawler::decoders::{Decoder, FormatHint, WellKnownIFD};
use rawler::formats::tiff::Value;
use rawler::rawimage::{RawImage, RawImageData, RawPhotometricInterpretation};
use rawler::tags::DngTag;
use rayon::prelude::*;

const GAIN_MAP_OPCODE: usize = 9;

struct GainMap {
    points: [usize; 2],
    spacing: [f64; 2],
    origin: [f64; 2],
    gains: Vec<f32>,
}

fn word(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn parse_list(mut bytes: &[u8], width: usize, height: usize) -> Option<[GainMap; 4]> {
    let count = word(bytes, 0)?;
    bytes = bytes.get(4..)?;
    let mut maps = [None, None, None, None];
    for _ in 0..count {
        let id = word(bytes, 0)?;
        let length = word(bytes, 12)?;
        let (body, rest) = bytes.get(16..)?.split_at_checked(length)?;
        bytes = rest;
        if id != GAIN_MAP_OPCODE {
            continue;
        }

        let top = word(body, 0)?;
        let left = word(body, 4)?;
        // A full-frame, single-plane map for one Bayer position.
        if top > 1
            || left > 1
            || word(body, 8)? != height
            || word(body, 12)? != width
            || word(body, 16)? != 0
            || word(body, 20)? != 1
            || word(body, 24)? != 2
            || word(body, 28)? != 2
            || word(body, 72)? != 1
            || maps[top * 2 + left].is_some()
        {
            return None;
        }

        let double = |offset: usize| {
            Some(f64::from_be_bytes(body.get(offset..offset + 8)?.try_into().ok()?))
        };
        let points = [word(body, 32)?, word(body, 36)?];
        let spacing = [double(40)?, double(48)?];
        let origin = [double(56)?, double(64)?];
        let payload = body.get(76..)?;
        if points.contains(&0)
            || spacing.iter().any(|&s| !s.is_finite() || s <= 0.0)
            || origin.iter().any(|o| !o.is_finite())
            || points[0].checked_mul(points[1])?.checked_mul(4)? != payload.len()
        {
            return None;
        }
        let gains: Vec<_> = payload
            .chunks_exact(4)
            .map(|bytes| f32::from_be_bytes(bytes.try_into().unwrap()))
            .collect();
        if gains.iter().any(|&g| !g.is_finite() || g <= 0.0) {
            return None;
        }
        maps[top * 2 + left] = Some(GainMap {
            points,
            spacing,
            origin,
            gains,
        });
    }
    let [a, b, c, d] = maps;
    Some([a?, b?, c?, d?])
}

impl GainMap {
    fn coordinate(&self, axis: usize, pixel: usize, size: usize) -> (usize, usize, f32) {
        let last = self.points[axis] - 1;
        let relative = pixel as f64 / size as f64;
        let position = ((relative - self.origin[axis]) / self.spacing[axis]).clamp(0.0, last as f64);
        let low = position as usize;
        (low, (low + 1).min(last), (position - low as f64) as f32)
    }

    fn interpolate(
        &self,
        (y0, y1, fy): (usize, usize, f32),
        (x0, x1, fx): (usize, usize, f32),
    ) -> f32 {
        let at = |y, x| self.gains[y * self.points[1] + x];
        let lerp = |a: f32, b: f32, f| a * (1.0 - f) + b * f;
        lerp(lerp(at(y0, x0), at(y0, x1), fx), lerp(at(y1, x0), at(y1, x1), fx), fy)
    }
}

pub fn apply(decoder: &dyn Decoder, raw: &mut RawImage) -> Option<()> {
    let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else {
        return None;
    };
    let RawImageData::Integer(samples) = &raw.data else {
        return None;
    };
    let (width, height) = (raw.width, raw.height);
    if decoder.format_hint() != FormatHint::DNG
        || raw.cpp != 1
        || (config.cfa.width, config.cfa.height) != (2, 2)
        || width == 0
        || height == 0
        || samples.len() != width.checked_mul(height)?
    {
        return None;
    }
    let ifd = decoder.ifd(WellKnownIFD::VirtualDngRawTags).ok()??;
    let Value::Undefined(bytes) = &ifd.get_entry(DngTag::OpcodeList2)?.value else {
        return None;
    };
    let maps = parse_list(bytes, width, height)?;
    let black = raw.blacklevel.as_bayer_array();
    let columns = maps.each_ref().map(|map| {
        (0..width)
            .map(|x| map.coordinate(1, x, width))
            .collect::<Vec<_>>()
    });
    let mut corrected = vec![0.0; samples.len()];
    corrected
        .par_chunks_exact_mut(width)
        .zip(samples.par_chunks_exact(width))
        .enumerate()
        .for_each(|(y, (dst, src))| {
            let rows = maps.each_ref().map(|map| map.coordinate(0, y, height));
            for (x, (out, &sample)) in dst.iter_mut().zip(src).enumerate() {
                let site = (y & 1) * 2 + (x & 1);
                let gain = maps[site].interpolate(rows[site], columns[site][x]);
                // Leave the pedestal in place for the normal RAW normalization step.
                *out = (f32::from(sample) - black[site]).mul_add(gain, black[site]);
            }
        });
    raw.data = RawImageData::Float(corrected);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opcode_list() -> Vec<u8> {
        let mut list = Vec::from(4u32.to_be_bytes());
        for site in [2u32, 1, 3, 0] {
            for field in [9u32, 0x01030000, 1, 92] {
                list.extend(field.to_be_bytes());
            }
            for field in [site / 2, site % 2, 8, 8, 0, 1, 2, 2, 2, 2] {
                list.extend(field.to_be_bytes());
            }
            for field in [0.5f64, 0.5, 0.25, 0.25] {
                list.extend(field.to_be_bytes());
            }
            list.extend(1u32.to_be_bytes());
            for gain in [1.0f32, 2.0, 3.0, 4.0] {
                list.extend((gain + site as f32).to_be_bytes());
            }
        }
        list
    }

    #[test]
    fn uses_bayer_position_and_interpolates_with_spacing_and_origin() {
        let maps = parse_list(&opcode_list(), 8, 8).unwrap();
        for (site, map) in maps.iter().enumerate() {
            let middle = map.coordinate(0, 4, 8);
            let edge = map.coordinate(1, 7, 8);
            assert_eq!(map.interpolate(middle, middle), 2.5 + site as f32);
            assert_eq!(map.interpolate(edge, edge), 4.0 + site as f32);
        }
    }

    #[test]
    fn rejects_truncated_or_mismatched_maps() {
        let list = opcode_list();
        assert!(parse_list(&list[..list.len() - 1], 8, 8).is_none());
        assert!(parse_list(&list, 8, 9).is_none());
    }
}
