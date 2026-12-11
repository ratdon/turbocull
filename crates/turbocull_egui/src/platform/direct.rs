//! Storage-mode choice at folder open (design Section 14.0). A writable folder opens in
//! direct mode: its `.turbocull.db` is the working database, and this computer keeps only a
//! small control store (binding and operation journals). A folder that refuses the database
//! opens in local-copy mode, as does every folder while **Read-only source folder** is on.

use turbocull_core::db::DirectOpenError;

use super::*;

impl FolderSession {
    /// Opens this folder's working database in the mode the settings and the folder allow.
    /// `read_only_source` selects local-copy mode. Otherwise direct mode is tried; a folder
    /// that cannot be written falls back to local-copy mode
    /// ([`Self::folder_not_writable`]). Saved local decisions of this same folder that are
    /// not in `.turbocull.db` yet are never left behind silently: the open is refused with
    /// [`FolderSessionError::UnpublishedLocalCopy`] and nothing changes.
    pub fn open_database(
        &mut self,
        durability: SqliteDurability,
        access: LocalStateAccess,
        read_only_source: bool,
    ) -> Result<(), FolderSessionError> {
        if read_only_source {
            return self.open_local_database(durability, access);
        }
        self.verify_identity()?;
        if self.has_database() {
            return Err(FolderSessionError::DatabaseAlreadyOpen);
        }
        if let Some(local) = self.unpublished_local_copy()? {
            return Err(FolderSessionError::UnpublishedLocalCopy(local));
        }
        let control = self.control_store_path();
        fs::create_dir_all(control.parent().unwrap()).map_err(FolderSessionError::StateIo)?;
        match LocalDatabase::open_direct(
            &self.portable_path(),
            &control,
            &self.lock.identity(),
            durability,
        ) {
            Ok(database) => {
                if let Err(error) = self.verify_identity() {
                    let _ = database.close();
                    return Err(error);
                }
                self.put_database(database);
                self.direct = true;
                self.portable_present = true;
                Ok(())
            }
            Err(DirectOpenError::NotWritable(_)) => {
                self.open_local_database(durability, access)?;
                self.not_writable = true;
                Ok(())
            }
            Err(DirectOpenError::Unrecognized(error)) => {
                Err(FolderSessionError::FolderDatabaseUnrecognized(error))
            }
            Err(DirectOpenError::Failed(error)) => Err(FolderSessionError::Database(error)),
        }
    }

    /// Opens a copy/move destination (design Section 10.3, "Destination decisions in direct
    /// mode"): a writable folder works in its own `.turbocull.db`, created when missing, with
    /// no OS-local decision copy; the state of an earlier folder at this path is kept
    /// unchanged and not used. A folder that refuses the database uses the local-copy path,
    /// where `access` answers the earlier-state question. Unpublished local decisions of this
    /// same folder refuse the job with
    /// [`FolderSessionError::DestinationUnpublishedLocalCopy`]. A database this call created
    /// is removed again at close when the job wrote no record to it.
    pub(super) fn open_transfer_destination(
        &mut self,
        durability: SqliteDurability,
        access: LocalStateAccess,
    ) -> Result<(), FolderSessionError> {
        let existed = fs::symlink_metadata(self.portable_path()).is_ok();
        match self.open_database(durability, access, false) {
            Ok(()) => {
                self.remove_if_unused = self.direct && !existed;
                Ok(())
            }
            Err(FolderSessionError::UnpublishedLocalCopy(local)) => {
                Err(FolderSessionError::DestinationUnpublishedLocalCopy(local))
            }
            Err(error) => Err(error),
        }
    }

    /// True when `.turbocull.db` in the folder is the working database.
    pub fn is_direct(&self) -> bool {
        self.direct
    }

    /// True when direct mode was wanted but the folder refused the database, so this session
    /// keeps decisions on this computer until Sync Now.
    pub fn folder_not_writable(&self) -> bool {
        self.not_writable
    }

    /// The OS-local control store of this physical folder: beside the session states, keyed
    /// by path and folder key, so a replaced folder at the same path never shares it.
    pub fn control_store_path(&self) -> PathBuf {
        self.local_directory
            .join("control")
            .join(format!("{}.sqlite", self.lock.media_state_locator()))
    }

    /// Opens another connection to the direct-mode folder database for a background job.
    pub(super) fn open_direct_connection(
        &self,
        durability: SqliteDurability,
    ) -> Result<LocalDatabase, FolderSessionError> {
        LocalDatabase::open_direct(
            &self.portable_path(),
            &self.control_store_path(),
            &self.lock.identity(),
            durability,
        )
        .map_err(|error| FolderSessionError::Database(error.into_database_error()))
    }

    /// Direct mode: a move (or its recovery) retired source records in this folder. Shared
    /// with the viewer's session, so its close may remove an emptied folder database.
    pub(super) fn note_moved_sources(&self) {
        self.moved_sources.store(true, Ordering::SeqCst);
    }

    /// Direct mode: true when the folder database still holds a decision or unfinished work
    /// (the same check as a local copy's cleanup without a folder database).
    pub(super) fn direct_holds_decisions(&self) -> Result<bool, FolderSessionError> {
        Ok(self
            .db()?
            .cleanup_block(None)
            .map_err(FolderSessionError::Database)?
            .is_some())
    }

