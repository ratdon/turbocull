use std::sync::Arc;
use std::time::{Duration, Instant};

use image::{RgbaImage, imageops};
use moxcms::{ColorProfile, DataColorSpace, Layout, ParsingOptions, TransformOptions};
use turbocull_core::export::OutputSize;
use turbocull_core::preview::EmbeddedPreview;
use turbocull_core::thumbnails::fit_box;
use turbojpeg::{Colorspace, Compressor, Decompressor, Image, PixelFormat, ScalingFactor};

pub const MAX_DISPLAY_EDGE: usize = 4096;
const EXACT: (u32, usize) = (100, 0);

/// Largest decoded RGBA image for a decode starting now (design PRV-122, PRV-125).
fn max_decode_bytes() -> usize {
    usize::try_from(crate::decode_memory::limits().decoded_bytes).unwrap_or(usize::MAX)
}

/// Waits for the gate to admit a decode that briefly holds `needed` bytes (design PRV-124).
fn admit(
    needed: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<turbocull_core::decode_memory::Admission<'static>, DecodeError> {
    check_cancelled(cancelled)?;
    crate::decode_memory::admit(needed, cancelled).ok_or(DecodeError::Allocation)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), DecodeError> {
    if cancelled() {
        Err(DecodeError::Allocation)
    } else {
        Ok(())
    }
}

#[derive(Debug)]
pub enum DecodeError {
    Decoder(turbojpeg::Error),
    InvalidHeader,
    UnsupportedColor,
    InvalidProfile,
    TooLarge,
    Allocation,
    InvalidOrientation,
}

#[derive(Clone, Debug)]
pub struct DecodedPreview {
    /// Oriented RGBA8 pixels, shared so the analysis lane can read them without a copy
    /// (design Section 2.1).
    pub pixels: Arc<Vec<u8>>,
    pub width: usize,
    pub height: usize,
    pub source_width: usize,
    pub source_height: usize,
    /// EXIF orientation swapped width and height.
    pub rotated: bool,
    pub caveats: ImageCaveats,
}

/// What the shown pixels may get wrong. The viewer shows a warning badge for each, the
/// window records one Problems entry per photo, and conversion lists the photo.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ImageCaveats {
    /// HLG or PQ pixels shown without tone mapping (design 5.7).
    pub hdr_unmapped: bool,
    /// A colour-space tag other than sRGB and no ICC profile: shown as sRGB (owner decision
    /// 2026-11-24 (b) (3)).
    pub colour_unverified: bool,
    /// An EXIF Orientation tag outside 1-8: shown unrotated (same decision).
    pub orientation_ignored: bool,
}

impl ImageCaveats {
    pub fn any(self) -> bool {
        self != Self::default()
    }

    /// Badge lines, one per caveat.
    pub fn warnings(self) -> Vec<&'static str> {
        [
            (self.hdr_unmapped, crate::constants::HDR_UNMAPPED_WARNING),
            (
                self.colour_unverified,
                crate::constants::COLOUR_UNVERIFIED_WARNING,
            ),
            (
                self.orientation_ignored,
                crate::constants::ORIENTATION_IGNORED_WARNING,
            ),
        ]
        .into_iter()
        .filter_map(|(on, text)| on.then_some(text))
        .collect()
    }
}

impl DecodedPreview {
    /// Embedded-preview size as displayed (after orientation).
    pub fn oriented_source_size(&self) -> [usize; 2] {
        if self.rotated {
            [self.source_height, self.source_width]
        } else {
            [self.source_width, self.source_height]
        }
    }
}

pub fn decode_preview(
    preview: &EmbeddedPreview,
    max_edge: usize,
) -> Result<DecodedPreview, DecodeError> {
    if max_edge == 0 || max_edge > MAX_DISPLAY_EDGE {
        return Err(DecodeError::TooLarge);
    }
    decode_preview_sized(preview, OutputSize::LongestEdge(max_edge as u32))
}

/// A DCT-scaled skim image may exceed its target edge by this percentage instead of being
/// resized on the CPU; the GPU scales it to the viewer anyway. Profiling (2026-10-01) found
/// the 2160 -> 2048 px resize of ILCE-1 previews took about a third of the decode.
pub const SKIM_OVERSHOOT_PERCENT: u32 = 125;

