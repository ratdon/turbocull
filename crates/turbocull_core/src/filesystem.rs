use std::fmt;
use std::num::NonZeroUsize;
use std::time::SystemTime;

use crate::jobs::CancellationToken;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProviderId(pub u64);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderError {
    Unsupported(&'static str),
    InvalidReference,
    InvalidLocator,
    PermissionDenied,
    Offline,
    Collision,
    Cancelled,
    Partial(String),
    Io(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ProviderError {}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct FileRef {
    provider: ProviderId,
    opaque_id: Vec<u8>,
}

impl FileRef {
    pub fn new(provider: ProviderId, opaque_id: Vec<u8>) -> Result<Self, ProviderError> {
        if opaque_id.is_empty() {
            return Err(ProviderError::InvalidReference);
        }
        Ok(Self {
            provider,
            opaque_id,
        })
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn opaque_id(&self) -> &[u8] {
        &self.opaque_id
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct FolderRef {
    provider: ProviderId,
    opaque_id: Vec<u8>,
}

impl FolderRef {
    pub fn new(provider: ProviderId, opaque_id: Vec<u8>) -> Result<Self, ProviderError> {
        if opaque_id.is_empty() {
            return Err(ProviderError::InvalidReference);
        }
        Ok(Self {
            provider,
            opaque_id,
        })
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn opaque_id(&self) -> &[u8] {
        &self.opaque_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageCursor(Vec<u8>);

impl PageCursor {
    pub fn new(opaque_id: Vec<u8>) -> Result<Self, ProviderError> {
        if opaque_id.is_empty() {
            return Err(ProviderError::InvalidReference);
        }
        Ok(Self(opaque_id))
    }

    pub fn opaque_id(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EntryRef {
    File(FileRef),
    Folder(FolderRef),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryEntry {
    pub reference: EntryRef,
    pub locator: RelativeLocator,
    pub display_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page<T> {
    pub entries: Vec<T>,
    pub next: Option<PageCursor>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileMetadata {
    pub size_bytes: Option<u64>,
    pub modified: Option<SystemTime>,
    pub version: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Capabilities {
    pub stable_folder_id: bool,
    pub seek: bool,
    pub range_read: bool,
    pub write: bool,
    pub atomic_publish: bool,
    pub native_copy: bool,
    pub native_rename: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RelativeLocator(Vec<String>);

impl RelativeLocator {
    pub fn new(segments: Vec<String>) -> Result<Self, ProviderError> {
        if segments.is_empty()
            || segments.iter().any(|segment| {
                segment.is_empty()
                    || segment == "."
                    || segment == ".."
                    || segment.contains(['/', '\\', '\0'])
            })
        {
            return Err(ProviderError::InvalidLocator);
        }
        Ok(Self(segments))
    }

    pub fn segments(&self) -> &[String] {
        &self.0
    }
}

pub trait ReadStream: Send {
    fn read_chunk(
        &mut self,
        buffer: &mut [u8],
        cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError>;

    fn seek_to(
        &mut self,
        _offset: u64,
        _cancellation: &CancellationToken,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported("seek"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedFile {
    provider: ProviderId,
    opaque_id: Vec<u8>,
}

impl StagedFile {
    pub fn new(provider: ProviderId, opaque_id: Vec<u8>) -> Result<Self, ProviderError> {
        if opaque_id.is_empty() {
            return Err(ProviderError::InvalidReference);
        }
        Ok(Self {
            provider,
            opaque_id,
        })
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn opaque_id(&self) -> &[u8] {
        &self.opaque_id
    }
}

pub trait StagedWriter: Send {
    fn write_chunk(
        &mut self,
        bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError>;
    fn flush(&mut self, cancellation: &CancellationToken) -> Result<(), ProviderError>;
    fn finish(
        self: Box<Self>,
        cancellation: &CancellationToken,
    ) -> Result<StagedFile, ProviderError>;
}

pub trait FileSystemProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn capabilities(&self) -> Capabilities;
    fn resolve_file(
        &self,
        folder: &FolderRef,
        locator: &RelativeLocator,
        cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError>;
    fn list_page(
        &self,
        folder: &FolderRef,
        cursor: Option<&PageCursor>,
        limit: NonZeroUsize,
        cancellation: &CancellationToken,
    ) -> Result<Page<DirectoryEntry>, ProviderError>;
    fn metadata(
        &self,
        file: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<FileMetadata, ProviderError>;
    fn open_read(
        &self,
        file: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<Box<dyn ReadStream>, ProviderError>;

    fn stable_folder_id(
        &self,
        _folder: &FolderRef,
        _cancellation: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, ProviderError> {
        Ok(None)
    }

    fn read_range(
        &self,
        _file: &FileRef,
        _offset: u64,
        _buffer: &mut [u8],
        _cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError> {
        Err(ProviderError::Unsupported("range_read"))
    }

    fn begin_write(
        &self,
        _folder: &FolderRef,
        _destination: &RelativeLocator,
        _cancellation: &CancellationToken,
    ) -> Result<Box<dyn StagedWriter>, ProviderError> {
        Err(ProviderError::Unsupported("write"))
    }

    fn publish_no_replace(
        &self,
        _staged: StagedFile,
        _destination: &RelativeLocator,
        _cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        Err(ProviderError::Unsupported("publish"))
    }

    fn rename_native(
        &self,
        _source: &FileRef,
        _folder: &FolderRef,
        _destination: &RelativeLocator,
        _cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        Err(ProviderError::Unsupported("native_rename"))
    }

    fn copy_native(
        &self,
        _source: &FileRef,
        _folder: &FolderRef,
        _destination: &RelativeLocator,
        _cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        Err(ProviderError::Unsupported("native_copy"))
    }

    fn remove(
        &self,
        _file: &FileRef,
        _cancellation: &CancellationToken,
    ) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported("remove"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locator_rejects_escape_segments() {
        assert_eq!(
            RelativeLocator::new(vec!["..".into()]),
            Err(ProviderError::InvalidLocator)
        );
        assert_eq!(
            RelativeLocator::new(vec!["bad/name".into()]),
            Err(ProviderError::InvalidLocator)
        );
        assert!(RelativeLocator::new(vec!["roll".into(), "photo.ARW".into()]).is_ok());
    }

    #[test]
    fn provider_references_require_opaque_identifiers() {
        let provider = ProviderId(1);
        assert_eq!(
            FileRef::new(provider, vec![]),
            Err(ProviderError::InvalidReference)
        );
        assert_eq!(
            FolderRef::new(provider, vec![]),
            Err(ProviderError::InvalidReference)
        );
        let reference = FileRef::new(provider, b"opaque".to_vec()).unwrap();
        assert_eq!(reference.provider(), provider);
        assert_eq!(reference.opaque_id(), b"opaque");
        assert_eq!(
            PageCursor::new(vec![]),
            Err(ProviderError::InvalidReference)
        );
        assert_eq!(FileMetadata::default().version, None);
    }
}
