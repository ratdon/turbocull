//! Photo identity recovery, and manual and burst grouping.

use super::*;

impl FolderSession {
    pub fn recover_root_arw_conflict(
        &mut self,
        locator: &RelativeLocator,
        previous_hash: &str,
        expected_current_hash: &str,
        expected_version: &[u8],
        choice: PhotoRecoveryChoice,
    ) -> Result<ObservationOutcome, FolderSessionError> {
        self.verify_identity()?;
        if expected_version.is_empty() {
            return Err(FolderSessionError::Database(
                DatabaseError::InvalidFileVersion,
            ));
        }
        let [name] = locator.segments() else {
            return Err(FolderSessionError::Provider(ProviderError::Unsupported(
                "nested file recovery",
            )));
        };
        let Some(format) = root_photo_format(name) else {
            return Err(FolderSessionError::Provider(ProviderError::Unsupported(
                "recovery requires a supported photo format",
            )));
        };
        let provider = self.read_only_provider()?;
        let cancellation = CancellationToken::default();
        let file = provider
            .resolve_file(&provider.root(), locator, &cancellation)
            .map_err(FolderSessionError::Provider)?;
        let before = provider
            .metadata(&file, &cancellation)
            .map_err(FolderSessionError::Provider)?;
        if before.version.as_deref() != Some(expected_version) {
            return Err(FolderSessionError::Database(
                DatabaseError::PhotoEvidenceMismatch,
            ));
        }
        let metadata =
            read_photo_metadata(&provider, &file, format, &cancellation).map_err(metadata_error)?;
        let current = provider
            .metadata(&file, &cancellation)
            .map_err(FolderSessionError::Provider)?;
        let current_hash = metadata_hash(locator, &metadata).ok_or(
            FolderSessionError::Database(DatabaseError::InsufficientPhotoEvidence),
        )?;
        let current_version = current.version.ok_or(FolderSessionError::Database(
            DatabaseError::FileVersionUnavailable,
        ))?;
        if current_hash != expected_current_hash || current_version != expected_version {
            return Err(FolderSessionError::Database(
                DatabaseError::PhotoEvidenceMismatch,
            ));
        }
        drop(provider);
        self.verify_identity()?;
        let database = self.db_mut()?;
        match choice {
            PhotoRecoveryChoice::SamePhoto => database.confirm_photo_continuity_versioned(
                locator,
                previous_hash,
                &metadata,
                current.size_bytes,
                &current_version,
            ),
            PhotoRecoveryChoice::NewOccupant => database.recover_photo_versioned(
                locator,
                previous_hash,
                &metadata,
                current.size_bytes,
                &current_version,
            ),
        }
        .map_err(FolderSessionError::Database)
    }

    pub fn create_manual_stack(
        &mut self,
        stack_id: &str,
        members: &[PhotoKey<'_>],
    ) -> Result<EditOutcome, FolderSessionError> {
        self.verify_identity()?;
        for member in members {
            self.verify_photo_target(member.metadata_hash, member.locator)?;
        }
        self.db_mut()?
            .create_manual_stack(stack_id, members)
            .map_err(FolderSessionError::Database)
    }

    pub(super) fn verify_targets(
        &self,
        targets: &[PhotoRecordKey],
    ) -> Result<(), FolderSessionError> {
        self.verify_identity()?;
        for target in targets {
            let locator = RelativeLocator::new(vec![target.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            self.verify_photo_target(&target.metadata_hash, &locator)?;
        }
        self.verify_identity()
    }

    /// Groups the targets by hand after rechecking every live file version.
    pub fn group_photos(
        &mut self,
        targets: &[PhotoRecordKey],
    ) -> Result<GroupOutcome, FolderSessionError> {
        self.verify_targets(targets)?;
        self.db_mut()?
            .group_photos(targets)
            .map_err(FolderSessionError::Database)
    }

    /// Moves `members` into `target`'s group (or a new group with it) after rechecking every
    /// live file version, as one transaction.
    pub fn group_with(
        &mut self,
        target: &PhotoRecordKey,
        members: &[PhotoRecordKey],
    ) -> Result<GroupOutcome, FolderSessionError> {
        self.verify_targets(std::slice::from_ref(target))?;
        self.verify_targets(members)?;
        self.db_mut()?
            .group_with(target, members)
            .map_err(FolderSessionError::Database)
    }

    /// Takes the targets out of their groups after rechecking every live file version.
    pub fn ungroup_photos(
        &mut self,
        targets: &[PhotoRecordKey],
    ) -> Result<UngroupOutcome, FolderSessionError> {
        self.verify_targets(targets)?;
        self.db_mut()?
            .ungroup_photos(targets)
            .map_err(FolderSessionError::Database)
    }

    /// Groups ungrouped photos by the capture times recorded by the last scan.
    pub fn group_by_capture_gap(&mut self, gap_ms: u32) -> Result<GapGrouping, FolderSessionError> {
        self.verify_identity()?;
        self.db_mut()?
            .group_by_capture_gap(gap_ms)
            .map_err(FolderSessionError::Database)
    }

    pub fn ungroup_bursts(&mut self) -> Result<UngroupOutcome, FolderSessionError> {
        self.verify_identity()?;
        let members = self
            .db()?
            .automatic_burst_members()
            .map_err(FolderSessionError::Database)?;
        self.verify_targets(&members)?;
        self.db_mut()?
            .ungroup_bursts(&members)
            .map_err(FolderSessionError::Database)
    }

    pub fn set_stack_collapsed(
        &mut self,
        stack_id: &str,
        collapsed: bool,
    ) -> Result<bool, FolderSessionError> {
        self.verify_identity()?;
        self.db_mut()?
            .set_stack_collapsed(stack_id, collapsed)
            .map_err(FolderSessionError::Database)
    }

    pub fn stack_summaries(&self, ids: &[String]) -> Result<Vec<StackSummary>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .stack_summaries(ids)
            .map_err(FolderSessionError::Database)
    }

    pub fn stack_member_keys(
        &self,
        ids: &[String],
    ) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .stack_member_keys(ids)
            .map_err(FolderSessionError::Database)
    }

    pub(super) fn verify_photo_target(
        &self,
        metadata_hash: &str,
        locator: &RelativeLocator,
    ) -> Result<(), FolderSessionError> {
        if locator.segments().len() != 1 {
            return Err(FolderSessionError::Provider(ProviderError::Unsupported(
                "nested photo decision requires its own folder session",
            )));
        }
        let expected = self
            .db()?
            .observed_file_version(metadata_hash, locator)
            .map_err(FolderSessionError::Database)?;
        let provider = self.read_only_provider()?;
        let cancellation = CancellationToken::default();
        let file = provider
            .resolve_file(&provider.root(), locator, &cancellation)
            .map_err(FolderSessionError::Provider)?;
        let current = provider
            .metadata(&file, &cancellation)
            .map_err(FolderSessionError::Provider)?;
        if current.version.as_deref() != Some(expected.as_slice()) {
            return Err(FolderSessionError::Database(
                DatabaseError::FileVersionMismatch,
            ));
        }
        Ok(())
    }
}
