//! Embedded JPEG previews of any RAW format (owner decision 2026-11-18). Three sources, in
//! order: `JPEGInterchangeFormat` tags parsed by `kamadak-exif` (the verified ARW path); an
//! own walk of every TIFF IFD, SubIFD and JPEG-compressed strip (NEF, CR2, DNG, PEF, RW2 and
//! others); and, only when those find no image larger than a thumbnail, a bounded scan of
//! the file head for complete JPEG streams (CR3, RAF, ORF maker notes). An independent
//! implementation from the public TIFF 6.0 and JPEG (ITU T.81) layouts.

use super::*;

/// Most IFDs walked in one header; real RAW files have fewer than ten.
const MAX_IFDS: usize = 32;
const MAX_IFD_ENTRIES: usize = 1024;
/// A candidate list whose largest image is smaller than this holds only thumbnails, so the
/// file head is also scanned for a larger preview.
const THUMBNAIL_BYTES: usize = 128 * 1024;
/// The scan reads at most this many bytes from the start of the file.
const SCAN_LIMIT: usize = 32 * 1024 * 1024;
/// The scan stops this many bytes after the end of the last JPEG it found.
const SCAN_QUIET: usize = 2 * 1024 * 1024;
const SCAN_CHUNK: usize = 64 * 1024;

/// How a JPEG stream at the start of a buffer ends.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum StreamEnd {
    /// A complete 8-bit JPEG of this many bytes, EOI included.
    Complete(usize),
    /// The buffer ends inside the stream.
    Incomplete,
    Invalid,
}

/// Walks the JPEG segments and entropy-coded data from SOI to EOI. A frame header with a
/// precision other than 8 bits (lossless RAW data) is invalid.
pub(super) fn jpeg_stream_end(bytes: &[u8]) -> StreamEnd {
    if bytes.len() < 2 {
        return StreamEnd::Incomplete;
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return StreamEnd::Invalid;
    }
    let mut position = 2;
    let mut framed = false;
    // Every step reads within `bytes`, so the walk is bounded by the buffer.
    loop {
        let Some(&byte) = bytes.get(position) else {
            return StreamEnd::Incomplete;
        };
        if byte != 0xff {
            return StreamEnd::Invalid;
        }
        while bytes.get(position + 1) == Some(&0xff) {
            position += 1;
        }
        let Some(&marker) = bytes.get(position + 1) else {
            return StreamEnd::Incomplete;
        };
        match marker {
            0xd9 if framed => return StreamEnd::Complete(position + 2),
            0x01 | 0xd0..=0xd7 => {
                position += 2;
                continue;
            }
            0x00 | 0xd8 | 0xd9 => return StreamEnd::Invalid,
            _ => {}
        }
        let Some(length) = bytes.get(position + 2..position + 4) else {
            return StreamEnd::Incomplete;
        };
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        if length < 2 {
            return StreamEnd::Invalid;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            match bytes.get(position + 4) {
                Some(8) => framed = true,
                Some(_) => return StreamEnd::Invalid,
                None => return StreamEnd::Incomplete,
            }
        }
        position += 2 + length;
        if marker != 0xda {
            continue;
        }
        if !framed {
            return StreamEnd::Invalid;
        }
        // Entropy-coded data: FF 00 is a stuffed byte, FF D0-D7 a restart marker, FF FF fill.
        loop {
            let Some(found) = bytes
                .get(position..)
                .and_then(|rest| rest.iter().position(|byte| *byte == 0xff))
            else {
                return StreamEnd::Incomplete;
            };
            position += found;
            match bytes.get(position + 1) {
                None => return StreamEnd::Incomplete,
                Some(0x00 | 0xd0..=0xd7) => position += 2,
                Some(0xff) => position += 1,
                Some(_) => break,
            }
        }
    }
}

