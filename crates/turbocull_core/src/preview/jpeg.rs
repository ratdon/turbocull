//! Reading JPEG bytes: source JPEGs, EXIF fields, preview locators, bounded reads,
//! and JPEG dimensions and ICC profiles.

use super::*;

/// A plain JPEG input read whole (design Section 16.1).
#[derive(Debug, Eq, PartialEq)]
pub struct SourceJpeg {
    pub preview: EmbeddedPreview,
    /// No ICC profile and no EXIF colour-space tag: treated as sRGB by convention.
    pub assumed_srgb: bool,
    /// No APP1-APP15 or comment segment, so re-encoding would remove no metadata.
    pub bare: bool,
}

/// Reads a plain JPEG within `limits`. A profile or sRGB tag is used as evidence; an
/// untagged file is assumed sRGB; any other colour-space tag without a profile stays
/// unverified (shown as sRGB and marked). An Orientation tag outside 1-8 is ignored and
/// marked. Data after the end marker (phone depth maps, trailers), unreadable EXIF and a
/// malformed profile do not stop the photo from loading (owner decision 2026-11-18): the
/// image is the first complete JPEG stream.
pub fn read_source_jpeg(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    limits: DecodeLimits,
    cancellation: &CancellationToken,
) -> Result<SourceJpeg, PreviewError> {
    check_cancel(cancellation)?;
    let mut jpeg = read_whole_file(provider, file, limits.jpeg_bytes, cancellation)?;
    let mut trailer = false;
    if let super::raw::StreamEnd::Complete(length) = super::raw::jpeg_stream_end(&jpeg)
        && length < jpeg.len()
    {
        jpeg.truncate(length);
        trailer = true;
    }
    let (width, height) = jpeg_dimensions(&jpeg).ok_or(PreviewError::InvalidCandidate)?;
    if !within_pixels(width, height, limits.jpeg_pixels) {
        return Err(PreviewError::TooLarge);
    }
    let icc_profile = jpeg_icc_profile(&jpeg).ok().flatten();
    let exif = jpeg_exif(&jpeg);
    let assumed_srgb = icc_profile.is_none() && exif.colour_space.is_none();
    let bare = !trailer && jpeg_is_bare(&jpeg);
    Ok(SourceJpeg {
        preview: EmbeddedPreview {
            skipped: None,
            medium: None,
            largest: None,
            jpeg,
            width,
            height,
            orientation: exif.orientation.unwrap_or(1),
            orientation_ignored: exif.orientation_invalid,
            icc_profile,
            source_srgb: assumed_srgb || exif.colour_space == Some(1),
            pixels: None,
        },
        assumed_srgb,
        bare,
    })
}

/// A plain JPEG read whole for a saved rotation (design Section 13.5).
#[derive(Debug, Eq, PartialEq)]
pub struct RotationSource {
    pub jpeg: Vec<u8>,
    /// The EXIF Orientation tag's value when the tag is present; `None` when there is no EXIF
    /// or no tag. An out-of-range value is refused as [`PreviewError::InvalidOrientation`].
    pub orientation_tag: Option<u8>,
}

/// Reads a plain JPEG within `limits` whole, with its EXIF Orientation tag, refusing a file
/// that changed during the read or whose EXIF cannot be parsed.
pub fn read_rotation_source(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    limits: DecodeLimits,
    cancellation: &CancellationToken,
) -> Result<RotationSource, PreviewError> {
    check_cancel(cancellation)?;
    let jpeg = read_whole_file(provider, file, limits.jpeg_bytes, cancellation)?;
    let (width, height) = jpeg_dimensions(&jpeg).ok_or(PreviewError::InvalidCandidate)?;
    if !within_pixels(width, height, limits.jpeg_pixels) {
        return Err(PreviewError::TooLarge);
    }
    let orientation_tag = match Reader::new().read_from_container(&mut Cursor::new(jpeg.as_slice()))
    {
        Ok(parsed) => exif_orientation(&parsed)?,
        Err(exif::Error::NotFound(_)) => None,
        Err(error) => return Err(PreviewError::InvalidContainer(error)),
    };
    Ok(RotationSource {
        jpeg,
        orientation_tag,
    })
}

