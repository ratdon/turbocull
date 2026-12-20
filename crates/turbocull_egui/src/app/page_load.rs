//! Review-page loads through the session's database worker (plan B5a). A load waits a short
//! bounded time for its answer, so a fast drive shows the page in the same frame; a slower one
//! leaves the shown page in place and the answer is adopted in a later frame. Only the answer
//! to the latest load is adopted (matched by generation).

use std::time::{Duration, Instant};

use turbocull_egui::constants::DRIVE_NOT_RESPONDING_AFTER;
use turbocull_egui::platform::page_worker::{
    ListedSlice, PageAnswer, PageAsk, PageJob, PageOutcome, PageReply,
};
use turbocull_egui::platform::worker_reads::READ_WAIT;

use crate::*;

/// How long a page load waits on the window thread before the answer is left to a later frame.
const PAGE_WAIT: Duration = Duration::from_millis(50);
/// Window tests expect a page in place when the load returns; a busy test machine may take
/// longer than [`PAGE_WAIT`].
const TEST_PAGE_WAIT: Duration = Duration::from_secs(10);
/// How often a frame looks for a late answer.
pub(crate) const PAGE_POLL: Duration = Duration::from_millis(20);
/// How often the "Drive not responding" note looks for the answer that clears it.
const NOTE_POLL: Duration = Duration::from_millis(250);

pub(crate) struct PageLoad {
    generation: u64,
    /// The load still waiting for its answer, and where it shows a photo.
    pub(crate) pending: Option<(u64, PageTarget)>,
    pub(crate) wait: Duration,
    /// How long a state read or a decision commit waits before it is refused (plan B5b, B5c).
    pub(crate) read_wait: Duration,
    /// Identifies each decision commit sent to the database worker (plan B5c).
    pub(crate) commit_generation: u64,
    /// A commit the worker started and has not answered.
    pub(crate) commit: Option<super::decision_commit::PendingCommit>,
}

impl Default for PageLoad {
    fn default() -> Self {
        Self {
            generation: 0,
            pending: None,
            wait: if cfg!(test) {
                TEST_PAGE_WAIT
            } else {
                PAGE_WAIT
            },
            read_wait: if cfg!(test) {
                TEST_PAGE_WAIT
            } else {
                READ_WAIT
            },
            commit_generation: 0,
            commit: None,
        }
    }
}

impl DesktopApp {
    /// The sort position of `key` in the current order, read through the database worker.
    pub(crate) fn read_cursor(
        &self,
        key: &PhotoRecordKey,
    ) -> Result<Option<PhotoCursor>, FolderSessionError> {
        let folder = self
            .folder
            .as_ref()
            .ok_or(FolderSessionError::DatabaseNotOpen)?;
        folder.read_photo_cursor(&self.photo_view.order, key, self.page_load.read_wait)
    }

