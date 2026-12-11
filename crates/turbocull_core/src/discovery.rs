use std::io::{self, Read};
use std::num::NonZeroUsize;

use exif::{In, Reader, Tag, Value};
use sha2::{Digest, Sha256};

use crate::filesystem::{
    DirectoryEntry, EntryRef, FileRef, FileSystemProvider, FolderRef, PageCursor, ProviderError,
    RelativeLocator,
};
use crate::jobs::CancellationToken;

const PAGE_SIZE: NonZeroUsize = NonZeroUsize::new(128).unwrap();
pub(crate) const MAX_METADATA_BYTES: usize = 512 * 1024;
const MAX_FOLDER_DEPTH: usize = 64;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CameraMetadata {
    pub make: Option<String>,
    pub model: Option<String>,
    pub capture_time: Option<String>,
    pub capture_subsec: Option<String>,
    pub capture_offset: Option<String>,
    pub camera_serial: Option<String>,
    /// Informational only: never part of [`metadata_hash`]; malformed values are Unknown.
    pub exposure: Exposure,
}

impl CameraMetadata {
    /// True when [`metadata_hash`] falls back to a name key: no capture time or no model.
    pub fn is_name_keyed(&self) -> bool {
        let empty = |value: &Option<String>| value.as_deref().is_none_or(str::is_empty);
        empty(&self.capture_time) || empty(&self.model)
    }
}

/// A positive EXIF rational.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ratio {
    pub num: u32,
    pub denom: u32,
}

impl Ratio {
    pub fn new(num: u32, denom: u32) -> Option<Self> {
        (num > 0 && denom > 0).then_some(Self { num, denom })
    }

    pub fn value(self) -> f64 {
        f64::from(self.num) / f64::from(self.denom)
    }

    /// Rebuilds a ratio from a stored positive value, to `denom` resolution.
    fn from_stored(value: Option<f64>, denom: u32) -> Option<Self> {
        let value = value.filter(|value| value.is_finite() && *value > 0.0)?;
        let scaled = (value * f64::from(denom)).round();
        (scaled >= 1.0 && scaled <= f64::from(u32::MAX)).then_some(Self {
            num: scaled as u32,
            denom,
        })
    }
}

/// ISO, f-number, exposure time and focal length as recorded by the camera.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Exposure {
    pub iso: Option<u32>,
    pub f_number: Option<Ratio>,
    pub exposure_time: Option<Ratio>,
    pub focal_length: Option<Ratio>,
}

/// Longest stored exposure accepted as a value (one day); longer values are Unknown.
const MAX_EXPOSURE_SECONDS: f64 = 86_400.0;

impl Exposure {
    /// From the `photos` REAL/INTEGER columns; out-of-range values become Unknown.
    pub fn from_stored(
        iso: Option<i64>,
        aperture: Option<f64>,
        exposure_seconds: Option<f64>,
        focal_length_mm: Option<f64>,
    ) -> Self {
        let exposure_time = exposure_seconds
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .filter(|seconds| *seconds <= MAX_EXPOSURE_SECONDS)
            .and_then(|seconds| {
                if seconds < 1.0 {
                    let denom = (1.0 / seconds).round();
                    Ratio::new(1, denom.min(f64::from(u32::MAX)) as u32)
                } else {
                    Ratio::from_stored(Some(seconds), 10)
                }
            });
        Self {
            iso: iso
                .and_then(|iso| u32::try_from(iso).ok())
                .filter(|iso| *iso > 0),
            f_number: Ratio::from_stored(aperture, 100),
            exposure_time,
            focal_length: Ratio::from_stored(focal_length_mm, 10),
        }
    }

    pub fn iso_column(&self) -> Option<i64> {
        self.iso.map(i64::from)
    }

    pub fn aperture_column(&self) -> Option<f64> {
        self.f_number.map(Ratio::value)
    }

    pub fn exposure_seconds_column(&self) -> Option<f64> {
        self.exposure_time
            .map(Ratio::value)
            .filter(|seconds| *seconds <= MAX_EXPOSURE_SECONDS)
    }

