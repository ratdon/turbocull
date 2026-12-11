use std::collections::HashMap;
use std::fs::{self, File, Metadata, ReadDir};
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::filesystem::{
    Capabilities, DirectoryEntry, EntryRef, FileMetadata, FileRef, FileSystemProvider, FolderRef,
    Page, PageCursor, ProviderError, ProviderId, ReadStream, RelativeLocator,
};
use turbocull_core::jobs::{
    BackgroundRead, CancellationToken, ForegroundRead, ReadClass, ReadThrottle,
};

use super::folder_lock::{FolderLock, FolderLockError};

static NEXT_PROVIDER: AtomicU64 = AtomicU64::new(1);
static NEXT_LISTING: AtomicU64 = AtomicU64::new(1);
const MAX_ACTIVE_LISTINGS: usize = 64;

struct Listing {
    entries: ReadDir,
    pending: Option<fs::DirEntry>,
    next_cursor: Option<PageCursor>,
    identity: u64,
    page_number: u64,
}

pub struct NativeProvider<'a> {
    lock: &'a FolderLock,
    root: FolderRef,
    listings: Mutex<HashMap<FolderRef, Listing>>,
    /// Which lane this provider's reads belong to (design Section 2.1). A scan, conversion,
    /// transfer or review read is background work; only the visible photo's own read is not.
    class: ReadClass,
}

impl<'a> NativeProvider<'a> {
    /// A provider whose reads are background work: a scan, a conversion, a transfer or a
    /// changed-key candidate. They throttle against the folder's foreground reads.
    pub(super) fn new(lock: &'a FolderLock) -> Self {
        Self::with_class(lock, ReadClass::Background)
    }

    pub(super) fn with_class(lock: &'a FolderLock, class: ReadClass) -> Self {
        let provider = ProviderId(NEXT_PROVIDER.fetch_add(1, Ordering::Relaxed));
        Self {
            lock,
            root: FolderRef::new(provider, b"root".to_vec()).unwrap(),
            listings: Mutex::new(HashMap::new()),
            class,
        }
    }

    fn reads(&self) -> ReadThrottle {
        self.lock.reads()
    }

    pub fn root(&self) -> FolderRef {
        self.root.clone()
    }

    pub(super) fn file_present(
        &self,
        locator: &RelativeLocator,
        cancellation: &CancellationToken,
    ) -> Result<bool, ProviderError> {
        self.check(cancellation)?;
        let segments = locator.segments();
        let Some(directory) = self.checked_directory(&segments[..segments.len() - 1])? else {
            self.check(cancellation)?;
            return Ok(false);
        };
        let present = match fs::symlink_metadata(directory.join(segments.last().unwrap())) {
            Ok(metadata) if is_link(&metadata) => {
                return Err(ProviderError::Partial("photo is a link".into()));
            }
            Ok(metadata) if metadata.is_file() => true,
            Ok(_) => return Err(ProviderError::Partial("photo is not a regular file".into())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error(error)),
        };
        self.check(cancellation)?;
        Ok(present)
    }

    fn check(&self, cancellation: &CancellationToken) -> Result<(), ProviderError> {
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        self.lock.verify_identity().map_err(|error| match error {
            FolderLockError::IdentityChanged | FolderLockError::IdentityUnavailable => {
                ProviderError::Partial("folder identity changed or unavailable".into())
            }
            FolderLockError::Io(error) => ProviderError::Io(error.to_string()),
            FolderLockError::AlreadyOwned => ProviderError::InvalidReference,
        })
    }

    fn folder_segments(&self, folder: &FolderRef) -> Result<Vec<String>, ProviderError> {
        if folder == &self.root {
            return Ok(Vec::new());
        }
        if folder.provider() != self.id() {
            return Err(ProviderError::InvalidReference);
        }
        let path = folder
            .opaque_id()
            .strip_prefix(&[0])
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or(ProviderError::InvalidReference)?;
        RelativeLocator::new(path.split('/').map(str::to_owned).collect())
            .map(|locator| locator.segments().to_vec())
            .map_err(|_| ProviderError::InvalidReference)
    }

