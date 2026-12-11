//! Pixels decoded outside the JPEG path (HEIF through libheif, design 5.7). They are resized
//! first and converted to sRGB afterwards, so the colour transform runs on the output size.

use std::borrow::Cow;

use image::{ImageBuffer, Rgb};
use turbocull_core::preview::{DecodedPixels, PixelColour};

use super::*;

/// An RGB ICC profile, parsed within the same bounds for every source.
pub(super) fn rgb_profile(icc: &[u8]) -> Result<ColorProfile, DecodeError> {
    let profile = ColorProfile::new_from_slice_with_options(
        icc,
        ParsingOptions {
            max_profile_size: 1024 * 1024 + 1,
            max_allowed_clut_size: 1024 * 1024,
            max_allowed_trc_size: 4096,
        },
    )
    .map_err(|_| DecodeError::InvalidProfile)?;
    if profile.color_space != DataColorSpace::Rgb {
        return Err(DecodeError::UnsupportedColor);
    }
    Ok(profile)
}

/// Converts RGBA rows of `pitch` bytes to sRGB in bands, so a large image never needs a
/// second full copy.
pub(super) fn convert_to_srgb(
    profile: &ColorProfile,
    pixels: &mut [u8],
    pitch: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), DecodeError> {
    let transform = profile
        .create_transform_8bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            TransformOptions::default(),
        )
        .map_err(|_| DecodeError::InvalidProfile)?;
    let band = pitch.saturating_mul(64).max(pitch);
    let mut converted = zeroed_buffer(band.min(pixels.len()))?;
    for rows in pixels.chunks_mut(band) {
        check_cancelled(cancelled)?;
        let output = &mut converted[..rows.len()];
        transform
            .transform(rows, output)
            .map_err(|_| DecodeError::InvalidProfile)?;
        rows.copy_from_slice(output);
    }
    Ok(())
}

fn source_profile(colour: &PixelColour) -> Result<Option<ColorProfile>, DecodeError> {
    match colour {
        // HDR is shown without tone mapping (owner decision 2026-10-21 (h), option C).
        PixelColour::Srgb | PixelColour::AssumedSrgb | PixelColour::HdrUnmapped => Ok(None),
        PixelColour::DisplayP3 => Ok(Some(ColorProfile::new_display_p3())),
        PixelColour::Bt2020 => Ok(Some(ColorProfile::new_bt2020())),
        PixelColour::Icc(icc) => rgb_profile(icc).map(Some),
        PixelColour::Unsupported => Err(DecodeError::UnsupportedColor),
    }
}

/// `target` maps the (upright) pixel size to the output size; the output never needs more
/// than `max_bytes` of RGBA.
pub(super) fn decode_pixels(
    pixels: &DecodedPixels,
    target: impl FnOnce(u32, u32) -> (u32, u32),
    max_bytes: usize,
    stages: &mut DecodeStages,
    cancelled: &dyn Fn() -> bool,
) -> Result<DecodedPreview, DecodeError> {
    let started = Instant::now();
    let (width, height) = (pixels.width, pixels.height);
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(3))
        .ok_or(DecodeError::TooLarge)?;
    if width == 0 || height == 0 || pixels.rgb.len() != expected {
        return Err(DecodeError::InvalidHeader);
    }
    let profile = source_profile(&pixels.colour)?;
    let (target_width, target_height) = target(width, height);
    if target_width == 0 || target_height == 0 {
        return Err(DecodeError::InvalidHeader);
    }
    let pitch = (target_width as usize)
        .checked_mul(4)
        .ok_or(DecodeError::TooLarge)?;
    let bytes = pitch
        .checked_mul(target_height as usize)
        .ok_or(DecodeError::TooLarge)?;
    if bytes > max_bytes {
        return Err(DecodeError::TooLarge);
    }
    // Peak: the RGBA output and the resized RGB copy (the source pixels are already held).
    let _admission = super::admit((bytes as u64).saturating_mul(2), cancelled)?;
    let resizing = Instant::now();
    stages.setup = resizing - started;
    let rgb: Cow<[u8]> = if (target_width, target_height) == (width, height) {
        Cow::Borrowed(&pixels.rgb)
    } else {
        let source = ImageBuffer::<Rgb<u8>, &[u8]>::from_raw(width, height, &pixels.rgb)
            .ok_or(DecodeError::InvalidHeader)?;
        // Area averaging: one pass over the source, unlike a wide resampling kernel.
        Cow::Owned(imageops::thumbnail(&source, target_width, target_height).into_raw())
    };
    check_cancelled(cancelled)?;
    let mut rgba = zeroed_buffer(bytes)?;
    for (row, (output, input)) in rgba
        .chunks_mut(pitch)
        .zip(rgb.chunks_exact(target_width as usize * 3))
        .enumerate()
    {
        if row % 64 == 0 {
            check_cancelled(cancelled)?;
        }
        for (output, input) in output
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(input.as_chunks::<3>().0)
        {
            *output = [input[0], input[1], input[2], u8::MAX];
        }
    }
    drop(rgb);
    let converting = Instant::now();
    stages.orient_resize = converting - resizing;
    if let Some(profile) = profile {
        convert_to_srgb(&profile, &mut rgba, pitch, cancelled)?;
    }
    check_cancelled(cancelled)?;
    stages.color = converting.elapsed();
    Ok(DecodedPreview {
        pixels: rgba.into(),
        width: target_width as usize,
        height: target_height as usize,
        source_width: width as usize,
        source_height: height as usize,
        rotated: false,
        caveats: super::ImageCaveats {
            hdr_unmapped: pixels.colour == PixelColour::HdrUnmapped,
            ..Default::default()
        },
    })
}
