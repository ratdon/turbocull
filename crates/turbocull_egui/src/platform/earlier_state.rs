//! Saved local state found at a folder's path (design Section 14.1): state of this same
//! folder resumes; state of an earlier folder that used the same path (deleted or replaced
//! since) is set aside unchanged under that folder's own key, or deleted, only after the user
//! agreed. Also discards this folder's own saved state on request.

use super::*;

const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

impl FolderSession {
    pub(super) fn local_state_exists(&self) -> Result<bool, FolderSessionError> {
        match fs::symlink_metadata(&self.state_path) {
            Ok(metadata) if metadata.is_file() => Ok(true),
            Ok(_) => Err(FolderSessionError::InvalidLocalStatePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(FolderSessionError::StateIo(error)),
        }
    }

    /// The saved state at this folder's path when it is bound to another physical folder.
    /// State without a binding, or bound to this folder, is `None`: opening binds or
    /// resumes it, and refuses unbound state that already holds decisions.
    pub(super) fn earlier_state(&self) -> Result<Option<EarlierState>, FolderSessionError> {
        let stored = LocalDatabase::stored_folder_identity(&self.state_path)
            .map_err(FolderSessionError::Database)?;
        let Some(stored) = stored.filter(|stored| !stored.is_empty()) else {
            return Ok(None);
        };
        if stored == self.lock.identity() {
            return Ok(None);
        }
        let folder = folder_lock::identity_parts(&stored)
            .map(|(_, folder)| folder)
            .unwrap_or_default();
        // Counts are shown to the user only; a database without them still names its folder.
        let session = LocalDatabase::stored_session(&self.state_path).ok();
        Ok(Some(EarlierState {
            folder,
            photos: session.as_ref().map_or(0, |session| session.photos),
            decided_photos: session.as_ref().map_or(0, |session| session.decided_photos),
            pending_sync: session.is_some_and(|session| session.pending_sync),
        }))
    }

    /// The earlier folder's lock key, held while its state file changes, so no window that
    /// has that folder open loses its database.
    fn lock_earlier_key(&self) -> Result<(String, folder_lock::KeyLock), FolderSessionError> {
        let stored = LocalDatabase::stored_folder_identity(&self.state_path)
            .map_err(FolderSessionError::Database)?
            .unwrap_or_default();
        let key = folder_lock::identity_parts(&stored)
            .map(|(key, _)| key.to_owned())
            .ok_or(FolderSessionError::Database(
                DatabaseError::InvalidFolderIdentity,
            ))?;
        match folder_lock::try_lock_key(&self.local_directory, &key) {
            Ok(lock) => Ok((key, lock)),
            Err(folder_lock::FolderLockError::AlreadyOwned) => {
                Err(FolderSessionError::EarlierStateInUse)
            }
            Err(error) => Err(FolderSessionError::Lock(error)),
        }
    }

    /// Renames the earlier folder's state, unchanged, to `<path-hash>-<its key>.sqlite`: the
    /// name [`FolderSession::open_in`] finds if that folder ever comes back. Its log is
    /// checkpointed first, so the renamed file is complete on its own.
    pub(super) fn set_aside_earlier_state(
        &self,
        durability: SqliteDurability,
    ) -> Result<(), FolderSessionError> {
        let (key, _held) = self.lock_earlier_key()?;
        let target = self
            .local_directory
            .join("sessions")
            .join(format!("{}-{key}.sqlite", self.lock.state_locator()));
        if target == self.state_path {
            return Err(FolderSessionError::EarlierStateNameTaken);
        }
        if self.local_state_in_use()? {
            LocalDatabase::open(&self.state_path, durability)
                .and_then(LocalDatabase::close)
                .map_err(FolderSessionError::Database)?;
            if self.local_state_in_use()? {
                return Err(FolderSessionError::EarlierStateInUse);
            }
        }
        rename_no_replace(&self.state_path, &target)?;
        sync_parent(&target)
    }

    /// Deletes the earlier folder's state and its SQLite side files.
    pub(super) fn delete_earlier_state(&self) -> Result<(), FolderSessionError> {
        let (_key, _held) = self.lock_earlier_key()?;
        remove_state_files(&self.state_path)
    }

    /// Ends this session and deletes this folder's saved local state, so the folder opens
    /// again from its `.turbocull.db` alone. Decisions not yet in that file are lost; the
    /// window asks first. Returns the folder path.
    pub fn discard_local_state(mut self) -> Result<PathBuf, FolderSessionError> {
        self.verify_identity()?;
        let database = self.take_database()?;
        database.close().map_err(FolderSessionError::Database)?;
        if self.local_state_in_use()? {
            return Err(FolderSessionError::LocalStateInUse);
        }
        remove_state_files(&self.state_path)?;
        Ok(self.folder().to_path_buf())
    }
}

/// Renames `from` to `to` only when `to` does not exist yet.
fn rename_no_replace(from: &Path, to: &Path) -> Result<(), FolderSessionError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => FolderSessionError::EarlierStateNameTaken,
            _ => FolderSessionError::StateIo(error),
        })?;
    // The empty placeholder is ours; the rename replaces only it.
    if let Err(error) = fs::rename(from, to) {
        if fs::symlink_metadata(to).is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
        {
            let _ = fs::remove_file(to);
        }
        return Err(FolderSessionError::StateIo(error));
    }
    Ok(())
}

fn remove_state_files(path: &Path) -> Result<(), FolderSessionError> {
    for suffix in SIDECARS {
        let mut side = path.as_os_str().to_os_string();
        side.push(suffix);
        match fs::remove_file(PathBuf::from(side)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(FolderSessionError::StateIo(error)),
        }
    }
    fs::remove_file(path).map_err(FolderSessionError::StateIo)?;
    sync_parent(path)
}

fn sync_parent(path: &Path) -> Result<(), FolderSessionError> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(FolderSessionError::StateIo)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
