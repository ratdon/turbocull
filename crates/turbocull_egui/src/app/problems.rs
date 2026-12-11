//! Failure recording and the text shown for folder errors (nothing fails silently).

use crate::*;

impl DesktopApp {
    /// Records a failure so nothing fails silently (owner decision 2026-10-03): into the
    /// bounded in-app log, and appended to the log file beside the settings when there is one.
    /// A log file that cannot be written is itself counted, and the count is shown in the list
    /// rather than swallowed.
    pub(crate) fn record_problem(
        &mut self,
        kind: ProblemKind,
        summary: impl Into<String>,
        subject: Option<String>,
    ) {
        let line = self
            .problems
            .record(kind, summary, subject, Self::now_micros());
        let Some(path) = self.problem_log.clone() else {
            return;
        };
        if crate::platform::append_problem_line(&path, &line).is_err() {
            self.problems.note_unwritten();
        }
    }

    /// Records a failure and hands back the same text, so a site that shows a failure in place
    /// keeps it in the log with one call (owner decision 2026-10-03).
    pub(crate) fn problem(
        &mut self,
        kind: ProblemKind,
        summary: impl Into<String>,
        subject: Option<String>,
    ) -> String {
        let text = summary.into();
        self.record_problem(kind, text.clone(), subject);
        text
    }

    /// A copy, move or rename that could not proceed or stopped, shown in the job area and kept
    /// in the failure log.
    pub(crate) fn refuse_transfer(&mut self, summary: impl Into<String>) {
        let text = self.problem(ProblemKind::TransferRefused, summary, None);
        self.show_error(ErrorField::Job, text);
    }

    /// A conversion that could not be started or finished, shown with the conversion and kept in
    /// the failure log.
    pub(crate) fn conversion_failure(&mut self, summary: impl Into<String>) {
        let text = self.problem(ProblemKind::ConversionFailed, summary, None);
        self.show_error(ErrorField::Conversion, text);
    }

    /// A database operation the local state refused or lost, shown where it happened, kept in
    /// the failure log, and shown in an OK dialog (owner decision 2026-10-19 (c): failures get
    /// a dialog; other errors stay in the status bar's error row). `field` names the message
    /// field that shows it.
    pub(crate) fn database_failure(&mut self, field: ErrorField, summary: impl Into<String>) {
        let subject = None;
        let text = self.problem(ProblemKind::DatabaseFailed, summary, subject);
        let title = match field {
            ErrorField::Folder => "Folder problem",
            ErrorField::Sync => "Folder database sync failed",
            ErrorField::Conflict => "Sync conflict not resolved",
            ErrorField::Review | ErrorField::PendingReview => "Photo review failed",
            ErrorField::Retained => "Saved decisions problem",
            ErrorField::Job => "File job failed",
            ErrorField::Conversion => "JPEG conversion failed",
        };
        self.report_blocking(title, text.clone());
        self.show_error(field, text);
    }

    /// Puts a message in one of the window's own error fields.
    pub(crate) fn show_error(&mut self, field: ErrorField, text: String) {
        match field {
            ErrorField::Folder => self.folder_error = Some(text),
            ErrorField::Sync => self.sync_error = Some(text),
            ErrorField::Conflict => self.conflict_error = Some(text),
            ErrorField::Review => self.review_error = Some(text),
            ErrorField::PendingReview => self.pending_review_error = Some(text),
            ErrorField::Retained => self.retained_error = Some(text),
            ErrorField::Job => self.job_error = Some(text),
            ErrorField::Conversion => self.convert_error = Some(text),
        }
    }

