//! Folder open, scan, sync and in-place decision refresh.

use crate::*;

impl DesktopApp {
    /// Opens the folder typed in the folder field.
    pub(crate) fn open_folder(&mut self) {
        if self.folder_path.trim().is_empty() {
            self.folder_error = Some("Enter a folder path.".into());
            return;
        }
        let path = PathBuf::from(&self.folder_path);
        self.open_folder_at(path, LocalStateAccess::Open);
    }

    pub(crate) fn open_folder_at(&mut self, folder_path: PathBuf, access: LocalStateAccess) {
        let storage = OpenStorage::from_settings(self.settings.read_only_source);
        self.open_folder_with(folder_path, access, storage);
    }

    pub(crate) fn open_folder_with(
        &mut self,
        folder_path: PathBuf,
        access: LocalStateAccess,
        storage: OpenStorage,
    ) {
        if self.conversion_reads(&folder_path) {
            self.folder_error = Some(crate::app::switch::CONVERSION_READS_FOLDER.into());
            return;
        }
        if self.job_uses_folder(&folder_path) {
            self.folder_error = Some(crate::app::detached_job::JOB_USES_FOLDER.into());
            return;
        }
        if self.open_after_closing(folder_path.clone(), access, storage) {
            return;
        }
        let Some(lock_directory) = self
            .lock_directory
            .clone()
            .or_else(platform::default_lock_directory)
        else {
            self.folder_error = Some(Self::folder_error(
                FolderSessionError::LocalStorageUnavailable,
            ));
            return;
        };
        match spawn_folder_open(
            folder_path.clone(),
            lock_directory,
            self.settings.sqlite_durability,
            access,
            storage,
        ) {
            Ok(receiver) => {
                self.remember_path(&crate::pickers::OPEN_FOLDER, &folder_path);
                self.pending_folder = Some(receiver);
                self.pending_folder_path = Some(folder_path);
                self.drop_open_earlier_prompt();
                self.unpublished_prompt = None;
                self.folder_error = None;
            }
            Err(error) => {
                self.database_failure(ErrorField::Folder, format!("Cannot open folder: {error}"))
            }
        }
    }

    pub(crate) fn check_folder_open(&mut self, ui: &eframe::egui::Ui) {
        if let Some(receiver) = &self.pending_folder {
            match receiver.try_recv() {
                Ok(Ok(folder)) => {
                    self.clear_folder_viewer();
                    self.reset_large_preview_session();
                    self.selection.clear();
                    self.selected_groups.clear();
                    self.group_decision_prompt = None;
                    self.selection_summary = SelectionSummary::default();
                    self.selection_status = None;
                    self.selection_error = None;
                    self.low_memory_warned = false;
                    self.low_memory_message = None;
                    self.reset_very_large();
                    let deferred = folder.portable_merge_deferred();
                    let not_writable = folder.folder_not_writable();
                    let read_only = !folder.is_direct() && self.settings.read_only_source;
                    let root = turbocull_egui::platform::locations::root_photos(folder.folder());
                    self.folder_extension = root.first_extension;
                    self.folder = Some(folder);
                    self.folder_write_enabled = !self.settings.read_only_source;
                    self.sync_error = None;
                    self.sync_message = if not_writable {
                        Some(FOLDER_NOT_WRITABLE_NOTE.into())
                    } else if read_only && !deferred {
                        Some(READ_ONLY_SETTING_NOTE.into())
                    } else {
                        deferred.then(|| {
                            "This folder's .turbocull.db was not merged yet because unfinished work is waiting here; it merges at the next successful Sync Now.".into()
                        })
                    };
                    // Only a folder with RAW files is offered conversion (owner decision
                    // 2026-10-21 (i)); the toolbar and Tools menu still convert any folder.
                    self.convert_dialog =
                        self.settings.offer_conversion_on_open && root.may_hold_raw;
                    self.convert_selection_only = false;
                    self.convert_message = None;
                    self.convert_error = None;
                    self.pending_folder = None;
                    self.pending_folder_path = None;
                    self.folder_error = None;
                    self.begin_scan(ui.ctx());
                }
                Ok(Err(error)) => {
                    self.pending_folder = None;
                    let path = self.pending_folder_path.take();
                    match (error, path) {
                        (FolderSessionError::EarlierFolderState(earlier), Some(path)) => {
                            self.folder_error = None;
                            self.ask_earlier_state(Some(path), earlier_state_text(&earlier));
                        }
                        (FolderSessionError::UnpublishedLocalCopy(local), Some(path)) => {
                            self.folder_error = None;
                            self.ask_unpublished(path, &local);
                        }
                        (error, _) => {
                            self.database_failure(ErrorField::Folder, Self::folder_error(error));
                        }
                    }
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending_folder = None;
                    self.pending_folder_path = None;
                    self.database_failure(ErrorField::Folder, "Folder open stopped unexpectedly.");
                }
            }
        }
    }