    /// Direct-mode close (design Sections 10.3 and 14.0). The folder database is
    /// checkpointed and closed. After a move removed sources in this session, a folder
    /// database with no decision left is then removed; a copy/move destination database this
    /// job created is removed when it holds no record at all and no journal is open. Removal
    /// happens only when no other connection is open, a fresh read of the closed file
    /// confirms that nothing would be lost, and the file is still the one that was checked.
    /// Otherwise the file stays.
    pub(super) fn close_direct(
        self,
        database: LocalDatabase,
    ) -> Result<SessionCleanup, FolderSessionError> {
        // A failed check keeps the file; the close still runs.
        let after_move = self.moved_sources.load(Ordering::SeqCst)
            && matches!(database.cleanup_block(None), Ok(None));
        let unused = self.remove_if_unused
            && matches!(database.incomplete_operation_ids(), Ok(ids) if ids.is_empty());
        database.close().map_err(FolderSessionError::Database)?;
        if !after_move && !unused {
            return Ok(SessionCleanup::ClosedInFolder);
        }
        // Refuses while a `-wal`, `-shm` or `-journal` file shows another connection.
        let fingerprint = match self.inspect_portable() {
            Ok(Some(fingerprint)) => fingerprint,
            Ok(None) | Err(FolderSessionError::PortableDatabaseBusy) => {
                return Ok(SessionCleanup::ClosedInFolder);
            }
            Err(error) => return Err(error),
        };
        let path = self.portable_path();
        let removable = if after_move {
            !LocalDatabase::closed_folder_database_holds_decisions(&path)
                .map_err(FolderSessionError::Database)?
        } else {
            LocalDatabase::closed_folder_database_is_empty(&path)
                .map_err(FolderSessionError::Database)?
        };
        if !removable {
            return Ok(SessionCleanup::ClosedInFolder);
        }
        let mut guard = match LocalDatabase::guard_portable_publication(&path, fingerprint) {
            Ok(guard) => guard,
            Err(DatabaseError::PortableChanged) => return Ok(SessionCleanup::ClosedInFolder),
            Err(error) => return Err(FolderSessionError::Database(error)),
        };
        guard
            .close_for_publish()
            .map_err(FolderSessionError::Database)?;
        self.verify_identity()?;
        fs::remove_file(&path).map_err(FolderSessionError::StateIo)?;
        transfer::sync_folder(self.folder())?;
        Ok(SessionCleanup::RemovedFromFolder)
    }

    /// Saved local-copy state bound to this same folder that holds decisions not published
    /// to `.turbocull.db` (design Section 14.0 item 4). State of an earlier folder at this
    /// path, or state whose decisions the folder database already holds (for example a copy
    /// a crash left behind after it only merged the folder file), is kept unchanged and not
    /// used. A copy that cannot be compared is reported, never skipped.
    pub(super) fn unpublished_local_copy(
        &self,
    ) -> Result<Option<EarlierState>, FolderSessionError> {
        if !self.local_state_exists()? {
            return Ok(None);
        }
        let session = LocalDatabase::stored_session(&self.state_path)
            .map_err(FolderSessionError::Database)?;
        if session.folder_identity != self.lock.identity() || !session.pending_sync {
            return Ok(None);
        }
        // Not `inspect_portable`: a WAL left by a crash in direct mode is replayed by the
        // direct open; here it only makes the comparison fail, which asks.
        let portable = self.portable_path();
        let portable = fs::symlink_metadata(&portable).is_ok().then_some(portable);
        let unpublished =
            LocalDatabase::stored_holds_unpublished(&self.state_path, portable.as_deref())
                .unwrap_or(true);
        if !unpublished {
            return Ok(None);
        }
        Ok(Some(EarlierState {
            folder: self.folder().display().to_string(),
            photos: session.photos,
            decided_photos: session.decided_photos,
            pending_sync: true,
        }))
    }

    /// After the user chose **Merge Into Folder**: merges this computer's unpublished
    /// decisions of this same folder with `.turbocull.db` (Section 9 merge, published under
    /// the folder lock as Sync Now does), marks the local copy clean and keeps it, then opens
    /// the folder in direct mode. On failure nothing is lost: the local copy stays pending
    /// and no database is open.
    pub fn merge_local_copy_into_folder(
        &mut self,
        durability: SqliteDurability,
    ) -> Result<(), FolderSessionError> {
        self.verify_identity()?;
        if self.has_database() {
            return Err(FolderSessionError::DatabaseAlreadyOpen);
        }
        if self.unpublished_local_copy()?.is_some() {
            self.open_local_database(durability, LocalStateAccess::Open)?;
            let published = (|| {
                if self.incomplete_operations()? != 0 {
                    self.recover_interrupted_operations()?;
                }
                self.publish_portable(&CancellationToken::default())
            })();
            let mut database = self.take_database()?;
            self.resumed = false;
            self.portable_deferred = false;
            if let Err(error) = published {
                let marked = database
                    .mark_sync_pending()
                    .map_err(FolderSessionError::Database);
                let _ = database.close();
                marked?;
                return Err(error);
            }
            database.close().map_err(FolderSessionError::Database)?;
        }
        self.open_database(durability, LocalStateAccess::Open, false)
    }
}
