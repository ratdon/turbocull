use std::io::Cursor;

use exif::{In, Reader, Tag, Value};

pub use crate::decode_memory::DecodeLimits;
use crate::discovery::MAX_METADATA_BYTES;
use crate::filesystem::{FileMetadata, FileRef, FileSystemProvider, ProviderError, ReadStream};
use crate::jobs::CancellationToken;

mod heif;
mod jpeg;
mod raw;

pub use heif::read_source_heif;
use jpeg::*;
pub use jpeg::{RotationSource, SourceJpeg, read_rotation_source, read_source_jpeg};

const MAX_SEQUENTIAL_OFFSET: u64 = 16 * 1024 * 1024;
const MAX_LOCATORS: usize = 16;
const MAX_ICC_BYTES: usize = 1024 * 1024;
const MAX_ICC_CHUNKS: usize = 32;
const READ_CHUNK: usize = 8192;
/// Bytes read from a candidate's head to learn its dimensions before deciding to read it all
/// (design Section 5.2, "the source decoded into it is chosen per file"). The short attempt is
/// what a frame header usually needs; a camera that puts a large ICC segment first needs the
/// longer one, so the cost is only paid by those files.
const CANDIDATE_HEAD_BYTES: usize = 128 * 1024;
const CANDIDATE_FAST_HEAD_BYTES: usize = 16 * 1024;
/// Largest accepted relative aspect-ratio difference between a viewer source and the largest
/// embedded image, which is what the viewer will zoom into. The ILCE-1 samples differ by
/// 0.25 % (1616/1080 against 8640/5760); 1 % allows a camera that rounds each preview
/// differently. A grid tile has no such rule: it fits whatever image it is given (owner
/// decision 2026-10-03).
const MAX_VIEWER_ASPECT_DIFFERENCE: f64 = 0.01;

#[derive(Debug, Eq, PartialEq)]
pub struct EmbeddedPreview {
    pub jpeg: Vec<u8>,
    pub width: u16,
    pub height: u16,
    pub orientation: u8,
    /// The EXIF Orientation tag that applies held a value outside 1-8, so `orientation` is 1
    /// and the image shows unrotated (owner decision 2026-11-24 (b) (3)).
    pub orientation_ignored: bool,
    pub icc_profile: Option<Vec<u8>>,
    /// Tagged sRGB, or no colour tag anywhere. False with no `icc_profile`: another colour
    /// space that cannot be verified; it is shown as sRGB and marked (owner decision
    /// 2026-11-24 (b) (3)).
    pub source_srgb: bool,
    /// A smaller embedded image was passed over, so this one is larger than the request needed.
    /// Carried so the failure is recorded rather than silently absorbed (owner decision
    /// 2026-10-03: nothing fails silently).
    pub skipped: Option<CandidateSkip>,
    /// Viewer decodes only: no smaller embedded image covered the fit, so the largest was
    /// used. This is the oriented size of the largest smaller image that frames the same
    /// picture (the "medium" preview of design Section 5.5), when one exists.
    pub medium: Option<(u32, u32)>,
    /// Viewer decodes only: a smaller image was chosen; this is the oriented size of the
    /// largest embedded image, which zoom geometry and inspection use.
    pub largest: Option<(u32, u32)>,
    /// Pixels already decoded by a native decoder (HEIF through libheif, design 5.7). When
    /// set, `jpeg` is empty, `orientation` is 1 and `width`/`height` are the pixel size.
    pub pixels: Option<DecodedPixels>,
}

/// Upright 8-bit interleaved RGB pixels from a decoder other than the JPEG path. The
/// decoder has already applied the file's own transformations (rotation, mirror, crop).
#[derive(Debug, Eq, PartialEq)]
pub struct DecodedPixels {
    /// `width * height * 3` bytes, rows top to bottom without padding.
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub colour: PixelColour,
}

/// The colour of [`DecodedPixels`], from the file's colour box (design 5.7).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PixelColour {
    /// BT.709/sRGB primaries with an SDR transfer.
    Srgb,
    /// No colour information: treated as sRGB by convention, as an untagged JPEG.
    AssumedSrgb,
    DisplayP3,
    /// BT.2020 primaries with an SDR transfer.
    Bt2020,
    Icc(Vec<u8>),
    /// HLG or PQ transfer: shown and converted without tone mapping (owner decision
    /// 2026-10-21 (h), option C).
    HdrUnmapped,
    /// Any other primaries or transfer: refused, never guessed.
    Unsupported,
}

