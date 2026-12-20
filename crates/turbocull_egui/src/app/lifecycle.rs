//! Idle sync, closing, final sync and retained sessions.

use crate::*;

impl DesktopApp {
    pub(crate) fn jobs_running(&self) -> bool {
        self.converting()
            || self.plain_running()
            || self.plain_queued()
            || self.pending_job.is_some()
            || self.detached_cleanup_running()
    }

    /// True when the open folder works in its own `.turbocull.db` (design Section 14.0).
    pub(crate) fn direct_mode(&self) -> bool {
        self.folder.as_ref().is_some_and(FolderSession::is_direct)
    }

    /// The database status and the **Database** menu show in local-copy mode, and in direct
    /// mode only with **Show database actions in direct mode** on (design Section 13.1).
    pub(crate) fn database_actions_shown(&self) -> bool {
        !self.direct_mode() || self.settings.show_database_actions
    }

    /// True when Sync Now could run from here without asking anything; reads no database.
    fn sync_allowed(&self) -> bool {
        self.folder
            .as_ref()
            .is_some_and(|folder| !folder.is_direct())
            && self.folder_write_enabled
            && self.conflict_count == 0
            && self.pending_review.is_empty()
            && !self.folder_job_running()
    }

    /// Committed local edits that Sync Now could publish from here without asking anything.
    /// A one-shot read through the database worker (a close that may sync first); a read not
    /// answered within the read wait gives `None`, so the close does not wait for the drive
    /// (local decisions stay saved either way).
    pub(crate) fn sync_wanted(&self) -> Option<i64> {
        if !self.sync_allowed() {
            return None;
        }
        let status = self
            .folder
            .as_ref()?
            .read_sync_status(self.page_load.read_wait)
            .ok()?;
        status.pending.then_some(status.generation)
    }

    /// Starts a database-only sync after `idle_sync_secs` without input, at most once per
    /// local generation. Returns how long until it would be due. Each frame: it uses the
    /// sync status as last answered (plan B5f-5b-2) and polls while the first answer is on
    /// its way.
    pub(crate) fn maybe_idle_sync(&mut self, now: Instant) -> Option<Duration> {
        if self.pending_folder.is_some()
            || self.pending_scan.is_some()
            || self.pending_sync.is_some()
            || self.close_request.is_some()
            || self.close_after_sync.is_some()
            || !self.sync_allowed()
        {
            return None;
        }
        let status = match self.shown_sync_status() {
            Some(Ok(status)) => status,
            Some(Err(_)) => return None,
            None => {
                return self
                    .folder
                    .as_ref()
                    .is_some_and(FolderSession::frame_read_waiting)
                    .then_some(super::page_load::PAGE_POLL);
            }
        };
        if !status.pending {
            return None;
        }
        let generation = status.generation;
        if self.idle_sync_generation == Some(generation) {
            return None;
        }
        let interval = Duration::from_secs(self.settings.idle_sync_secs.into());
        let idle = now.saturating_duration_since(self.last_activity);
        if idle < interval {
            return Some(interval - idle);
        }
        self.idle_sync_generation = Some(generation);
        self.begin_sync();
        None
    }

    /// Closes the folder or window, first trying one bounded database sync when local edits
    /// are unpublished and writes are allowed. Local decisions stay saved either way.
    pub(crate) fn close_with_final_sync(
        &mut self,
        target: CloseTarget,
        open_another: bool,
        context: &eframe::egui::Context,
    ) {
        if self.pending_sync.is_none() && self.sync_wanted().is_some() {
            self.begin_sync();
        }
        if self.pending_sync.is_some() {
            self.close_after_sync = Some((target, open_another, Instant::now()));
            return;
        }
        self.finish_close(target, open_another, context);
    }

    pub(crate) fn finish_close(
        &mut self,
        target: CloseTarget,
        open_another: bool,
        context: &eframe::egui::Context,
    ) {
        self.close_after_sync = None;
        match target {
            CloseTarget::Folder => {
                // The viewer must not stay in fullscreen over a closed folder.
                if self.layout.fullscreen {
                    self.set_fullscreen(false, context);
                }
                let error = self.sync_error.take();
                self.close_folder(open_another);
                self.sync_error = error.map(|error| format!("Final sync before closing: {error}"));
            }
            CloseTarget::App => {
                self.release_folder();
                if !self.quit_after_closing() {
                    self.quit_now(context);
                }
            }
        }
    }

    /// Ends the folder session, removing this computer's copy of its decisions only when the
    /// folder database already holds all of them (design Section 14.3). The close runs on its
    /// own thread (plan B5e); returns its notice when it ended within the wait.
    pub(crate) fn release_folder(&mut self) -> Option<String> {
        self.detach_job();
        self.scan_copies = None;
        self.group_decision_prompt = None;
        let folder = self.folder.take()?;
        self.page_load.commit = None;
        // The questions of a job that continues on a closed folder stay (TASK_138).
        if self.detached_job.is_none() {
            self.collision_prompt = None;
            self.decision_prompt = None;
            self.last_job = None;
        }
        self.bulk_identity_prompt = None;
        self.close_session(folder)
    }

