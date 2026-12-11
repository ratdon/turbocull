//! State reads of the window through the database worker (plan B5b; owner decision
//! 2026-11-25 (b)). The window waits up to a bounded time for the answer; after that the read
//! fails with [`FolderSessionError::DatabaseNotResponding`] and the caller keeps its state, so
//! a sleeping or stalled drive cannot hold the window. Jobs and the worker itself use the
//! direct reads ([`FolderSession::photo_cursor`], [`FolderSession::selected_photo_states`]).
//! Plan B5f-2 adds the one-shot view lookups of the window: a view position, range and count
//! (a grid row move, the followed tile), a short page (a restored group member, the
//! neighbour previews after a settings change) and the shown-photo check at the scan end.
//! Plan B5f-3 adds the group summaries and members and the identity-review candidate check.
//! Plan B5f-5b-1 adds the user-requested lists: the keys of a filter (Select All, an XMP job
//! on the whole folder), the identity review pages and their bulk snapshot, and the sync
//! conflict list. Plan B5f-5b-2 adds the sync status for a close that may sync first.

use std::time::Duration;

use turbocull_core::db::{
    PhotoCursor, PhotoPage, PortableConflict, ReviewablePhoto, SelectedPhotoState, StackSummary,
    SyncStatus, UnresolvedPhotoAlternative,
};
use turbocull_core::review::{PhotoFilter, PhotoOrder, PhotoRecordKey, PhotoView};

use super::page_worker::PageAsk;
use super::{FolderSession, FolderSessionError};

/// How long the window waits for a state read (owner decision 2026-11-25 (b)).
pub const READ_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(super) enum StateRead {
    Cursor(PhotoOrder, PhotoRecordKey),
    States(Vec<PhotoRecordKey>),
    Position(PhotoView, PhotoCursor),
    Range(PhotoView, usize, usize),
    Count(PhotoView),
    Page(PhotoView, PageAsk, usize),
    Listed(Box<ReviewablePhoto>),
    Summaries(Vec<String>),
    Members(Vec<String>),
    Alternative(Box<UnresolvedPhotoAlternative>),
    FilterKeys(PhotoFilter),
    ReviewPage(Option<(String, String)>),
    IdentitySnapshot,
    Conflicts(Option<String>),
    SyncStatus,
}

#[derive(Debug)]
pub(super) enum StateAnswer {
    Cursor(Option<PhotoCursor>),
    States(Vec<SelectedPhotoState>),
    Index(usize),
    Photos(Vec<ReviewablePhoto>),
    Page(PhotoPage),
    Listed(bool),
    Summaries(Vec<StackSummary>),
    Keys(Vec<PhotoRecordKey>),
    Alternatives(Vec<UnresolvedPhotoAlternative>),
    Conflicts(i64, Vec<PortableConflict>),
    SyncStatus(SyncStatus),
}

pub(super) struct ReadReply {
    pub(super) generation: u64,
    pub(super) result: Result<StateAnswer, FolderSessionError>,
}