    pub(crate) fn begin_sync(&mut self) {
        self.begin_database_action(SyncAction::Publish);
    }

    /// Starts the database action on a second session over the held folder lock, so the
    /// viewer keeps its session and culling continues (design Section 2.1).
    pub(crate) fn begin_database_action(&mut self, action: SyncAction) {
        if self.pending_sync.is_some() || self.refuse_during_folder_job() {
            return;
        }
        let Some(folder) = &self.folder else {
            return;
        };
        self.sync_error = None;
        self.sync_message = None;
        self.sync_cancellation = Some(CancellationToken::default());
        let seed = match folder.job_seed(self.settings.sqlite_durability) {
            Ok(seed) => seed,
            Err(error) => {
                self.report_sync_open_failure(&action, error);
                return;
            }
        };
        let path = folder.folder().to_path_buf();
        let cancellation = self.sync_cancellation.clone().unwrap();
        let used = match &action {
            SyncAction::SaveCopy(folder) => {
                Some((crate::pickers::DECISIONS_COPY_FOLDER, folder.clone()))
            }
            SyncAction::MergeFile(file) => {
                Some((crate::pickers::MERGE_DECISIONS_FILE, file.clone()))
            }
            _ => None,
        };
        // The action's thread opens its session (TASK_135), so a slow drive does not hold the
        // window; a failed open comes back as `SyncEvent::StartFailed`.
        match spawn_portable_sync(seed, !self.folder_write_enabled, action, cancellation) {
            Ok(receiver) => {
                if let Some((spec, used)) = used {
                    self.remember_path(&spec, &used);
                }
                self.pending_sync = Some(receiver);
                self.syncing_path = Some(path);
            }
            Err(error) => {
                self.database_failure(
                    ErrorField::Sync,
                    format!("Cannot start database sync: {error}. Local decisions remain saved."),
                );
            }
        }
    }

    /// Refreshes the shown decisions after a background database action without reloading
    /// previews; falls back to a full reload when a listed photo is no longer reviewable.
    pub(crate) fn refresh_decisions_in_place(&mut self, context: &eframe::egui::Context) {
        if self.folder.is_none() {
            return;
        }
        let mut keys: Vec<PhotoRecordKey> = self.photo_page.iter().map(record_key).collect();
        if let Some(shown) = &self.presented_photo {
            keys.push(record_key(&shown.photo));
        }
        let current: Option<HashMap<PhotoRecordKey, (u8, bool)>> = match self.read_states(&keys) {
            Ok(states) => Some(
                states
                    .into_iter()
                    .map(|state| (state.key, (state.rating, state.tagged)))
                    .collect(),
            ),
            // A reload would wait on the same drive: keep what is shown.
            Err(error) if error.database_unreachable() => {
                self.image_error = Some(format!(
                    "Cannot refresh the shown decisions: {}",
                    Self::folder_error(error)
                ));
                return;
            }
            Err(_) => None,
        };
        match current {
            Some(current) if keys.iter().all(|key| current.contains_key(key)) => {
                for photo in self
                    .photo_page
                    .iter_mut()
                    .chain(self.selected_photo.iter_mut())
                    .chain(
                        self.presented_photo
                            .iter_mut()
                            .map(|shown| &mut shown.photo),
                    )
                {
                    if let Some(&(rating, tagged)) = current.get(&record_key(photo)) {
                        photo.rating = rating;
                        photo.tagged = tagged;
                    }
                }
                self.grid.invalidate();
                self.grid.refresh_records();
                self.refresh_selection_summary();
            }
            _ => {
                let selected = self.selected_photo.clone();
                self.refresh_photos(context);
                self.restore_displayed(selected);
            }
        }
        self.refresh_conflicts(None);
    }

