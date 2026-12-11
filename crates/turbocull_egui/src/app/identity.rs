//! Pending identity choices and portable sync conflicts. Both choices are commits through the
//! database worker (plans B5f-3 and B5f-5b-3).

use turbocull_egui::platform::worker_edits::{DecisionEdit, EditAnswer};

use super::decision_commit::CommitKind;
use crate::*;

impl DesktopApp {
    pub(crate) fn select_review(&mut self, alternative: UnresolvedPhotoAlternative) {
        self.clear_review_selection();
        self.review_status = None;
        let Some(folder) = &self.folder else {
            return;
        };
        match folder.read_is_unresolved_alternative(&alternative, self.page_load.read_wait) {
            Ok(true) => {}
            Ok(false) => {
                self.review_error = Some("Candidate is no longer pending; scan again.".into());
                return;
            }
            Err(error) => {
                self.review_error = Some(Self::folder_error(error));
                return;
            }
        }
        let photo = ReviewablePhoto {
            metadata_hash: alternative.candidate_hash.clone(),
            relative_path: alternative.relative_path.clone(),
            rating: 0,
            tagged: false,
            file_version: alternative.file_version.as_ref().unwrap().clone(),
            capture_time: None,
            capture_subsec: None,
            capture_offset: None,
            camera_model: None,
            exposure: Default::default(),
            stack_id: None,
            original_filename: None,
        };
        self.selected_review = Some(alternative);
        if let Some(worker) = &mut self.photo_worker {
            self.review_generation = worker.request_review(photo);
        } else {
            self.review_error = Some("Review worker unavailable; scan again to retry.".into());
        }
    }

    pub(crate) fn confirm_review(&mut self) {
        let (Some(alternative), Some(presented), Some(choice)) = (
            &self.selected_review,
            &self.presented_review,
            self.review_choice,
        ) else {
            return;
        };
        if *alternative != presented.alternative {
            return;
        }
        let alternative = Box::new(alternative.clone());
        let path = alternative.relative_path.clone();
        if self.folder_job_running() {
            self.review_error = Some(
                "A file operation is running in this folder; confirm the photo identity after it finishes.".into(),
            );
            return;
        }
        if self.pending_sync.is_some() {
            self.review_error = Some(SYNC_BUSY_MESSAGE.into());
            return;
        }
        if self.commit_pending() {
            self.review_error = Some(super::decision_commit::COMMIT_STILL_PENDING.into());
            return;
        }
        let edit = DecisionEdit::Identity {
            alternative,
            choice,
        };
        match self.commit_edit(edit, CommitKind::Identity(path.clone())) {
            Some(result) => self.finish_identity_choice(&path, result, false),
            None => {
                self.review_status = None;
                self.review_error = Some(super::decision_commit::CHANGE_PENDING.into());
            }
        }
    }

    /// Adopts the answer to an identity choice, now or (`adopted`) in a later frame (plan
    /// B5f-5b-3). A choice the worker did not take changes nothing and keeps the selection for
    /// a retry; any other answer reads the pending list and the view again.
    pub(crate) fn finish_identity_choice(
        &mut self,
        path: &str,
        result: Result<EditAnswer, FolderSessionError>,
        adopted: bool,
    ) {
        match result {
            Err(error) if !adopted && error.database_unreachable() => {
                self.review_status = None;
                self.review_error = Some(format!(
                    "Photo identity choice not saved: {}",
                    Self::folder_error(error)
                ));
            }
            Ok(_) => {
                self.clear_review_selection();
                self.refresh_review();
                self.load_photo_page(PageRequest::First, PageTarget::First);
                self.refresh_selection_summary();
                self.review_status = Some(format!("Photo identity choice saved for {path}."));
                self.problems
                    .resolve(ProblemKind::IdentityUnresolved, Some(path));
            }
            Err(error) => {
                self.clear_review_selection();
                self.refresh_review();
                if adopted {
                    // The outcome is not known: show what the database holds now.
                    self.load_photo_page(PageRequest::First, PageTarget::First);
                    self.refresh_selection_summary();
                }
                self.review_status = None;
                self.database_failure(
                    ErrorField::Review,
                    format!(
                        "Photo identity choice not saved: {}. Scan again to review current evidence.",
                        Self::folder_error(error)
                    ),
                );
            }
        }
    }