    /// Shows the retained-session prompt when inactive local copies reach the configured
    /// size (design Section 14.4). Never deletes anything by itself.
    pub(crate) fn check_retained_sessions(&mut self) {
        let Some(local_directory) = self.local_directory.clone() else {
            return;
        };
        if self.retained_dismissed {
            return;
        }
        match inactive_sessions(&local_directory) {
            Ok(sessions) => {
                let total: u64 = sessions.iter().map(|session| session.bytes).sum();
                self.retained_prompt = total >= self.settings.unsynced_prompt_bytes;
                self.retained_selected
                    .retain(|path| sessions.iter().any(|session| &session.state_path == path));
                self.retained_sessions = sessions;
            }
            Err(error) => {
                self.database_failure(
                    ErrorField::Retained,
                    format!(
                        "Cannot list local decision copies: {}",
                        Self::folder_error(error)
                    ),
                );
            }
        }
    }

    /// Opens the local decision copies list on request (Database menu, Settings), at any
    /// size (design Sections 13.4, 14.0 item 4).
    pub(crate) fn show_local_copies(&mut self) {
        self.retained_dismissed = false;
        self.check_retained_sessions();
        self.retained_prompt = true;
    }

    pub(crate) fn increase_retained_limit(&mut self) {
        let total: u64 = self
            .retained_sessions
            .iter()
            .map(|session| session.bytes)
            .sum();
        self.settings.unsynced_prompt_bytes = (total / RETAINED_LIMIT_STEP)
            .saturating_add(1)
            .saturating_mul(RETAINED_LIMIT_STEP);
        self.retained_prompt = false;
        self.retained_error = None;
        if let Some(path) = &self.settings_path
            && let Err(error) = platform::save_settings(path, &self.settings)
        {
            self.retained_error = Some(format!(
                "The new limit applies until TurboCull closes; saving settings failed: {error:?}"
            ));
        }
    }

    pub(crate) fn delete_selected_sessions(&mut self) {
        let Some(local_directory) = self.local_directory.clone() else {
            return;
        };
        if !self.retained_confirm {
            return;
        }
        let mut deleted = 0;
        let mut failures = Vec::new();
        for session in &self.retained_sessions {
            if !self.retained_selected.contains(&session.state_path) {
                continue;
            }
            match delete_inactive_session(&local_directory, session) {
                Ok(()) => deleted += 1,
                Err(error) => {
                    failures.push(format!("{}: {}", session.folder, Self::folder_error(error)))
                }
            }
        }
        self.retained_selected.clear();
        self.retained_confirm = false;
        self.retained_status = Some(format!("Deleted {deleted} local decision copy(ies)."));
        self.retained_error = (!failures.is_empty())
            .then(|| format!("Kept (nothing deleted): {}", failures.join("; ")));
        self.check_retained_sessions();
    }

    /// Stops waiting for the final sync. Its thread finishes the staged publication on its
    /// own and then releases the folder; the local database already holds every decision.
    pub(crate) fn close_without_waiting(&mut self, context: &eframe::egui::Context) {
        if let Some((target, open_another, _)) = self.close_after_sync.take() {
            self.pending_sync = None;
            self.syncing_path = None;
            self.sync_error = Some("not finished; local decisions remain saved.".into());
            self.finish_close(target, open_another, context);
        }
    }

    /// Closes now, or asks first while a background job could still be writing. A running
    /// scan is cancelled first and the close runs when it returns.
    pub(crate) fn request_close(&mut self, target: CloseTarget) -> bool {
        if self.close_after_scan_ends(target) {
            false
        } else if self.close_blocked_by_jobs(target) {
            self.close_request = Some(target);
            false
        } else {
            true
        }
    }

    /// **Wait and Close** on a folder keeps it open and culling continues; the after-job bar
    /// asks when the job ends, so the folder never closes under the user. **Force Stop**
    /// cancels the jobs that block `target` and closes when they stop.
    pub(crate) fn resolve_close(&mut self, wait: bool, force: bool) {
        let Some(target) = self.close_request.take() else {
            return;
        };
        if !wait && !force {
            self.open_after_close = None;
            return;
        }
        if force {
            if target == CloseTarget::App {
                for job in &self.conversions {
                    job.cancellation.cancel();
                }
                self.drop_plain_queue();
                self.cancel_plain_jobs();
            }
            if let Some(token) = &self.job_cancellation {
                token.cancel();
            }
        }
        // Waiting for a paused job would never finish.
        if target == CloseTarget::App && !force {
            for job in &self.conversions {
                job.cancellation.resume();
            }
            for job in &self.plain.jobs {
                job.cancellation.resume();
            }
        }
        if let Some(token) = &self.job_cancellation {
            token.resume();
        }
        if target == CloseTarget::Folder && !force {
            self.switch.after_job = Some(crate::app::switch::AfterJob {
                open: self.open_after_close.take(),
                label: self.job_label,
            });
            return;
        }
        self.close_after_jobs = Some(target);
    }