/// Reads a whole file of at most `max_bytes`, refusing a file that changed during the read.
/// A buffer the allocator refuses is [`PreviewError::TooLarge`], not an abort.
pub(super) fn read_whole_file(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    max_bytes: u64,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    let before = provider.metadata(file, cancellation)?;
    if before.size_bytes.is_some_and(|size| size > max_bytes) {
        return Err(PreviewError::TooLarge);
    }
    let mut stream = provider.open_read(file, cancellation)?;
    let mut bytes = Vec::new();
    if let Some(size) = before.size_bytes {
        let size = usize::try_from(size).map_err(|_| PreviewError::TooLarge)?;
        bytes
            .try_reserve_exact(size)
            .map_err(|_| PreviewError::TooLarge)?;
    }
    let mut chunk = [0; READ_CHUNK];
    loop {
        check_cancel(cancellation)?;
        let left = max_bytes
            .saturating_add(1)
            .saturating_sub(bytes.len() as u64);
        let limit = chunk.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let count = valid_count(stream.read_chunk(&mut chunk[..limit], cancellation)?, limit)?;
        if count == 0 {
            break;
        }
        bytes
            .try_reserve(count)
            .map_err(|_| PreviewError::TooLarge)?;
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() as u64 > max_bytes {
            return Err(PreviewError::TooLarge);
        }
    }
    drop(stream);
    let after = provider.metadata(file, cancellation)?;
    if changed(&before, &after) {
        return Err(PreviewError::ChangedDuringRead);
    }
    Ok(bytes)
}

pub(super) fn exif_colour_space(parsed: &exif::Exif) -> Option<u16> {
    parsed
        .get_field(Tag::ColorSpace, In::PRIMARY)
        .map(|field| match &field.value {
            Value::Short(values) if values.len() == 1 => values[0],
            _ => u16::MAX,
        })
}

