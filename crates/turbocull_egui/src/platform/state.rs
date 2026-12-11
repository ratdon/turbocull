//! Local database open, portable sync and publication, decision copies, and cleanup.

use super::*;

impl FolderSession {
    pub fn open_local_database(
        &mut self,
        durability: SqliteDurability,
        access: LocalStateAccess,
    ) -> Result<(), FolderSessionError> {
        self.verify_identity()?;
        if self.has_database() {
            return Err(FolderSessionError::DatabaseAlreadyOpen);
        }
        let portable = self.inspect_portable()?;
        let path = self.local_state_path();
        let mut exists = self.local_state_exists()?;
        // Saved state of this same folder resumes; state of an earlier folder at this path is
        // only set aside or deleted after the user agreed (design Section 14.1).
        if exists && let Some(earlier) = self.earlier_state()? {
            match access {
                LocalStateAccess::Open => {
                    return Err(FolderSessionError::EarlierFolderState(earlier));
                }
                LocalStateAccess::SetAsideEarlier => self.set_aside_earlier_state(durability)?,
                LocalStateAccess::DeleteEarlier => self.delete_earlier_state()?,
            }
            exists = false;
        }
        fs::create_dir_all(path.parent().unwrap()).map_err(FolderSessionError::StateIo)?;
        let mut database =
            LocalDatabase::open(&path, durability).map_err(FolderSessionError::Database)?;
        database
            .bind_folder(&self.lock.identity())
            .map_err(FolderSessionError::Database)?;
        if portable.is_some() && !exists {
            self.state_path = path.clone();
            self.put_database(database);
            let scan = self.discover_root_arws(&CancellationToken::default(), |_| {});
            database = self.take_database()?;
            scan?;
        }
        if let Some(fingerprint) = portable {
            let merged = if exists {
                database.merge_portable(&self.portable_path())
            } else {
                database.merge_portable_after_scan(&self.portable_path())
            };
            match merged {
                Ok(_) => {}
                // Retained unfinished work is resolved first; Sync Now merges afterwards,
                // so neither database loses anything meanwhile.
                Err(DatabaseError::PortableMergeBlocked) if exists => {
                    self.portable_deferred = true;
                }
                Err(error) => return Err(FolderSessionError::Database(error)),
            }
            if self.inspect_portable()? != Some(fingerprint) {
                return Err(FolderSessionError::PortableStateChanged);
            }
        }
        self.verify_identity()?;
        self.state_path = path;
        self.put_database(database);
        self.portable_present = portable.is_some();
        self.resumed = exists;
        Ok(())
    }

    /// True when the open resumed saved state of this same folder from an earlier session.
    pub fn resumed_saved_state(&self) -> bool {
        self.resumed
    }

    /// True when this folder's database was not merged at open because unfinished local work
    /// blocked it; the next successful Sync Now merges it.
    pub fn portable_merge_deferred(&self) -> bool {
        self.portable_deferred
    }

    /// Takes over what a [`Self::job_session`] of this folder learned about the folder
    /// database, after it published or merged it in the background.
    pub fn adopt_portable_state(&mut self, other: &Self) {
        if Arc::ptr_eq(&self.lock, &other.lock) {
            self.portable_present = other.portable_present;
            self.portable_deferred = other.portable_deferred;
        }
        // The other session may have published, merged or changed decisions.
        self.forget_frame_reads();
    }