    pub fn focal_length_column(&self) -> Option<f64> {
        self.focal_length.map(Ratio::value)
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `2.8`, `11`: one decimal at most.
    pub fn aperture_text(&self) -> Option<String> {
        self.f_number.map(|ratio| short_decimal(ratio.value()))
    }

    /// `1/250` below one second, otherwise seconds such as `2.5`.
    pub fn shutter_text(&self) -> Option<String> {
        let ratio = self.exposure_time?;
        let seconds = ratio.value();
        if seconds < 1.0 {
            let denom = (1.0 / seconds).round().max(1.0);
            Some(format!("1/{denom}"))
        } else {
            Some(short_decimal(seconds))
        }
    }

    pub fn focal_length_text(&self) -> Option<String> {
        self.focal_length.map(|ratio| short_decimal(ratio.value()))
    }

    /// `ISO 400 · f/2.8 · 1/250 s · 24 mm`, or `None` when nothing is known.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            self.iso.map(|iso| format!("ISO {iso}")),
            self.aperture_text().map(|value| format!("f/{value}")),
            self.shutter_text().map(|value| format!("{value} s")),
            self.focal_length_text().map(|value| format!("{value} mm")),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn short_decimal(value: f64) -> String {
    let text = format!("{:.1}", (value * 10.0).round() / 10.0);
    text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
}

/// The matching key of a photo (design 8.1). With a capture time and a camera model it is the
/// metadata key. Without either it is a **name key** (owner decision 2026-11-18): the file
/// name plus whatever fields exist, under its own domain, so the photo still loads and keeps
/// decisions. A name key cannot tell a reused name from the same photo.
pub fn metadata_hash(locator: &RelativeLocator, metadata: &CameraMetadata) -> Option<String> {
    let filename = locator.segments().last()?;
    let present = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    let capture_time = present(&metadata.capture_time);
    let model = present(&metadata.model);
    let mut hash = Sha256::new();
    hash.update(if capture_time.is_some() && model.is_some() {
        b"turbocull-metadata-v1\0".as_slice()
    } else {
        b"turbocull-name-v1\0".as_slice()
    });
    for value in [
        Some(filename.as_str()),
        capture_time.as_deref(),
        metadata.capture_subsec.as_deref(),
        metadata.capture_offset.as_deref(),
        model.as_deref(),
        metadata.camera_serial.as_deref(),
    ] {
        match value {
            Some(value) => {
                hash.update([1]);
                hash.update((value.len() as u64).to_be_bytes());
                hash.update(value.as_bytes());
            }
            None => hash.update([0]),
        }
    }
    Some(format!("{:x}", hash.finalize()))
}

#[derive(Debug)]
pub enum MetadataError {
    Io(io::Error),
    Invalid(exif::Error),
    LimitExceeded,
    /// A malformed HEIF box structure around the EXIF item.
    InvalidContainer(&'static str),
}

#[derive(Debug)]
pub enum DiscoveryError {
    Provider(ProviderError),
    Metadata(MetadataError),
}

pub fn read_tiff_metadata(source: impl Read) -> Result<CameraMetadata, MetadataError> {
    let mut bytes = Vec::new();
    source
        .take((MAX_METADATA_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(MetadataError::Io)?;
    parse_tiff_metadata(bytes)
}

pub fn read_provider_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    parse_tiff_metadata(read_head(provider, file, cancellation)?).map_err(DiscoveryError::Metadata)
}

/// Camera fields from a plain JPEG's EXIF segment within the first 512 KiB. A JPEG with no
/// EXIF has all-Unknown fields rather than an error.
pub fn read_jpeg_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    let mut bytes = read_head(provider, file, cancellation)?;
    bytes.truncate(MAX_METADATA_BYTES);
    parse_jpeg_metadata(bytes).map_err(DiscoveryError::Metadata)
}

/// Uses the same bounded header as discovery when the caller already read the JPEG.
pub fn jpeg_camera_metadata(jpeg: &[u8]) -> Result<CameraMetadata, MetadataError> {
    let head = &jpeg[..jpeg.len().min(MAX_METADATA_BYTES)];
    parse_jpeg_metadata(head.to_vec())
}

/// EXIF sits before the first scan, so only header segments are parsed; a large JPEG whose
/// 512 KiB head ends inside its image data is not mistaken for a broken file.
fn parse_jpeg_metadata(mut bytes: Vec<u8>) -> Result<CameraMetadata, MetadataError> {
    if let Some(scan) = jpeg_scan_start(&bytes) {
        bytes.truncate(scan);
        bytes.extend([0xff, 0xd9]);
    }
    match Reader::new().read_from_container(&mut io::Cursor::new(bytes)) {
        Ok(parsed) => camera_fields(&parsed),
        Err(exif::Error::NotFound(_)) => Ok(CameraMetadata::default()),
        Err(error) => Err(MetadataError::Invalid(error)),
    }
}

/// Offset of the first SOS marker, walking segments from SOI; `None` when the header does
/// not end within `bytes` or is malformed.
fn jpeg_scan_start(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut index = 2;
    loop {
        if *bytes.get(index)? != 0xff {
            return None;
        }
        while bytes.get(index + 1) == Some(&0xff) {
            index += 1;
        }
        match *bytes.get(index + 1)? {
            0xda => return Some(index),
            0x01 | 0xd0..=0xd7 => index += 2,
            0xd8 | 0xd9 => return None,
            _ => {
                let length = usize::from(u16::from_be_bytes([
                    *bytes.get(index + 2)?,
                    *bytes.get(index + 3)?,
                ]));
                if length < 2 {
                    return None;
                }
                index += 2 + length;
            }
        }
    }
}

fn read_head(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, DiscoveryError> {
    let mut stream = provider
        .open_read(file, cancellation)
        .map_err(DiscoveryError::Provider)?;
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    while bytes.len() < MAX_METADATA_BYTES + 1 {
        if cancellation.is_cancelled() {
            return Err(DiscoveryError::Provider(ProviderError::Cancelled));
        }
        let length = buffer.len().min(MAX_METADATA_BYTES + 1 - bytes.len());
        let count = stream
            .read_chunk(&mut buffer[..length], cancellation)
            .map_err(DiscoveryError::Provider)?;
        if count > length {
            return Err(DiscoveryError::Provider(ProviderError::Partial(
                "invalid read length".into(),
            )));
        }
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if cancellation.is_cancelled() {
        return Err(DiscoveryError::Provider(ProviderError::Cancelled));
    }
    Ok(bytes)
}

fn parse_tiff_metadata(mut bytes: Vec<u8>) -> Result<CameraMetadata, MetadataError> {
    let truncated = bytes.len() > MAX_METADATA_BYTES;
    bytes.truncate(MAX_METADATA_BYTES);
    let parsed = Reader::new().read_raw(bytes).map_err(|error| {
        if truncated {
            MetadataError::LimitExceeded
        } else {
            MetadataError::Invalid(error)
        }
    })?;
    camera_fields(&parsed)
}

fn camera_fields(parsed: &exif::Exif) -> Result<CameraMetadata, MetadataError> {
    Ok(CameraMetadata {
        make: text_field(parsed, Tag::Make),
        model: text_field(parsed, Tag::Model),
        capture_time: text_field(parsed, Tag::DateTimeOriginal),
        capture_subsec: text_field(parsed, Tag::SubSecTimeOriginal),
        capture_offset: text_field(parsed, Tag::OffsetTimeOriginal),
        camera_serial: text_field(parsed, Tag::BodySerialNumber),
        exposure: exposure_fields(parsed),
    })
}

/// 65535 in PhotographicSensitivity means "65535 or more"; the dedicated tags then hold it.
fn exposure_fields(parsed: &exif::Exif) -> Exposure {
    let uint = |tag| {
        parsed
            .get_field(tag, In::PRIMARY)
            .and_then(|field| field.value.get_uint(0))
            .filter(|value| *value > 0)
    };
    let ratio = |tag| {
        let field = parsed.get_field(tag, In::PRIMARY)?;
        match &field.value {
            Value::Rational(values) => values
                .first()
                .and_then(|value| Ratio::new(value.num, value.denom)),
            _ => None,
        }
    };
    let iso = match uint(Tag::PhotographicSensitivity) {
        Some(65_535) | None => uint(Tag::RecommendedExposureIndex)
            .or_else(|| uint(Tag::ISOSpeed))
            .or(uint(Tag::PhotographicSensitivity)),
        found => found,
    };
    Exposure {
        iso,
        f_number: ratio(Tag::FNumber),
        exposure_time: ratio(Tag::ExposureTime)
            .filter(|ratio| ratio.value() <= MAX_EXPOSURE_SECONDS),
        focal_length: ratio(Tag::FocalLength),
    }
}

/// A text field, or Unknown when it is absent, empty, not ASCII text or not UTF-8. Phones
/// write empty or multi-value text tags; one bad tag never makes the whole file unreadable.
fn text_field(parsed: &exif::Exif, tag: Tag) -> Option<String> {
    let field = parsed.get_field(tag, In::PRIMARY)?;
    let Value::Ascii(values) = &field.value else {
        return None;
    };
    let value = std::str::from_utf8(values.first()?).ok()?;
    let value = value.trim_end_matches('\0').trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub struct ScanPage {
    pub entries: Vec<DirectoryEntry>,
    pub complete: bool,
}

pub struct FolderScan<'a> {
    provider: &'a dyn FileSystemProvider,
    folder: FolderRef,
    cursor: Option<PageCursor>,
    complete: bool,
}

impl<'a> FolderScan<'a> {
    pub fn new(provider: &'a dyn FileSystemProvider, folder: &FolderRef) -> Self {
        Self {
            provider,
            folder: folder.clone(),
            cursor: None,
            complete: false,
        }
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    pub fn next_page(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<ScanPage, ProviderError> {
        if self.complete {
            return Ok(ScanPage {
                entries: Vec::new(),
                complete: true,
            });
        }
        let page =
            self.provider
                .list_page(&self.folder, self.cursor.as_ref(), PAGE_SIZE, cancellation)?;
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if page.entries.len() > PAGE_SIZE.get()
            || (page.next.is_some()
                && (page.entries.is_empty() || page.next.as_ref() == self.cursor.as_ref()))
        {
            return Err(ProviderError::Partial("invalid folder page".into()));
        }
        self.complete = page.next.is_none();
        self.cursor = page.next;
        Ok(ScanPage {
            entries: page.entries,
            complete: self.complete,
        })
    }
}

struct FolderFrame<'a> {
    scan: FolderScan<'a>,
    path: Vec<String>,
    children: Vec<(FolderRef, Vec<String>)>,
}

pub struct FolderTreeScan<'a> {
    provider: &'a dyn FileSystemProvider,
    frames: Vec<FolderFrame<'a>>,
}

impl<'a> FolderTreeScan<'a> {
    pub fn new(provider: &'a dyn FileSystemProvider, root: &FolderRef) -> Self {
        Self {
            provider,
            frames: vec![FolderFrame {
                scan: FolderScan::new(provider, root),
                path: Vec::new(),
                children: Vec::new(),
            }],
        }
    }

    pub fn next_page(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<ScanPage, ProviderError> {
        loop {
            let Some(frame) = self.frames.last_mut() else {
                return Ok(ScanPage {
                    entries: Vec::new(),
                    complete: true,
                });
            };
            if let Some((folder, path)) = frame.children.pop() {
                if self.frames.len() >= MAX_FOLDER_DEPTH
                    || self.frames.iter().any(|frame| frame.scan.folder == folder)
                {
                    return Err(ProviderError::Partial(
                        "folder nesting limit or reference cycle".into(),
                    ));
                }
                self.frames.push(FolderFrame {
                    scan: FolderScan::new(self.provider, &folder),
                    path,
                    children: Vec::new(),
                });
                continue;
            }
            if frame.scan.is_complete() {
                self.frames.pop();
                continue;
            }
            let page = frame.scan.next_page(cancellation)?;
            let mut children = Vec::new();
            for entry in &page.entries {
                let segments = entry.locator.segments();
                let reference_provider = match &entry.reference {
                    EntryRef::File(file) => file.provider(),
                    EntryRef::Folder(folder) => folder.provider(),
                };
                if segments.len() != frame.path.len() + 1
                    || !segments.starts_with(&frame.path)
                    || reference_provider != self.provider.id()
                {
                    return Err(ProviderError::Partial("invalid folder entry".into()));
                }
                if let EntryRef::Folder(folder) = &entry.reference {
                    children.push((folder.clone(), segments.to_vec()));
                }
            }
            frame.children.extend(children.into_iter().rev());
            while self
                .frames
                .last()
                .is_some_and(|frame| frame.scan.is_complete() && frame.children.is_empty())
            {
                self.frames.pop();
            }
            return Ok(ScanPage {
                entries: page.entries,
                complete: self.frames.is_empty(),
            });
        }
    }
}

mod format;
mod heif;
mod raw;

pub use format::{PhotoFormat, RAW_EXTENSIONS, read_photo_metadata, try_read_photo_metadata};
pub use heif::read_heif_metadata;
pub use raw::read_raw_metadata;

#[cfg(test)]
mod tests;
