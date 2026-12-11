//! The grid's listing through the database worker (plan B5f-2b). The grid asks for one index
//! page or one set of records at a time and does not wait more than a short bounded time:
//! a later frame adopts the answer, so a stalled drive cannot hold the window. Only the
//! latest request is kept in the worker's mailbox; replies carry its generation.

use std::time::Duration;

use turbocull_core::db::{PhotoCursor, ReviewablePhoto};
use turbocull_core::review::{PhotoRecordKey, PhotoView};

use super::{FolderSession, FolderSessionError};

#[derive(Debug)]
pub enum GridAsk {
    /// The next page of the view's ordered keys after `after`.
    IndexPage {
        view: PhotoView,
        after: Option<PhotoCursor>,
        limit: usize,
    },
    /// The records of `keys`, in that order.
    Records(Vec<PhotoRecordKey>),
}

#[derive(Debug)]
pub enum GridAnswer {
    IndexPage(Vec<(PhotoRecordKey, PhotoCursor)>),
    Records(Vec<ReviewablePhoto>),
}

pub(super) struct GridReply {
    pub(super) generation: u64,
    pub(super) result: Result<GridAnswer, FolderSessionError>,
}

/// What a look for a grid answer found.
#[derive(Debug)]
pub enum GridPoll {
    Answer(Result<GridAnswer, FolderSessionError>),
    /// Not answered yet.
    Waiting,
    /// The worker that took the request is gone (an idle close, a failed listing change):
    /// the request must be sent again.
    Lost,
}

/// Runs on the worker thread, on the worker's connection.
pub(super) fn answer(
    session: &FolderSession,
    ask: GridAsk,
) -> Result<GridAnswer, FolderSessionError> {
    match ask {
        GridAsk::IndexPage { view, after, limit } => session
            .reviewable_root_photo_index_page(&view, after.as_ref(), limit)
            .map(GridAnswer::IndexPage),
        GridAsk::Records(keys) => session
            .reviewable_photos_by_keys(&keys)
            .map(GridAnswer::Records),
    }
}

impl FolderSession {
    /// Sends a grid listing request to the database worker, replacing one not taken yet,
    /// and starts the worker when none runs. Counts as a use of the database, as the
    /// direct grid reads did, so an idle close does not stop a listing in progress.
    pub fn request_grid(&self, generation: u64, ask: GridAsk) -> Result<(), FolderSessionError> {
        self.last_use.set(std::time::Instant::now());
        self.page_worker()?.request_grid(generation, ask);
        Ok(())
    }

    /// The answer to the grid request `generation`, waiting up to `wait` (zero: only look).
    pub fn grid_reply(&self, generation: u64, wait: Duration) -> GridPoll {
        let pages = self.pages.borrow();
        let Some(worker) = pages.as_ref() else {
            return GridPoll::Lost;
        };
        match worker.grid_reply(generation, wait) {
            Some(Ok(reply)) => GridPoll::Answer(reply.result),
            Some(Err(())) => GridPoll::Lost,
            None => GridPoll::Waiting,
        }
    }
}