/// Viewer (skim) decode: fits `max_edge`, but keeps the DCT-scaled size when it is at most
/// [`SKIM_OVERSHOOT_PERCENT`] of the fitted size, so no resize is needed. Neither edge ever
/// exceeds `max_texture_side`, the display's texture limit.
pub fn decode_skim(
    preview: &EmbeddedPreview,
    max_edge: usize,
    max_texture_side: usize,
) -> Result<DecodedPreview, DecodeError> {
    decode_skim_timed(preview, max_edge, max_texture_side).0
}

/// Time spent in each step of one decode (profiling, design Section 17.1).
#[derive(Clone, Copy, Debug, Default)]
pub struct DecodeStages {
    /// Profile parsing and header checks.
    pub setup: Duration,
    /// DCT-scaled JPEG decompression.
    pub decompress: Duration,
    /// ICC-to-sRGB conversion (zero without a profile).
    pub color: Duration,
    /// Orientation and the final resize.
    pub orient_resize: Duration,
    /// DCT scale numerator over 8.
    pub scale_eighths: usize,
}

/// [`decode_skim`] that also reports where the time went.
pub fn decode_skim_timed(
    preview: &EmbeddedPreview,
    max_edge: usize,
    max_texture_side: usize,
) -> (Result<DecodedPreview, DecodeError>, DecodeStages) {
    let mut stages = DecodeStages::default();
    let max_side = max_texture_side.min(MAX_DISPLAY_EDGE);
    let max_edge = max_edge.min(max_side);
    if max_edge == 0 {
        return (Err(DecodeError::TooLarge), stages);
    }
    let decoded = match Decompressor::new() {
        Ok(mut decoder) => decode_with(
            &mut decoder,
            preview,
            |width, height| OutputSize::LongestEdge(max_edge as u32).target(width, height),
            max_decode_bytes(),
            (SKIM_OVERSHOOT_PERCENT, max_side),
            &mut stages,
            None,
        ),
        Err(error) => Err(DecodeError::Decoder(error)),
    };
    (decoded, stages)
}

/// Decodes at the smallest DCT scale that still covers `size` for the oriented preview,
/// then orients and resizes to exactly that size.
pub fn decode_preview_sized(
    preview: &EmbeddedPreview,
    size: OutputSize,
) -> Result<DecodedPreview, DecodeError> {
    JpegCodecs::default().decode(preview, size)
}

/// Decodes the current photo's inspection image at exactly `size` oriented pixels (at most
/// the preview itself), allowing up to `max_bytes` for the decoded RGBA image instead of the
/// skim bound. Rotated previews briefly hold a second copy while being oriented.
pub fn decode_preview_exact(
    preview: &EmbeddedPreview,
    size: [u32; 2],
    max_bytes: u64,
) -> Result<DecodedPreview, DecodeError> {
    decode_preview_exact_with(preview, size, max_bytes, None)
}