    /// Reads a page of pending identity choices through the database worker. `Err(true)`: the
    /// drive did not answer in time, so the caller keeps the shown list (plan B5f-5b-1);
    /// `Err(false)`: the read failed and was reported.
    pub(crate) fn review_page(
        &mut self,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, bool> {
        let folder = self.folder.as_ref().ok_or(false)?;
        match folder.read_review_page(after, self.page_load.read_wait) {
            Ok(entries) => {
                self.pending_review_error = None;
                Ok(entries)
            }
            Err(error) if error.database_unreachable() => {
                self.pending_review_error = Some(format!(
                    "Cannot load pending photo review: {}",
                    Self::folder_error(error)
                ));
                Err(true)
            }
            Err(error) => {
                self.database_failure(
                    ErrorField::PendingReview,
                    format!(
                        "Cannot load pending photo review: {}",
                        Self::folder_error(error)
                    ),
                );
                Err(false)
            }
        }
    }

    /// Loads the page of equal-time portable conflicts after `after` (a relative path). A drive
    /// that does not answer in time keeps the shown list (plan B5f-5b-1).
    pub(crate) fn refresh_conflicts(&mut self, after: Option<String>) {
        let Some(folder) = &self.folder else {
            return;
        };
        match folder.read_conflicts(after.as_deref(), self.page_load.read_wait) {
            Ok((count, page)) => {
                self.conflict_count = count;
                self.conflicts = page;
                self.conflict_after = after;
                self.conflict_error = None;
            }
            Err(error) if error.database_unreachable() => {
                self.conflict_error = Some(format!(
                    "Cannot load sync conflicts: {}",
                    Self::folder_error(error)
                ));
            }
            Err(error) => {
                self.conflicts.clear();
                self.database_failure(
                    ErrorField::Conflict,
                    format!("Cannot load sync conflicts: {}", Self::folder_error(error)),
                );
            }
        }
    }

    /// Commits the choice for one conflict through the database worker (plan B5f-3).
    pub(crate) fn resolve_conflict(
        &mut self,
        conflict: PortableConflict,
        choice: ConflictChoice,
        context: &eframe::egui::Context,
    ) {
        if self.pending_sync.is_some() {
            self.conflict_error = Some(SYNC_BUSY_MESSAGE.into());
            return;
        }
        if self.folder.is_none() {
            return;
        }
        if self.commit_pending() {
            self.conflict_error = Some(super::decision_commit::COMMIT_STILL_PENDING.into());
            return;
        }
        let edit = DecisionEdit::Conflict {
            conflict: Box::new(conflict.clone()),
            choice,
        };
        let kind = CommitKind::Conflict(Box::new(conflict.clone()));
        match self.commit_edit(edit, kind) {
            Some(result) => self.finish_conflict_choice(&conflict, result, false, context),
            None => {
                self.conflict_status = None;
                self.conflict_error = Some(super::decision_commit::CHANGE_PENDING.into());
            }
        }
    }

    /// Adopts the answer to a conflict choice, now or (`adopted`) in a later frame. The list
    /// is read again either way, so it shows the current values.
    pub(crate) fn finish_conflict_choice(
        &mut self,
        conflict: &PortableConflict,
        result: Result<EditAnswer, FolderSessionError>,
        adopted: bool,
        context: &eframe::egui::Context,
    ) {
        let after = self.conflict_after.clone();
        self.refresh_conflicts(after);
        if self.conflicts.is_empty() && self.conflict_after.is_some() {
            self.refresh_conflicts(None);
        }
        match result {
            Ok(_) => {
                self.conflict_status = Some(format!(
                    "Decision saved for {}; Sync Now publishes it.",
                    conflict.relative_path
                ));
                let selected = self.selected_photo.clone();
                self.refresh_photos(context);
                self.restore_displayed(selected);
            }
            Err(error) => {
                self.conflict_status = None;
                let subject = Some(conflict.relative_path.clone());
                let text = self.problem(
                    ProblemKind::DatabaseFailed,
                    format!(
                        "Choice not saved for {}: {}. The list shows the current values.",
                        conflict.relative_path,
                        Self::folder_error(error)
                    ),
                    subject,
                );
                self.conflict_error = Some(text);
                if adopted {
                    // The outcome is not known: show what the database holds now.
                    let selected = self.selected_photo.clone();
                    self.refresh_photos(context);
                    self.restore_displayed(selected);
                }
            }
        }
    }

    pub(crate) fn refresh_review(&mut self) {
        self.bulk_identity_prompt = None;
        // A resolved identity or a finished scan changes which photos the view lists.
        self.grid.invalidate();
        self.clear_review_selection();
        let result = self.review_page(None);
        // A drive that did not answer keeps both shown lists and is not asked again now.
        if matches!(result, Err(true)) {
            return;
        }
        self.refresh_conflicts(None);
        self.review_after = None;
        self.review_history.clear();
        self.pending_review.clear();
        self.review_has_more = false;
        if let Ok(entries) = result {
            self.review_has_more = entries.len() == REVIEW_PAGE_SIZE;
            self.note_pending_identity(&entries);
            self.pending_review = entries;
        }
    }

    /// Records every photo waiting for an identity choice once, so a choice still outstanding is
    /// there after the list is closed or the log file is read after a restart. An entry that is
    /// already recorded is not recorded again while it is still pending.
    pub(crate) fn note_pending_identity(&mut self, entries: &[UnresolvedPhotoAlternative]) {
        for entry in entries {
            if self
                .problems
                .contains(ProblemKind::IdentityUnresolved, Some(&entry.relative_path))
            {
                continue;
            }
            self.record_problem(
                ProblemKind::IdentityUnresolved,
                "changed on disk; choose Same Photo or New Occupant before rating it",
                Some(entry.relative_path.clone()),
            );
        }
    }

    pub(crate) fn next_review_page(&mut self) {
        if !self.review_has_more {
            return;
        }
        let Some(last) = self.pending_review.last() else {
            return;
        };
        let cursor = (last.relative_path.clone(), last.candidate_hash.clone());
        if let Ok(entries) = self.review_page(Some((&cursor.0, &cursor.1))) {
            if entries.is_empty() {
                self.review_has_more = false;
            } else {
                self.clear_review_selection();
                self.review_history.push(self.review_after.take());
                self.review_after = Some(cursor);
                self.review_has_more = entries.len() == REVIEW_PAGE_SIZE;
                self.pending_review = entries;
            }
        }
    }

    pub(crate) fn previous_review_page(&mut self) {
        let Some(previous) = self.review_history.last().cloned() else {
            return;
        };
        let after = previous
            .as_ref()
            .map(|(path, hash)| (path.as_str(), hash.as_str()));
        if let Ok(entries) = self.review_page(after) {
            self.clear_review_selection();
            self.review_history.pop();
            self.review_after = previous;
            self.review_has_more = entries.len() == REVIEW_PAGE_SIZE;
            self.pending_review = entries;
        }
    }
}