    pub fn sync_status(&self) -> Result<SyncStatus, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .sync_status()
            .map_err(FolderSessionError::Database)
    }

    pub fn sync_now(
        &mut self,
        read_only_source: bool,
        cancellation: &CancellationToken,
    ) -> Result<SyncStatus, FolderSessionError> {
        self.verify_identity()?;
        if self.direct {
            return Err(FolderSessionError::DirectMode);
        }
        if read_only_source {
            return Err(FolderSessionError::ReadOnlySource);
        }
        if self.incomplete_operations()? != 0 {
            self.recover_interrupted_operations()?;
        }
        let result = self.publish_portable(cancellation);
        if result.is_err()
            && let Some(database) = self.database.get_mut()
        {
            database
                .mark_sync_pending()
                .map_err(FolderSessionError::Database)?;
        }
        result
    }

    pub(super) fn publish_portable(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<SyncStatus, FolderSessionError> {
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        let portable_path = self.portable_path();
        let previous = self.inspect_portable()?;
        if previous.is_some() {
            self.db_mut()?
                .merge_portable(&portable_path)
                .map_err(FolderSessionError::Database)?;
            if self.inspect_portable()? != previous {
                return Err(FolderSessionError::PortableStateChanged);
            }
        }
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| FolderSessionError::Database(DatabaseError::ClockUnavailable))?
            .as_nanos();
        remove_stale_snapshots(self.folder())?;
        let staged = self.folder().join(format!(
            ".turbocull.db-{}-{unique}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
        ));
        let generation = self
            .db_mut()?
            .create_portable_snapshot_carrying(&staged, previous.map(|_| portable_path.as_path()))
            .map_err(FolderSessionError::Database)?;
        fault::reached(fault::SYNC_STAGED);

        if cancellation.is_cancelled() {
            let _ = fs::remove_file(&staged);
            return Err(FolderSessionError::SyncCancelled);
        }

        let published = (|| {
            if self.inspect_portable()? != previous {
                return Err(FolderSessionError::PortableStateChanged);
            }
            self.verify_identity()?;

            if cancellation.is_cancelled() {
                let _ = fs::remove_file(&staged);
                return Err(FolderSessionError::SyncCancelled);
            }

            if let Some(fingerprint) = previous {
                let guard = LocalDatabase::guard_portable_publication(&portable_path, fingerprint)
                    .map_err(|error| match error {
                        DatabaseError::PortableChanged => FolderSessionError::PortableStateChanged,
                        error => FolderSessionError::Database(error),
                    })?;
                #[cfg(windows)]
                let guard = {
                    let mut guard = guard;
                    guard
                        .close_for_publish()
                        .map_err(FolderSessionError::Database)?;
                    guard
                };

                if cancellation.is_cancelled() {
                    let _ = fs::remove_file(&staged);
                    guard.release().map_err(FolderSessionError::Database)?;
                    return Err(FolderSessionError::SyncCancelled);
                }

                fs::rename(&staged, &portable_path).map_err(FolderSessionError::StateIo)?;
                guard.release().map_err(FolderSessionError::Database)?;
            } else {
                transfer::publish_no_replace(&staged, self.folder(), ".turbocull.db")?;
            }

            // Published: a cancellation from here on is too late, and the result says so.
            #[cfg(unix)]
            File::open(self.folder())
                .and_then(|folder| folder.sync_all())
                .map_err(FolderSessionError::StateIo)?;

            self.db_mut()?
                .mark_published_generation(generation)
                .map_err(FolderSessionError::Database)?;
            self.portable_present = true;
            self.portable_deferred = false;
            self.sync_status()
        })();
        if fs::symlink_metadata(&staged).is_ok() {
            let _ = fs::remove_file(&staged);
        }
        published
    }

    /// Saves a standalone copy of this folder's decisions in another writable folder, for
    /// example while the photo folder is read-only. The copy gets a new, dated name and never
    /// replaces a file; this folder's own database stays pending until Sync Now succeeds.
    pub fn save_decisions_copy(&mut self, directory: &Path) -> Result<PathBuf, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() && directory.is_absolute() => {}
            _ => return Err(FolderSessionError::NotAFolder(directory.to_path_buf())),
        }
        let canonical = fs::canonicalize(directory).map_err(FolderSessionError::StateIo)?;
        if canonical == fs::canonicalize(self.folder()).map_err(FolderSessionError::StateIo)? {
            return Err(FolderSessionError::SameFolder);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| FolderSessionError::Database(DatabaseError::ClockUnavailable))?;
        let folder_name = self
            .folder()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = turbocull_core::naming::decisions_copy_name(
            &folder_name,
            i64::try_from(now.as_secs()).unwrap_or(i64::MAX),
        );
        let staged = canonical.join(format!(
            ".turbocull-copy-{}-{}-{}.tmp",
            std::process::id(),
            now.as_nanos(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
        ));
        let result = (|| {
            self.db_mut()?
                .create_portable_snapshot(&staged)
                .map_err(FolderSessionError::Database)?;
            transfer::publish_no_replace(&staged, &canonical, &name)?;
            #[cfg(unix)]
            File::open(&canonical)
                .and_then(|folder| folder.sync_all())
                .map_err(FolderSessionError::StateIo)?;
            Ok(canonical.join(&name))
        })();
        if fs::symlink_metadata(&staged).is_ok() {
            let _ = fs::remove_file(&staged);
        }
        result
    }

    /// Ends the session and removes this computer's copy of its decisions when the folder
    /// database already holds every one of them and no other connection is open (design
    /// Section 14.3). Anything else keeps the copy; nothing in the photo folder changes.
    pub fn close_and_clean_up(
        mut self,
        durability: SqliteDurability,
    ) -> Result<SessionCleanup, FolderSessionError> {
        // Closed for idleness: nothing to checkpoint unless the close may remove the file.
        // Nothing on the drive is touched then, so a drive that is gone does not block it.
        if self.database_idle_closed()
            && !self.remove_if_unused
            && !self.moved_sources.load(Ordering::SeqCst)
        {
            return Ok(SessionCleanup::ClosedInFolder);
        }
        self.wait_for_reopen_without_limit();
        self.verify_identity()?;
        let database = self.take_database()?;
        if self.direct {
            return self.close_direct(database);
        }
        let portable = self.inspect_portable()?;
        let portable_path = portable.map(|_| self.portable_path());
        if let Some(block) = database
            .cleanup_block(portable_path.as_deref())
            .map_err(FolderSessionError::Database)?
        {
            return Ok(SessionCleanup::Retained(block));
        }
        database.close().map_err(FolderSessionError::Database)?;
        // A file job's connection could have committed after that check: check again on a
        // fresh connection once no other one keeps the write-ahead log open.
        if self.local_state_in_use()? {
            return Ok(SessionCleanup::Retained(CleanupBlock::StillOpen));
        }
        let mut database = LocalDatabase::open(&self.state_path, durability)
            .map_err(FolderSessionError::Database)?;
        database
            .bind_folder(&self.lock.identity())
            .map_err(FolderSessionError::Database)?;
        let block = database
            .cleanup_block(portable_path.as_deref())
            .map_err(FolderSessionError::Database)?;
        database.close().map_err(FolderSessionError::Database)?;
        if let Some(block) = block {
            return Ok(SessionCleanup::Retained(block));
        }
        if self.local_state_in_use()? {
            return Ok(SessionCleanup::Retained(CleanupBlock::StillOpen));
        }
        self.verify_identity()?;
        if self.inspect_portable()? != portable {
            return Ok(SessionCleanup::Retained(CleanupBlock::PortableDiffers));
        }
        fs::remove_file(&self.state_path).map_err(FolderSessionError::StateIo)?;
        #[cfg(unix)]
        if let Some(parent) = self.state_path.parent() {
            File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(FolderSessionError::StateIo)?;
        }
        Ok(SessionCleanup::Removed)
    }

    pub(super) fn local_state_in_use(&self) -> Result<bool, FolderSessionError> {
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut path = self.state_path.as_os_str().to_os_string();
            path.push(suffix);
            match fs::symlink_metadata(PathBuf::from(path)) {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(FolderSessionError::StateIo(error)),
            }
        }
        Ok(false)
    }

    /// Merges decisions from a TurboCull database file the user chose. Only photos whose
    /// matching key equals a present, verified photo in this folder merge (newer edit wins);
    /// the file itself is only read.
    pub fn merge_decisions_file(&mut self, path: &Path) -> Result<usize, FolderSessionError> {
        self.verify_identity()?;
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() && path.is_absolute() => {}
            _ => return Err(FolderSessionError::NotAFolder(path.to_path_buf())),
        }
        if fs::canonicalize(path).map_err(FolderSessionError::StateIo)?
            == fs::canonicalize(self.portable_path()).unwrap_or_default()
        {
            return Err(FolderSessionError::SameFolder);
        }
        let mut journal = path.as_os_str().to_os_string();
        journal.push("-wal");
        if fs::symlink_metadata(PathBuf::from(journal)).is_ok() {
            return Err(FolderSessionError::PortableDatabaseBusy);
        }
        self.db_mut()?
            .merge_external_portable(path)
            .map_err(|error| match error {
                DatabaseError::PortableIdentityUncertain => FolderSessionError::NoMatchingPhotos,
                error => FolderSessionError::Database(error),
            })
    }
}