/// Why a smaller embedded image was not used, which never fails the request: the largest
/// image still serves it (design Section 5.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandidateSkip {
    /// The candidate's bytes could not be reached: the provider cannot seek or range-read that
    /// far, or the file ended inside it.
    Unreadable,
    /// The candidate's head held no frame header, so its size could not be compared.
    Unsized,
}

impl CandidateSkip {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unreadable => "a smaller embedded image could not be read",
            Self::Unsized => "a smaller embedded image has no readable frame header",
        }
    }
}

#[derive(Debug)]
pub enum PreviewError {
    Provider(ProviderError),
    InvalidContainer(exif::Error),
    Unavailable,
    InvalidCandidate,
    TooLarge,
    Truncated,
    ChangedDuringRead,
    UnseekableOffset,
    InvalidOrientation,
    InvalidProfile,
    /// The photo's format needs an optional native decoder that is not installed or did not
    /// load (HEIF: libheif, design 5.7). The photo stays listed and rateable.
    DecoderUnavailable,
    /// The optional native decoder refused the file (its own message).
    Undecodable(String),
}

impl From<ProviderError> for PreviewError {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error)
    }
}

#[derive(Clone, Copy)]
struct Locator {
    offset: u64,
    length: usize,
}

struct PreviewMetadata {
    /// Ascending by encoded length, so the smallest embedded image is found first.
    candidates: Vec<Locator>,
    orientation: Option<u8>,
    /// The RAW header's Orientation tag is present but outside 1-8.
    orientation_invalid: bool,
    /// The RAW header's EXIF ColorSpace tag, when present.
    colour_space: Option<u16>,
}

/// What a decode needs from the embedded image (design Section 5.2). The **source** is chosen
/// per file and per purpose; the caller's output size stays independent of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewPurpose {
    /// A grid thumbnail fitted inside a tile: the smallest embedded image whose oriented long
    /// edge still covers `min_long_edge`. A tile never enlarges a smaller source (it pads).
    Thumbnail { min_long_edge: u32 },
    /// A viewer-sized skim image: the smallest embedded image that still covers the display fit.
    Display { min_long_edge: u32 },
    /// The largest embedded image, for zoom and dwell inspection (design Section 5.3).
    Inspection,
    /// The embedded image with the most pixels, without a smaller substitute if it cannot be read.
    LargestOnly,
}

impl PreviewPurpose {
    /// The oriented long edge a source must cover; `None` asks for the largest candidate.
    pub fn min_long_edge(self) -> Option<u32> {
        match self {
            Self::Thumbnail { min_long_edge } | Self::Display { min_long_edge } => {
                Some(min_long_edge)
            }
            Self::Inspection | Self::LargestOnly => None,
        }
    }

    /// How far a smaller candidate's aspect ratio may differ from the largest embedded image.
    /// A **viewer** source must frame the same picture as the image the user can zoom into, so
    /// it is checked. A **tile** is fitted inside a square with the remainder as padding, so a
    /// maker-note image with its own shape (the ILCE-1 offers 160 x 120, which is 4:3 against
    /// its 3:2 previews) is used as it is rather than refused (owner decision 2026-10-03).
    pub fn max_aspect_difference(self) -> Option<f64> {
        match self {
            Self::Display { .. } => Some(MAX_VIEWER_ASPECT_DIFFERENCE),
            Self::Thumbnail { .. } | Self::Inspection | Self::LargestOnly => None,
        }
    }
}

pub fn extract_embedded_jpeg(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    limits: DecodeLimits,
    cancellation: &CancellationToken,
) -> Result<EmbeddedPreview, PreviewError> {
    extract_embedded_jpeg_for(
        provider,
        file,
        PreviewPurpose::Inspection,
        limits,
        cancellation,
    )
}