/// Full-detail decode with cancellable admission, JPEG transforms and triangle resizing.
pub fn decode_preview_exact_cancellable(
    preview: &EmbeddedPreview,
    size: [u32; 2],
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<DecodedPreview, DecodeError> {
    decode_preview_exact_with(preview, size, max_bytes, Some(cancelled))
}

fn decode_preview_exact_with(
    preview: &EmbeddedPreview,
    size: [u32; 2],
    max_bytes: u64,
    cancelled: Option<&dyn Fn() -> bool>,
) -> Result<DecodedPreview, DecodeError> {
    let max_bytes = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    decode_with(
        &mut Decompressor::new().map_err(DecodeError::Decoder)?,
        preview,
        |width, height| (size[0].clamp(1, width), size[1].clamp(1, height)),
        max_bytes,
        EXACT,
        &mut DecodeStages::default(),
        cancelled,
    )
}

/// Decodes a grid thumbnail fitted inside a `box_size` tile of oriented pixels (design
/// Section 5.2): smallest sufficient DCT scale, then resized to the tile without cropping.
pub fn decode_thumbnail(
    preview: &EmbeddedPreview,
    box_size: [u32; 2],
) -> Result<DecodedPreview, DecodeError> {
    if box_size
        .iter()
        .any(|side| *side == 0 || *side as usize > MAX_DISPLAY_EDGE)
    {
        return Err(DecodeError::TooLarge);
    }
    decode_with(
        &mut Decompressor::new().map_err(DecodeError::Decoder)?,
        preview,
        |width, height| fit_box(width, height, box_size[0], box_size[1]),
        max_decode_bytes(),
        EXACT,
        &mut DecodeStages::default(),
        None,
    )
}

/// A grid thumbnail derived from an already decoded (oriented, sRGB) viewer image instead of
/// decoding the embedded JPEG again (design Section 5.2 "Reuse before decoding").
pub fn thumbnail_from(image: &DecodedPreview, box_size: [u32; 2]) -> Option<DecodedPreview> {
    let width = u32::try_from(image.width).ok()?;
    let height = u32::try_from(image.height).ok()?;
    let (target_width, target_height) = fit_box(width, height, box_size[0], box_size[1]);
    if box_size.contains(&0) || target_width == 0 || target_height == 0 {
        return None;
    }
    let source = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(
        width,
        height,
        image.pixels.as_slice(),
    )?;
    let thumbnail = if (target_width, target_height) == (width, height) {
        RgbaImage::from_raw(width, height, image.pixels.to_vec())?
    } else {
        // Area averaging: one pass over the source, unlike a wide resampling kernel.
        imageops::thumbnail(&source, target_width, target_height)
    };
    Some(DecodedPreview {
        width: thumbnail.width() as usize,
        height: thumbnail.height() as usize,
        pixels: thumbnail.into_raw().into(),
        source_width: image.source_width,
        source_height: image.source_height,
        rotated: image.rotated,
        caveats: image.caveats,
    })
}

/// Baseline sRGB JPEG of already oriented pixels, with no EXIF orientation or profile.
pub fn encode_jpeg(image: &DecodedPreview, quality: u8) -> Result<Vec<u8>, DecodeError> {
    JpegCodecs::default().encode(image, quality)
}

/// True when `preview` can be published byte-for-byte as a conversion output: upright, no
/// profile to apply, already at the requested `size`, and an 8-bit YCbCr or greyscale JPEG.
/// Callers must also know the file carries no metadata that conversion would remove.
pub fn is_output_compliant(preview: &EmbeddedPreview, size: OutputSize) -> bool {
    if preview.pixels.is_some()
        || preview.orientation != 1
        || preview.icc_profile.is_some()
        || !preview.source_srgb
    {
        return false;
    }
    let Ok(header) = turbojpeg::read_header(&preview.jpeg) else {
        return false;
    };
    header.width == usize::from(preview.width)
        && header.height == usize::from(preview.height)
        && matches!(header.colorspace, Colorspace::YCbCr | Colorspace::Gray)
        && size.target(header.width as u32, header.height as u32)
            == (header.width as u32, header.height as u32)
}

/// Decoder and encoder instances reused across photos by one conversion worker.
#[derive(Default)]
pub struct JpegCodecs {
    decoder: Option<Decompressor>,
    encoder: Option<Compressor>,
}

impl JpegCodecs {
    pub fn decode(
        &mut self,
        preview: &EmbeddedPreview,
        size: OutputSize,
    ) -> Result<DecodedPreview, DecodeError> {
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            empty => empty.insert(Decompressor::new().map_err(DecodeError::Decoder)?),
        };
        decode_with(
            decoder,
            preview,
            |width, height| size.target(width, height),
            max_decode_bytes(),
            EXACT,
            &mut DecodeStages::default(),
            None,
        )
    }

    pub fn encode(&mut self, image: &DecodedPreview, quality: u8) -> Result<Vec<u8>, DecodeError> {
        let compressor = match &mut self.encoder {
            Some(compressor) => compressor,
            empty => empty.insert(Compressor::new().map_err(DecodeError::Decoder)?),
        };
        compressor
            .set_quality(i32::from(quality.clamp(1, 100)))
            .map_err(DecodeError::Decoder)?;
        compressor
            .compress_to_vec(Image {
                pixels: image.pixels.as_slice(),
                width: image.width,
                pitch: image.width.checked_mul(4).ok_or(DecodeError::TooLarge)?,
                height: image.height,
                format: PixelFormat::RGBA,
            })
            .map_err(DecodeError::Decoder)
    }
}