/// True when no segment before the scan carries metadata (APP1-APP15 or a comment).
pub(super) fn jpeg_is_bare(jpeg: &[u8]) -> bool {
    let mut position = 2;
    while position + 4 <= jpeg.len() {
        if jpeg[position] != 0xff {
            return false;
        }
        while jpeg.get(position) == Some(&0xff) {
            position += 1;
        }
        let Some(&marker) = jpeg.get(position) else {
            return false;
        };
        position += 1;
        if marker == 0xda {
            return true;
        }
        if (0xe1..=0xef).contains(&marker) || marker == 0xfe {
            return false;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let Some(length) = jpeg
            .get(position..position + 2)
            .map(|bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
        else {
            return false;
        };
        if length < 2 {
            return false;
        }
        position += length;
    }
    false
}

pub(super) fn read_header(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    let mut stream = provider.open_read(file, cancellation)?;
    let mut header = Vec::new();
    let mut chunk = [0; READ_CHUNK];
    while header.len() < MAX_METADATA_BYTES {
        check_cancel(cancellation)?;
        let limit = chunk.len().min(MAX_METADATA_BYTES - header.len());
        let count = valid_count(stream.read_chunk(&mut chunk[..limit], cancellation)?, limit)?;
        if count == 0 {
            break;
        }
        header.extend_from_slice(&chunk[..count]);
    }
    check_cancel(cancellation)?;
    Ok(header)
}

pub(super) fn preview_locators(
    header: Vec<u8>,
    file_size: Option<u64>,
    max_bytes: u64,
) -> Result<PreviewMetadata, PreviewError> {
    let parsed = Reader::new()
        .read_raw(header)
        .map_err(PreviewError::InvalidContainer)?;
    let (orientation, orientation_invalid) = orientation_evidence(&parsed);
    let colour_space = exif_colour_space(&parsed);
    let mut candidates = Vec::new();
    let mut invalid = false;
    let mut too_large = false;
    for field in parsed
        .fields()
        .filter(|field| field.tag == Tag::JPEGInterchangeFormatLength)
    {
        let length = match &field.value {
            Value::Long(values) if values.len() == 1 => u64::from(values[0]),
            _ => {
                invalid = true;
                continue;
            }
        };
        let offset = match parsed.get_field(Tag::JPEGInterchangeFormat, field.ifd_num) {
            Some(field) => match &field.value {
                Value::Long(values) if values.len() == 1 => u64::from(values[0]),
                _ => {
                    invalid = true;
                    continue;
                }
            },
            None => {
                invalid = true;
                continue;
            }
        };
        let end = offset.checked_add(length);
        if offset == 0
            || length < 4
            || end.is_none_or(|end| file_size.is_some_and(|size| end > size))
        {
            invalid = true;
            continue;
        }
        if length > max_bytes {
            too_large = true;
            continue;
        }
        if candidates.len() == MAX_LOCATORS {
            return Err(PreviewError::InvalidCandidate);
        }
        let Ok(length) = usize::try_from(length) else {
            too_large = true;
            continue;
        };
        candidates.push(Locator { offset, length });
    }
    // Ascending by encoded length: the smallest embedded image is the cheap one to size, and
    // the largest stays the reference for framing and the fallback (design Section 5.2).
    candidates.sort_by_key(|candidate| candidate.length);
    if candidates.is_empty() {
        return Err(if invalid {
            PreviewError::InvalidCandidate
        } else if too_large {
            PreviewError::TooLarge
        } else {
            PreviewError::Unavailable
        });
    }
    Ok(PreviewMetadata {
        candidates,
        orientation,
        orientation_invalid,
        colour_space,
    })
}

pub(super) fn exif_orientation(parsed: &exif::Exif) -> Result<Option<u8>, PreviewError> {
    let Some(field) = parsed.get_field(Tag::Orientation, In::PRIMARY) else {
        return Ok(None);
    };
    match &field.value {
        Value::Short(values) if matches!(values.as_slice(), [1..=8]) => Ok(Some(values[0] as u8)),
        _ => Err(PreviewError::InvalidOrientation),
    }
}

/// The Orientation tag for display: its value when valid, and whether a tag outside 1-8 was
/// ignored (owner decision 2026-11-24 (b) (3): shown unrotated, not refused).
pub(super) fn orientation_evidence(parsed: &exif::Exif) -> (Option<u8>, bool) {
    match exif_orientation(parsed) {
        Ok(orientation) => (orientation, false),
        Err(_) => (None, true),
    }
}

/// Orientation and ColorSpace evidence of a JPEG's own EXIF.
pub(super) struct JpegExif {
    pub orientation: Option<u8>,
    /// An Orientation tag is present but outside 1-8.
    pub orientation_invalid: bool,
    pub colour_space: Option<u16>,
}

/// EXIF that cannot be parsed is Unknown: the preview still shows (owner decision
/// 2026-11-18).
pub(super) fn jpeg_exif(jpeg: &[u8]) -> JpegExif {
    match Reader::new().read_from_container(&mut Cursor::new(jpeg)) {
        Ok(parsed) => {
            let (orientation, orientation_invalid) = orientation_evidence(&parsed);
            JpegExif {
                orientation,
                orientation_invalid,
                colour_space: exif_colour_space(&parsed),
            }
        }
        Err(_) => JpegExif {
            orientation: None,
            orientation_invalid: false,
            colour_space: None,
        },
    }
}

pub(super) fn read_candidate(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    candidate: Locator,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    read_candidate_upto(provider, file, candidate, candidate.length, cancellation)
}

/// At most [`CANDIDATE_HEAD_BYTES`] of a candidate, enough to reach its frame header.
pub(super) fn read_candidate_head(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    candidate: Locator,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    let mut head = read_candidate_upto(
        provider,
        file,
        candidate,
        candidate.length.min(CANDIDATE_FAST_HEAD_BYTES),
        cancellation,
    )?;
    if head.len() >= CANDIDATE_FAST_HEAD_BYTES && jpeg_scan_size(&head, false).is_none() {
        // Nothing framed in the first block; a camera with a large colour profile there needs
        // a longer look.
        head = read_candidate_upto(
            provider,
            file,
            candidate,
            candidate.length.min(CANDIDATE_HEAD_BYTES),
            cancellation,
        )?;
    }
    Ok(head)
}

pub(super) fn read_candidate_upto(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    candidate: Locator,
    wanted: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    let capabilities = provider.capabilities();
    if !capabilities.range_read && !capabilities.seek && candidate.offset > MAX_SEQUENTIAL_OFFSET {
        return Err(PreviewError::UnseekableOffset);
    }
    let mut jpeg = Vec::new();
    jpeg.try_reserve_exact(wanted)
        .map_err(|_| PreviewError::TooLarge)?;
    jpeg.resize(wanted, 0);
    if capabilities.range_read {
        let mut filled = 0;
        while filled < jpeg.len() {
            check_cancel(cancellation)?;
            let limit = (jpeg.len() - filled).min(READ_CHUNK);
            let count = valid_count(
                provider.read_range(
                    file,
                    candidate.offset + filled as u64,
                    &mut jpeg[filled..filled + limit],
                    cancellation,
                )?,
                limit,
            )?;
            if count == 0 {
                return Err(PreviewError::Truncated);
            }
            filled += count;
        }
    } else {
        let mut stream = provider.open_read(file, cancellation)?;
        if capabilities.seek {
            stream.seek_to(candidate.offset, cancellation)?;
        } else {
            let mut skipped = 0;
            let mut chunk = [0; READ_CHUNK];
            while skipped < candidate.offset {
                check_cancel(cancellation)?;
                let limit = (candidate.offset - skipped).min(chunk.len() as u64) as usize;
                let count =
                    valid_count(stream.read_chunk(&mut chunk[..limit], cancellation)?, limit)?;
                if count == 0 {
                    return Err(PreviewError::Truncated);
                }
                skipped += count as u64;
            }
        }
        read_exact(stream.as_mut(), &mut jpeg, cancellation)?;
    }
    check_cancel(cancellation)?;
    Ok(jpeg)
}

pub(super) fn read_exact(
    stream: &mut dyn ReadStream,
    target: &mut [u8],
    cancellation: &CancellationToken,
) -> Result<(), PreviewError> {
    let mut filled = 0;
    while filled < target.len() {
        check_cancel(cancellation)?;
        let limit = (target.len() - filled).min(READ_CHUNK);
        let count = valid_count(
            stream.read_chunk(&mut target[filled..filled + limit], cancellation)?,
            limit,
        )?;
        if count == 0 {
            return Err(PreviewError::Truncated);
        }
        filled += count;
    }
    Ok(())
}

pub(super) fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u16, u16)> {
    jpeg_scan_size(jpeg, true)
}

/// True when a `width` x `height` frame is at most `max_pixels`.
pub(super) fn within_pixels(width: u16, height: u16, max_pixels: u64) -> bool {
    u64::from(width) * u64::from(height) <= max_pixels
}

/// Frame dimensions in `jpeg`. `complete` requires a whole JPEG ending in EOI; a head read
/// (only the first bytes of a candidate) accepts a frame header that the buffer cuts short,
/// because every field it reads is still bounds-checked.
pub(super) fn jpeg_scan_size(jpeg: &[u8], complete: bool) -> Option<(u16, u16)> {
    if !jpeg.starts_with(&[0xff, 0xd8]) || jpeg.len() < 4 {
        return None;
    }
    if complete && !jpeg.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    // Bytes a segment may not reach: EOI plus its own length field for a whole image, one for
    // the last length field of a head.
    let reserve = if complete { 3 } else { 1 };
    let mut position = 2;
    let mut dimensions = None;
    while position + reserve <= jpeg.len() {
        if jpeg.get(position) != Some(&0xff) {
            return None;
        }
        while jpeg.get(position) == Some(&0xff) {
            position += 1;
        }
        let marker = *jpeg.get(position)?;
        position += 1;
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if marker == 0x00 || marker == 0xd9 {
            return None;
        }
        let segment_length =
            u16::from_be_bytes([*jpeg.get(position)?, *jpeg.get(position + 1)?]) as usize;
        if segment_length < 2
            || (complete
                && position
                    .checked_add(segment_length)
                    .is_none_or(|end| end + 2 > jpeg.len()))
        {
            return None;
        }
        if marker == 0xda {
            let components = *jpeg.get(position + 2)? as usize;
            return (components != 0 && segment_length >= 6 + components * 2)
                .then_some(dimensions)
                .flatten();
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let components = *jpeg.get(position + 7)? as usize;
            if segment_length < 8 + components * 3 || components == 0 || jpeg[position + 2] != 8 {
                return None;
            }
            let height = u16::from_be_bytes([jpeg[position + 3], jpeg[position + 4]]);
            let width = u16::from_be_bytes([jpeg[position + 5], jpeg[position + 6]]);
            if width == 0 || height == 0 {
                return None;
            }
            dimensions = Some((width, height));
        }
        position += segment_length;
    }
    // A head rarely reaches the scan header, so its frame header is what answers the question.
    if complete { None } else { dimensions }
}

pub(super) fn jpeg_icc_profile(jpeg: &[u8]) -> Result<Option<Vec<u8>>, PreviewError> {
    let mut chunks: [Option<&[u8]>; MAX_ICC_CHUNKS] = [None; MAX_ICC_CHUNKS];
    let mut chunk_count = None;
    let mut profile_size = 0_usize;
    let mut position = 2;
    while position < jpeg.len().saturating_sub(2) {
        if jpeg.get(position) != Some(&0xff) {
            return Err(PreviewError::InvalidCandidate);
        }
        while jpeg.get(position) == Some(&0xff) {
            position += 1;
        }
        let marker = *jpeg.get(position).ok_or(PreviewError::InvalidCandidate)?;
        position += 1;
        if marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let length = u16::from_be_bytes([
            *jpeg.get(position).ok_or(PreviewError::InvalidCandidate)?,
            *jpeg
                .get(position + 1)
                .ok_or(PreviewError::InvalidCandidate)?,
        ]) as usize;
        if length < 2 || position + length > jpeg.len() - 2 {
            return Err(PreviewError::InvalidCandidate);
        }
        if marker == 0xe2 {
            let payload = &jpeg[position + 2..position + length];
            if payload.starts_with(b"ICC_PROFILE\0") {
                let (&sequence, &total) = payload
                    .get(12)
                    .zip(payload.get(13))
                    .ok_or(PreviewError::InvalidProfile)?;
                let sequence = usize::from(sequence);
                let total = usize::from(total);
                if sequence == 0
                    || total == 0
                    || sequence > total
                    || total > MAX_ICC_CHUNKS
                    || chunk_count.is_some_and(|existing| existing != total)
                    || chunks[sequence - 1].is_some()
                {
                    return Err(PreviewError::InvalidProfile);
                }
                chunk_count = Some(total);
                profile_size = profile_size
                    .checked_add(payload.len() - 14)
                    .ok_or(PreviewError::InvalidProfile)?;
                if profile_size > MAX_ICC_BYTES {
                    return Err(PreviewError::InvalidProfile);
                }
                chunks[sequence - 1] = Some(&payload[14..]);
            }
        }
        position += length;
    }
    let Some(total) = chunk_count else {
        return Ok(None);
    };
    let mut profile = Vec::with_capacity(profile_size);
    for chunk in chunks.into_iter().take(total) {
        profile.extend_from_slice(chunk.ok_or(PreviewError::InvalidProfile)?);
    }
    Ok(Some(profile))
}

pub(super) fn changed(before: &FileMetadata, after: &FileMetadata) -> bool {
    (before.version.is_some() && before.version != after.version)
        || (before.size_bytes.is_some() && before.size_bytes != after.size_bytes)
        || (before.modified.is_some() && before.modified != after.modified)
}

pub(super) fn check_cancel(cancellation: &CancellationToken) -> Result<(), PreviewError> {
    if cancellation.is_cancelled() {
        return Err(PreviewError::Provider(ProviderError::Cancelled));
    }
    Ok(())
}

pub(super) fn valid_count(count: usize, limit: usize) -> Result<usize, PreviewError> {
    if count > limit {
        return Err(PreviewError::Provider(ProviderError::Partial(
            "invalid read length".into(),
        )));
    }
    Ok(count)
}
