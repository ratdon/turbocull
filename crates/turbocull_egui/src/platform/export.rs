//! Background preview-to-JPEG conversion. Reads each photo's verified embedded preview
//! through a [`PreviewReader`], or a plain JPEG's own pixels, orients, colour-manages and
//! resizes it, encodes a new JPEG (or copies an already compliant JPEG unchanged), and
//! publishes it without replacing anything into locked leaf folders under a target root.
//! Originals are only read. A staged output uses a job-owned `.turbocull-export-` name that
//! is removed on failure, cancellation, or by the next conversion into that folder.

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::db::{DatabaseError, PageRequest, ReviewablePhoto};
use turbocull_core::discovery::{
    DiscoveryError, FolderScan, PhotoFormat, read_heif_metadata, read_jpeg_metadata,
    read_raw_metadata,
};
use turbocull_core::export::{
    ExportItem, ExportPhoto, ExportSettings, MAX_CONVERSION_WORKERS, OutputSize, STAGED_PREFIX,
    distinct_leaves, folded_stem, output_relative_name, plan_export, resolve_leaves, source_order,
    staged_name,
};
use turbocull_core::filesystem::{
    EntryRef, FileRef, FileSystemProvider, ProviderError, RelativeLocator,
};
use turbocull_core::jobs::{CancellationToken, SlotPool};
use turbocull_core::naming::NameTemplate;
use turbocull_core::preview::{
    EmbeddedPreview, PreviewError, PreviewPurpose, extract_embedded_jpeg, read_source_jpeg,
};
use turbocull_core::review::{PhotoOrder, PhotoView};
use turbocull_core::transfer::{CollisionPolicy, fold_name, is_arw};

use super::folder_lock::{FolderLock, try_lock_folder};
use super::native_provider::NativeProvider;
use super::{FolderSession, FolderSessionError, NEXT_TEMP, PreviewReader, priority};
use crate::preview_decode::{DecodeError, JpegCodecs, is_output_compliant};

mod convert;

pub use convert::convert_to_jpeg;

#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Folder that receives outputs directly or in one folder per resolved leaf name.
    pub root: PathBuf,
    /// The user agreed to create `root` and every missing folder above it (owner decision
    /// 2026-10-15 (f)); otherwise a missing root refuses the job.
    pub create_root: bool,
    pub leaf: Option<NameTemplate>,
    /// Output stem; `.jpg` is appended.
    pub naming: NameTemplate,
    pub sequence_start: u64,
    pub policy: CollisionPolicy,
    pub settings: ExportSettings,
    pub lock_directory: PathBuf,
    /// Lower-priority conversion workers, clamped to 1..=`MAX_CONVERSION_WORKERS`. It also
    /// sizes `slots` for every running job.
    pub workers: usize,
    /// The pool all conversions share (design EXP-50): [`conversion_slots`] in the app.
    pub slots: Arc<SlotPool>,
}

