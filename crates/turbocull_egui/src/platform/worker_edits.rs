//! Decision commits of the window through the database worker (plan B5c). The window waits a
//! bounded time for the commit. A commit the worker has not started by then is withdrawn and
//! refused with [`FolderSessionError::DatabaseNotResponding`]: nothing was changed. A commit
//! the worker already started cannot be withdrawn: it stays pending, and the window adopts its
//! answer in a later frame ([`FolderSession::commit_reply`]). Either way a decision shows as
//! saved only after its commit returned. Plan B5f-3 sends grouping changes and portable
//! conflict choices the same way; a grouping change rechecks its photos' file versions on the
//! worker thread. Plan B5f-5b-3 sends a photo identity choice the same way; the worker checks
//! that the candidate is still pending before it writes.

use std::time::Duration;

use turbocull_core::db::{
    BulkEdit, BulkEditOutcome, ConflictChoice, DatabaseError, EditOutcome, GapGrouping,
    GroupOutcome, PhotoDecision, PortableConflict, ReviewablePhoto, UngroupOutcome,
    UnresolvedPhotoAlternative,
};
use turbocull_core::filesystem::RelativeLocator;
use turbocull_core::review::PhotoRecordKey;

use super::{FolderSession, FolderSessionError, PhotoRecoveryChoice};

/// A change to commit.
#[derive(Clone, Debug)]
pub enum DecisionEdit {
    /// One photo, refused when it is no longer reviewable.
    One {
        photo: Box<ReviewablePhoto>,
        decision: PhotoDecision,
    },
    /// One bulk transaction over `keys`.
    Many {
        keys: Vec<PhotoRecordKey>,
        edit: BulkEdit,
    },
    Group(GroupEdit),
    /// The chosen decision for exactly the values in `conflict`.
    Conflict {
        conflict: Box<PortableConflict>,
        choice: ConflictChoice,
    },
    /// Same Photo or New Occupant for exactly the pending candidate `alternative`.
    Identity {
        alternative: Box<UnresolvedPhotoAlternative>,
        choice: PhotoRecoveryChoice,
    },
}

/// A grouping change (design Section 7.2).
#[derive(Clone, Debug)]
pub enum GroupEdit {
    /// Group the photos by hand.
    Group(Vec<PhotoRecordKey>),
    /// Move `members` into `target`'s group (or a new group with it).
    With {
        target: PhotoRecordKey,
        members: Vec<PhotoRecordKey>,
    },
    Ungroup(Vec<PhotoRecordKey>),
    /// Group ungrouped photos by capture gap in milliseconds.
    Bursts(u32),
    UngroupBursts,
    Collapse {
        id: String,
        collapsed: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditAnswer {
    One(EditOutcome),
    Many(BulkEditOutcome),
    Grouped(GroupOutcome),
    Ungrouped(UngroupOutcome),
    Bursts(GapGrouping),
    Collapsed(bool),
    /// The local edit sequence the conflict choice was saved as.
    Conflict(i64),
    /// The identity choice was saved.
    Identity,
}

/// What the window knows after its bounded wait.
#[derive(Debug)]
pub enum CommitWait {
    Done(Result<EditAnswer, FolderSessionError>),
    /// The worker started the commit and has not answered; look again with
    /// [`FolderSession::commit_reply`].
    Pending,
}

pub(super) struct EditReply {
    pub(super) generation: u64,
    pub(super) result: Result<EditAnswer, FolderSessionError>,
}

/// Runs on the worker thread, on the worker's connection.
pub(super) fn answer(
    session: &mut FolderSession,
    edit: DecisionEdit,
) -> Result<EditAnswer, FolderSessionError> {
    match edit {
        DecisionEdit::One { photo, decision } => {
            if !session.is_reviewable_root_photo(&photo)? {
                return Err(FolderSessionError::Database(DatabaseError::PhotoNotFound));
            }
            let locator = RelativeLocator::new(vec![photo.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            session
                .edit_photo(&photo.metadata_hash, &locator, decision)
                .map(EditAnswer::One)
        }
        DecisionEdit::Many { keys, edit } => session.edit_photos(&keys, edit).map(EditAnswer::Many),
        DecisionEdit::Group(edit) => match edit {
            GroupEdit::Group(keys) => session.group_photos(&keys).map(EditAnswer::Grouped),
            GroupEdit::With { target, members } => session
                .group_with(&target, &members)
                .map(EditAnswer::Grouped),
            GroupEdit::Ungroup(keys) => session.ungroup_photos(&keys).map(EditAnswer::Ungrouped),
            GroupEdit::Bursts(gap) => session.group_by_capture_gap(gap).map(EditAnswer::Bursts),
            GroupEdit::UngroupBursts => session.ungroup_bursts().map(EditAnswer::Ungrouped),
            GroupEdit::Collapse { id, collapsed } => session
                .set_stack_collapsed(&id, collapsed)
                .map(EditAnswer::Collapsed),
        },
        DecisionEdit::Conflict { conflict, choice } => session
            .resolve_portable_conflict(&conflict, choice)
            .map(EditAnswer::Conflict),
        DecisionEdit::Identity {
            alternative,
            choice,
        } => {
            if !session.is_unresolved_photo_alternative(&alternative)? {
                return Err(FolderSessionError::Database(DatabaseError::PhotoNotFound));
            }
            let locator = RelativeLocator::new(vec![alternative.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            let version =
                alternative
                    .file_version
                    .as_deref()
                    .ok_or(FolderSessionError::Database(
                        DatabaseError::FileVersionUnavailable,
                    ))?;
            session
                .recover_root_arw_conflict(
                    &locator,
                    &alternative.previous_hash,
                    &alternative.candidate_hash,
                    version,
                    choice,
                )
                .map(|_| EditAnswer::Identity)
        }
    }
}

impl FolderSession {
    /// Commits `edit` through the database worker, waiting up to `wait`. `generation`
    /// identifies the commit for [`Self::commit_reply`]; the caller keeps it increasing.
    pub fn commit_decision(
        &self,
        generation: u64,
        edit: DecisionEdit,
        wait: Duration,
    ) -> CommitWait {
        // The worker commits before it answers any later per-frame read (plan B5f-5b-2).
        self.forget_frame_reads();
        match self.page_worker() {
            Ok(worker) => worker.commit(generation, edit, wait),
            Err(error) => CommitWait::Done(Err(error)),
        }
    }

    /// The answer to a pending commit; `None` while the worker is still committing. When the
    /// worker that took the commit is gone, the outcome is not known: an error is returned and
    /// the caller reads the decisions again.
    pub fn commit_reply(&self, generation: u64) -> Option<Result<EditAnswer, FolderSessionError>> {
        let pages = self.pages.borrow();
        match pages.as_ref() {
            Some(worker) if worker.took_commit(generation) => worker.commit_reply(generation),
            _ => Some(Err(super::page_worker::stopped())),
        }
    }
}
