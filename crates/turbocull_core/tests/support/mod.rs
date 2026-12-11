use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turbocull_core::filesystem::{
    Capabilities, DirectoryEntry, EntryRef, FileMetadata, FileRef, FileSystemProvider, FolderRef,
    Page, PageCursor, ProviderError, ProviderId, ReadStream, RelativeLocator,
};
use turbocull_core::jobs::CancellationToken;

pub struct MockProvider {
    pub folder: FolderRef,
    pub permissions_revoked: Arc<AtomicBool>,
    pub capabilities: Capabilities,
    pub report_size: bool,
    photos: Vec<(RelativeLocator, Vec<u8>)>,
}

impl MockProvider {
    pub fn new(photos: Vec<(&str, &[u8])>) -> Self {
        let id = ProviderId(1);
        Self {
            folder: FolderRef::new(id, b"folder".to_vec()).unwrap(),
            permissions_revoked: Arc::new(AtomicBool::new(false)),
            capabilities: Capabilities::default(),
            report_size: true,
            photos: photos
                .into_iter()
                .map(|(name, bytes)| {
                    (
                        RelativeLocator::new(vec![name.into()]).unwrap(),
                        bytes.to_vec(),
                    )
                })
                .collect(),
        }
    }

    pub fn revoke_permissions(&self) {
        self.permissions_revoked.store(true, Ordering::Release);
    }

    fn check(
        &self,
        provider: ProviderId,
        cancellation: &CancellationToken,
    ) -> Result<(), ProviderError> {
        if provider != self.id() {
            return Err(ProviderError::InvalidReference);
        }
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if self.permissions_revoked.load(Ordering::Acquire) {
            return Err(ProviderError::PermissionDenied);
        }
        Ok(())
    }

    fn photo(&self, file: &FileRef) -> Result<&(RelativeLocator, Vec<u8>), ProviderError> {
        let index = Self::decode_index(file.opaque_id())?
            .checked_sub(1)
            .ok_or(ProviderError::InvalidReference)?;
        self.photos
            .get(index)
            .ok_or(ProviderError::InvalidReference)
    }

    fn reference(&self, index: usize) -> FileRef {
        FileRef::new(
            self.id(),
            u64::try_from(index + 1).unwrap().to_le_bytes().to_vec(),
        )
        .unwrap()
    }

    fn decode_index(bytes: &[u8]) -> Result<usize, ProviderError> {
        let bytes: [u8; 8] = bytes
            .try_into()
            .map_err(|_| ProviderError::InvalidReference)?;
        usize::try_from(u64::from_le_bytes(bytes)).map_err(|_| ProviderError::InvalidReference)
    }
}

impl FileSystemProvider for MockProvider {
    fn id(&self) -> ProviderId {
        self.folder.provider()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn resolve_file(
        &self,
        folder: &FolderRef,
        locator: &RelativeLocator,
        cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        self.check(folder.provider(), cancellation)?;
        if folder != &self.folder {
            return Err(ProviderError::InvalidReference);
        }
        let index = self
            .photos
            .iter()
            .position(|(stored, _)| stored == locator)
            .ok_or(ProviderError::InvalidReference)?;
        Ok(self.reference(index))
    }

    fn list_page(
        &self,
        folder: &FolderRef,
        cursor: Option<&PageCursor>,
        limit: NonZeroUsize,
        cancellation: &CancellationToken,
    ) -> Result<Page<DirectoryEntry>, ProviderError> {
        self.check(folder.provider(), cancellation)?;
        if folder != &self.folder {
            return Err(ProviderError::InvalidReference);
        }
        let start = match cursor {
            Some(cursor) => Self::decode_index(cursor.opaque_id())?,
            None => 0,
        };
        if start > self.photos.len() {
            return Err(ProviderError::InvalidReference);
        }
        let end = start.saturating_add(limit.get()).min(self.photos.len());
        let entries = (start..end)
            .map(|index| {
                let locator = self.photos[index].0.clone();
                DirectoryEntry {
                    reference: EntryRef::File(self.reference(index)),
                    display_name: locator.segments()[0].clone(),
                    locator,
                }
            })
            .collect();
        let next = (end < self.photos.len())
            .then(|| PageCursor::new(u64::try_from(end).unwrap().to_le_bytes().to_vec()).unwrap());
        Ok(Page { entries, next })
    }

    fn metadata(
        &self,
        file: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<FileMetadata, ProviderError> {
        self.check(file.provider(), cancellation)?;
        let (_, bytes) = self.photo(file)?;
        Ok(FileMetadata {
            size_bytes: self.report_size.then_some(bytes.len() as u64),
            ..FileMetadata::default()
        })
    }

    fn open_read(
        &self,
        file: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<Box<dyn ReadStream>, ProviderError> {
        self.check(file.provider(), cancellation)?;
        Ok(Box::new(MockReadStream {
            contents: self.photo(file)?.1.clone(),
            position: 0,
            permissions_revoked: Arc::clone(&self.permissions_revoked),
        }))
    }

    fn read_range(
        &self,
        file: &FileRef,
        offset: u64,
        buffer: &mut [u8],
        cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError> {
        if !self.capabilities.range_read {
            return Err(ProviderError::Unsupported("range_read"));
        }
        self.check(file.provider(), cancellation)?;
        let (_, bytes) = self.photo(file)?;
        let start = usize::try_from(offset).map_err(|_| ProviderError::InvalidLocator)?;
        if start >= bytes.len() {
            return Ok(0);
        }
        let count = buffer.len().min(bytes.len() - start);
        buffer[..count].copy_from_slice(&bytes[start..start + count]);
        Ok(count)
    }
}

struct MockReadStream {
    contents: Vec<u8>,
    position: usize,
    permissions_revoked: Arc<AtomicBool>,
}

impl ReadStream for MockReadStream {
    fn read_chunk(
        &mut self,
        buffer: &mut [u8],
        cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError> {
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if self.permissions_revoked.load(Ordering::Acquire) {
            return Err(ProviderError::PermissionDenied);
        }
        let length = buffer.len().min(self.contents.len() - self.position);
        buffer[..length].copy_from_slice(&self.contents[self.position..self.position + length]);
        self.position += length;
        Ok(length)
    }
}