/// Runs on the worker thread, on the worker's connection.
pub(super) fn answer(
    session: &FolderSession,
    read: StateRead,
) -> Result<StateAnswer, FolderSessionError> {
    match read {
        StateRead::Cursor(order, key) => {
            session.photo_cursor(&order, &key).map(StateAnswer::Cursor)
        }
        StateRead::States(keys) => session
            .selected_photo_states(&keys)
            .map(StateAnswer::States),
        StateRead::Position(view, cursor) => session
            .reviewable_root_photo_position(&view, &cursor)
            .map(StateAnswer::Index),
        StateRead::Range(view, offset, limit) => session
            .reviewable_root_photo_range(&view, offset, limit)
            .map(StateAnswer::Photos),
        StateRead::Count(view) => session
            .reviewable_root_photo_count(&view)
            .map(StateAnswer::Index),
        StateRead::Page(view, ask, limit) => session
            .reviewable_root_photo_page_limited(&view, ask.request(), limit)
            .map(StateAnswer::Page),
        StateRead::Listed(photo) => session
            .is_reviewable_root_photo(&photo)
            .map(StateAnswer::Listed),
        StateRead::Summaries(ids) => session.stack_summaries(&ids).map(StateAnswer::Summaries),
        StateRead::Members(ids) => session.stack_member_keys(&ids).map(StateAnswer::Keys),
        StateRead::Alternative(alternative) => session
            .is_unresolved_photo_alternative(&alternative)
            .map(StateAnswer::Listed),
        StateRead::FilterKeys(filter) => session
            .reviewable_root_photo_keys(&filter)
            .map(StateAnswer::Keys),
        StateRead::ReviewPage(after) => session
            .unresolved_photo_alternatives(
                after
                    .as_ref()
                    .map(|(path, hash)| (path.as_str(), hash.as_str())),
            )
            .map(StateAnswer::Alternatives),
        StateRead::IdentitySnapshot => session
            .pending_identity_snapshot()
            .map(StateAnswer::Alternatives),
        StateRead::Conflicts(after) => {
            let count = session.portable_conflict_count()?;
            let page = session.portable_conflicts(after.as_deref())?;
            Ok(StateAnswer::Conflicts(count, page))
        }
        StateRead::SyncStatus => session.sync_status().map(StateAnswer::SyncStatus),
    }
}

impl FolderSession {
    /// Sends `read` to the database worker, waits up to `wait` and takes the expected answer.
    fn read_through_worker<T>(
        &self,
        read: StateRead,
        wait: Duration,
        take: impl FnOnce(StateAnswer) -> Option<T>,
    ) -> Result<T, FolderSessionError> {
        take(self.page_worker()?.read(read, wait)?).ok_or(FolderSessionError::DatabaseNotOpen)
    }

