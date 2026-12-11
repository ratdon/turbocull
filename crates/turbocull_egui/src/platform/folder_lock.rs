use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use turbocull_core::jobs::ReadThrottle;

#[derive(Debug)]
pub enum FolderLockError {
    Io(io::Error),
    IdentityUnavailable,
    IdentityChanged,
    AlreadyOwned,
}

pub struct FolderLock {
    file: File,
    folder: PathBuf,
    key: String,
    /// This folder's foreground reads. Every session and job under the same lock reads the
    /// same device through it, so a background read throttles against the reads the visible
    /// photo is waiting for (design Section 2.1).
    reads: ReadThrottle,
}

// A lock belongs to the open file description, which a concurrently spawned child process
// may share for a moment; closing our handle alone would not release it then.
impl Drop for FolderLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl FolderLock {
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Reads in flight on this folder's device, for the read throttle every lane and job
    /// under this lock shares.
    pub fn reads(&self) -> ReadThrottle {
        self.reads.clone()
    }

    pub fn verify_identity(&self) -> Result<(), FolderLockError> {
        let metadata = match fs::metadata(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(FolderLockError::IdentityChanged);
            }
            result => result.map_err(FolderLockError::Io)?,
        };
        if !metadata.is_dir() || folder_key(&self.folder, &metadata)? != self.key {
            return Err(FolderLockError::IdentityChanged);
        }
        Ok(())
    }

    pub fn identity(&self) -> Vec<u8> {
        let mut identity = self.key.as_bytes().to_vec();
        identity.push(0);
        identity.extend_from_slice(self.folder.as_os_str().as_encoded_bytes());
        identity
    }

    pub fn state_locator(&self) -> String {
        let hash = self
            .folder
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            });
        format!("{hash:016x}")
    }

    pub(super) fn media_state_locator(&self) -> String {
        format!("{}-{}", self.state_locator(), self.key)
    }
}

pub fn try_lock_folder(
    folder: &Path,
    local_directory: &Path,
) -> Result<FolderLock, FolderLockError> {
    let canonical = folder.canonicalize().map_err(FolderLockError::Io)?;
    let metadata = fs::metadata(&canonical).map_err(FolderLockError::Io)?;
    if !metadata.is_dir() {
        return Err(FolderLockError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "folder lock requires a directory",
        )));
    }
    let key = folder_key(&canonical, &metadata)?;
    fs::create_dir_all(local_directory).map_err(FolderLockError::Io)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(local_directory.join(format!("{key}.lock")))
        .map_err(FolderLockError::Io)?;
    match file.try_lock() {
        Ok(()) => {
            let lock = FolderLock {
                file,
                folder: canonical,
                key,
                reads: ReadThrottle::default(),
            };
            lock.verify_identity()?;
            Ok(lock)
        }
        Err(TryLockError::WouldBlock) => Err(FolderLockError::AlreadyOwned),
        Err(TryLockError::Error(error)) => Err(FolderLockError::Io(error)),
    }
}

/// Holds a folder's lock file by its stored key, for folders that may be offline, so a
/// retained session can be checked or removed while no window can open that folder.
pub struct KeyLock {
    file: File,
}

impl Drop for KeyLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn try_lock_key(local_directory: &Path, key: &str) -> Result<KeyLock, FolderLockError> {
    // The key comes from a stored database; never let it name another path.
    if key.is_empty()
        || key.len() > 64
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return Err(FolderLockError::IdentityUnavailable);
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(local_directory.join(format!("{key}.lock")))
        .map_err(FolderLockError::Io)?;
    match file.try_lock() {
        Ok(()) => Ok(KeyLock { file }),
        Err(TryLockError::WouldBlock) => Err(FolderLockError::AlreadyOwned),
        Err(TryLockError::Error(error)) => Err(FolderLockError::Io(error)),
    }
}

/// The lock key and display path recorded in a session's folder identity.
pub fn identity_parts(identity: &[u8]) -> Option<(&str, String)> {
    let separator = identity.iter().position(|byte| *byte == 0)?;
    let key = std::str::from_utf8(&identity[..separator]).ok()?;
    Some((
        key,
        String::from_utf8_lossy(&identity[separator + 1..]).into_owned(),
    ))
}

#[cfg(unix)]
pub(super) fn folder_key(
    _canonical: &Path,
    metadata: &Metadata,
) -> Result<String, FolderLockError> {
    use std::os::unix::fs::MetadataExt;

    if metadata.dev() == 0 || metadata.ino() == 0 {
        return Err(FolderLockError::IdentityUnavailable);
    }
    Ok(format!("{:x}-{:x}", metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
pub(super) fn folder_key(
    canonical: &Path,
    _metadata: &Metadata,
) -> Result<String, FolderLockError> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    };

    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(canonical)
        .map_err(FolderLockError::Io)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut info) } == 0 {
        return Err(FolderLockError::Io(io::Error::last_os_error()));
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    // `canonical` is `\\?\F:\` for a volume root, which has no parent.
    windows_key(
        info.dwVolumeSerialNumber,
        index,
        canonical.parent().is_none(),
    )
}