    fn checked_directory(&self, segments: &[String]) -> Result<Option<PathBuf>, ProviderError> {
        let mut path = self.lock.folder().to_owned();
        for segment in segments {
            path.push(segment);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if is_link(&metadata) => {
                    return Err(ProviderError::Partial("folder is a link".into()));
                }
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => return Err(ProviderError::Partial("folder is not a directory".into())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error(error)),
            }
        }
        Ok(Some(path))
    }

    fn file_reference(
        &self,
        locator: &RelativeLocator,
        path: &Path,
        metadata: &Metadata,
    ) -> Result<FileRef, ProviderError> {
        let mut reference = locator.segments().join("/").into_bytes();
        reference.push(0);
        reference.extend(file_version(path, metadata)?);
        FileRef::new(self.id(), reference)
    }

    fn directory_entry(
        &self,
        entry: fs::DirEntry,
        parent: &[String],
    ) -> Result<DirectoryEntry, ProviderError> {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| ProviderError::Partial("non-UTF-8 filename".into()))?;
        let mut segments = parent.to_vec();
        segments.push(name.clone());
        let locator = RelativeLocator::new(segments)?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
        if is_link(&metadata) {
            return Err(ProviderError::Partial("unsupported directory entry".into()));
        }
        let reference = if metadata.is_file() {
            EntryRef::File(self.file_reference(&locator, &path, &metadata)?)
        } else if metadata.is_dir() {
            let mut reference = vec![0];
            reference.extend(locator.segments().join("/").as_bytes());
            EntryRef::Folder(FolderRef::new(self.id(), reference)?)
        } else {
            return Err(ProviderError::Partial("unsupported directory entry".into()));
        };
        Ok(DirectoryEntry {
            reference,
            locator,
            display_name: name,
        })
    }

    fn read_page(
        &self,
        listing: &mut Listing,
        parent: &[String],
        limit: usize,
        cancellation: &CancellationToken,
    ) -> Result<Page<DirectoryEntry>, ProviderError> {
        let mut entries = Vec::with_capacity(limit);
        while entries.len() < limit {
            if cancellation.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let entry = match listing.pending.take() {
                Some(entry) => Some(entry),
                None => listing.entries.next().transpose().map_err(io_error)?,
            };
            let Some(entry) = entry else { break };
            entries.push(self.directory_entry(entry, parent)?);
        }
        listing.pending = listing.entries.next().transpose().map_err(io_error)?;
        let next = if listing.pending.is_some() {
            listing.page_number += 1;
            let mut cursor = Vec::with_capacity(16);
            cursor.extend(listing.identity.to_le_bytes());
            cursor.extend(listing.page_number.to_le_bytes());
            Some(PageCursor::new(cursor)?)
        } else {
            None
        };
        listing.next_cursor = next.clone();
        Ok(Page { entries, next })
    }

    fn checked_file(
        &self,
        reference: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<(File, Metadata, PathBuf), ProviderError> {
        if reference.provider() != self.id() {
            return Err(ProviderError::InvalidReference);
        }
        self.check(cancellation)?;
        let bytes = reference.opaque_id();
        let separator = bytes
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(ProviderError::InvalidReference)?;
        let name = std::str::from_utf8(&bytes[..separator])
            .map_err(|_| ProviderError::InvalidReference)?;
        let locator = RelativeLocator::new(name.split('/').map(str::to_owned).collect())?;
        let segments = locator.segments();
        let directory = self
            .checked_directory(&segments[..segments.len() - 1])?
            .ok_or(ProviderError::InvalidReference)?;
        let path = directory.join(segments.last().unwrap());
        let path_metadata = fs::symlink_metadata(&path).map_err(io_error)?;
        if is_link(&path_metadata) || !path_metadata.is_file() {
            return Err(ProviderError::InvalidReference);
        }
        let file = File::open(&path).map_err(io_error)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() || bytes[separator + 1..] != file_version(&path, &metadata)? {
            return Err(ProviderError::InvalidReference);
        }
        self.check(cancellation)?;
        Ok((file, metadata, path))
    }
}

