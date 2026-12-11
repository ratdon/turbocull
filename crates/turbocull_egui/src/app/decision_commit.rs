//! Decision commits through the session's database worker (plan B5c). A rating or Keep change
//! shows as saved only after its commit returned. The window waits up to
//! [`super::page_load::PageLoad::read_wait`]: a commit the worker did not start by then is
//! refused with nothing changed; a commit it started stays pending, other edits are refused
//! until it answers, and its answer is adopted in a later frame. Grouping changes, conflict
//! choices (plan B5f-3) and photo identity choices (plan B5f-5b-3) follow the same rules; their
//! answers go to [`DesktopApp::finish_group_edit`], [`DesktopApp::finish_conflict_choice`] and
//! [`DesktopApp::finish_identity_choice`].

use turbocull_core::db::{BulkEditOutcome, PortableConflict};
use turbocull_egui::platform::worker_edits::{CommitWait, DecisionEdit, EditAnswer};

use super::group_edits::GroupFinish;
use super::page_load::PAGE_POLL;
use crate::*;

/// Shown while a commit the worker started has not answered.
pub(crate) const COMMIT_PENDING: &str = "Saving the decision: the folder database has not answered yet (the drive may be asleep or busy). The shown values change when it is saved.";
/// Shown while a grouping change or conflict choice the worker started has not answered.
pub(crate) const CHANGE_PENDING: &str = "Saving the change: the folder database has not answered yet (the drive may be asleep or busy). The view changes when it is saved.";
/// An edit refused while an earlier commit is pending.
pub(crate) const COMMIT_STILL_PENDING: &str =
    "Not changed: the previous change is still being saved. Try again when it is saved.";

/// What a commit changes, so its answer is adopted the same way now or in a later frame.
#[derive(Clone, Debug)]
pub(crate) enum CommitKind {
    /// The shown photo's rating or Keep mark.
    One,
    /// A selection (bulk) edit: its messages go to the selection line.
    Bulk,
    Group(GroupFinish),
    Conflict(Box<PortableConflict>),
    /// A photo identity choice for the file at this relative path.
    Identity(String),
}

#[derive(Clone, Debug)]
pub(crate) struct PendingCommit {
    generation: u64,
    kind: CommitKind,
}

/// The selection line after a saved bulk edit.
pub(crate) fn bulk_saved_text(outcome: BulkEditOutcome) -> String {
    match outcome {
        BulkEditOutcome::Unchanged => "Selected photos already had that value.".into(),
        BulkEditOutcome::Changed { photos, .. } => {
            format!("Saved the change to {photos} selected photo(s).")
        }
    }
}

impl DesktopApp {
    pub(crate) fn commit_pending(&self) -> bool {
        self.page_load.commit.is_some()
    }

    /// Commits `edit` through the database worker. `None`: the worker started the commit and
    /// has not answered; [`Self::check_commits`] adopts the answer later.
    pub(crate) fn commit_edit(
        &mut self,
        edit: DecisionEdit,
        kind: CommitKind,
    ) -> Option<Result<EditAnswer, FolderSessionError>> {
        let Some(folder) = &self.folder else {
            return Some(Err(FolderSessionError::DatabaseNotOpen));
        };
        self.page_load.commit_generation += 1;
        let generation = self.page_load.commit_generation;
        match folder.commit_decision(generation, edit, self.page_load.read_wait) {
            CommitWait::Done(result) => Some(result),
            CommitWait::Pending => {
                self.page_load.commit = Some(PendingCommit { generation, kind });
                None
            }
        }
    }

    /// Each frame: adopts the answer to a pending commit. After a decision commit the shown
    /// decisions are read again from the database whatever the answer was, so they show what
    /// was saved; a grouping change or conflict choice lists the view again.
    pub(crate) fn check_commits(&mut self, context: &eframe::egui::Context) {
        let Some(generation) = self
            .page_load
            .commit
            .as_ref()
            .map(|pending| pending.generation)
        else {
            return;
        };
        let Some(folder) = &self.folder else {
            self.page_load.commit = None;
            return;
        };
        let Some(result) = folder.commit_reply(generation) else {
            context.request_repaint_after(PAGE_POLL);
            return;
        };
        let Some(PendingCommit { kind, .. }) = self.page_load.commit.take() else {
            return;
        };
        for line in [
            &mut self.image_error,
            &mut self.selection_error,
            &mut self.conflict_error,
            &mut self.review_error,
        ] {
            if matches!(
                line.as_deref(),
                Some(COMMIT_PENDING | CHANGE_PENDING | COMMIT_STILL_PENDING)
            ) {
                *line = None;
            }
        }
        let line = match kind {
            CommitKind::Group(finish) => {
                self.finish_group_edit(finish, result, true);
                return;
            }
            CommitKind::Conflict(conflict) => {
                self.finish_conflict_choice(&conflict, result, true, context);
                return;
            }
            CommitKind::Identity(path) => {
                self.finish_identity_choice(&path, result, true);
                return;
            }
            CommitKind::Bulk => &mut self.selection_error,
            CommitKind::One => &mut self.image_error,
        };
        match result {
            Ok(EditAnswer::Many(outcome)) => {
                self.selection_status = Some(bulk_saved_text(outcome));
            }
            Ok(_) => self.folder_error = None,
            Err(error) => {
                *line = Some(format!(
                    "The decision save did not finish normally: {}. The shown decisions were read again from the database.",
                    Self::folder_error(error)
                ));
            }
        }
        self.refresh_decisions_in_place(context);
    }
}