/// Every preview candidate of a RAW file of at most `max_bytes`, with its orientation and
/// colour evidence.
pub(super) fn raw_preview_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    header: Vec<u8>,
    file_size: Option<u64>,
    max_bytes: u64,
    cancellation: &CancellationToken,
) -> Result<PreviewMetadata, PreviewError> {
    let walked = tiff_preview_locators(&header, file_size, max_bytes);
    let mut header = header;
    // ORF and RW2 use a TIFF layout with another magic number; set 42 so EXIF parses.
    match header.get(..4) {
        Some([b'I', b'I', a, b]) if [*a, *b] != [42, 0] => header[2..4].copy_from_slice(&[42, 0]),
        Some([b'M', b'M', a, b]) if [*a, *b] != [0, 42] => header[2..4].copy_from_slice(&[0, 42]),
        _ => {}
    }
    let (mut metadata, first_error) = match preview_locators(header.clone(), file_size, max_bytes) {
        Ok(metadata) => (metadata, None),
        Err(error) => {
            let parsed = Reader::new().read_raw(header).ok();
            let (orientation, orientation_invalid) =
                parsed.as_ref().map_or((None, false), orientation_evidence);
            (
                PreviewMetadata {
                    candidates: Vec::new(),
                    orientation,
                    orientation_invalid,
                    colour_space: parsed.as_ref().and_then(exif_colour_space),
                },
                Some(error),
            )
        }
    };
    for locator in walked {
        if metadata.candidates.len() < MAX_LOCATORS
            && !metadata
                .candidates
                .iter()
                .any(|known| known.offset == locator.offset)
            && is_baseline_jpeg(provider, file, locator, cancellation)?
        {
            metadata.candidates.push(locator);
        }
    }
    if metadata
        .candidates
        .iter()
        .all(|candidate| candidate.length < THUMBNAIL_BYTES)
    {
        for locator in scan_embedded_jpegs(provider, file, cancellation)? {
            if metadata.candidates.len() < MAX_LOCATORS
                && !metadata
                    .candidates
                    .iter()
                    .any(|known| known.offset == locator.offset)
            {
                metadata.candidates.push(locator);
            }
        }
    }
    if metadata.candidates.is_empty() {
        // A head that is not TIFF at all (RAF, CR3) and holds no JPEG simply has no preview.
        return Err(match first_error {
            None | Some(PreviewError::InvalidContainer(_)) => PreviewError::Unavailable,
            Some(error) => error,
        });
    }
    metadata
        .candidates
        .sort_by_key(|candidate| candidate.length);
    Ok(metadata)
}

/// True when the candidate starts with an 8-bit JPEG frame header. Lossless RAW data is
/// also stored as JPEG-compressed strips; it is never read whole as a preview.
fn is_baseline_jpeg(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    locator: Locator,
    cancellation: &CancellationToken,
) -> Result<bool, PreviewError> {
    match read_candidate_head(provider, file, locator, cancellation) {
        Ok(head) => Ok(jpeg_scan_size(&head, false).is_some()),
        Err(PreviewError::Provider(ProviderError::Cancelled)) => {
            Err(PreviewError::Provider(ProviderError::Cancelled))
        }
        Err(_) => Ok(false),
    }
}

struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl Tiff<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let bytes: [u8; 2] = self.bytes.get(at..at + 2)?.try_into().ok()?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes: [u8; 4] = self.bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// The values of one entry as unsigned integers (SHORT, LONG or IFD types).
    fn values(&self, entry: usize) -> Vec<u64> {
        let (Some(kind), Some(count)) = (self.u16(entry + 2), self.u32(entry + 4)) else {
            return Vec::new();
        };
        let size = match kind {
            3 => 2,
            4 | 13 => 4,
            _ => return Vec::new(),
        };
        let count = count as usize;
        if count == 0 || count > MAX_IFD_ENTRIES {
            return Vec::new();
        }
        let start = if count * size <= 4 {
            entry + 8
        } else {
            match self.u32(entry + 8) {
                Some(offset) => offset as usize,
                None => return Vec::new(),
            }
        };
        (0..count)
            .map_while(|index| {
                let at = start + index * size;
                if size == 2 {
                    self.u16(at).map(u64::from)
                } else {
                    self.u32(at).map(u64::from)
                }
            })
            .collect()
    }
}