/// A FAT32 or exFAT volume root reports file index 0 (it has no directory entry), so a
/// volume root is identified by its volume serial alone (owner decision 2026-11-19). Any
/// other zero index or serial is refused.
#[cfg(any(windows, test))]
fn windows_key(volume: u32, index: u64, volume_root: bool) -> Result<String, FolderLockError> {
    if volume == 0 || (index == 0 && !volume_root) {
        return Err(FolderLockError::IdentityUnavailable);
    }
    Ok(format!("{volume:x}-{index:x}"))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn folder_key(
    _canonical: &Path,
    _metadata: &Metadata,
) -> Result<String, FolderLockError> {
    Err(FolderLockError::IdentityUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "turbocull-lock-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn locks_folder_aliases_independently_and_releases_on_drop() {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let second = root.0.join("other");
        let locks = root.0.join("local");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&second).unwrap();

        let owner = try_lock_folder(&folder, &locks).unwrap();
        let identity = owner.identity();
        let state_locator = owner.state_locator();
        assert!(matches!(
            try_lock_folder(&folder.join("."), &locks),
            Err(FolderLockError::AlreadyOwned)
        ));
        let other_owner = try_lock_folder(&second, &locks).unwrap();
        #[cfg(unix)]
        {
            let alias = root.0.join("alias");
            std::os::unix::fs::symlink(&folder, &alias).unwrap();
            assert!(matches!(
                try_lock_folder(&alias, &locks),
                Err(FolderLockError::AlreadyOwned)
            ));
        }
        drop(owner);
        let reopened = try_lock_folder(&folder, &locks).unwrap();
        assert_eq!(reopened.identity(), identity);
        assert_eq!(reopened.state_locator(), state_locator);
        drop(other_owner);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn a_stored_key_locks_the_same_file_and_never_names_another_path() {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let locks = root.0.join("local");
        fs::create_dir(&folder).unwrap();
        let owner = try_lock_folder(&folder, &locks).unwrap();
        let identity = owner.identity();
        let (key, path) = identity_parts(&identity).unwrap();
        assert_eq!(path, owner.folder().to_string_lossy());
        assert!(matches!(
            try_lock_key(&locks, key),
            Err(FolderLockError::AlreadyOwned)
        ));
        drop(owner);
        let held = try_lock_key(&locks, key).unwrap();
        assert!(matches!(
            try_lock_folder(&folder, &locks),
            Err(FolderLockError::AlreadyOwned)
        ));
        drop(held);
        for key in ["", "../escape", "a/b", "ab.lock", &"f".repeat(65)] {
            assert!(matches!(
                try_lock_key(&locks, key),
                Err(FolderLockError::IdentityUnavailable)
            ));
        }
        assert!(identity_parts(b"no-separator").is_none());
        assert_eq!(fs::read_dir(&locks).unwrap().count(), 1);
    }

    #[test]
    fn dropping_a_lock_releases_it_even_while_a_duplicate_descriptor_survives() {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let locks = root.0.join("local");
        fs::create_dir(&folder).unwrap();
        let owner = try_lock_folder(&folder, &locks).unwrap();
        let key = identity_parts(&owner.identity()).unwrap().0.to_owned();
        // As if a process spawned at this moment inherited the descriptor.
        let inherited = owner.file.try_clone().unwrap();
        drop(owner);
        let reopened = try_lock_folder(&folder, &locks).unwrap();
        drop(reopened);
        let held = try_lock_key(&locks, &key).unwrap();
        let inherited_key = held.file.try_clone().unwrap();
        drop(held);
        try_lock_key(&locks, &key).unwrap();
        drop((inherited, inherited_key));
    }

    #[test]
    fn only_a_volume_root_may_have_file_index_zero() {
        assert_eq!(windows_key(0x8e99_1b19, 0, true).unwrap(), "8e991b19-0");
        assert_eq!(
            windows_key(0x8e99_1b19, 0x1d1b_7f20, false).unwrap(),
            "8e991b19-1d1b7f20"
        );
        assert!(matches!(
            windows_key(0x8e99_1b19, 0, false),
            Err(FolderLockError::IdentityUnavailable)
        ));
        assert!(matches!(
            windows_key(0, 5, true),
            Err(FolderLockError::IdentityUnavailable)
        ));
    }

    #[test]
    fn replacing_locked_folder_invalidates_ownership() {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let moved = root.0.join("moved");
        fs::create_dir(&folder).unwrap();
        let owner = try_lock_folder(&folder, &root.0.join("local")).unwrap();
        assert!(owner.verify_identity().is_ok());

        fs::rename(&folder, &moved).unwrap();
        assert!(matches!(
            owner.verify_identity(),
            Err(FolderLockError::IdentityChanged)
        ));
        fs::create_dir(&folder).unwrap();
        assert!(matches!(
            owner.verify_identity(),
            Err(FolderLockError::IdentityChanged)
        ));
    }
}
