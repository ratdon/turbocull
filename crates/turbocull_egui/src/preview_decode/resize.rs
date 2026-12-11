//! Cancellable triangle resampling, matching `image` 0.25 (MIT OR Apache-2.0).

use image::RgbaImage;

use super::{DecodeError, check_cancelled, zeroed_buffer};

struct Weights {
    start: usize,
    values: Vec<f32>,
}

fn weights(source: usize, target: usize, position: usize) -> Result<Weights, DecodeError> {
    let scale = source as f32 / target as f32;
    let radius = scale.max(1.0);
    let centre = (position as f32 + 0.5) * scale;
    let start = ((centre - radius).floor() as isize).clamp(0, source as isize - 1) as usize;
    let end = ((centre + radius).ceil() as usize).clamp(start + 1, source);
    let mut values = Vec::new();
    values
        .try_reserve_exact(end - start)
        .map_err(|_| DecodeError::Allocation)?;
    let mut sum = 0.0;
    for pixel in start..end {
        let weight = (1.0 - ((pixel as f32 - (centre - 0.5)) / radius).abs()).max(0.0);
        values.push(weight);
        sum += weight;
    }
    for weight in &mut values {
        *weight /= sum;
    }
    Ok(Weights { start, values })
}

pub(super) fn triangle(
    source: &RgbaImage,
    size: [u32; 2],
    cancelled: &dyn Fn() -> bool,
) -> Result<RgbaImage, DecodeError> {
    let [width, height] = size.map(|edge| edge as usize);
    let source_width = source.width() as usize;
    let source_height = source.height() as usize;
    let bytes = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(DecodeError::TooLarge)?;
    let mut columns = Vec::new();
    columns
        .try_reserve_exact(width)
        .map_err(|_| DecodeError::Allocation)?;
    for x in 0..width {
        if x % 256 == 0 {
            check_cancelled(cancelled)?;
        }
        columns.push(weights(source_width, width, x)?);
    }
    let mut intermediate = Vec::new();
    intermediate
        .try_reserve_exact(source_width)
        .map_err(|_| DecodeError::Allocation)?;
    intermediate.resize(source_width, [0.0_f32; 4]);
    let mut output = zeroed_buffer(bytes)?;
    let input = source.as_raw();
    for y in 0..height {
        check_cancelled(cancelled)?;
        let vertical = weights(source_height, height, y)?;
        intermediate.fill([0.0; 4]);
        for (index, weight) in vertical.values.iter().enumerate() {
            let start = (vertical.start + index) * source_width * 4;
            let row = &input[start..start + source_width * 4];
            for (pixel, rgba) in intermediate.iter_mut().zip(row.as_chunks::<4>().0) {
                for channel in 0..4 {
                    pixel[channel] += f32::from(rgba[channel]) * weight;
                }
            }
        }
        let row = &mut output[y * width * 4..(y + 1) * width * 4];
        for (rgba, horizontal) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let mut value = [0.0_f32; 4];
            for (index, weight) in horizontal.values.iter().enumerate() {
                let pixel = intermediate[horizontal.start + index];
                for channel in 0..4 {
                    value[channel] += pixel[channel] * weight;
                }
            }
            for channel in 0..4 {
                rgba[channel] = value[channel].clamp(0.0, 255.0).round() as u8;
            }
        }
    }
    RgbaImage::from_raw(size[0], size[1], output).ok_or(DecodeError::InvalidHeader)
}
