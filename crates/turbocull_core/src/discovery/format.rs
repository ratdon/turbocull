//! Supported primary photo formats by file extension, and the metadata read for each.

use super::*;

/// Camera RAW extensions (lower case, without the dot). Every RAW is treated alike: its
/// embedded JPEG previews are shown (design 5.2); TurboCull never decodes sensor data.
pub const RAW_EXTENSIONS: [&str; 39] = [
    "3fr", "ari", "arq", "arw", "bay", "cap", "cr2", "cr3", "crw", "cs1", "dcr", "dcs", "dng",
    "drf", "eip", "erf", "fff", "gpr", "iiq", "k25", "kdc", "mdc", "mef", "mos", "mrw", "nef",
    "nrw", "orf", "ori", "pef", "ptx", "pxn", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw",
];

/// Supported primary photo formats: camera RAW (embedded previews), plain JPEG (own pixels)
/// and HEIF/HEIC/HIF (own pixels through the optional run-time libheif decoder; design 5.7).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhotoFormat {
    Raw,
    Jpeg,
    Heif,
}

impl PhotoFormat {
    /// The format of a supported primary file name and its extension length with the dot.
    /// macOS `._` AppleDouble files are never photos.
    pub fn of(name: &str) -> Option<(Self, usize)> {
        if name.starts_with("._") {
            return None;
        }
        let (stem, extension) = name.rsplit_once('.')?;
        if stem.is_empty() {
            return None;
        }
        let format = match extension.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Self::Jpeg,
            "hif" | "heic" | "heif" => Self::Heif,
            other if RAW_EXTENSIONS.contains(&other) => Self::Raw,
            _ => return None,
        };
        Some((format, extension.len() + 1))
    }

    /// A camera-rendered format (JPEG or HEIF). A rendered file whose stem matches a RAW in
    /// the same folder is that RAW's companion, never a photo of its own.
    pub fn is_rendered(self) -> bool {
        self != Self::Raw
    }
}

/// Camera fields of a supported primary photo, read the way its format needs. Reports
/// malformed metadata as [`DiscoveryError::Metadata`]; discovery uses this to count photos
/// listed by name. Identity must use [`read_photo_metadata`], so every reader agrees.
pub fn try_read_photo_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    format: PhotoFormat,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    match format {
        PhotoFormat::Raw => read_raw_metadata(provider, file, cancellation),
        PhotoFormat::Jpeg => read_jpeg_metadata(provider, file, cancellation),
        PhotoFormat::Heif => read_heif_metadata(provider, file, cancellation),
    }
}

/// [`try_read_photo_metadata`] where malformed or missing metadata is all-Unknown, so the
/// photo still loads with a name key (owner decision 2026-11-18). Provider errors (missing
/// file, cancellation, I/O) still fail.
pub fn read_photo_metadata(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    format: PhotoFormat,
    cancellation: &CancellationToken,
) -> Result<CameraMetadata, DiscoveryError> {
    match try_read_photo_metadata(provider, file, format, cancellation) {
        Err(DiscoveryError::Metadata(_)) => Ok(CameraMetadata::default()),
        result => result,
    }
}