impl FileSystemProvider for NativeProvider<'_> {
    fn id(&self) -> ProviderId {
        self.root.provider()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            stable_folder_id: true,
            seek: true,
            ..Capabilities::default()
        }
    }

    fn resolve_file(
        &self,
        folder: &FolderRef,
        locator: &RelativeLocator,
        cancellation: &CancellationToken,
    ) -> Result<FileRef, ProviderError> {
        self.check(cancellation)?;
        let prefix = self.folder_segments(folder)?;
        let segments = locator.segments();
        if segments.len() <= prefix.len() || !segments.starts_with(&prefix) {
            return Err(ProviderError::InvalidLocator);
        }
        let directory = self
            .checked_directory(&segments[..segments.len() - 1])?
            .ok_or(ProviderError::InvalidReference)?;
        let path = directory.join(segments.last().unwrap());
        let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
        if is_link(&metadata) || !metadata.is_file() {
            return Err(ProviderError::InvalidReference);
        }
        let reference = self.file_reference(locator, &path, &metadata)?;
        self.check(cancellation)?;
        Ok(reference)
    }

    fn list_page(
        &self,
        folder: &FolderRef,
        cursor: Option<&PageCursor>,
        limit: NonZeroUsize,
        cancellation: &CancellationToken,
    ) -> Result<Page<DirectoryEntry>, ProviderError> {
        self.check(cancellation)?;
        let segments = self.folder_segments(folder)?;
        let directory = self
            .checked_directory(&segments)?
            .ok_or_else(|| ProviderError::Io("folder not found".into()))?;
        let mut listings = self
            .listings
            .lock()
            .map_err(|_| ProviderError::Partial("directory listing unavailable".into()))?;
        if cursor.is_none() {
            if listings.len() >= MAX_ACTIVE_LISTINGS && !listings.contains_key(folder) {
                return Err(ProviderError::Partial("too many folder listings".into()));
            }
            listings.insert(
                folder.clone(),
                Listing {
                    entries: fs::read_dir(directory).map_err(io_error)?,
                    pending: None,
                    next_cursor: None,
                    identity: NEXT_LISTING.fetch_add(1, Ordering::Relaxed),
                    page_number: 0,
                },
            );
        }
        let active = listings
            .get_mut(folder)
            .ok_or(ProviderError::InvalidReference)?;
        if active.next_cursor.as_ref() != cursor {
            return Err(ProviderError::InvalidReference);
        }
        let result = self
            .read_page(active, &segments, limit.get().min(128), cancellation)
            .and_then(|page| self.check(cancellation).map(|()| page));
        if result.as_ref().map_or(true, |page| page.next.is_none()) {
            listings.remove(folder);
        }
        result
    }

    fn metadata(
        &self,
        reference: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<FileMetadata, ProviderError> {
        let (_, metadata, path) = self.checked_file(reference, cancellation)?;
        Ok(FileMetadata {
            size_bytes: Some(metadata.len()),
            modified: metadata.modified().ok(),
            version: Some(file_version(&path, &metadata)?),
        })
    }

    fn open_read(
        &self,
        reference: &FileRef,
        cancellation: &CancellationToken,
    ) -> Result<Box<dyn ReadStream>, ProviderError> {
        let (file, _, _) = self.checked_file(reference, cancellation)?;
        Ok(Box::new(NativeReadStream {
            file,
            reads: self.reads(),
            class: self.class,
            background: None,
        }))
    }

    fn stable_folder_id(
        &self,
        folder: &FolderRef,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, ProviderError> {
        if folder != &self.root {
            return Err(ProviderError::Unsupported("nested stable folder ID"));
        }
        self.check(cancellation)?;
        Ok(Some(self.lock.identity()))
    }
}

/// A native file read. A foreground read holds the folder's device for the length of each
/// chunk it is actually reading, so a background read on the same device waits its turn
/// instead of queueing behind it (design Section 2.1). The wait is per turn, not per chunk.
struct NativeReadStream {
    file: File,
    reads: ReadThrottle,
    class: ReadClass,
    /// This stream's background turn, opened on its first chunk.
    background: Option<BackgroundRead>,
}

impl NativeReadStream {
    /// Waits for the device when this stream is background work, and takes the device when it
    /// is the foreground read.
    fn take_turn(
        &mut self,
        bytes: usize,
        cancellation: &CancellationToken,
    ) -> Option<ForegroundRead> {
        match self.class {
            ReadClass::Foreground => Some(self.reads.foreground_read()),
            ReadClass::Background => {
                let background = self
                    .background
                    .get_or_insert_with(|| self.reads.background_read());
                background.wait_before_read(bytes, cancellation);
                None
            }
        }
    }
}

impl ReadStream for NativeReadStream {
    fn read_chunk(
        &mut self,
        buffer: &mut [u8],
        cancellation: &CancellationToken,
    ) -> Result<usize, ProviderError> {
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let _foreground = self.take_turn(buffer.len(), cancellation);
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let length = self.file.read(buffer).map_err(io_error)?;
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        Ok(length)
    }

    fn seek_to(
        &mut self,
        offset: u64,
        cancellation: &CancellationToken,
    ) -> Result<(), ProviderError> {
        if cancellation.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        self.file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
        Ok(())
    }
}

fn io_error(error: std::io::Error) -> ProviderError {
    ProviderError::Io(error.to_string())
}

pub(super) fn is_link(metadata: &Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn file_version(path: &Path, metadata: &Metadata) -> Result<Vec<u8>, ProviderError> {
    #[cfg(unix)]
    {
        let _ = path;
        use std::os::unix::fs::MetadataExt;

        let mut version = Vec::with_capacity(7 * 8);
        version.extend(metadata.dev().to_le_bytes());
        version.extend(metadata.ino().to_le_bytes());
        version.extend(metadata.len().to_le_bytes());
        version.extend(metadata.mtime().to_le_bytes());
        version.extend(metadata.mtime_nsec().to_le_bytes());
        version.extend(metadata.ctime().to_le_bytes());
        version.extend(metadata.ctime_nsec().to_le_bytes());
        Ok(version)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
        };

        // The stable metadata API exposes no file index, so read the volume serial and file
        // index from a handle opened for attributes only; no file bytes are readable through it.
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .map_err(io_error)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io_error(std::io::Error::last_os_error()));
        }
        let volume = info.dwVolumeSerialNumber;
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        if volume == 0 || index == 0 {
            return Err(ProviderError::Unsupported("file identity"));
        }
        let mut version = Vec::with_capacity(4 + 8 * 4);
        version.extend(volume.to_le_bytes());
        version.extend(index.to_le_bytes());
        version.extend(metadata.file_size().to_le_bytes());
        version.extend(metadata.last_write_time().to_le_bytes());
        version.extend(metadata.creation_time().to_le_bytes());
        Ok(version)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = metadata;
        let _ = path;
        Err(ProviderError::Unsupported("file identity"))
    }
}