/// Preview locators from every IFD reachable in the header: the IFD chain and SubIFDs.
/// Accepts any magic number after a TIFF byte order mark (ORF, RW2).
fn tiff_preview_locators(header: &[u8], file_size: Option<u64>, max_bytes: u64) -> Vec<Locator> {
    let little = match header.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return Vec::new(),
    };
    let tiff = Tiff {
        bytes: header,
        little,
    };
    let mut pending: Vec<u64> = tiff.u32(4).map(u64::from).into_iter().collect();
    let mut visited = Vec::new();
    let mut locators = Vec::new();
    while let Some(offset) = pending.pop() {
        if offset == 0 || visited.contains(&offset) || visited.len() == MAX_IFDS {
            continue;
        }
        visited.push(offset);
        let ifd = offset as usize;
        let Some(count) = tiff.u16(ifd).map(usize::from) else {
            continue;
        };
        if count > MAX_IFD_ENTRIES {
            continue;
        }
        let (mut jpeg_offset, mut jpeg_length) = (None, None);
        let (mut strip_offset, mut strip_length, mut compression) = (None, None, None);
        for index in 0..count {
            let entry = ifd + 2 + index * 12;
            let Some(tag) = tiff.u16(entry) else {
                break;
            };
            let single = || match tiff.values(entry).as_slice() {
                [value] => Some(*value),
                _ => None,
            };
            match tag {
                0x0103 => compression = single(),
                0x0111 => strip_offset = single(),
                0x0117 => strip_length = single(),
                0x0201 => jpeg_offset = single(),
                0x0202 => jpeg_length = single(),
                0x014a => pending.extend(tiff.values(entry)),
                // Panasonic RW2 JpgFromRaw: UNDEFINED bytes that are a whole JPEG.
                0x002e if tiff.u16(entry + 2) == Some(7) => {
                    if let (Some(length), Some(at)) = (tiff.u32(entry + 4), tiff.u32(entry + 8)) {
                        locators.extend(locator(
                            u64::from(at),
                            u64::from(length),
                            file_size,
                            max_bytes,
                        ));
                    }
                }
                _ => {}
            }
        }
        if let (Some(at), Some(length)) = (jpeg_offset, jpeg_length) {
            locators.extend(locator(at, length, file_size, max_bytes));
        }
        if let (Some(at), Some(length), Some(6 | 7 | 34892)) =
            (strip_offset, strip_length, compression)
        {
            locators.extend(locator(at, length, file_size, max_bytes));
        }
        if let Some(next) = tiff.u32(ifd + 2 + count * 12) {
            pending.push(u64::from(next));
        }
    }
    locators
}

fn locator(offset: u64, length: u64, file_size: Option<u64>, max_bytes: u64) -> Option<Locator> {
    let end = offset.checked_add(length)?;
    (offset != 0 && length >= 4 && length <= max_bytes && file_size.is_none_or(|size| end <= size))
        .then_some(Locator {
            offset,
            length: usize::try_from(length).ok()?,
        })
}

/// Complete 8-bit JPEG streams in the first [`SCAN_LIMIT`] bytes, read in order. Stops
/// [`SCAN_QUIET`] bytes after the last stream found, at the end of the file, or at
/// [`MAX_LOCATORS`] streams.
fn scan_embedded_jpegs(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<Vec<Locator>, PreviewError> {
    let mut stream = provider.open_read(file, cancellation)?;
    let mut bytes = Vec::new();
    let mut chunk = vec![0; SCAN_CHUNK];
    let mut found = Vec::new();
    let mut position = 0;
    let mut last_end = None;
    let mut ended = false;
    loop {
        check_cancel(cancellation)?;
        if !ended && bytes.len() < SCAN_LIMIT {
            let limit = chunk.len().min(SCAN_LIMIT - bytes.len());
            let count = valid_count(stream.read_chunk(&mut chunk[..limit], cancellation)?, limit)?;
            ended = count == 0;
            bytes.extend_from_slice(&chunk[..count]);
        }
        let complete = ended || bytes.len() >= SCAN_LIMIT;
        while let Some(start) = next_soi(&bytes, position) {
            match jpeg_stream_end(&bytes[start..]) {
                StreamEnd::Complete(length) => {
                    found.push(Locator {
                        offset: start as u64,
                        length,
                    });
                    position = start + length;
                    last_end = Some(position);
                    if found.len() == MAX_LOCATORS {
                        return Ok(found);
                    }
                }
                StreamEnd::Invalid => position = start + 1,
                StreamEnd::Incomplete if complete => position = start + 1,
                StreamEnd::Incomplete => {
                    position = start;
                    break;
                }
            }
        }
        if next_soi(&bytes, position).is_none() {
            // Keep the last bytes: an SOI may be split across two reads.
            position = position.max(bytes.len().saturating_sub(2));
        }
        if complete || last_end.is_some_and(|end| bytes.len() >= end + SCAN_QUIET) {
            return Ok(found);
        }
    }
}

fn next_soi(bytes: &[u8], from: usize) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(3)
        .position(|window| window == [0xff, 0xd8, 0xff])
        .map(|found| from + found)
}

#[cfg(test)]
mod tests;