/// `target` maps the oriented preview size to the oriented output size. A DCT-scaled image
/// within `keep.0` percent of that size on both edges, and no edge above `keep.1`, is kept
/// as it is (`EXACT`: always resize to the target).
fn decode_with(
    decoder: &mut Decompressor,
    preview: &EmbeddedPreview,
    target: impl FnOnce(u32, u32) -> (u32, u32),
    max_bytes: usize,
    keep: (u32, usize),
    stages: &mut DecodeStages,
    cancellation: Option<&dyn Fn() -> bool>,
) -> Result<DecodedPreview, DecodeError> {
    let started = Instant::now();
    let cancelled = cancellation.unwrap_or(&|| false);
    if let Some(pixels) = &preview.pixels {
        return pixels::decode_pixels(pixels, target, max_bytes, stages, cancelled);
    }
    if !(1..=8).contains(&preview.orientation) {
        return Err(DecodeError::InvalidOrientation);
    }
    let source_profile = match &preview.icc_profile {
        Some(icc) => Some(pixels::rgb_profile(icc)?),
        None => None,
    };
    let caveats = ImageCaveats {
        hdr_unmapped: false,
        colour_unverified: preview.icc_profile.is_none() && !preview.source_srgb,
        orientation_ignored: preview.orientation_ignored,
    };
    let header = decoder
        .read_header(&preview.jpeg)
        .map_err(DecodeError::Decoder)?;
    if header.width != usize::from(preview.width)
        || header.height != usize::from(preview.height)
        || !matches!(
            header.colorspace,
            Colorspace::RGB | Colorspace::YCbCr | Colorspace::Gray
        )
    {
        return Err(DecodeError::InvalidHeader);
    }
    let rotated = preview.orientation >= 5;
    let (target_width, target_height) = if rotated {
        target(header.height as u32, header.width as u32)
    } else {
        target(header.width as u32, header.height as u32)
    };
    let (stored_width, stored_height) = if rotated {
        (target_height as usize, target_width as usize)
    } else {
        (target_width as usize, target_height as usize)
    };
    let covers = |factor: &ScalingFactor| {
        factor.scale(header.width) >= stored_width && factor.scale(header.height) >= stored_height
    };
    let within = |scaled: usize, target: usize| {
        scaled as u64 * 100 <= target as u64 * u64::from(keep.0) && scaled <= keep.1
    };
    let can_keep = |factor: ScalingFactor| {
        keep.0 > 100
            && within(factor.scale(header.width), stored_width)
            && within(factor.scale(header.height), stored_height)
    };
    let factor = [
        ScalingFactor::ONE_EIGHTH,
        ScalingFactor::ONE_QUARTER,
        ScalingFactor::ONE_HALF,
        ScalingFactor::ONE,
    ]
    .into_iter()
    .find(covers)
    .ok_or(DecodeError::InvalidHeader)?;
    // At skim size, 3/8 can fit where 1/4 is too small and 1/2 would need a CPU resize.
    let factor = if keep.0 > 100 && factor == ScalingFactor::ONE_HALF && !can_keep(factor) {
        let three_eighths = ScalingFactor::new(3, 8);
        if covers(&three_eighths) && can_keep(three_eighths) {
            three_eighths
        } else {
            factor
        }
    } else {
        factor
    };
    let scaled = header.scaled(factor);
    let oriented_scaled = if rotated {
        (scaled.height as u64, scaled.width as u64)
    } else {
        (scaled.width as u64, scaled.height as u64)
    };
    let (target_width, target_height) = if can_keep(factor) {
        (oriented_scaled.0 as u32, oriented_scaled.1 as u32)
    } else {
        (target_width, target_height)
    };
    let pitch = scaled.width.checked_mul(4).ok_or(DecodeError::TooLarge)?;
    let bytes = pitch
        .checked_mul(scaled.height)
        .ok_or(DecodeError::TooLarge)?;
    if bytes > max_bytes {
        return Err(DecodeError::TooLarge);
    }
    // Peak: the compressed input, the scaled image and its oriented or resized copy.
    let resize_scratch = if cancellation.is_some()
        && oriented_scaled != (u64::from(target_width), u64::from(target_height))
    {
        oriented_scaled
            .0
            .saturating_mul(24)
            .saturating_add(u64::from(target_width).saturating_mul(56))
            .saturating_add(oriented_scaled.1.saturating_mul(8))
    } else {
        0
    };
    let _admission = admit(
        (bytes as u64)
            .saturating_mul(2)
            .saturating_add(preview.jpeg.len() as u64)
            .saturating_add(resize_scratch),
        cancelled,
    )?;
    decoder.set_scan_limit(100).map_err(DecodeError::Decoder)?;
    decoder
        .set_scaling_factor(factor)
        .map_err(DecodeError::Decoder)?;
    stages.scale_eighths = factor.scale(8);
    let mut pixels = zeroed_buffer(bytes)?;
    let decompressing = Instant::now();
    stages.setup = decompressing - started;
    decoder
        .decompress(
            &preview.jpeg,
            Image {
                pixels: &mut pixels,
                width: scaled.width,
                pitch,
                height: scaled.height,
                format: PixelFormat::RGBA,
            },
        )
        .map_err(DecodeError::Decoder)?;
    check_cancelled(cancelled)?;
    let converting = Instant::now();
    stages.decompress = converting - decompressing;
    if let Some(profile) = source_profile {
        pixels::convert_to_srgb(&profile, &mut pixels, pitch, cancelled)?;
    }
    check_cancelled(cancelled)?;
    let orienting = Instant::now();
    stages.color = orienting - converting;
    let image = RgbaImage::from_raw(scaled.width as u32, scaled.height as u32, pixels)
        .ok_or(DecodeError::InvalidHeader)?;
    let oriented = orient(image, preview.orientation, cancelled)?;
    let image = if oriented.dimensions() != (target_width, target_height) {
        if cancellation.is_some() {
            resize::triangle(&oriented, [target_width, target_height], cancelled)?
        } else {
            imageops::resize(
                &oriented,
                target_width,
                target_height,
                imageops::FilterType::Triangle,
            )
        }
    } else {
        oriented
    };
    check_cancelled(cancelled)?;
    stages.orient_resize = orienting.elapsed();
    Ok(DecodedPreview {
        width: image.width() as usize,
        height: image.height() as usize,
        pixels: image.into_raw().into(),
        source_width: header.width,
        source_height: header.height,
        rotated,
        caveats,
    })
}