/// Extracts the smallest embedded image that serves `purpose`, falling back to the largest
/// when none covers it. A smaller candidate is used only when its framing, orientation and
/// aspect ratio validate against the largest one; anything else falls to the next larger
/// candidate rather than being accepted silently (design Section 5.2). A candidate over
/// `limits` is passed over as too large.
pub fn extract_embedded_jpeg_for(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    purpose: PreviewPurpose,
    limits: DecodeLimits,
    cancellation: &CancellationToken,
) -> Result<EmbeddedPreview, PreviewError> {
    check_cancel(cancellation)?;
    let before = provider.metadata(file, cancellation)?;
    let header = read_header(provider, file, cancellation)?;
    let metadata = raw::raw_preview_metadata(
        provider,
        file,
        header,
        before.size_bytes,
        if purpose == PreviewPurpose::LargestOnly {
            u64::MAX
        } else {
            limits.jpeg_bytes
        },
        cancellation,
    )?;
    let orientation = metadata.orientation.unwrap_or(1);
    let (order, skipped, medium, reference) = candidate_order(
        provider,
        file,
        &metadata,
        purpose,
        orientation,
        cancellation,
    )?;
    let mut last_error = PreviewError::InvalidCandidate;
    let largest = metadata.candidates.len() - 1;
    for index in order {
        let candidate = metadata.candidates[index];
        if candidate.length as u64 > limits.jpeg_bytes {
            last_error = PreviewError::TooLarge;
            continue;
        }
        let jpeg = match read_candidate(provider, file, candidate, cancellation) {
            Err(error @ (PreviewError::UnseekableOffset | PreviewError::Truncated)) => {
                last_error = error;
                continue;
            }
            result => result?,
        };
        let after = provider.metadata(file, cancellation)?;
        if changed(&before, &after) {
            return Err(PreviewError::ChangedDuringRead);
        }
        // Some cameras pad a preview after its end marker; the stream ends at EOI.
        let mut jpeg = jpeg;
        if let raw::StreamEnd::Complete(length) = raw::jpeg_stream_end(&jpeg) {
            jpeg.truncate(length);
        }
        if let Some((width, height)) = jpeg_dimensions(&jpeg) {
            if !within_pixels(width, height, limits.jpeg_pixels) {
                last_error = PreviewError::TooLarge;
                continue;
            }
            let icc_profile = jpeg_icc_profile(&jpeg).ok().flatten();
            let embedded = jpeg_exif(&jpeg);
            // The RAW header's orientation applies to its previews; many cameras write none,
            // or 1, inside the embedded JPEG. A header tag out of range is not replaced by
            // the embedded one: the photo shows unrotated and is marked.
            let (orientation, orientation_ignored) = match metadata.orientation {
                _ if metadata.orientation_invalid => (1, true),
                Some(orientation) => (orientation, false),
                None => (
                    embedded.orientation.unwrap_or(1),
                    embedded.orientation_invalid,
                ),
            };
            return Ok(EmbeddedPreview {
                jpeg,
                width,
                height,
                orientation,
                orientation_ignored,
                icc_profile,
                // sRGB when tagged so, or with no colour tag anywhere: the convention for
                // an untagged JPEG (design 16.1). Another tag without a profile is shown as
                // sRGB and marked unverified.
                source_srgb: matches!(
                    (embedded.colour_space, metadata.colour_space),
                    (Some(1), _) | (_, Some(1)) | (None, None)
                ),
                skipped,
                medium: medium.filter(|_| index == largest),
                largest: reference.filter(|_| index != largest),
                pixels: None,
            });
        }
        last_error = PreviewError::InvalidCandidate;
    }
    Err(last_error)
}

/// Candidate indices best first, a smaller image passed over, the medium preview size, and
/// the largest image's oriented size when a viewer probed it.
type CandidateOrder = (
    Vec<usize>,
    Option<CandidateSkip>,
    Option<(u32, u32)>,
    Option<(u32, u32)>,
);