    pub(crate) fn close_folder(&mut self, open_another: bool) {
        self.clear_folder_viewer();
        self.switch.after_job = None;
        self.switch.scan_prompt = None;
        let notice = self.release_folder();
        self.selection.clear();
        self.selected_groups.clear();
        self.group_summaries.clear();
        self.selection_summary = SelectionSummary::default();
        self.selection_status = None;
        self.selection_error = None;
        self.folder_write_enabled = false;
        self.folder_extension = None;
        self.extension_form = Default::default();
        self.discard_prompt = false;
        self.sync_error = None;
        self.sync_message = None;
        self.job_error = None;
        self.job_message = None;
        self.low_memory_warned = false;
        self.low_memory_message = None;
        self.reset_very_large();
        self.convert_dialog = false;
        self.drop_queued_job(crate::app::job_queue::FOLDER_CLOSED);
        if open_another {
            self.folder_path.clear();
        }
        self.folder_error = None;
        self.scan_progress = None;
        self.pending_review.clear();
        self.pending_review_error = None;
        self.review_after = None;
        self.review_history.clear();
        self.review_has_more = false;
        self.conflicts.clear();
        self.conflict_count = 0;
        self.conflict_after = None;
        self.conflict_error = None;
        self.conflict_status = None;
        self.sync_message = notice;
        // A close still running lists the local copies when it ends.
        if !self.closing() {
            self.check_retained_sessions();
        }
    }

    pub(crate) fn retained_sessions_window(&mut self, context: &eframe::egui::Context) {
        let total: u64 = self
            .retained_sessions
            .iter()
            .map(|session| session.bytes)
            .sum();
        let mut increase = false;
        let mut delete = false;
        let mut cancel = false;
        let now = std::time::SystemTime::now();
        let shown = crate::native_window::Dialog::new("Local decision copies", [720.0, 480.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "Decision copies kept on this computer for folders that are not open use {}{}.",
                    mebibytes(total),
                    if total >= self.settings.unsynced_prompt_bytes {
                        format!(", at or above the {} limit", mebibytes(self.settings.unsynced_prompt_bytes))
                    } else {
                        String::new()
                    }
                ));
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "A copy marked \"not published\" may be the only record of those ratings and Keep flags. Deleting a copy cannot be undone; the photos themselves are never touched.",
                );
                let height = crate::native_window::pane_height(ui, 18.5, 8.5);
                crate::appearance::fixed_scroll(ui, "retained-sessions", height, |ui| {
                        for session in &self.retained_sessions {
                            let days = now
                                .duration_since(session.modified)
                                .map_or(0, |age| age.as_secs() / 86_400);
                            let mut selected =
                                self.retained_selected.contains(&session.state_path);
                            let label = format!(
                                "{} - {}, last used {}, {} of {} photo(s) decided, {}",
                                session.folder,
                                mebibytes(session.bytes),
                                if days == 0 { "today".into() } else { format!("{days} day(s) ago") },
                                session.decided_photos,
                                session.photos,
                                if session.pending_sync { "not published" } else { "no pending edits recorded" },
                            );
                            if ui.checkbox(&mut selected, label).changed() {
                                if selected {
                                    self.retained_selected.insert(session.state_path.clone());
                                } else {
                                    self.retained_selected.remove(&session.state_path);
                                }
                            }
                        }
                });
                ui.checkbox(
                    &mut self.retained_confirm,
                    "I understand the selected copies may hold the only record of their decisions",
                );
                ui.horizontal(|ui| {
                    increase = ui.button("Increase Limit").clicked();
                    delete = ui
                        .add_enabled(
                            self.retained_confirm && !self.retained_selected.is_empty(),
                            eframe::egui::Button::new("Delete Selected Unsynced Sessions"),
                        )
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
                crate::appearance::fixed_rows(ui, "retained-notices", 2, |ui| {
                    if let Some(message) = &self.retained_status {
                        ui.label(message);
                    }
                    if let Some(error) = &self.retained_error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                });
            });
        cancel |= shown.close;
        if increase {
            self.increase_retained_limit();
        } else if delete {
            self.delete_selected_sessions();
        } else if cancel {
            self.retained_prompt = false;
            self.retained_dismissed = true;
            self.retained_confirm = false;
        }
    }
}