    /// [`Self::photo_cursor`] through the database worker, waiting up to `wait`.
    pub fn read_photo_cursor(
        &self,
        order: &PhotoOrder,
        key: &PhotoRecordKey,
        wait: Duration,
    ) -> Result<Option<PhotoCursor>, FolderSessionError> {
        let read = StateRead::Cursor(*order, key.clone());
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Cursor(cursor) => Some(cursor),
            _ => None,
        })
    }

    /// [`Self::selected_photo_states`] through the database worker, waiting up to `wait`.
    /// No keys: no read.
    pub fn read_photo_states(
        &self,
        keys: &[PhotoRecordKey],
        wait: Duration,
    ) -> Result<Vec<SelectedPhotoState>, FolderSessionError> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let read = StateRead::States(keys.to_vec());
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::States(states) => Some(states),
            _ => None,
        })
    }

    /// [`Self::reviewable_root_photo_position`] through the database worker.
    pub fn read_view_position(
        &self,
        view: &PhotoView,
        cursor: &PhotoCursor,
        wait: Duration,
    ) -> Result<usize, FolderSessionError> {
        let read = StateRead::Position(*view, cursor.clone());
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Index(position) => Some(position),
            _ => None,
        })
    }

    /// [`Self::reviewable_root_photo_range`] through the database worker.
    pub fn read_view_range(
        &self,
        view: &PhotoView,
        offset: usize,
        limit: usize,
        wait: Duration,
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        let read = StateRead::Range(*view, offset, limit);
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Photos(photos) => Some(photos),
            _ => None,
        })
    }

    /// [`Self::reviewable_root_photo_count`] through the database worker.
    pub fn read_view_count(
        &self,
        view: &PhotoView,
        wait: Duration,
    ) -> Result<usize, FolderSessionError> {
        self.read_through_worker(StateRead::Count(*view), wait, |answer| match answer {
            StateAnswer::Index(count) => Some(count),
            _ => None,
        })
    }

    /// [`Self::reviewable_root_photo_page_limited`] through the database worker.
    pub fn read_view_page(
        &self,
        view: &PhotoView,
        ask: PageAsk,
        limit: usize,
        wait: Duration,
    ) -> Result<PhotoPage, FolderSessionError> {
        let read = StateRead::Page(*view, ask, limit);
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Page(page) => Some(page),
            _ => None,
        })
    }

    /// [`Self::is_reviewable_root_photo`] through the database worker.
    pub fn read_is_listed(
        &self,
        photo: &ReviewablePhoto,
        wait: Duration,
    ) -> Result<bool, FolderSessionError> {
        let read = StateRead::Listed(Box::new(photo.clone()));
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Listed(listed) => Some(listed),
            _ => None,
        })
    }

    /// [`Self::stack_summaries`] through the database worker. No ids: no read.
    pub fn read_stack_summaries(
        &self,
        ids: &[String],
        wait: Duration,
    ) -> Result<Vec<StackSummary>, FolderSessionError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let read = StateRead::Summaries(ids.to_vec());
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Summaries(summaries) => Some(summaries),
            _ => None,
        })
    }

    /// [`Self::stack_member_keys`] through the database worker. No ids: no read.
    pub fn read_stack_members(
        &self,
        ids: &[String],
        wait: Duration,
    ) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let read = StateRead::Members(ids.to_vec());
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Keys(keys) => Some(keys),
            _ => None,
        })
    }

    /// [`Self::is_unresolved_photo_alternative`] through the database worker.
    pub fn read_is_unresolved_alternative(
        &self,
        alternative: &UnresolvedPhotoAlternative,
        wait: Duration,
    ) -> Result<bool, FolderSessionError> {
        let read = StateRead::Alternative(Box::new(alternative.clone()));
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Listed(pending) => Some(pending),
            _ => None,
        })
    }

    /// [`Self::reviewable_root_photo_keys`] through the database worker.
    pub fn read_filter_keys(
        &self,
        filter: &PhotoFilter,
        wait: Duration,
    ) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        self.read_through_worker(
            StateRead::FilterKeys(*filter),
            wait,
            |answer| match answer {
                StateAnswer::Keys(keys) => Some(keys),
                _ => None,
            },
        )
    }

    /// [`Self::unresolved_photo_alternatives`] through the database worker.
    pub fn read_review_page(
        &self,
        after: Option<(&str, &str)>,
        wait: Duration,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, FolderSessionError> {
        let after = after.map(|(path, hash)| (path.to_owned(), hash.to_owned()));
        self.read_through_worker(StateRead::ReviewPage(after), wait, alternatives)
    }

    /// [`Self::pending_identity_snapshot`] through the database worker: every page is read
    /// on the worker, within one wait.
    pub fn read_identity_snapshot(
        &self,
        wait: Duration,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, FolderSessionError> {
        self.read_through_worker(StateRead::IdentitySnapshot, wait, alternatives)
    }

    /// The sync conflict count and the page after `after`, in one read through the worker.
    pub fn read_conflicts(
        &self,
        after: Option<&str>,
        wait: Duration,
    ) -> Result<(i64, Vec<PortableConflict>), FolderSessionError> {
        let read = StateRead::Conflicts(after.map(str::to_owned));
        self.read_through_worker(read, wait, |answer| match answer {
            StateAnswer::Conflicts(count, page) => Some((count, page)),
            _ => None,
        })
    }

    /// [`Self::sync_status`] through the database worker, for a one-shot decision (a close
    /// that may sync first). Each frame uses [`Self::frame_sync_status`] instead.
    pub fn read_sync_status(&self, wait: Duration) -> Result<SyncStatus, FolderSessionError> {
        self.read_through_worker(StateRead::SyncStatus, wait, |answer| match answer {
            StateAnswer::SyncStatus(status) => Some(status),
            _ => None,
        })
    }
}

fn alternatives(answer: StateAnswer) -> Option<Vec<UnresolvedPhotoAlternative>> {
    match answer {
        StateAnswer::Alternatives(entries) => Some(entries),
        _ => None,
    }
}