/// The candidates to try, best first. The first entry is the smallest embedded image that
/// covers the purpose, and, for a viewer, frames the same picture as the largest one; the
/// rest follow largest first, so an unusable or unreadable choice degrades to today's
/// behaviour instead of failing the request. A candidate that cannot be **sized** is passed
/// over rather than fatal (owner decision 2026-10-03: a failure must not block a result), and
/// the reason is returned so it can be recorded. For a viewer that no smaller image covers,
/// the largest smaller image framing the same picture is returned as the medium preview.
fn candidate_order(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    metadata: &PreviewMetadata,
    purpose: PreviewPurpose,
    orientation: u8,
    cancellation: &CancellationToken,
) -> Result<CandidateOrder, PreviewError> {
    let largest = metadata.candidates.len() - 1;
    if purpose == PreviewPurpose::LargestOnly {
        let mut selected = None;
        for (index, candidate) in metadata.candidates.iter().enumerate() {
            let (width, height) =
                candidate_size(provider, file, candidate, orientation, cancellation)?
                    .ok_or(PreviewError::InvalidCandidate)?;
            let area = u64::from(width) * u64::from(height);
            if selected.is_none_or(|(_, best)| area >= best) {
                selected = Some((index, area));
            }
        }
        let (index, _) = selected.ok_or(PreviewError::Unavailable)?;
        return Ok((vec![index], None, None, None));
    }
    let mut chosen = largest;
    let mut skipped = None;
    let mut medium: Option<(u32, u32)> = None;
    let mut largest_size: Option<(u32, u32)> = None;
    if let Some(needed) = purpose.min_long_edge().filter(|needed| *needed > 0)
        && largest > 0
    {
        // Only a viewer compares framing against the largest embedded image, and an unreadable
        // reference simply drops the check rather than failing the request.
        let reference = match purpose.max_aspect_difference() {
            Some(tolerance) => probe_candidate_size(
                provider,
                file,
                &metadata.candidates[largest],
                orientation,
                cancellation,
                &mut skipped,
            )?
            .map(|reference| (reference, tolerance)),
            None => None,
        };
        largest_size = reference.map(|(size, _)| size);
        for index in 0..largest {
            let Some((width, height)) = probe_candidate_size(
                provider,
                file,
                &metadata.candidates[index],
                orientation,
                cancellation,
                &mut skipped,
            )?
            else {
                continue;
            };
            let usable = match reference {
                Some(((reference_width, reference_height), tolerance)) => {
                    !aspect_differs_more_than(
                        width,
                        height,
                        reference_width,
                        reference_height,
                        tolerance,
                    )
                }
                None => true,
            };
            if !usable {
                continue;
            }
            if width.max(height) < needed {
                let display = matches!(purpose, PreviewPurpose::Display { .. });
                if display && medium.is_none_or(|(w, h)| w.max(h) < width.max(height)) {
                    medium = Some((width, height));
                }
                continue;
            }
            chosen = index;
            break;
        }
    }
    if chosen != largest {
        medium = None;
    }
    let mut order = Vec::with_capacity(metadata.candidates.len());
    order.push(chosen);
    order.extend(
        (0..metadata.candidates.len())
            .rev()
            .filter(|i| *i != chosen),
    );
    Ok((order, skipped, medium, largest_size))
}

/// [`candidate_size`], where an unreadable candidate is recorded and treated as unsizeable
/// instead of failing the whole request: the largest image still serves it.
fn probe_candidate_size(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    candidate: &Locator,
    orientation: u8,
    cancellation: &CancellationToken,
    skipped: &mut Option<CandidateSkip>,
) -> Result<Option<(u32, u32)>, PreviewError> {
    match candidate_size(provider, file, candidate, orientation, cancellation) {
        Ok(Some(size)) => Ok(Some(size)),
        Ok(None) => {
            *skipped = Some(CandidateSkip::Unsized);
            Ok(None)
        }
        Err(PreviewError::Provider(ProviderError::Cancelled)) => {
            Err(PreviewError::Provider(ProviderError::Cancelled))
        }
        Err(_) => {
            *skipped = Some(CandidateSkip::Unreadable);
            Ok(None)
        }
    }
}

/// Oriented dimensions of a candidate, read from its head only. `None` means the head did not
/// hold a frame header, so the candidate cannot be chosen on dimensions alone.
fn candidate_size(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    candidate: &Locator,
    orientation: u8,
    cancellation: &CancellationToken,
) -> Result<Option<(u32, u32)>, PreviewError> {
    let head = read_candidate_head(provider, file, *candidate, cancellation)?;
    Ok(jpeg_scan_size(&head, false)
        .map(|(width, height)| oriented_size(width, height, orientation)))
}

/// Width and height after the EXIF orientation is applied; orientations 5-8 transpose. The
/// one rule for oriented sizes, used by candidate selection and by every decode that reports
/// the source it came from.
pub fn oriented_size(width: u16, height: u16, orientation: u8) -> (u32, u32) {
    if (5..=8).contains(&orientation) {
        (u32::from(height), u32::from(width))
    } else {
        (u32::from(width), u32::from(height))
    }
}

/// True when two oriented sizes frame the same picture within `tolerance`.
fn aspect_differs_more_than(
    width: u32,
    height: u32,
    reference_width: u32,
    reference_height: u32,
    tolerance: f64,
) -> bool {
    if width == 0 || height == 0 || reference_width == 0 || reference_height == 0 {
        return true;
    }
    let candidate = f64::from(width) / f64::from(height);
    let reference = f64::from(reference_width) / f64::from(reference_height);
    (candidate - reference).abs() / reference > tolerance
}

#[cfg(test)]
mod tests;
