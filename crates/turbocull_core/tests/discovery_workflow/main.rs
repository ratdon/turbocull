use std::fs::{self, File};
use std::io::Read;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::db::{EditOutcome, LocalDatabase, ObservationOutcome, PhotoDecision};
use turbocull_core::discovery::{
    CameraMetadata, DiscoveryError, FolderScan, FolderTreeScan, MetadataError, metadata_hash,
    read_provider_metadata, read_tiff_metadata,
};
use turbocull_core::filesystem::{
    Capabilities, DirectoryEntry, EntryRef, FileMetadata, FileRef, FileSystemProvider, FolderRef,
    Page, PageCursor, ProviderError, ProviderId, ReadStream, RelativeLocator,
};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::preview::{
    CandidateSkip, DecodeLimits, EmbeddedPreview, PreviewError, PreviewPurpose,
};
use turbocull_core::settings::SqliteDurability;

mod heif;
mod other_raws;
mod previews;
mod tree;

#[path = "../support/mod.rs"]
mod support;

use support::MockProvider;

/// The library reader at the fixed limits; the memory limits are tested where they differ.
fn extract_embedded_jpeg(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    cancellation: &CancellationToken,
) -> Result<EmbeddedPreview, PreviewError> {
    turbocull_core::preview::extract_embedded_jpeg(
        provider,
        file,
        DecodeLimits::FIXED,
        cancellation,
    )
}

/// [`extract_embedded_jpeg`] for a purpose.
fn extract_embedded_jpeg_for(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    purpose: PreviewPurpose,
    cancellation: &CancellationToken,
) -> Result<EmbeddedPreview, PreviewError> {
    turbocull_core::preview::extract_embedded_jpeg_for(
        provider,
        file,
        purpose,
        DecodeLimits::FIXED,
        cancellation,
    )
}

struct NestedProvider {
    root: FolderRef,
    child: FolderRef,
    invalid_child_path: bool,
    cycle_to_root: bool,
}

impl NestedProvider {
    fn new() -> Self {
        let id = ProviderId(9);
        Self {
            root: FolderRef::new(id, b"root".to_vec()).unwrap(),
            child: FolderRef::new(id, b"child".to_vec()).unwrap(),
            invalid_child_path: false,
            cycle_to_root: false,
        }
    }

    fn file(&self, path: Vec<&str>) -> DirectoryEntry {
        let name = path.last().unwrap().to_string();
        DirectoryEntry {
            reference: EntryRef::File(FileRef::new(self.id(), name.as_bytes().to_vec()).unwrap()),
            locator: RelativeLocator::new(path.into_iter().map(str::to_string).collect()).unwrap(),
            display_name: name,
        }
    }
}

impl FileSystemProvider for NestedProvider {
    fn id(&self) -> ProviderId {
        self.root.provider()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn resolve_file(
        &self,
        _folder: &FolderRef,
        _locator: &RelativeLocator,
        _cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        Err(ProviderError::Unsupported("unused"))
    }

    fn list_page(
        &self,
        folder: &FolderRef,
        cursor: Option<&PageCursor>,
        _limit: NonZeroUsize,
        cancellation: &CancellationToken,
    ) -> Result<Page<DirectoryEntry>, ProviderError> {
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if folder == &self.root && cursor.is_none() {
            return Ok(Page {
                entries: vec![DirectoryEntry {
                    reference: EntryRef::Folder(self.child.clone()),
                    locator: RelativeLocator::new(vec!["roll".into()]).unwrap(),
                    display_name: "roll".into(),
                }],
                next: Some(PageCursor::new(b"second".to_vec()).unwrap()),
            });
        }
        if folder == &self.child && cursor.is_none() {
            if self.cycle_to_root {
                return Ok(Page {
                    entries: vec![DirectoryEntry {
                        reference: EntryRef::Folder(self.root.clone()),
                        locator: RelativeLocator::new(vec!["roll".into(), "again".into()]).unwrap(),
                        display_name: "again".into(),
                    }],
                    next: None,
                });
            }
            let mut entry = self.file(vec!["roll", "nested.ARW"]);
            if self.invalid_child_path {
                entry.locator =
                    RelativeLocator::new(vec!["outside".into(), "nested.ARW".into()]).unwrap();
            }
            return Ok(Page {
                entries: vec![entry],
                next: None,
            });
        }
        if folder == &self.root && cursor.is_some_and(|cursor| cursor.opaque_id() == b"second") {
            return Ok(Page {
                entries: vec![self.file(vec!["root.ARW"])],
                next: None,
            });
        }
        Err(ProviderError::InvalidReference)
    }

    fn metadata(
        &self,
        _file: &FileRef,
        _cancellation: &CancellationToken,
    ) -> Result<FileMetadata, ProviderError> {
        Err(ProviderError::Unsupported("unused"))
    }

    fn open_read(
        &self,
        _file: &FileRef,
        _cancellation: &CancellationToken,
    ) -> Result<Box<dyn ReadStream>, ProviderError> {
        Err(ProviderError::Unsupported("unused"))
    }
}

struct ScratchDirectory(PathBuf);

impl ScratchDirectory {
    fn new() -> Self {
        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "turbocull-discovery-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