/// Whether a [`file_version`] is strong enough to skip a scan's metadata read when it equals
/// the stored version exactly (owner decision 2026-11-24 (b)). Windows also needs a non-zero
/// creation time: a copied-in replacement keeps the write time but gets a new creation time.
pub(crate) fn version_proves_unchanged(version: &[u8]) -> bool {
    #[cfg(windows)]
    {
        version.len() == 36 && version[28..].iter().any(|byte| *byte != 0)
    }
    #[cfg(unix)]
    {
        version.len() == 56
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = version;
        false
    }
}

/// Whether two [`file_version`]s of a file that TurboCull renamed in place show unchanged
/// contents. The parts a rename may change are left out (owner decision 2026-11-19):
/// on Windows the file index (on FAT and exFAT it is the directory-entry position, which
/// moves when the new name is longer); on Unix the ctime. Windows also needs a non-zero
/// creation time, because a copy gets a new one; this is not a general identity test.
pub(crate) fn same_renamed_contents(before: &[u8], after: &[u8]) -> bool {
    if before.len() != after.len() {
        return false;
    }
    #[cfg(windows)]
    {
        // volume (4), index (8), size (8), write time (8), creation time (8)
        before.len() == 36
            && before[..4] == after[..4]
            && before[12..] == after[12..]
            && before[28..].iter().any(|byte| *byte != 0)
    }
    #[cfg(unix)]
    {
        // dev, ino, size, mtime, mtime_nsec (8 each), then ctime and ctime_nsec
        before.len() == 56 && before[..40] == after[..40]
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(test)]
mod version_tests {
    use super::same_renamed_contents;
    #[cfg(windows)]
    use super::version_proves_unchanged;

    #[cfg(windows)]
    fn version(index: u64, size: u64, written: u64, created: u64) -> Vec<u8> {
        let mut version = 0x8e99_1b19_u32.to_le_bytes().to_vec();
        for part in [index, size, written, created] {
            version.extend(part.to_le_bytes());
        }
        version
    }

    #[cfg(windows)]
    #[test]
    fn a_rename_may_change_only_the_file_index() {
        let before = version(0xf1_570a_60a0, 100, 7, 9);
        assert!(same_renamed_contents(
            &before,
            &version(0xf1_570a_6200, 100, 7, 9)
        ));
        assert!(!same_renamed_contents(
            &before,
            &version(0xf1_570a_6200, 101, 7, 9)
        ));
        assert!(!same_renamed_contents(
            &before,
            &version(0xf1_570a_6200, 100, 8, 9)
        ));
        assert!(!same_renamed_contents(
            &before,
            &version(0xf1_570a_6200, 100, 7, 10)
        ));
        let mut other_volume = before.clone();
        other_volume[0] ^= 1;
        assert!(!same_renamed_contents(&before, &other_volume));
        let no_creation_time = version(1, 100, 7, 0);
        assert!(!same_renamed_contents(
            &no_creation_time,
            &version(2, 100, 7, 0)
        ));
        assert!(!same_renamed_contents(&before, &before[..35]));
    }

    #[cfg(windows)]
    #[test]
    fn a_scan_skips_its_read_only_for_a_version_with_a_creation_time() {
        assert!(version_proves_unchanged(&version(1, 100, 7, 9)));
        assert!(!version_proves_unchanged(&version(1, 100, 7, 0)));
        assert!(!version_proves_unchanged(&version(1, 100, 7, 9)[..35]));
    }

    #[cfg(unix)]
    #[test]
    fn a_rename_may_change_only_the_ctime() {
        let before: Vec<u8> = (0..56).collect();
        let mut after = before.clone();
        after[48] ^= 1;
        assert!(same_renamed_contents(&before, &after));
        after[39] ^= 1;
        assert!(!same_renamed_contents(&before, &after));
    }
}
