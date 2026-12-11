//! Camera fields of a HEIF/HEIC/HIF file. Reads only the ISO base media `ftyp` and `meta`
//! boxes in the first 512 KiB and the bytes of the `Exif` item they point to. Written from
//! the public box layout (ISO/IEC 14496-12 and 23008-12); it never decodes pixels and needs
//! no native library.

use super::*;

/// Furthest offset a sequential reader skips to reach an `Exif` item outside the head, on a
/// provider without range reads. Camera HEIF files are tens of MiB.
const MAX_SEQUENTIAL_OFFSET: u64 = 256 * 1024 * 1024;
const BRANDS: [&[u8; 4]; 8] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1",
];

/// One byte range of the `Exif` item, as a file offset and length.
#[derive(Debug, Eq, PartialEq)]
struct Extent {
    pub offset: u64,
    pub length: u64,
}

/// Camera fields from a HEIF file's `Exif` item. A HEIF with no `Exif` item has all-Unknown
/// fields, as a JPEG with no EXIF does.
pub fn read_heif_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    let head = read_head(provider, file, cancellation)?;
    let extents = exif_extents(&head).map_err(DiscoveryError::Metadata)?;
    if extents.is_empty() {
        return Ok(CameraMetadata::default());
    }
    let mut payload = Vec::new();
    for extent in &extents {
        let bytes = match head_slice(&head, extent) {
            Some(bytes) => bytes.to_vec(),
            None => read_extent(provider, file, extent, cancellation)?,
        };
        payload.extend(bytes);
    }
    parse_exif_payload(payload).map_err(DiscoveryError::Metadata)
}

fn head_slice<'a>(head: &'a [u8], extent: &Extent) -> Option<&'a [u8]> {
    let start = usize::try_from(extent.offset).ok()?;
    let end = start.checked_add(usize::try_from(extent.length).ok()?)?;
    (end <= head.len().min(MAX_METADATA_BYTES)).then(|| &head[start..end])
}

fn read_extent(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    extent: &Extent,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, DiscoveryError> {
    let past_end = || {
        DiscoveryError::Metadata(MetadataError::InvalidContainer(
            "Exif item ends after the file",
        ))
    };
    let mut bytes = vec![0; extent.length as usize];
    let mut filled = 0usize;
    loop {
        let offset = extent.offset + filled as u64;
        match provider.read_range(file, offset, &mut bytes[filled..], cancellation) {
            Ok(0) => return Err(past_end()),
            Ok(count) if count <= bytes.len() - filled => {
                filled += count;
                if filled == bytes.len() {
                    return Ok(bytes);
                }
            }
            Ok(_) => {
                return Err(DiscoveryError::Provider(ProviderError::Partial(
                    "invalid read length".into(),
                )));
            }
            Err(ProviderError::Unsupported(_)) if filled == 0 => break,
            Err(error) => return Err(DiscoveryError::Provider(error)),
        }
    }
    let mut stream = provider
        .open_read(file, cancellation)
        .map_err(DiscoveryError::Provider)?;
    let mut position = match stream.seek_to(extent.offset, cancellation) {
        Ok(()) => extent.offset,
        Err(ProviderError::Unsupported(_)) if extent.offset <= MAX_SEQUENTIAL_OFFSET => 0,
        Err(ProviderError::Unsupported(_)) => {
            return Err(DiscoveryError::Metadata(MetadataError::LimitExceeded));
        }
        Err(error) => return Err(DiscoveryError::Provider(error)),
    };
    let mut buffer = vec![0; 64 * 1024];
    while filled < bytes.len() {
        if cancellation.is_cancelled() {
            return Err(DiscoveryError::Provider(ProviderError::Cancelled));
        }
        let count = stream
            .read_chunk(&mut buffer, cancellation)
            .map_err(DiscoveryError::Provider)?;
        if count > buffer.len() {
            return Err(DiscoveryError::Provider(ProviderError::Partial(
                "invalid read length".into(),
            )));
        }
        if count == 0 {
            return Err(past_end());
        }
        let chunk_end = position + count as u64;
        if chunk_end > extent.offset {
            let from = extent.offset.saturating_sub(position) as usize;
            let take = (count - from).min(bytes.len() - filled);
            bytes[filled..filled + take].copy_from_slice(&buffer[from..from + take]);
            filled += take;
        }
        position = chunk_end;
    }
    Ok(bytes)
}

/// The 4-byte offset to the TIFF header, then the TIFF structure.
fn parse_exif_payload(payload: Vec<u8>) -> Result<CameraMetadata, MetadataError> {
    let offset = payload
        .get(..4)
        .map(|bytes| u32::from_be_bytes(bytes.try_into().unwrap()) as usize)
        .ok_or(MetadataError::InvalidContainer("Exif item too short"))?;
    let start = 4usize
        .checked_add(offset)
        .filter(|start| *start < payload.len())
        .ok_or(MetadataError::InvalidContainer(
            "Exif TIFF offset out of range",
        ))?;
    parse_tiff_metadata(payload[start..].to_vec())
}

struct Boxes<'a> {
    bytes: &'a [u8],
    position: usize,
}

