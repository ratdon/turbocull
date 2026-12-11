//! Copy and move into one destination folder, or routed into one folder per leaf.

use super::*;

impl FolderSession {
    /// Copies or moves the selected root photos with their companions and decisions into
    /// a separately locked destination. A direct-mode destination commits the decisions to its
    /// `.turbocull.db`; a local-copy destination then publishes its portable database.
    /// A copy never changes this folder. A move removes a source bundle only after its
    /// destination files and merged decisions are durable (local-copy: the portable database
    /// is published); otherwise the source stays and the result is a copy. Errors before
    /// journalling change nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer_selection_to(
        &mut self,
        destination: &mut FolderSession,
        targets: &[PhotoRecordKey],
        options: &TransferOptions,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(TransferProgress),
        mut on_destination_unavailable: impl FnMut(&Path),
        mut on_destination_available: impl FnMut(),
    ) -> Result<TransferReport, FolderSessionError> {
        self.check_transfer(destination, options)?;
        let moving = options.kind == TransferKind::Move;
        destination.recover_interrupted_operations()?;
        if moving {
            self.recover_interrupted_operations()?;
        }

        let id = operation_id(options.kind)?;
        let plan = self.plan_transfer_to(destination, targets, options, &id, cancellation)?;
        let mut report = TransferReport {
            skipped: plan.skipped.clone(),
            ..TransferReport::default()
        };
        if plan.bundles.is_empty() {
            return Ok(report);
        }
        let payload = plan.to_json();
        let kind = journal_kind(options.kind);
        if moving {
            self.verify_identity()?;
            self.db_mut()?
                .prepare_operation(
                    &source_journal_id(&id),
                    kind,
                    TRANSFER_PLAN_VERSION,
                    &payload,
                )
                .map_err(FolderSessionError::Database)?;
        }
        destination.verify_identity()?;
        destination
            .db_mut()?
            .prepare_operation(&id, kind, TRANSFER_PLAN_VERSION, &payload)
            .map_err(FolderSessionError::Database)?;
        report.operation_id = Some(id.clone());

        let mut progress = TransferProgress {
            files_total: plan.file_count(),
            bytes_total: plan.byte_count(),
            ..TransferProgress::default()
        };
        on_progress(progress);
        let mut buffer = vec![0; options.buffer_bytes.clamp(64 * 1024, 64 * 1024 * 1024)];
        let mut published = HashSet::new();
        let mut native = HashSet::new();
        let mut try_native = moving && !fault::other_volume();
        {
            self.verify_identity()?;
            let source_folder = self.lock.folder().to_owned();
            let source_journal = source_journal_id(&id);
            let source_provider = NativeProvider::new(&self.lock);
            let source_root = source_provider.root();
            'bundles: for (bundle_index, bundle) in plan.bundles.iter().enumerate() {
                for (file_index, file) in bundle.files.iter().enumerate() {
                    cancellation.wait_while_paused();
                    // Check destination accessibility before each file operation.
                    let mut first_unavailable = true;
                    loop {
                        match check_destination_accessible(destination.folder()) {
                            Ok(()) => {
                                if !first_unavailable {
                                    on_destination_available();
                                }
                                break;
                            }
                            Err(FolderSessionError::DestinationUnavailable(path)) => {
                                // Wait once for the user's answer; after Continue waiting the
                                // retries run without asking again until Cancel or success.
                                if first_unavailable {
                                    // Paused before the prompt, so an early answer is not lost.
                                    cancellation.pause();
                                    on_destination_unavailable(&path);
                                    first_unavailable = false;
                                    cancellation.wait_while_paused();
                                }
                                let mut waited = Duration::ZERO;
                                while waited < DESTINATION_RETRY_INTERVAL
                                    && !cancellation.is_cancelled()
                                {
                                    let chunk = DESTINATION_RETRY_INTERVAL
                                        .saturating_sub(waited)
                                        .min(Duration::from_millis(250));
                                    std::thread::sleep(chunk);
                                    waited += chunk;
                                    cancellation.wait_while_paused();
                                }
                                // Files already published are verified and merged below.
                                if cancellation.is_cancelled() {
                                    report.stopped = Some(FolderSessionError::Provider(
                                        ProviderError::Cancelled,
                                    ));
                                    break 'bundles;
                                }
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    let reference = RelativeLocator::new(vec![file.source_name.clone()])
                        .map_err(FolderSessionError::Provider)
                        .and_then(|locator| {
                            source_provider
                                .resolve_file(&source_root, &locator, cancellation)
                                .map_err(|error| match error {
                                    ProviderError::Cancelled => FolderSessionError::Provider(error),
                                    _ => FolderSessionError::Transfer(
                                        TransferError::SourceMissing(file.source_name.clone()),
                                    ),
                                })
                        });
                    let mut moved = false;
                    let result = reference.and_then(|reference| {
                        if try_native {
                            moved = move_member_natively(
                                &source_provider,
                                &reference,
                                file,
                                &source_folder,
                                destination,
                                cancellation,
                            )?;
                            try_native = moved;
                        }
                        if moved {
                            progress.bytes_done += file.size;
                            Ok(())
                        } else {
                            copy_member(
                                &source_provider,
                                &reference,
                                file,
                                destination,
                                &mut buffer,
                                cancellation,
                                &mut progress,
                                &mut on_progress,
                            )
                        }
                    });
                    if let Err(error) = result {
                        report.stopped = Some(error);
                        break 'bundles;
                    }
                    let member = plan.member_index(bundle_index, file_index);
                    published.insert(member);
                    if moved {
                        native.insert(member);
                        // A field borrow: `source_provider` holds `self.lock`. A job session
                        // is never closed for idleness.
                        self.database
                            .get_mut()
                            .as_mut()
                            .ok_or(FolderSessionError::DatabaseNotOpen)?
                            .append_operation_progress(
                                &source_journal,
                                u32::try_from(member).ok(),
                                STAGE_FILE_MOVED,
                                None,
                            )
                            .map_err(FolderSessionError::Database)?;
                    }
                    progress.files_done += 1;
                    on_progress(progress);
                    destination
                        .db_mut()?
                        .append_operation_progress(
                            &id,
                            u32::try_from(member).ok(),
                            STAGE_FILE_PUBLISHED,
                            None,
                        )
                        .map_err(FolderSessionError::Database)?;
                    fault::reached(fault::TRANSFER_PUBLISHED);
                }
            }
        }
        let current = self.with_current_decisions(&plan);
        let (verified, verified_members, incomplete, replaced) =
            destination.finalize_transfer(&current, Some(&published))?;
        fault::reached(fault::TRANSFER_FINALIZED);
        report.transferred = verified
            .iter()
            .map(|index| plan.bundles[*index].files[0].destination_name.clone())
            .collect();
        report.incomplete = incomplete;
        report.replaced = replaced;
        report.moved_natively = native.len();
        // Direct mode: the finalize commit above is the durable destination state; there is
        // no publication step (design Section 10.3).
        let published_state = if destination.is_direct() {
            report.decisions_in_folder = true;
            true
        } else {
            let sync = destination.sync_now(false, cancellation);
            let published = sync.is_ok();
            report.destination_sync = Some(sync);
            published
        };
        if moving {
            let journal = source_journal_id(&id);
            // Renamed files already left the source; only byte copies wait for publication.
            let committed: HashSet<usize> = verified_members
                .iter()
                .copied()
                .filter(|member| published_state || native.contains(member))
                .collect();
            if committed.is_empty() {
                self.db_mut()?
                    .complete_operation(&journal, b"sources kept")
                    .map_err(FolderSessionError::Database)?;
            } else {
                let mut members: Vec<_> = committed.iter().copied().collect();
                members.sort_unstable();
                let evidence = format!(
                    "members:{}",
                    members
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                );
                self.db_mut()?
                    .append_operation_progress(
                        &journal,
                        None,
                        STAGE_DESTINATION_COMMITTED,
                        Some(evidence.as_bytes()),
                    )
                    .map_err(FolderSessionError::Database)?;
                fault::reached(fault::MOVE_COMMITTED);
                match self.remove_moved_sources(&journal, &plan, &committed) {
                    Ok(removed) => report.sources_removed = removed,
                    Err(error) => {
                        report.stopped.get_or_insert(error);
                    }
                }
            }
            report.sources_kept = plan
                .bundles
                .iter()
                .map(|bundle| bundle.photo.relative_path.clone())
                .filter(|name| !report.sources_removed.contains(name))
                .collect();
        }
        Ok(report)
    }

    /// `plan` with each bundle's decisions re-read from this folder's committed state, so
    /// edits made while its files were copied are carried (design Section 2.1). A record that
    /// can no longer be read, or an older one, keeps its planning-time decisions; journal
    /// recovery after a crash also uses the planning-time decisions.
    pub(super) fn with_current_decisions(&self, plan: &TransferPlan) -> TransferPlan {
        let mut current = plan.clone();
        let Ok(database) = self.db() else {
            return current;
        };
        for bundle in &mut current.bundles {
            let key = PhotoRecordKey {
                metadata_hash: bundle.photo.metadata_hash.clone(),
                relative_path: bundle.photo.relative_path.clone(),
            };
            if let Ok(Some(photo)) = database
                .transfer_photos(std::slice::from_ref(&key))
                .map(|mut photos| photos.pop())
                && photo.updated_at >= bundle.photo.updated_at
            {
                bundle.photo.rating = photo.rating;
                bundle.photo.tagged = photo.tagged;
                bundle.photo.updated_at = photo.updated_at;
                bundle.photo.stack = photo.stack;
            }
        }
        current
    }

    /// Removes source files whose destination copy was verified (`members`), when every
    /// present member of the bundle still has its planned version; unverified companions
    /// stay. Retires the records of ARWs no longer present and completes the journal.
    /// Returns the retired ARW names.
    pub(super) fn remove_moved_sources(
        &mut self,
        journal: &str,
        plan: &TransferPlan,
        members: &HashSet<usize>,
    ) -> Result<Vec<String>, FolderSessionError> {
        self.verify_identity()?;
        let folder = self.folder().to_owned();
        let mut removed = Vec::new();
        let mut retired = Vec::new();
        for (bundle_index, bundle) in plan.bundles.iter().enumerate() {
            if !members.contains(&plan.member_index(bundle_index, 0)) {
                continue;
            }
            let unchanged = {
                let provider = self.read_only_provider()?;
                let root = provider.root();
                let cancellation = CancellationToken::default();
                let mut unchanged = true;
                for file in &bundle.files {
                    if regular_file(&folder, &file.source_name)?.is_none() {
                        continue;
                    }
                    let locator = RelativeLocator::new(vec![file.source_name.clone()])
                        .map_err(FolderSessionError::Provider)?;
                    let reference = provider
                        .resolve_file(&root, &locator, &cancellation)
                        .map_err(FolderSessionError::Provider)?;
                    let metadata = provider
                        .metadata(&reference, &cancellation)
                        .map_err(FolderSessionError::Provider)?;
                    unchanged &=
                        metadata.version.as_deref() == Some(file.source_version.as_slice());
                }
                unchanged
            };
            self.verify_identity()?;
            if unchanged {
                for (file_index, file) in bundle.files.iter().enumerate().rev() {
                    if members.contains(&plan.member_index(bundle_index, file_index))
                        && regular_file(&folder, &file.source_name)?.is_some()
                    {
                        fs::remove_file(folder.join(&file.source_name))
                            .map_err(FolderSessionError::StateIo)?;
                    }
                }
                sync_folder(&folder)?;
                fault::reached(fault::MOVE_SOURCE_REMOVED);
            }
            if regular_file(&folder, &bundle.files[0].source_name)?.is_none() {
                removed.push(bundle.photo.relative_path.clone());
                retired.push(PhotoRecordKey {
                    metadata_hash: bundle.photo.metadata_hash.clone(),
                    relative_path: bundle.photo.relative_path.clone(),
                });
            }
        }
        let database = self.db_mut()?;
        database
            .retire_moved_photos(journal, &retired)
            .map_err(FolderSessionError::Database)?;
        let evidence = format!("retired={}", retired.len());
        database
            .complete_operation(journal, evidence.as_bytes())
            .map_err(FolderSessionError::Database)?;
        if self.direct && !retired.is_empty() {
            self.note_moved_sources();
        }
        Ok(removed)
    }

    /// Copies or moves the selection under `target.root`, into one folder per resolved leaf.
    /// Every destination folder is created if missing, locked in sorted order, recovered and
    /// planned (collisions included) before any file changes; a failure there changes no
    /// photo and removes only folders it created that are still empty. Folders then run one
    /// after another with job-wide sequence numbers; after a stop or failure the remaining
    /// folders are not started. A writable destination folder works in its own
    /// `.turbocull.db` (direct mode; a database the job created and left without a record is
    /// removed again); otherwise each destination's local copy is removed afterwards when its
    /// folder database holds the same decisions.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer_selection_routed(
        &mut self,
        target: &TransferTarget,
        targets: &[PhotoRecordKey],
        options: &TransferOptions,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(TransferProgress),
        mut on_destination_unavailable: impl FnMut(&Path),
        mut on_destination_available: impl FnMut(),
    ) -> Result<RoutedTransferReport, FolderSessionError> {
        self.verify_identity()?;
        let root = &target.root;
        if !root.is_absolute() || !plain_directory(root)? {
            return Err(FolderSessionError::NotAFolder(root.clone()));
        }
        let photos = self.transfer_preview(targets)?;
        let mut options = options.clone();
        let routes: Vec<(PathBuf, Vec<usize>)> = match &target.leaf {
            Some(leaf) => {
                options.sequence_numbers = Some(sequence_numbers(&photos, options.sequence_start));
                route_leaves(&photos, leaf, options.sequence_start)
                    .map_err(FolderSessionError::Transfer)?
                    .into_iter()
                    .map(|(leaf, members)| (root.join(leaf), members))
                    .collect()
            }
            None => vec![(root.clone(), (0..photos.len()).collect())],
        };

        let mut created = Vec::new();
        let mut sessions: Vec<(FolderSession, Vec<PhotoRecordKey>)> = Vec::new();
        let mut totals = TransferProgress::default();
        let prepared = (|| -> Result<(), FolderSessionError> {
            for (folder, _) in &routes {
                if !plain_directory(folder)? {
                    match fs::create_dir(folder) {
                        Ok(()) => created.push(folder.clone()),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(FolderSessionError::StateIo(error)),
                    }
                    if !plain_directory(folder)? {
                        return Err(FolderSessionError::NotAFolder(folder.clone()));
                    }
                }
            }
            if !created.is_empty() {
                sync_folder(root)?;
            }
            let mut other_folders = Vec::new();
            for (folder, members) in &routes {
                let mut session = FolderSession::open_in(folder, &target.lock_directory)?;
                match session.open_transfer_destination(target.durability, target.earlier_state) {
                    Ok(()) => {}
                    // Design Section 14.1: only after explicit consent.
                    Err(FolderSessionError::EarlierFolderState(_)) => {
                        other_folders.push(folder.clone());
                        continue;
                    }
                    Err(error) => return Err(error),
                }
                let keys = members
                    .iter()
                    .map(|index| PhotoRecordKey {
                        metadata_hash: photos[*index].metadata_hash.clone(),
                        relative_path: photos[*index].relative_path.clone(),
                    })
                    .collect();
                sessions.push((session, keys));
            }
            if !other_folders.is_empty() {
                return Err(FolderSessionError::DestinationStateFromOtherFolder(
                    other_folders,
                ));
            }
            let mut questions = Vec::new();
            let mut ties = Vec::new();
            for (session, keys) in &mut sessions {
                self.check_transfer(session, &options)?;
                session.recover_interrupted_operations()?;
                match self.plan_transfer_to(session, keys, &options, "preflight", cancellation) {
                    Ok(plan) => {
                        totals.files_total += plan.file_count();
                        totals.bytes_total += plan.byte_count();
                    }
                    // Every folder is checked so the user answers all questions at once.
                    Err(FolderSessionError::CollisionChoices(list)) => questions.extend(list),
                    Err(FolderSessionError::DecisionChoices(list)) => ties.extend(list),
                    Err(error) => return Err(error),
                }
            }
            if !questions.is_empty() {
                return Err(FolderSessionError::CollisionChoices(questions));
            }
            if !ties.is_empty() {
                return Err(FolderSessionError::DecisionChoices(ties));
            }
            // A tie that appears only after this check (a source edit during the job) is
            // combined without loss, not asked in the middle of the job.
            options.decisions.get_or_insert_default();
            Ok(())
        })();
        if let Err(error) = prepared {
            for (session, _) in sessions {
                let _ = session.close_and_clean_up(target.durability);
            }
            remove_empty_created(&created);
            return Err(error);
        }

        let mut report = RoutedTransferReport::default();
        let mut first_error = None;
        let mut done = totals;
        on_progress(done);
        for (mut session, keys) in sessions {
            let folder = session.folder().to_path_buf();
            cancellation.wait_while_paused();
            if first_error.is_some()
                || report.failed.is_some()
                || cancellation.is_cancelled()
                || report
                    .folders
                    .last()
                    .is_some_and(|last| last.report.stopped.is_some())
            {
                report.not_started.push(folder);
            } else {
                let base = done;
                let mut last = TransferProgress::default();
                let result = self.transfer_selection_to(
                    &mut session,
                    &keys,
                    &options,
                    cancellation,
                    |progress| {
                        last = progress;
                        on_progress(TransferProgress {
                            files_done: base.files_done + progress.files_done,
                            files_total: base
                                .files_total
                                .max(base.files_done + progress.files_total),
                            bytes_done: base.bytes_done + progress.bytes_done,
                            bytes_total: base
                                .bytes_total
                                .max(base.bytes_done + progress.bytes_total),
                        });
                    },
                    |path| on_destination_unavailable(path),
                    &mut on_destination_available,
                );
                done.files_done += last.files_done;
                done.bytes_done += last.bytes_done;
                match result {
                    Ok(leaf) => report.folders.push(FolderTransfer {
                        folder,
                        report: leaf,
                    }),
                    Err(error) if report.folders.is_empty() => first_error = Some(error),
                    Err(error) => report.failed = Some((folder, error)),
                }
            }
            let _ = session.close_and_clean_up(target.durability);
        }
        remove_empty_created(&created);
        if options.kind == TransferKind::Move
            && report
                .folders
                .iter()
                .any(|folder| !folder.report.sources_removed.is_empty())
        {
            report.source_database = Some(self.tidy_source_after_move(cancellation));
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(report),
        }
    }

    /// After a move removed sources (owner decision 2026-10-13 (e)): republishes this
    /// folder's database so the moved records leave it, then removes that file when no
    /// decision remains in this folder. A folder without a database file is not given one.
    /// This computer's working copy is kept until the session closes (design Section 14.3).
    pub fn tidy_source_after_move(
        &mut self,
        cancellation: &CancellationToken,
    ) -> Result<SourceDatabase, FolderSessionError> {
        if self.direct {
            let holds_decisions = self.direct_holds_decisions()?;
            return Ok(SourceDatabase::InFolder {
                removed_at_close: !holds_decisions,
            });
        }
        if self.inspect_portable()?.is_none() {
            return Ok(SourceDatabase::Absent);
        }
        let status = self.sync_now(false, cancellation)?;
        let holds_decisions = self
            .db()?
            .cleanup_block(None)
            .map_err(FolderSessionError::Database)?
            .is_some();
        if holds_decisions || cancellation.is_cancelled() {
            return Ok(SourceDatabase::Published(status));
        }
        let Some(fingerprint) = self.inspect_portable()? else {
            return Ok(SourceDatabase::Absent);
        };
        let path = self.portable_path();
        let mut guard =
            LocalDatabase::guard_portable_publication(&path, fingerprint).map_err(|error| {
                match error {
                    DatabaseError::PortableChanged => FolderSessionError::PortableStateChanged,
                    error => FolderSessionError::Database(error),
                }
            })?;
        guard
            .close_for_publish()
            .map_err(FolderSessionError::Database)?;
        self.verify_identity()?;
        fs::remove_file(&path).map_err(FolderSessionError::StateIo)?;
        sync_folder(self.folder())?;
        self.portable_present = false;
        Ok(SourceDatabase::Removed)
    }
}