    /// The action's session could not be opened: nothing was changed.
    fn report_sync_open_failure(&mut self, action: &SyncAction, error: FolderSessionError) {
        self.database_failure(
            ErrorField::Sync,
            format!(
                "Cannot start {}: {}. Local decisions remain saved.",
                action.label().to_lowercase(),
                Self::folder_error(error)
            ),
        );
    }

    pub(crate) fn check_sync(&mut self, ui: &eframe::egui::Ui) {
        let Some(receiver) = &self.pending_sync else {
            return;
        };
        match receiver.try_recv() {
            Ok(SyncEvent::StartFailed(action, error)) => {
                self.pending_sync = None;
                self.syncing_path = None;
                self.sync_cancellation = None;
                self.report_sync_open_failure(&action, error);
                if let Some((target, open_another, _)) = self.close_after_sync {
                    self.finish_close(target, open_another, ui.ctx());
                }
            }
            Ok(SyncEvent::Finished(session, action, result)) => {
                self.pending_sync = None;
                self.syncing_path = None;
                self.sync_cancellation = None;
                if let Some(folder) = &mut self.folder {
                    folder.adopt_portable_state(&session);
                }
                // Closed before any cleanup on close, which refuses while it is open.
                drop(session);
                match result {
                    Ok(message) => {
                        self.sync_message = Some(message);
                        self.sync_error = None;
                    }
                    Err(error) => {
                        let is_cancelled = matches!(error, FolderSessionError::SyncCancelled);
                        let text = if is_cancelled {
                            "Sync cancelled — no changes published".to_string()
                        } else {
                            format!(
                                "{} failed: {}. Local decisions remain saved.",
                                action.label(),
                                Self::folder_error(error)
                            )
                        };
                        if !is_cancelled {
                            self.record_problem(
                                ProblemKind::BackgroundJobFailed,
                                text.clone(),
                                Some(action.label().to_string()),
                            );
                            self.report_blocking("Folder database sync failed", text.clone());
                        }
                        self.sync_error = Some(text);
                    }
                }
                self.refresh_decisions_in_place(ui.ctx());
                if let Some((target, open_another, _)) = self.close_after_sync {
                    self.finish_close(target, open_another, ui.ctx());
                }
            }
            Err(TryRecvError::Empty) => ui.ctx().request_repaint_after(Duration::from_millis(50)),
            Err(TryRecvError::Disconnected) => {
                self.pending_sync = None;
                self.syncing_path = None;
                self.sync_cancellation = None;
                self.record_problem(
                    ProblemKind::BackgroundJobFailed,
                    "database sync stopped unexpectedly; local decisions remain saved",
                    None,
                );
                self.sync_error = Some(
                    "Database sync stopped unexpectedly; local decisions remain saved. Try Sync Now again."
                        .into(),
                );
                if let Some((target, open_another, _)) = self.close_after_sync {
                    self.finish_close(target, open_another, ui.ctx());
                }
            }
        }
    }

    /// Re-presents the photo that was displayed before a background worker held the folder.
    pub(crate) fn restore_displayed(&mut self, selected: Option<ReviewablePhoto>) {
        if let Some(photo) = selected
            && let Ok(Some(cursor)) = self.read_cursor(&record_key(&photo))
        {
            self.load_photo_page(PageRequest::StartingAt(&cursor), PageTarget::Keep);
            let listed = self
                .photo_page
                .iter()
                .find(|entry| {
                    same_record(entry, &photo) && entry.file_version == photo.file_version
                })
                .cloned();
            let current = listed.or_else(|| {
                let state = self.read_states(&[record_key(&photo)]).ok()?.pop()?;
                Some(ReviewablePhoto {
                    rating: state.rating,
                    tagged: state.tagged,
                    ..photo
                })
            });
            if let Some(current) = current {
                self.select_photo(current);
            }
        }
    }
}
