//! Retained local sessions of folders that are not open anywhere, for the size prompt
//! (design Section 14.4). Nothing here deletes without an explicit per-session request.

use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use turbocull_core::db::LocalDatabase;

use super::FolderSessionError;
use super::folder_lock::{self, FolderLockError};

/// Session files examined per listing; the rest wait for a later prompt.
pub const MAX_LISTED_SESSIONS: usize = 1_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedSession {
    pub state_path: PathBuf,
    /// The folder path recorded when the session was bound (for display only).
    pub folder: String,
    pub bytes: u64,
    pub modified: SystemTime,
    pub pending_sync: bool,
    pub photos: i64,
    pub decided_photos: i64,
    key: String,
    identity: Vec<u8>,
    /// Database plus log bytes; readers may touch the shared-memory file, so it is excluded.
    logged_bytes: u64,
}

impl RetainedSession {
    fn unchanged(&self, current: &Self) -> bool {
        (
            &self.state_path,
            &self.identity,
            self.pending_sync,
            self.photos,
            self.decided_photos,
            self.modified,
            self.logged_bytes,
        ) == (
            &current.state_path,
            &current.identity,
            current.pending_sync,
            current.photos,
            current.decided_photos,
            current.modified,
            current.logged_bytes,
        )
    }
}

/// Recognised session files whose folder no window or instance holds, oldest first.
/// Unrecognised files are skipped, never counted or offered for deletion.
pub fn inactive_sessions(
    local_directory: &Path,
) -> Result<Vec<RetainedSession>, FolderSessionError> {
    let entries = match fs::read_dir(local_directory.join("sessions")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(FolderSessionError::StateIo(error)),
    };
    let mut sessions = Vec::new();
    for entry in entries.take(MAX_LISTED_SESSIONS) {
        let path = entry.map_err(FolderSessionError::StateIo)?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "sqlite")
        {
            continue;
        }
        let Some(session) = describe(&path)? else {
            continue;
        };
        match folder_lock::try_lock_key(local_directory, &session.key) {
            Ok(_released) => sessions.push(session),
            Err(FolderLockError::AlreadyOwned | FolderLockError::IdentityUnavailable) => {}
            Err(FolderLockError::Io(error)) => return Err(FolderSessionError::StateIo(error)),
            Err(error) => return Err(FolderSessionError::Lock(error)),
        }
    }
    sessions.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then(a.state_path.cmp(&b.state_path))
    });
    Ok(sessions)
}

fn describe(path: &Path) -> Result<Option<RetainedSession>, FolderSessionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FolderSessionError::StateIo(error)),
    }
    let Ok(stored) = LocalDatabase::stored_session(path) else {
        return Ok(None);
    };
    let Some((key, folder)) = folder_lock::identity_parts(&stored.folder_identity) else {
        return Ok(None);
    };
    let (key, folder) = (key.to_owned(), folder);
    let mut bytes = 0;
    let mut logged_bytes = 0;
    let mut modified = SystemTime::UNIX_EPOCH;
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_os_string();
        file.push(suffix);
        match fs::symlink_metadata(PathBuf::from(file)) {
            Ok(metadata) => {
                bytes += metadata.len();
                if suffix != "-shm" {
                    logged_bytes += metadata.len();
                    modified =
                        modified.max(metadata.modified().map_err(FolderSessionError::StateIo)?);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(FolderSessionError::StateIo(error)),
        }
    }
    Ok(Some(RetainedSession {
        state_path: path.to_path_buf(),
        folder,
        bytes,
        modified,
        pending_sync: stored.pending_sync,
        photos: stored.photos,
        decided_photos: stored.decided_photos,
        key,
        identity: stored.folder_identity,
        logged_bytes,
    }))
}

/// Deletes one listed inactive session while holding its folder's lock, refusing if the
/// folder is open or the session changed since it was listed.
pub fn delete_inactive_session(
    local_directory: &Path,
    session: &RetainedSession,
) -> Result<(), FolderSessionError> {
    let sessions = local_directory.join("sessions");
    if session.state_path.parent() != Some(sessions.as_path()) {
        return Err(FolderSessionError::InvalidLocalStatePath);
    }
    let _held = folder_lock::try_lock_key(local_directory, &session.key)
        .map_err(FolderSessionError::Lock)?;
    if !describe(&session.state_path)?.is_some_and(|current| session.unchanged(&current)) {
        return Err(FolderSessionError::RetainedSessionChanged);
    }
    // Remove the log first: a stale log beside a later database of the same name must not exist.
    for suffix in ["-wal", "-shm", ""] {
        let mut file = session.state_path.as_os_str().to_os_string();
        file.push(suffix);
        match fs::remove_file(PathBuf::from(file)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound && !suffix.is_empty() => {}
            Err(error) => return Err(FolderSessionError::StateIo(error)),
        }
    }
    #[cfg(unix)]
    File::open(&sessions)
        .and_then(|directory| directory.sync_all())
        .map_err(FolderSessionError::StateIo)?;
    Ok(())
}