    /// Microseconds since the Unix epoch, for the failure log's timestamps.
    pub(crate) fn now_micros() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_micros())
            .unwrap_or_default()
    }

    pub(crate) fn folder_error(error: FolderSessionError) -> String {
        match error {
            FolderSessionError::Lock(FolderLockError::AlreadyOwned) => {
                "Another instance is working on the same directory.".into()
            }
            FolderSessionError::Lock(FolderLockError::IdentityUnavailable) => {
                "Cannot verify this folder's identity.".into()
            }
            FolderSessionError::Lock(FolderLockError::IdentityChanged) => {
                "Folder identity changed while opening; reopen the folder.".into()
            }
            FolderSessionError::Lock(FolderLockError::Io(error)) => {
                format!("Cannot open folder: {error}")
            }
            FolderSessionError::LocalStorageUnavailable => {
                "Cannot locate a user-local lock directory.".into()
            }
            FolderSessionError::StateIo(error) => {
                format!("Cannot access local folder state: {error}")
            }
            FolderSessionError::InvalidLocalStatePath => {
                "Local folder state is not a regular database file; nothing was replaced.".into()
            }
            FolderSessionError::DatabaseAlreadyOpen => "Local folder state is already open.".into(),
            FolderSessionError::DatabaseNotOpen => "Local folder state is not open.".into(),
            FolderSessionError::EarlierFolderState(earlier) => earlier_state_text(&earlier),
            FolderSessionError::EarlierStateNameTaken => {
                "The earlier folder's saved decisions could not be kept aside: another copy already uses that name. Nothing was changed.".into()
            }
            FolderSessionError::EarlierStateInUse => {
                "The earlier folder's saved decisions are in use by another window or instance; nothing was changed.".into()
            }
            FolderSessionError::LocalStateInUse => {
                "This folder's saved decisions are still in use; nothing was deleted. Try again when background work has finished.".into()
            }
            FolderSessionError::UnpublishedLocalCopy(local) => {
                turbocull_egui::summaries::unpublished_local_copy_text(&local)
            }
            FolderSessionError::DestinationUnpublishedLocalCopy(local) => {
                turbocull_egui::summaries::destination_unpublished_text(&local)
            }
            FolderSessionError::FolderDatabaseUnrecognized(error) => {
                turbocull_egui::summaries::unrecognized_folder_database_text(&error)
            }
            FolderSessionError::DirectMode => {
                "Decisions are saved directly in this folder's .turbocull.db; there is nothing to sync.".into()
            }
            FolderSessionError::InvalidPortableStatePath => {
                "Portable folder state is not a regular database file; nothing was replaced.".into()
            }
            FolderSessionError::PortableDatabaseBusy => {
                "Portable database journal files are present; sync was refused until they are safely closed.".into()
            }
            FolderSessionError::PortableStateChanged => {
                "Portable database changed during synchronization; local decisions remain saved.".into()
            }
            FolderSessionError::PortableIdentityUncertain => {
                "Cannot associate this portable database with different physical media; both states were preserved.".into()
            }
            FolderSessionError::ReadOnlySource => {
                format!("{}; decisions remain saved on this computer.", turbocull_egui::constants::READ_ONLY_FOLDER)
            }
            FolderSessionError::InterruptedOperations(count) => format!(
                "{count} interrupted copy, move or rename {} must be finished before this folder is scanned. With folders writable (Settings > Advanced), press Scan Photos or Sync Now to finish {} as planned; saved decisions are unchanged.",
                if count == 1 { "operation" } else { "operations" },
                if count == 1 { "it" } else { "them" },
            ),
            FolderSessionError::SameFolder => {
                "The destination is the source folder; choose a different folder.".into()
            }
            FolderSessionError::NotAFolder(path) => format!(
                "{} is not an existing folder or database file given as a full path (links are refused); nothing was changed.",
                path.display()
            ),
            FolderSessionError::NoMatchingPhotos => {
                "No photo in that database matches a photo in this folder; nothing was merged."
                    .into()
            }
            error @ FolderSessionError::MultiplePhotoCandidates(_) => {
                turbocull_egui::summaries::folder_error(error)
            }
            FolderSessionError::RetainedSessionChanged => {
                "it changed since it was listed; list the copies again".into()
            }
            FolderSessionError::DestinationReadOnly => {
                format!("{}.", turbocull_egui::constants::READ_ONLY_TARGETS)
            }
            FolderSessionError::DestinationUnavailable(path) => format!(
                "The destination folder became unavailable: {}. The transfer has been paused.",
                path.display()
            ),
            FolderSessionError::SyncCancelled => {
                "Sync cancelled — no changes published".into()
            }
            FolderSessionError::DestinationStateFromOtherFolder(folders) => {
                other_folder_text(&folders)
            }
            FolderSessionError::Transfer(error) => transfer_error(error),
            FolderSessionError::CollisionChoices(questions) => {
                collision_question_text(questions.len())
            }
            FolderSessionError::DecisionChoices(ties) => decision_question_text(ties.len()),
            FolderSessionError::Export(error) => export_error(error),
            FolderSessionError::ExportTarget(path) => format!(
                "{} is not an existing folder (links are refused); nothing was converted.",
                path.display()
            ),
            FolderSessionError::Provider(error) => {
                format!("Cannot read source folder: {error}")
            }
            FolderSessionError::Database(
                turbocull_core::db::DatabaseError::FolderIdentityMismatch,
            ) => {
                "This folder's saved state belongs to another folder; nothing was changed."
                    .into()
            }
            FolderSessionError::Database(DatabaseError::PortableConflictsUnresolved(count)) => {
                format!(
                    "{count} photo(s) have different decisions saved at the same time here and in the folder database. Choose one for each under Sync conflicts first; both are kept until then."
                )
            }
            FolderSessionError::Database(DatabaseError::PhotosInDifferentGroups) => {
                "The selected photos are in different groups; ungroup one group first.".into()
            }
            FolderSessionError::Database(DatabaseError::InvalidManualStack) => {
                "Select at least two photos to make a new group.".into()
            }
            FolderSessionError::Database(DatabaseError::TransferUnsupported("stacked photo")) => {
                "A grouped photo in the destination cannot be replaced; ungroup it there first.".into()
            }
            FolderSessionError::Database(error) => {
                format!("Cannot open local folder state: {error:?}")
            }
            FolderSessionError::Preview(
                turbocull_core::preview::PreviewError::DecoderUnavailable,
            ) => turbocull_egui::constants::HEIF_DECODER_UNAVAILABLE.into(),
            FolderSessionError::Preview(turbocull_core::preview::PreviewError::Undecodable(
                message,
            )) => format!("HEIF could not be decoded: {message}"),
            FolderSessionError::Preview(turbocull_core::preview::PreviewError::Unavailable) => {
                turbocull_egui::constants::NO_EMBEDDED_PREVIEW.into()
            }
            FolderSessionError::Preview(error) => {
                format!("Embedded preview unavailable: {error:?}")
            }
            FolderSessionError::FolderDriveUnavailable(reason) => {
                turbocull_egui::summaries::drive_unavailable_text(&reason)
            }
            FolderSessionError::DatabaseNotResponding(wait) => {
                turbocull_egui::summaries::not_responding_text(wait)
            }
            FolderSessionError::DatabaseWorkerOpen(reason) => {
                turbocull_egui::summaries::worker_open_text(&reason)
            }
        }
    }
}