/// The process-wide conversion pool: every window's conversions draw from it, as they share
/// the decode-memory gate.
pub fn conversion_slots() -> Arc<SlotPool> {
    static SLOTS: std::sync::LazyLock<Arc<SlotPool>> =
        std::sync::LazyLock::new(|| Arc::new(SlotPool::new(1)));
    SLOTS.clone()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ExportProgress {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
}

#[derive(Debug, Default)]
pub struct ExportReport {
    /// `leaf/name.jpg` outputs published in this run.
    pub written: Vec<String>,
    /// Source photos left out by the Skip collision policy.
    pub skipped: Vec<String>,
    /// Source photos whose metadata could not fill a template: converted under their source
    /// name, in the fallback leaf when the folder template needed it.
    pub fallback: Vec<String>,
    /// `leaf/name.jpg` outputs that overwrote an existing file (Overwrite).
    pub replaced: Vec<String>,
    /// `(source, reason)` for photos that produced no output.
    pub failed: Vec<(String, String)>,
    /// Untagged plain JPEGs and HEIF files converted as sRGB by convention.
    pub assumed_srgb: Vec<String>,
    /// HLG or PQ HEIF files converted without tone mapping (design 5.7): colours are not
    /// correct.
    pub hdr_unmapped: Vec<String>,
    /// Photos whose colour-space tag is not sRGB and that have no profile, converted as sRGB
    /// (owner decision 2026-11-26 (g)).
    pub colour_unverified: Vec<String>,
    /// Photos whose EXIF Orientation tag is outside 1-8, converted unrotated (same decision).
    pub orientation_ignored: Vec<String>,
    /// Already compliant JPEGs published byte-for-byte instead of re-encoded.
    pub copied_unchanged: Vec<String>,
    /// JPEG or HEIF files not converted because a RAW with the same name is in the folder.
    pub companions: Vec<String>,
    /// JPEG or HEIF files without a same-name RAW, not converted because the source folder
    /// has RAW files (owner decision 2026-10-21 (i)). The user copies them if needed.
    pub rendered_kept: Vec<String>,
    pub folders: Vec<PathBuf>,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SourceKind {
    Raw,
    Jpeg,
    Heif,
}

/// A root file found by a transient inventory; nothing is stored for it.
#[derive(Clone, Debug)]
struct SourceFile {
    photo: ExportPhoto,
    kind: SourceKind,
    file_version: Option<Vec<u8>>,
}

enum ConversionInput {
    /// A reviewable ARW of the open folder, verified against its database record.
    Scanned(ReviewablePhoto),
    File(SourceFile),
}

impl ConversionInput {
    fn export_photo(&self) -> ExportPhoto {
        match self {
            Self::Scanned(photo) => export_photo(photo),
            Self::File(file) => file.photo.clone(),
        }
    }

    fn relative_path(&self) -> &str {
        match self {
            Self::Scanned(photo) => &photo.relative_path,
            Self::File(file) => &file.photo.relative_path,
        }
    }

    /// What the conversion reads from this input, for failure reasons.
    fn source_label(&self) -> &'static str {
        match self {
            Self::File(file) if file.kind == SourceKind::Jpeg => "JPEG",
            Self::File(file) if file.kind == SourceKind::Heif => "HEIF",
            _ => "embedded preview",
        }
    }
}

struct LoadedInput {
    preview: EmbeddedPreview,
    assumed_srgb: bool,
    bare: bool,
}

/// The frozen input list of one conversion job and the source-folder ownership it holds
/// until the job ends (design Section 16.1). No decision database is created for it.
pub struct ConversionSnapshot {
    lock: Arc<FolderLock>,
    inputs: Vec<ConversionInput>,
    companions: Vec<String>,
    rendered_kept: Vec<String>,
}

/// The inputs and left-out names of one transient inventory.
struct Inventory {
    files: Vec<SourceFile>,
    companions: Vec<String>,
    rendered_kept: Vec<String>,
}

impl ConversionSnapshot {
    /// Selection-only conversion needs no folder inventory. Use the versions saved
    /// during the scan, so a replacement at a selected path cannot be exported.
    pub fn selected(reader: &PreviewReader, photos: Vec<ReviewablePhoto>) -> Self {
        let inputs = photos
            .into_iter()
            .map(|photo| match PhotoFormat::of(&photo.relative_path) {
                Some((PhotoFormat::Jpeg, _)) => ConversionInput::File(SourceFile {
                    photo: export_photo(&photo),
                    kind: SourceKind::Jpeg,
                    file_version: Some(photo.file_version),
                }),
                Some((PhotoFormat::Heif, _)) => ConversionInput::File(SourceFile {
                    photo: export_photo(&photo),
                    kind: SourceKind::Heif,
                    file_version: Some(photo.file_version),
                }),
                _ => ConversionInput::Scanned(photo),
            })
            .collect();
        Self {
            lock: Arc::clone(&reader.lock),
            inputs,
            companions: Vec::new(),
            rendered_kept: Vec::new(),
        }
    }

    pub fn reads(&self) -> turbocull_core::jobs::ReadThrottle {
        self.lock.reads()
    }

    /// The open folder: its reviewable ARWs in view order, then its root ARWs without a
    /// usable record (no metadata), in capture-time order. Its JPEG and HEIF files are
    /// inputs only when it has no RAW.
    pub fn scanned(
        reader: &PreviewReader,
        photos: Vec<ReviewablePhoto>,
        cancellation: &CancellationToken,
    ) -> Result<Self, FolderSessionError> {
        let lock = Arc::clone(&reader.lock);
        let listed: HashSet<String> = photos
            .iter()
            .filter(|photo| is_arw(&photo.relative_path))
            .map(|photo| fold_name(&photo.relative_path))
            .collect();
        let found = inventory(&lock, &listed, cancellation)?;
        // Reviewable JPEG records are listed again by the inventory, which also reports
        // their colour assumption and keeps bare JPEGs byte-for-byte.
        let mut inputs: Vec<ConversionInput> = photos
            .into_iter()
            .filter(|photo| is_arw(&photo.relative_path))
            .map(ConversionInput::Scanned)
            .collect();
        inputs.extend(found.files.into_iter().map(ConversionInput::File));
        Ok(Self {
            lock,
            inputs,
            companions: found.companions,
            rendered_kept: found.rendered_kept,
        })
    }

    /// Another folder, owned read-only for the job with a non-blocking try-lock: its root
    /// ARWs in capture-time order, or its JPEG and HEIF files when it has no RAW.
    pub fn open_folder(
        folder: &Path,
        lock_directory: &Path,
        cancellation: &CancellationToken,
    ) -> Result<Self, FolderSessionError> {
        let lock =
            Arc::new(try_lock_folder(folder, lock_directory).map_err(FolderSessionError::Lock)?);
        let found = inventory(&lock, &HashSet::new(), cancellation)?;
        Ok(Self {
            lock,
            inputs: found.files.into_iter().map(ConversionInput::File).collect(),
            companions: found.companions,
            rendered_kept: found.rendered_kept,
        })
    }

    pub fn folder(&self) -> &Path {
        self.lock.folder()
    }

    pub fn len(&self) -> usize {
        self.inputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }

    /// Input names in their frozen order.
    pub fn relative_paths(&self) -> Vec<String> {
        self.inputs
            .iter()
            .map(|input| input.relative_path().to_owned())
            .collect()
    }

    fn load(
        &self,
        input: &ConversionInput,
        cancellation: &CancellationToken,
    ) -> Result<LoadedInput, FolderSessionError> {
        let file = match input {
            ConversionInput::Scanned(photo) => {
                // Conversion is background work, so its reads throttle behind the visible
                // photo's read on this device (design Section 2.1).
                let reader = PreviewReader {
                    lock: Arc::clone(&self.lock),
                    class: turbocull_core::jobs::ReadClass::Background,
                };
                return Ok(LoadedInput {
                    preview: reader.load(photo, PreviewPurpose::Inspection, cancellation)?,
                    assumed_srgb: false,
                    bare: false,
                });
            }
            ConversionInput::File(file) => file,
        };
        let unchanged = |provider: &NativeProvider, reference: &FileRef| {
            self.lock
                .verify_identity()
                .map_err(FolderSessionError::Lock)?;
            let current = provider
                .metadata(reference, cancellation)
                .map_err(FolderSessionError::Provider)?;
            if current.version != file.file_version {
                return Err(FolderSessionError::Database(
                    DatabaseError::FileVersionMismatch,
                ));
            }
            Ok(())
        };
        let preview_error = |error| match error {
            PreviewError::Provider(error) => FolderSessionError::Provider(error),
            error => FolderSessionError::Preview(error),
        };
        let provider = NativeProvider::new(&self.lock);
        let locator = RelativeLocator::new(vec![file.photo.relative_path.clone()])
            .map_err(FolderSessionError::Provider)?;
        let reference = provider
            .resolve_file(&provider.root(), &locator, cancellation)
            .map_err(FolderSessionError::Provider)?;
        unchanged(&provider, &reference)?;
        let limits = crate::decode_memory::limits();
        let loaded = match file.kind {
            SourceKind::Raw => LoadedInput {
                preview: extract_embedded_jpeg(&provider, &reference, limits, cancellation)
                    .map_err(preview_error)?,
                assumed_srgb: false,
                bare: false,
            },
            SourceKind::Jpeg => {
                let source = read_source_jpeg(&provider, &reference, limits, cancellation)
                    .map_err(preview_error)?;
                LoadedInput {
                    preview: source.preview,
                    assumed_srgb: source.assumed_srgb,
                    bare: source.bare,
                }
            }
            SourceKind::Heif => {
                let preview = crate::heif_decoder::load_preview(
                    &provider,
                    &reference,
                    limits,
                    cancellation,
                    None,
                )
                .map_err(preview_error)?;
                let assumed_srgb = preview.pixels.as_ref().is_some_and(|pixels| {
                    pixels.colour == turbocull_core::preview::PixelColour::AssumedSrgb
                });
                LoadedInput {
                    preview,
                    assumed_srgb,
                    bare: false,
                }
            }
        };
        unchanged(&provider, &reference)?;
        Ok(loaded)
    }
}

/// Pages the owned folder's root files. ARWs (except the `listed` folded names) become
/// inputs with their bounded EXIF fields and native version. A JPEG or HEIF whose stem
/// matches any root ARW is a companion. Other JPEG and HEIF files are inputs only when the
/// folder has no ARW; otherwise they are listed as kept, not converted again (owner
/// decision 2026-10-21 (i)). Unreadable metadata leaves Unknown fields.
fn inventory(
    lock: &FolderLock,
    listed: &HashSet<String>,
    cancellation: &CancellationToken,
) -> Result<Inventory, FolderSessionError> {
    lock.verify_identity().map_err(FolderSessionError::Lock)?;
    let provider = NativeProvider::new(lock);
    let root = provider.root();
    let mut scan = FolderScan::new(&provider, &root);
    let mut raw_stems = HashSet::new();
    let mut candidates = Vec::new();
    loop {
        let page = scan
            .next_page(cancellation)
            .map_err(FolderSessionError::Provider)?;
        for entry in page.entries {
            let EntryRef::File(reference) = entry.reference else {
                continue;
            };
            let name = entry.display_name;
            if name.starts_with("._") || name.starts_with(STAGED_PREFIX) {
                continue;
            }
            let kind = match PhotoFormat::of(&name).map(|(format, _)| format) {
                Some(PhotoFormat::Raw) => {
                    raw_stems.insert(folded_stem(&name));
                    SourceKind::Raw
                }
                Some(PhotoFormat::Jpeg) => SourceKind::Jpeg,
                Some(PhotoFormat::Heif) => SourceKind::Heif,
                None => continue,
            };
            if kind != SourceKind::Raw || !listed.contains(&fold_name(&name)) {
                candidates.push((name, reference, kind));
            }
        }
        if page.complete {
            break;
        }
    }
    let mut companions = Vec::new();
    let mut rendered_kept = Vec::new();
    let mut files = Vec::new();
    for (name, reference, kind) in candidates {
        if kind != SourceKind::Raw && raw_stems.contains(&folded_stem(&name)) {
            companions.push(name);
            continue;
        }
        if kind != SourceKind::Raw && !raw_stems.is_empty() {
            rendered_kept.push(name);
            continue;
        }
        let cancelled = |error: &DiscoveryError| {
            matches!(error, DiscoveryError::Provider(ProviderError::Cancelled))
        };
        let metadata = match kind {
            SourceKind::Raw => read_raw_metadata(&provider, &reference, cancellation),
            SourceKind::Jpeg => read_jpeg_metadata(&provider, &reference, cancellation),
            SourceKind::Heif => read_heif_metadata(&provider, &reference, cancellation),
        };
        let metadata = match metadata {
            Err(error) if cancelled(&error) => {
                return Err(FolderSessionError::Provider(ProviderError::Cancelled));
            }
            result => result.unwrap_or_default(),
        };
        let file_version = match provider.metadata(&reference, cancellation) {
            Ok(current) => current.version,
            Err(ProviderError::Cancelled) => {
                return Err(FolderSessionError::Provider(ProviderError::Cancelled));
            }
            Err(_) => None,
        };
        files.push(SourceFile {
            photo: ExportPhoto {
                relative_path: name,
                original_filename: None,
                capture_time: metadata.capture_time,
                capture_subsec: metadata.capture_subsec,
                camera_model: metadata.model,
                exposure: metadata.exposure,
            },
            kind,
            file_version,
        });
    }
    lock.verify_identity().map_err(FolderSessionError::Lock)?;
    let photos: Vec<ExportPhoto> = files.iter().map(|file| file.photo.clone()).collect();
    let mut slots: Vec<Option<SourceFile>> = files.into_iter().map(Some).collect();
    let ordered = source_order(&photos)
        .into_iter()
        .filter_map(|index| slots[index].take())
        .collect();
    companions.sort_unstable();
    rendered_kept.sort_unstable();
    Ok(Inventory {
        files: ordered,
        companions,
        rendered_kept,
    })
}

impl FolderSession {
    /// Every reviewable root photo in `order`, independent of any filter or selection.
    pub fn export_snapshot(
        &self,
        order: PhotoOrder,
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        let view = PhotoView {
            order,
            ..PhotoView::default()
        };
        let mut photos = Vec::new();
        let mut page = self.reviewable_root_photo_page(&view, PageRequest::First)?;
        loop {
            photos.append(&mut page.photos);
            match (page.has_next, page.last.clone()) {
                (true, Some(cursor)) => {
                    page = self.reviewable_root_photo_page(&view, PageRequest::After(&cursor))?;
                }
                _ => return Ok(photos),
            }
        }
    }
}

pub fn export_photo(photo: &ReviewablePhoto) -> ExportPhoto {
    ExportPhoto {
        relative_path: photo.relative_path.clone(),
        original_filename: None,
        capture_time: photo.capture_time.clone(),
        capture_subsec: photo.capture_subsec.clone(),
        camera_model: photo.camera_model.clone(),
        exposure: photo.exposure,
    }
}