/// A zero-filled buffer; allocation failure is an error, not an abort. The fill itself is
/// cheap next to the page faults the decoder takes anyway (measured 2026-10-13, see TODO).
fn zeroed_buffer(bytes: usize) -> Result<Vec<u8>, DecodeError> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(bytes)
        .map_err(|_| DecodeError::Allocation)?;
    buffer.resize(bytes, 0);
    Ok(buffer)
}

/// Applies an EXIF orientation as a pixel permutation (design Section 5.3). Pixels move in
/// square tiles so a rotation stays cache-friendly; the result equals `imageops`' transforms.
fn orient(
    image: RgbaImage,
    orientation: u8,
    cancelled: &dyn Fn() -> bool,
) -> Result<RgbaImage, DecodeError> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    match orientation {
        1 => Ok(image),
        2 => permute(&image, false, cancelled, |x, y| (w - 1 - x, y)),
        3 => permute(&image, false, cancelled, |x, y| (w - 1 - x, h - 1 - y)),
        4 => permute(&image, false, cancelled, |x, y| (x, h - 1 - y)),
        5 => permute(&image, true, cancelled, |x, y| (y, x)),
        6 => permute(&image, true, cancelled, |x, y| (h - 1 - y, x)),
        7 => permute(&image, true, cancelled, |x, y| (h - 1 - y, w - 1 - x)),
        8 => permute(&image, true, cancelled, |x, y| (y, w - 1 - x)),
        _ => Err(DecodeError::InvalidOrientation),
    }
}

/// Copies each source pixel `(x, y)` to `target(x, y)` in an image whose edges are swapped
/// when `swapped`.
fn permute(
    image: &RgbaImage,
    swapped: bool,
    cancelled: &dyn Fn() -> bool,
    target: impl Fn(usize, usize) -> (usize, usize),
) -> Result<RgbaImage, DecodeError> {
    const TILE: usize = 64;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (out_width, out_height) = if swapped {
        (height, width)
    } else {
        (width, height)
    };
    let source = image.as_raw();
    let mut output = zeroed_buffer(source.len())?;
    for tile_y in (0..height).step_by(TILE) {
        check_cancelled(cancelled)?;
        for tile_x in (0..width).step_by(TILE) {
            for y in tile_y..(tile_y + TILE).min(height) {
                let row = &source[y * width * 4..(y + 1) * width * 4];
                for x in tile_x..(tile_x + TILE).min(width) {
                    let (to_x, to_y) = target(x, y);
                    let at = (to_y * out_width + to_x) * 4;
                    output[at..at + 4].copy_from_slice(&row[x * 4..x * 4 + 4]);
                }
            }
        }
    }
    RgbaImage::from_raw(out_width as u32, out_height as u32, output)
        .ok_or(DecodeError::InvalidHeader)
}

#[cfg(test)]
mod tests;

mod pixels;
mod resize;