    /// Current ratings and Keep marks of `keys`, read through the database worker.
    pub(crate) fn read_states(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<turbocull_core::db::SelectedPhotoState>, FolderSessionError> {
        let folder = self
            .folder
            .as_ref()
            .ok_or(FolderSessionError::DatabaseNotOpen)?;
        folder.read_photo_states(keys, self.page_load.read_wait)
    }

    fn reading_folder(&self) -> Result<&FolderSession, FolderSessionError> {
        self.folder
            .as_ref()
            .ok_or(FolderSessionError::DatabaseNotOpen)
    }

    pub(crate) fn navigation_view(&self) -> turbocull_core::review::PhotoView {
        let mut view = self.photo_view;
        view.stacks &= !self.layout.fullscreen;
        view
    }

    /// The view index of `cursor`, read through the database worker (plan B5f-2).
    pub(crate) fn read_position(&self, cursor: &PhotoCursor) -> Result<usize, FolderSessionError> {
        self.reading_folder()?.read_view_position(
            &self.navigation_view(),
            cursor,
            self.page_load.read_wait,
        )
    }

    /// Up to `limit` photos of the view from `offset`, read through the database worker.
    pub(crate) fn read_range(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        self.reading_folder()?.read_view_range(
            &self.navigation_view(),
            offset,
            limit,
            self.page_load.read_wait,
        )
    }

    /// How many photos the view lists, read through the database worker.
    pub(crate) fn read_count(&self) -> Result<usize, FolderSessionError> {
        self.reading_folder()?
            .read_view_count(&self.navigation_view(), self.page_load.read_wait)
    }

    /// A page of at most `limit` photos, read through the database worker.
    pub(crate) fn read_page(
        &self,
        request: PageRequest<'_>,
        limit: usize,
    ) -> Result<PhotoPage, FolderSessionError> {
        self.reading_folder()?.read_view_page(
            &self.navigation_view(),
            PageAsk::from_request(request),
            limit,
            self.page_load.read_wait,
        )
    }

    /// Whether the folder still lists `photo` unchanged, read through the database worker.
    pub(crate) fn read_is_listed(
        &self,
        photo: &ReviewablePhoto,
    ) -> Result<bool, FolderSessionError> {
        self.reading_folder()?
            .read_is_listed(photo, self.page_load.read_wait)
    }

    /// Loads a review page through the database worker. Returns `true` when the page was
    /// adopted now; `false` when nothing was adopted or the answer arrives in a later frame.
    pub(crate) fn load_photo_page(&mut self, request: PageRequest<'_>, target: PageTarget) -> bool {
        self.load_page(PageAsk::from_request(request), target)
    }

    /// The page starting at the cursor or, when that is empty, the page before it.
    pub(crate) fn load_page_at_or_before(&mut self, cursor: &PhotoCursor) -> bool {
        self.load_page(
            PageAsk::StartingAtOrBefore(cursor.clone()),
            PageTarget::Keep,
        )
    }

    fn load_page(&mut self, ask: PageAsk, target: PageTarget) -> bool {
        let job = PageJob {
            view: self.navigation_view(),
            listed: self.listed_slice(&ask),
            ask,
            extent: self.neighbour_page_extent(),
        };
        let Some(folder) = &mut self.folder else {
            return false;
        };
        self.page_load.generation += 1;
        let generation = self.page_load.generation;
        self.page_load.pending = None;
        if let Err(error) = folder.request_page(generation, job) {
            self.image_error = Some(format!("Cannot list photos: {}", Self::folder_error(error)));
            return false;
        }
        match folder.page_reply(generation, self.page_load.wait) {
            Some(reply) => self.apply_page_reply(reply, target),
            None => {
                self.page_load.pending = Some((generation, target));
                false
            }
        }
    }

    /// Each frame: adopts the answer to a load that did not arrive in time.
    pub(crate) fn check_pages(&mut self, context: &eframe::egui::Context) {
        let Some((generation, target)) = self.page_load.pending else {
            return;
        };
        let Some(folder) = &self.folder else {
            self.page_load.pending = None;
            return;
        };
        match folder.page_reply(generation, Duration::ZERO) {
            Some(reply) => {
                self.page_load.pending = None;
                self.apply_page_reply(reply, target);
            }
            None => context.request_repaint_after(PAGE_POLL),
        }
    }

    /// Forgets a load still waiting; its answer is ignored.
    pub(crate) fn forget_page_load(&mut self) {
        self.page_load.pending = None;
    }

    /// How long the oldest unanswered database request has waited at `now`, once that is
    /// [`DRIVE_NOT_RESPONDING_AFTER`] or more (plan B5d).
    pub(crate) fn drive_not_responding(&self, now: Instant) -> Option<Duration> {
        self.folder
            .as_ref()?
            .database_waiting(now)
            .filter(|waited| *waited >= DRIVE_NOT_RESPONDING_AFTER)
    }

    /// Each frame: while a database request is unanswered, repaints so the folder bar shows
    /// "Drive not responding" when it is due and hides it when the answer arrives.
    pub(crate) fn watch_database_wait(&self, context: &eframe::egui::Context, now: Instant) {
        let Some(waited) = self.folder.as_ref().and_then(|f| f.database_waiting(now)) else {
            return;
        };
        let due = DRIVE_NOT_RESPONDING_AFTER.saturating_sub(waited);
        context.request_repaint_after(if due.is_zero() { NOTE_POLL } else { due });
    }

    fn apply_page_reply(&mut self, reply: PageReply, target: PageTarget) -> bool {
        match reply.result {
            Err(error) => {
                self.image_error =
                    Some(format!("Cannot list photos: {}", Self::folder_error(error)));
                false
            }
            Ok(PageOutcome::NoneAfter) => {
                self.photo_page_has_next = false;
                false
            }
            Ok(PageOutcome::NoneBefore) => {
                self.photo_page_has_previous = false;
                false
            }
            Ok(PageOutcome::Page(PageAnswer {
                page,
                before,
                after,
                filter_hidden,
            })) => {
                self.neighbours_before = before;
                self.neighbours_after = after;
                self.adopt_photo_page(page, filter_hidden);
                self.finish_photo_page(target);
                true
            }
        }
    }

    /// The part of the grid's listed keys that covers the requested page, so the worker
    /// resolves it by key instead of querying the view again, which is what a page-crossing
    /// jump spent (bugs.md finding 10). `None` sends the load to the view query, which is
    /// authoritative; nothing here is guessed.
    fn listed_slice(&self, ask: &PageAsk) -> Option<ListedSlice> {
        let (locator, side) = match ask {
            PageAsk::First => return None,
            PageAsk::StartingAt(cursor) | PageAsk::StartingAtOrBefore(cursor) => {
                (cursor.relative_path.as_str(), PageSide::At)
            }
            PageAsk::After(cursor) => (cursor.relative_path.as_str(), PageSide::After),
            PageAsk::Before(cursor) => (cursor.relative_path.as_str(), PageSide::Before),
        };
        self.folder.as_ref()?;
        let keys = self.grid.index_keys()?;
        let listed = keys.len();
        let position = self.grid.index_position(locator)?;
        let page_start = match side {
            PageSide::At => position,
            PageSide::After => position + 1,
            PageSide::Before => position.saturating_sub(REVIEW_PAGE_LIMIT),
        };
        // An empty page is the query's answer to give: it clears `has_next` or
        // `has_previous`, and nothing is invented here.
        if page_start >= listed || (matches!(side, PageSide::Before) && position == 0) {
            return None;
        }
        let extent = self.neighbour_page_extent();
        let page_end = match side {
            PageSide::Before => position,
            _ => page_start.saturating_add(REVIEW_PAGE_LIMIT).min(listed),
        };
        let from = page_start.saturating_sub(extent);
        let to = page_end.saturating_add(extent).min(listed);
        Some(ListedSlice {
            keys: keys[from..to].to_vec(),
            start: page_start - from,
            len: page_end - page_start,
            page_start,
            listed,
        })
    }
}
