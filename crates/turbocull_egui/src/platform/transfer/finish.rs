//! Rename in place, journal recovery, and the finalize steps shared by every transfer.

use super::*;

impl FolderSession {
    /// Renames the selected root photos and their companions in this folder with the shared
    /// template, moving their decisions to the new records. A file whose new name is not the
    /// old name of another file in the job takes its new name at once; the others (swaps,
    /// cycles and case-only changes) first go to a job-owned temporary name, then to their
    /// new name. An interruption is completed or rolled back from the journal on the next
    /// operation or Sync Now. `choices` answers an earlier
    /// [`FolderSessionError::CollisionChoices`] per source name. `extension` changes only
    /// the primary file's extension spelling. `on_progress` counts one step per direct file,
    /// two per temporary-name file and one per photo verified under its new name. A cancel
    /// before every file has left its old name puts all files back.
    #[allow(clippy::too_many_arguments)]
    pub fn rename_selection(
        &mut self,
        targets: &[PhotoRecordKey],
        template: &NameTemplate,
        sequence_start: u64,
        policy: CollisionPolicy,
        choices: &HashMap<String, CollisionPolicy>,
        writes_allowed: bool,
        sync_decisions_sidecars_companions: bool,
        extension: &ExtensionChange,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(TransferProgress),
    ) -> Result<RenameReport, FolderSessionError> {
        self.verify_identity()?;
        if !writes_allowed {
            return Err(FolderSessionError::ReadOnlySource);
        }
        self.recover_interrupted_operations()?;
        let (photos, source) = self.plan_from_selection(targets, cancellation)?;
        let occupied = self.occupied_names(cancellation)?;
        let id = operation_id(TransferKind::Rename)?;
        let plan = plan_transfer(PlanRequest {
            operation_id: &id,
            kind: TransferKind::Rename,
            photos,
            source: &source,
            occupied: &occupied,
            policy,
            choices,
            naming: Some(template),
            sequence_start,
            sequence_numbers: None,
            replaceable: &HashMap::new(),
            sync_decisions_sidecars_companions,
            extension,
        })
        .map_err(|error| needs_choice(self.folder(), error, &HashSet::new()))?;
        let mut report = RenameReport {
            skipped: plan.skipped.clone(),
            ..RenameReport::default()
        };
        if plan.bundles.is_empty() {
            return Ok(report);
        }
        self.verify_identity()?;
        self.db_mut()?
            .prepare_operation(
                &id,
                OperationKind::Rename,
                TRANSFER_PLAN_VERSION,
                &plan.to_json(),
            )
            .map_err(FolderSessionError::Database)?;
        report.operation_id = Some(id.clone());
        let folder = self.folder().to_owned();
        let steps: usize = plan
            .bundles
            .iter()
            .flat_map(|bundle| &bundle.files)
            .map(|file| if file.direct { 1 } else { 2 })
            .sum::<usize>()
            + plan.bundles.len();
        let mut progress = TransferProgress {
            files_total: steps,
            ..TransferProgress::default()
        };
        on_progress(progress);
        let mut failure = None;
        // Journalled in batches: a staged file missing from the journal only makes recovery
        // roll back, and the rollback finds every staged file by its name.
        let mut unrecorded = Vec::new();
        'temporary: for (bundle_index, bundle) in plan.bundles.iter().enumerate() {
            for (file_index, file) in bundle.files.iter().enumerate() {
                cancellation.wait_while_paused();
                if cancellation.is_cancelled() {
                    report.cancelled = true;
                    break 'temporary;
                }
                let target = if file.direct {
                    &file.destination_name
                } else {
                    &file.staged_name
                };
                let moved = self.verify_identity().and_then(|()| {
                    publish_no_replace(&folder.join(&file.source_name), &folder, target)
                });
                if let Err(error) = moved {
                    failure = Some(error);
                    break 'temporary;
                }
                let member = plan.member_index(bundle_index, file_index);
                unrecorded.push(
                    u32::try_from(member)
                        .map_err(|_| FolderSessionError::Transfer(TransferError::InvalidPlan))?,
                );
                fault::reached(fault::RENAME_TEMPORARY);
                if unrecorded.len() >= RENAME_JOURNAL_BATCH {
                    self.record_staged(&id, &mut unrecorded)?;
                }
                progress.files_done += 1;
                on_progress(progress);
            }
        }
        self.record_staged(&id, &mut unrecorded)?;
        sync_folder(&folder)?;
        let (renamed, mut problems) = self.finalize_rename(&plan, &mut || {
            progress.files_done += 1;
            on_progress(progress);
        })?;
        if let Some(error) = failure {
            problems.insert(0, format!("{error:?}"));
        }
        report.renamed = renamed;
        report.problems = problems;
        Ok(report)
    }

    fn record_staged(
        &mut self,
        id: &str,
        members: &mut Vec<u32>,
    ) -> Result<(), FolderSessionError> {
        self.db_mut()?
            .append_operation_progress_members(id, members, STAGE_FILE_TO_TEMPORARY)
            .map_err(FolderSessionError::Database)?;
        members.clear();
        Ok(())
    }

    /// Number of local operation journals that have not completed.
    pub fn incomplete_operations(&self) -> Result<usize, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .incomplete_operation_ids()
            .map(|ids| ids.len())
            .map_err(FolderSessionError::Database)
    }

    /// Finishes interrupted operations recorded in this folder's journals: copy/move
    /// destinations verify and merge published files; move sources remove files only when
    /// the destination was recorded as durable, otherwise keep them; renames complete or
    /// roll back through their temporary names. Only job-owned staged files are deleted.
    pub fn recover_interrupted_operations(&mut self) -> Result<usize, FolderSessionError> {
        self.verify_identity()?;
        let ids = self
            .db()?
            .incomplete_operation_ids()
            .map_err(FolderSessionError::Database)?;
        for id in &ids {
            // A plain borrow (not a `Ref`), so it ends before the `&mut self` calls below.
            let database: &LocalDatabase = self.db_mut()?;
            let saved = database
                .operation_plan(id)
                .map_err(FolderSessionError::Database)?
                .ok_or(FolderSessionError::Database(
                    DatabaseError::OperationNotFound,
                ))?;
            let plan =
                TransferPlan::from_json(&saved.payload).map_err(FolderSessionError::Transfer)?;
            let source_side = id.strip_suffix("-src");
            if source_side.unwrap_or(id) != plan.operation_id
                || journal_kind(plan.kind) != saved.kind
            {
                return Err(FolderSessionError::Transfer(TransferError::InvalidPlan));
            }
            match (plan.kind, source_side) {
                (TransferKind::Move, Some(_)) => {
                    let committed = stage_evidence(database, id, STAGE_DESTINATION_COMMITTED)?;
                    match committed {
                        Some(evidence) => {
                            let members = committed_members(&plan, &evidence)
                                .ok_or(FolderSessionError::Transfer(TransferError::InvalidPlan))?;
                            self.remove_moved_sources(id, &plan, &members)?;
                        }
                        None => {
                            let moved = stage_members(database, id, STAGE_FILE_MOVED)?;
                            self.remove_moved_sources(id, &plan, &moved)?;
                        }
                    }
                }
                (TransferKind::Copy | TransferKind::Move, None) => {
                    self.finalize_transfer(&plan, None)?;
                }
                (TransferKind::Rename, None) => {
                    self.finalize_rename(&plan, &mut || {})?;
                }
                _ => return Err(FolderSessionError::Transfer(TransferError::InvalidPlan)),
            }
        }
        Ok(ids.len())
    }

    /// Destination side: verifies published files (only `published` members when known),
    /// merges their decisions, and completes the journal. Returns the verified bundle
    /// indices, verified member indices, and destination names that were not completed.
    pub(super) fn finalize_transfer(
        &mut self,
        plan: &TransferPlan,
        published: Option<&HashSet<usize>>,
    ) -> Result<Finalized, FolderSessionError> {
        self.verify_identity()?;
        let folder = self.folder().to_owned();
        let mut photos = Vec::new();
        let mut verified = Vec::new();
        let mut verified_members = HashSet::new();
        let mut incomplete = Vec::new();
        {
            let provider = self.read_only_provider()?;
            let root = provider.root();
            let cancellation = CancellationToken::default();
            for (bundle_index, bundle) in plan.bundles.iter().enumerate() {
                for file in &bundle.files {
                    remove_staged(&folder, &file.staged_name)?;
                }
                for (file_index, file) in bundle.files.iter().enumerate() {
                    let member = plan.member_index(bundle_index, file_index);
                    let checked = if published.is_none_or(|set| set.contains(&member)) {
                        verify_file(
                            &provider,
                            &root,
                            &folder,
                            &file.destination_name,
                            file.size,
                            file_index == 0,
                            &cancellation,
                        )?
                    } else {
                        None
                    };
                    match (file_index, checked) {
                        (0, Some((size, version, key)))
                            if key.is_some()
                                && key
                                    == metadata_hash_for_name(
                                        &bundle.photo,
                                        &file.destination_name,
                                    ) =>
                        {
                            photos.push(transferred(bundle, file, size, version, key));
                            verified.push(bundle_index);
                            verified_members.insert(member);
                        }
                        (0, _) => incomplete.push(file.destination_name.clone()),
                        (_, Some(_)) => {
                            verified_members.insert(member);
                        }
                        (_, None) => incomplete.push(file.destination_name.clone()),
                    }
                }
            }
        }
        let mut discard = Vec::new();
        let mut replaced = Vec::new();
        for (bundle_index, bundle) in plan.bundles.iter().enumerate() {
            for (file_index, file) in bundle.files.iter().enumerate() {
                let Some(prior) = &file.replaces else {
                    continue;
                };
                if verified_members.contains(&plan.member_index(bundle_index, file_index)) {
                    if regular_file(&folder, &prior.set_aside_name)?.is_some() {
                        discard.push(prior.set_aside_name.clone());
                        replaced.push(file.destination_name.clone());
                    }
                } else {
                    self.verify_identity()?;
                    if restore_prior(&folder, file)? {
                        incomplete.push(format!(
                            "{} (its previous file is kept as {})",
                            file.destination_name, prior.set_aside_name
                        ));
                    }
                }
            }
        }
        self.verify_identity()?;
        let id = plan.operation_id.as_str();
        let database = self.db_mut()?;
        database
            .import_transferred_photos(id, &photos, plan.decisions)
            .map_err(FolderSessionError::Database)?;
        self.verify_identity()?;
        for name in &discard {
            remove_staged(&folder, name)?;
        }
        let database = self.db_mut()?;
        let evidence = format!(
            "verified={} incomplete={} replaced={}",
            verified.len(),
            incomplete.len(),
            replaced.len()
        );
        database
            .complete_operation(id, evidence.as_bytes())
            .map_err(FolderSessionError::Database)?;
        sync_folder(&folder)?;
        Ok((verified, verified_members, incomplete, replaced))
    }

    /// Rollback of a direct rename: the file at the new name goes back to its old name only
    /// when the old name is free and the size is the planned size. The planner found the
    /// new name free, so a file there with no file at the old name is the renamed file.
    fn restore_direct(
        &self,
        folder: &Path,
        file: &PlannedFile,
        problems: &mut Vec<String>,
    ) -> Result<bool, FolderSessionError> {
        if regular_file(folder, &file.source_name)?.is_some() {
            return Ok(false);
        }
        let Some(metadata) = regular_file(folder, &file.destination_name)? else {
            return Ok(false);
        };
        if metadata.len() != file.size {
            problems.push(format!(
                "{} is missing and {} has another size; both were left as they are",
                file.source_name, file.destination_name
            ));
            return Ok(false);
        }
        self.verify_identity()?;
        if let Err(error) = publish_no_replace(
            &folder.join(&file.destination_name),
            folder,
            &file.source_name,
        ) {
            problems.push(format!(
                "{} is kept as {}: {error:?}",
                file.source_name, file.destination_name
            ));
            return Ok(false);
        }
        Ok(true)
    }

    /// Completes a rename forward when every file left its old name, otherwise restores
    /// each moved file to its source name; then moves renamed records. `on_step` runs after
    /// each file leaves its temporary name, after each direct file is put back, and after
    /// each photo is verified under its new name.
    pub(super) fn finalize_rename(
        &mut self,
        plan: &TransferPlan,
        on_step: &mut dyn FnMut(),
    ) -> Result<(Vec<RenamedPair>, Vec<String>), FolderSessionError> {
        self.verify_identity()?;
        let folder = self.folder().to_owned();
        let id = plan.operation_id.as_str();
        let staged = stage_members(&*self.db()?, id, STAGE_FILE_TO_TEMPORARY)?;
        let forward = staged.len() == plan.file_count();
        let mut rollback_photos = HashSet::new();
        if !forward {
            rollback_photos = stage_members(&*self.db()?, id, STAGE_RENAME_ROLLBACK_PHOTO)?;
            let mut found = Vec::new();
            for (index, bundle) in plan.bundles.iter().enumerate() {
                let file = &bundle.files[0];
                let moved = if file.direct {
                    regular_file(&folder, &file.source_name)?.is_none()
                        && regular_file(&folder, &file.destination_name)?.is_some()
                } else {
                    regular_file(&folder, &file.staged_name)?.is_some()
                };
                let member = plan.member_index(index, 0);
                let recorded =
                    staged.contains(&member) && regular_file(&folder, &file.source_name)?.is_some();
                if (moved || recorded) && rollback_photos.insert(member) {
                    found.push(
                        u32::try_from(member).map_err(|_| {
                            FolderSessionError::Transfer(TransferError::InvalidPlan)
                        })?,
                    );
                }
            }
            self.db_mut()?
                .append_operation_progress_members(id, &found, STAGE_RENAME_ROLLBACK_PHOTO)
                .map_err(FolderSessionError::Database)?;
        }
        let mut problems = Vec::new();
        for bundle in &plan.bundles {
            for file in &bundle.files {
                if file.direct {
                    if !forward && self.restore_direct(&folder, file, &mut problems)? {
                        on_step();
                    }
                    continue;
                }
                let target = if forward {
                    &file.destination_name
                } else {
                    &file.source_name
                };
                if regular_file(&folder, &file.staged_name)?.is_some() {
                    self.verify_identity()?;
                    match publish_no_replace(&folder.join(&file.staged_name), &folder, target) {
                        Ok(()) => fault::reached(fault::RENAME_FINAL),
                        Err(error) => problems.push(format!(
                            "{} is kept as {}: {error:?}",
                            file.source_name, file.staged_name
                        )),
                    }
                    on_step();
                }
            }
        }
        sync_folder(&folder)?;
        let mut renames = Vec::new();
        let mut renamed = Vec::new();
        let mut restored = Vec::new();
        if forward {
            let provider = self.read_only_provider()?;
            let root = provider.root();
            let cancellation = CancellationToken::default();
            for bundle in &plan.bundles {
                let file = &bundle.files[0];
                let evidence = verify_renamed(&provider, &root, &folder, bundle, &cancellation)?;
                on_step();
                let expected = metadata_hash_for_name(&bundle.photo, &file.destination_name);
                match evidence {
                    Some((size, version, key)) if key.is_some() && key == expected => {
                        renames.push(RenamedPhoto {
                            old: PhotoRecordKey {
                                metadata_hash: bundle.photo.metadata_hash.clone(),
                                relative_path: bundle.photo.relative_path.clone(),
                            },
                            new: PhotoRecordKey {
                                metadata_hash: key.unwrap_or_default(),
                                relative_path: file.destination_name.clone(),
                            },
                            file_size: size,
                            file_version: version,
                        });
                        renamed.push((file.source_name.clone(), file.destination_name.clone()));
                    }
                    _ => problems.push(format!(
                        "{} could not be verified as {}; its decision was not moved",
                        file.source_name, file.destination_name
                    )),
                }
            }
        } else {
            let provider = self.read_only_provider()?;
            let root = provider.root();
            let cancellation = CancellationToken::default();
            for (index, bundle) in plan.bundles.iter().enumerate() {
                if !rollback_photos.contains(&plan.member_index(index, 0)) {
                    continue;
                }
                let file = &bundle.files[0];
                let outstanding = if file.direct {
                    &file.destination_name
                } else {
                    &file.staged_name
                };
                let evidence = if regular_file(&folder, outstanding)?.is_none() {
                    verify_file(
                        &provider,
                        &root,
                        &folder,
                        &file.source_name,
                        file.size,
                        false,
                        &cancellation,
                    )?
                } else {
                    None
                };
                match evidence {
                    Some((_, version, _))
                        if same_renamed_contents(&bundle.photo.file_version, &version)
                            && metadata_hash_for_name(&bundle.photo, &file.source_name)
                                .as_deref()
                                == Some(bundle.photo.metadata_hash.as_str()) =>
                    {
                        restored.push(RestoredPhotoVersion {
                            key: PhotoRecordKey {
                                metadata_hash: bundle.photo.metadata_hash.clone(),
                                relative_path: bundle.photo.relative_path.clone(),
                            },
                            before: bundle.photo.file_version.clone(),
                            after: version,
                        });
                    }
                    _ => problems.push(format!(
                        "{} could not be verified after rollback; scan it again",
                        file.source_name
                    )),
                }
            }
        }
        self.verify_identity()?;
        let database = self.db_mut()?;
        if !restored.is_empty() {
            database
                .refresh_restored_photo_versions(&restored)
                .map_err(FolderSessionError::Database)?;
        }
        database
            .apply_renames(id, &renames)
            .map_err(FolderSessionError::Database)?;
        fault::reached(fault::RENAME_RECORDS);
        let database = self.db_mut()?;
        let evidence = format!("renamed={} problems={}", renamed.len(), problems.len());
        database
            .complete_operation(id, evidence.as_bytes())
            .map_err(FolderSessionError::Database)?;
        Ok((renamed, problems))
    }
}

/// Evidence for a renamed primary under its new name. When the file still shows the
/// contents under which its stored key was read ([`same_renamed_contents`] with the stored
/// version, which the plan checked against the file), the key is the stored key for the
/// new name, with no metadata read. Otherwise the key is read again from the file.
fn verify_renamed(
    provider: &NativeProvider<'_>,
    root: &FolderRef,
    folder: &Path,
    bundle: &PlannedBundle,
    cancellation: &CancellationToken,
) -> Result<Option<FileEvidence>, FolderSessionError> {
    let file = &bundle.files[0];
    let photo = &bundle.photo;
    let found = verify_file(
        provider,
        root,
        folder,
        &file.destination_name,
        file.size,
        false,
        cancellation,
    )?;
    let Some((size, version, _)) = found else {
        return Ok(None);
    };
    let stored = metadata_hash_for_name(photo, &file.source_name);
    if same_renamed_contents(&photo.file_version, &version)
        && stored.as_deref() == Some(photo.metadata_hash.as_str())
    {
        return Ok(Some((
            size,
            version,
            metadata_hash_for_name(photo, &file.destination_name),
        )));
    }
    verify_file(
        provider,
        root,
        folder,
        &file.destination_name,
        file.size,
        true,
        cancellation,
    )
}
