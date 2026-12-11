//! Camera fields of any RAW file, from the first 512 KiB. Most RAW formats are TIFF files
//! (ARW, NEF, CR2, DNG, PEF, SRW and others) and parse directly. Some use a TIFF layout
//! with another magic number (ORF, RW2). Others keep TIFF or EXIF blocks inside their own
//! container (CR3 `CMT` boxes, the EXIF of the JPEG inside a RAF). An independent
//! implementation from the public TIFF 6.0 layout; `kamadak-exif` parses each block.

use super::*;

/// Most embedded TIFF blocks tried in one head; real containers have two or three.
const MAX_EMBEDDED_BLOCKS: usize = 8;

/// Camera fields of a RAW file. A file whose head holds no readable TIFF block is a
/// [`MetadataError`]; [`read_photo_metadata`] turns that into all-Unknown fields.
pub fn read_raw_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    let head = read_head(provider, file, cancellation)?;
    match parse_tiff_metadata(head.clone()) {
        Ok(metadata) => Ok(metadata),
        Err(error) => parse_other_raw(&head).ok_or(DiscoveryError::Metadata(error)),
    }
}

/// Fields from a TIFF layout with another magic number, and from TIFF blocks inside the
/// head. The first block that has a field gives it. `None` when no block has any field.
pub(super) fn parse_other_raw(head: &[u8]) -> Option<CameraMetadata> {
    let head = &head[..head.len().min(MAX_METADATA_BYTES)];
    let mut found = Vec::new();
    if let Some(patched) = with_standard_magic(head) {
        found.extend(parse_tiff_metadata(patched).ok());
    }
    for start in embedded_tiff_starts(head) {
        found.extend(parse_tiff_metadata(head[start..].to_vec()).ok());
    }
    let mut merged = CameraMetadata::default();
    for metadata in found {
        merge(&mut merged, metadata);
    }
    (merged != CameraMetadata::default()).then_some(merged)
}

/// A copy of `head` with the TIFF magic number set to 42, when the head has a TIFF byte
/// order mark and another magic number (ORF `RO`/`RS`, RW2 `0x55`).
fn with_standard_magic(head: &[u8]) -> Option<Vec<u8>> {
    let magic = match head.get(..2)? {
        b"II" => [42, 0],
        b"MM" => [0, 42],
        _ => return None,
    };
    if head.get(2..4)? == magic {
        return None;
    }
    let mut patched = head.to_vec();
    patched[2..4].copy_from_slice(&magic);
    Some(patched)
}

/// Offsets after the start of the head where a TIFF header begins.
fn embedded_tiff_starts(head: &[u8]) -> Vec<usize> {
    head.windows(4)
        .enumerate()
        .skip(1)
        .filter(|(_, bytes)| *bytes == b"II*\0" || *bytes == b"MM\0*")
        .map(|(start, _)| start)
        .take(MAX_EMBEDDED_BLOCKS)
        .collect()
}

fn merge(into: &mut CameraMetadata, from: CameraMetadata) {
    for (target, value) in [
        (&mut into.make, from.make),
        (&mut into.model, from.model),
        (&mut into.capture_time, from.capture_time),
        (&mut into.capture_subsec, from.capture_subsec),
        (&mut into.capture_offset, from.capture_offset),
        (&mut into.camera_serial, from.camera_serial),
    ] {
        if target.is_none() {
            *target = value;
        }
    }
    if into.exposure.is_empty() {
        into.exposure = from.exposure;
    }
}