/// A box type and its body.
type BoxEntry<'a> = ([u8; 4], &'a [u8]);

impl<'a> Boxes<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    /// The next box type and body. A box that does not end within `bytes` is
    /// `LimitExceeded` at the top level of the head and invalid inside another box.
    fn next(&mut self) -> Result<Option<BoxEntry<'a>>, MetadataError> {
        let rest = &self.bytes[self.position..];
        if rest.is_empty() {
            return Ok(None);
        }
        let truncated = MetadataError::InvalidContainer("truncated box");
        if rest.len() < 8 {
            return Err(truncated);
        }
        let size = u64::from(read_u32(rest, 0)?);
        let kind: [u8; 4] = rest[4..8].try_into().unwrap();
        let (header, size) = match size {
            0 => (8, rest.len() as u64),
            1 => (16, read_u64(rest, 8)?),
            size => (8, size),
        };
        if size < header {
            return Err(MetadataError::InvalidContainer(
                "box smaller than its header",
            ));
        }
        if size > rest.len() as u64 {
            return Err(MetadataError::LimitExceeded);
        }
        let body = &rest[header as usize..size as usize];
        self.position += size as usize;
        Ok(Some((kind, body)))
    }
}

fn read_u16(bytes: &[u8], at: usize) -> Result<u16, MetadataError> {
    read_uint(bytes, at, 2).map(|value| value as u16)
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, MetadataError> {
    read_uint(bytes, at, 4).map(|value| value as u32)
}

fn read_u64(bytes: &[u8], at: usize) -> Result<u64, MetadataError> {
    read_uint(bytes, at, 8)
}

/// A big-endian unsigned field of 0, 1, 2, 4 or 8 bytes (0 reads as 0).
fn read_uint(bytes: &[u8], at: usize, size: usize) -> Result<u64, MetadataError> {
    let field = at
        .checked_add(size)
        .and_then(|end| bytes.get(at..end))
        .ok_or(MetadataError::InvalidContainer("truncated field"))?;
    Ok(field
        .iter()
        .fold(0u64, |value, byte| (value << 8) | u64::from(*byte)))
}

/// File extents of the first `Exif` item in a HEIF head; empty when there is none.
fn exif_extents(head: &[u8]) -> Result<Vec<Extent>, MetadataError> {
    let head = &head[..head.len().min(MAX_METADATA_BYTES)];
    if head.get(4..8) != Some(b"ftyp".as_slice()) {
        return Err(MetadataError::InvalidContainer("no ftyp box"));
    }
    let mut top = Boxes::new(head);
    match top.next()? {
        Some((kind, body)) if &kind == b"ftyp" => {
            if !is_heif_brand(body) {
                return Err(MetadataError::InvalidContainer("not a HEIF brand"));
            }
        }
        _ => return Err(MetadataError::InvalidContainer("no ftyp box")),
    }
    let meta = loop {
        match top.next()? {
            Some((kind, body)) if &kind == b"meta" => break body,
            Some(_) => {}
            None => return Err(MetadataError::InvalidContainer("no meta box")),
        }
    };
    let mut children = Boxes::new(
        meta.get(4..)
            .ok_or(MetadataError::InvalidContainer("truncated meta box"))?,
    );
    let (mut exif_id, mut locations) = (None, None);
    while let Some((kind, body)) = children.next().map_err(nested)? {
        match &kind {
            b"iinf" => exif_id = exif_item(body)?,
            b"iloc" => locations = Some(body),
            _ => {}
        }
    }
    let Some(exif_id) = exif_id else {
        return Ok(Vec::new());
    };
    let locations = locations.ok_or(MetadataError::InvalidContainer("no iloc box"))?;
    item_extents(locations, exif_id)
}

/// Inside a box that ended within the head, a child running past its parent is malformed.
fn nested(error: MetadataError) -> MetadataError {
    match error {
        MetadataError::LimitExceeded => MetadataError::InvalidContainer("box exceeds its parent"),
        error => error,
    }
}

fn is_heif_brand(ftyp: &[u8]) -> bool {
    let major = ftyp
        .get(..4)
        .and_then(|brand| <&[u8; 4]>::try_from(brand).ok());
    let (compatible, _) = ftyp.get(8..).unwrap_or_default().as_chunks::<4>();
    major
        .into_iter()
        .chain(compatible)
        .any(|brand| BRANDS.contains(&brand))
}

/// The ID of the first `infe` (version 2 or 3) whose item type is `Exif`.
fn exif_item(iinf: &[u8]) -> Result<Option<u32>, MetadataError> {
    let version = *iinf
        .first()
        .ok_or(MetadataError::InvalidContainer("truncated iinf box"))?;
    let entries_at = if version == 0 { 6 } else { 8 };
    let mut entries = Boxes::new(
        iinf.get(entries_at..)
            .ok_or(MetadataError::InvalidContainer("truncated iinf box"))?,
    );
    while let Some((kind, body)) = entries.next().map_err(nested)? {
        if &kind != b"infe" {
            continue;
        }
        let version = *body
            .first()
            .ok_or(MetadataError::InvalidContainer("truncated infe box"))?;
        let (id, type_at) = match version {
            2 => (u32::from(read_u16(body, 4)?), 8),
            3 => (read_u32(body, 4)?, 10),
            _ => continue,
        };
        if read_uint(body, type_at, 4)? == u64::from(u32::from_be_bytes(*b"Exif")) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// The file extents of `item` in an `iloc` box. Only items stored at file offsets
/// (construction method 0, this file) are accepted.
fn item_extents(iloc: &[u8], item: u32) -> Result<Vec<Extent>, MetadataError> {
    let version = *iloc
        .first()
        .ok_or(MetadataError::InvalidContainer("truncated iloc box"))?;
    if version > 2 {
        return Err(MetadataError::InvalidContainer("unknown iloc version"));
    }
    let sizes = read_u16(iloc, 4)?;
    let offset_size = usize::from(sizes >> 12);
    let length_size = usize::from((sizes >> 8) & 0xf);
    let base_offset_size = usize::from((sizes >> 4) & 0xf);
    let index_size = if version == 0 {
        0
    } else {
        usize::from(sizes & 0xf)
    };
    if [offset_size, length_size, base_offset_size, index_size]
        .iter()
        .any(|size| ![0, 4, 8].contains(size))
    {
        return Err(MetadataError::InvalidContainer("invalid iloc field size"));
    }
    let wide_ids = version == 2;
    let (count, mut at) = if wide_ids {
        (read_u32(iloc, 6)?, 10)
    } else {
        (u32::from(read_u16(iloc, 6)?), 8)
    };
    for _ in 0..count {
        let id = if wide_ids {
            at += 4;
            read_u32(iloc, at - 4)?
        } else {
            at += 2;
            u32::from(read_u16(iloc, at - 2)?)
        };
        let method = if version == 0 {
            0
        } else {
            at += 2;
            read_u16(iloc, at - 2)? & 0xf
        };
        let data_reference = read_u16(iloc, at)?;
        let base = read_uint(iloc, at + 2, base_offset_size)?;
        at += 2 + base_offset_size;
        let extent_count = read_u16(iloc, at)?;
        at += 2;
        let mut extents = Vec::new();
        let mut total = 0u64;
        for _ in 0..extent_count {
            at += index_size;
            let offset = read_uint(iloc, at, offset_size)?;
            let length = read_uint(iloc, at + offset_size, length_size)?;
            at += offset_size + length_size;
            if id != item {
                continue;
            }
            total = total.saturating_add(length);
            let offset = base
                .checked_add(offset)
                .ok_or(MetadataError::InvalidContainer("Exif offset overflows"))?;
            extents.push(Extent { offset, length });
        }
        if id != item {
            continue;
        }
        if method != 0 || data_reference != 0 {
            return Err(MetadataError::InvalidContainer(
                "Exif item not stored in this file",
            ));
        }
        if extents.is_empty() || extents.iter().any(|extent| extent.length == 0) {
            return Err(MetadataError::InvalidContainer("Exif item has no length"));
        }
        if total > MAX_METADATA_BYTES as u64 {
            return Err(MetadataError::LimitExceeded);
        }
        return Ok(extents);
    }
    Err(MetadataError::InvalidContainer("Exif item has no location"))
}
