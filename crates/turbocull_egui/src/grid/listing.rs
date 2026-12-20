//! The grid's listing through the database worker (plan B5f-2b). The grid lists the view's
//! keys page by page, then the records of the rows it draws, then (optional) whole-folder
//! warming blocks. One request is in flight at a time. It waits as long as a page load does
//! ([`crate::app::page_load::PageLoad::wait`]), so a fast drive answers in the same frame;
//! otherwise a later frame adopts the answer and the grid shows "..." tiles until then. No
//! grid listing runs on the window thread's connection, so a stalled drive cannot hold the
//! window.

use turbocull_egui::platform::FolderSessionError;
use turbocull_egui::platform::worker_grid::{GridAnswer, GridAsk, GridPoll};
use turbocull_egui::scan_grid_trace::TraceTimer;

use super::*;
use crate::app::page_load::PAGE_POLL;

/// What the grid request in flight was for.
#[derive(Clone, Debug)]
pub(super) enum GridPending {
    /// The next page of the view index.
    Index,
    /// The records of view indices `wanted`, `keys` of them listed.
    Records { wanted: Range<usize>, keys: usize },
    /// A whole-folder warming block.
    Warm,
}

impl DesktopApp {
    /// Each frame: adopts the answer to the request in flight; repaints until it arrives.
    pub(crate) fn check_grid_listing(&mut self, context: &egui::Context) {
        let Some((generation, _)) = self.grid.pending else {
            return;
        };
        self.poll_grid(generation, Duration::ZERO);
        if self.grid.pending.is_some() {
            context.request_repaint_after(PAGE_POLL);
        }
    }

    /// True while a request is in flight: nothing else is sent until it is answered.
    pub(crate) fn grid_busy(&self) -> bool {
        self.grid.pending.is_some()
    }

    fn poll_grid(&mut self, generation: u64, wait: Duration) {
        let Some(folder) = &self.folder else {
            self.grid.pending = None;
            return;
        };
        match folder.grid_reply(generation, wait) {
            GridPoll::Waiting => {}
            // Sent again by the next frame that needs it.
            GridPoll::Lost => self.grid.pending = None,
            GridPoll::Answer(result) => {
                if let Some((_, pending)) = self.grid.pending.take() {
                    self.adopt_grid_answer(pending, result);
                }
            }
        }
    }

    /// Sends `ask` to the database worker and waits briefly for its answer.
    pub(super) fn send_grid(&mut self, pending: GridPending, ask: GridAsk) {
        let Some(folder) = &self.folder else {
            return;
        };
        self.grid.generation += 1;
        let generation = self.grid.generation;
        if let Some(trace) = TraceTimer::start() {
            let kind = match &pending {
                GridPending::Index => "index",
                GridPending::Records { .. } => "records",
                GridPending::Warm => "warm",
            };
            trace.finish(
                "grid.request",
                format_args!("kind={kind} generation={generation}"),
            );
        }
        if let Err(error) = folder.request_grid(generation, ask) {
            self.adopt_grid_answer(pending, Err(error));
            return;
        }
        self.grid.pending = Some((generation, pending));
        self.poll_grid(generation, self.page_load.wait);
    }

    /// Lists the view once, in bounded pages of [`INDEX_PAGE`] keys per request, so later
    /// frames resolve records by key instead of making SQLite scan and sort the folder again
    /// for every range, and no single request materialises the whole view (design 5.2).
    pub(crate) fn ensure_grid_index(&mut self, context: &egui::Context) {
        if self.grid.index_ready
            || self.grid.error.is_some()
            || self.grid_busy()
            || self.folder.is_none()
        {
            return;
        }
        if self.grid.index.is_none() {
            self.grid.positions = GroupPositions::default();
            self.grid.index = Some(Vec::new());
        }
        let ask = GridAsk::IndexPage {
            view: self.navigation_view(),
            after: self.grid.index_cursor.clone(),
            limit: INDEX_PAGE,
        };
        self.send_grid(GridPending::Index, ask);
        if !self.grid.index_ready {
            context.request_repaint_after(PAGE_POLL);
        }
    }

    /// Lists records for `wanted` view indices unless they are already listed or another
    /// request is in flight.
    pub(super) fn ensure_grid_records(&mut self, wanted: Range<usize>) {
        if wanted.is_empty() || self.grid_busy() {
            return;
        }
        let covered = wanted.start >= self.grid.start
            && wanted.end <= self.grid.start + self.grid.records.len()
            && !self.grid.records.is_empty();
        if covered {
            return;
        }
        let keys: Vec<PhotoRecordKey> = match self.grid.index.as_deref() {
            Some(index) => wanted
                .clone()
                .filter_map(|at| index.get(at).cloned())
                .collect(),
            None => return,
        };
        if keys.is_empty() {
            return;
        }
        let pending = GridPending::Records {
            wanted,
            keys: keys.len(),
        };
        self.send_grid(pending, GridAsk::Records(keys));
    }

    fn adopt_grid_answer(
        &mut self,
        pending: GridPending,
        result: Result<GridAnswer, FolderSessionError>,
    ) {
        let trace = TraceTimer::start();
        let generation = self.grid.generation;
        let (outcome, count) = match &result {
            Ok(GridAnswer::IndexPage(page)) => ("index", page.len()),
            Ok(GridAnswer::Records(records)) => ("records", records.len()),
            Err(_) => ("failed", 0),
        };
        match (pending, result) {
            (GridPending::Index, Ok(GridAnswer::IndexPage(page))) => self.adopt_index_page(&page),
            (GridPending::Index, result) => {
                let error = result.err().map_or_else(
                    || "the database worker gave another answer".to_owned(),
                    Self::folder_error,
                );
                let text = format!("Cannot list the view: {error}");
                // Recorded as well as shown: a folder that cannot be listed is a failure the
                // user must be able to report (owner decision 2026-10-03).
                self.record_problem(
                    turbocull_core::problems::ProblemKind::ListingFailed,
                    text.clone(),
                    None,
                );
                self.grid.error = Some(text);
                self.grid.index_ready = true;
            }
            (GridPending::Records { wanted, keys }, Ok(GridAnswer::Records(records))) => {
                // A record that no longer resolves means the listed view is stale, so it is
                // listed again rather than shown: a photo the folder no longer has must not
                // stay on screen.
                if records.len() < keys {
                    self.grid.scan_rows = None;
                    self.grid.index = None;
                    self.grid.index_cursor = None;
                    self.grid.index_ready = false;
                    self.grid.records.clear();
                } else {
                    self.grid.start = wanted.start;
                    self.grid.records = records;
                    self.refresh_group_summaries();
                }
            }
            (GridPending::Records { .. }, result) => {
                let error = result.err().map_or_else(
                    || "the database worker gave another answer".to_owned(),
                    Self::folder_error,
                );
                self.grid.index = None;
                self.grid.records.clear();
                self.grid.error = Some(format!("Cannot list photos: {error}"));
            }
            (GridPending::Warm, Ok(GridAnswer::Records(photos))) => self.warm_records(photos),
            // Warming is optional: a failed block is skipped.
            (GridPending::Warm, _) => {}
        }
        if let Some(trace) = trace {
            trace.finish(
                "grid.listing",
                format_args!("generation={generation} outcome={outcome} count={count}"),
            );
        }
    }

    fn adopt_index_page(&mut self, page: &[turbocull_core::db::GridIndexEntry]) {
        let Some(index) = self.grid.index.as_mut() else {
            return;
        };
        let positions = &mut self.grid.positions;
        for entry in page {
            if self.photo_view.stacks
                && let Some(id) = &entry.stack_id
            {
                if entry.visible && entry.collapsed {
                    positions
                        .covers
                        .insert(entry.key.relative_path.clone(), id.clone());
                }
                let next = positions.groups.len() + 1;
                let (_, size) = positions.groups.entry(id.clone()).or_insert((next, 0));
                positions.members.insert(
                    entry.key.relative_path.clone(),
                    (index.len() + positions.hidden_at.len(), *size),
                );
                *size += 1;
            }
            if entry.visible {
                index.push(entry.key.clone());
            } else {
                positions.hidden_at.push(index.len());
            }
        }
        match page.last() {
            Some(entry) => self.grid.index_cursor = Some(entry.cursor.clone()),
            // A short page means the whole view is listed.
            None => self.grid.index_ready = true,
        }
        self.grid.error = None;
    }

    /// Queues the photos of a warming block that are not cached yet.
    fn warm_records(&mut self, photos: Vec<ReviewablePhoto>) {
        let photos: Vec<ReviewablePhoto> = photos
            .into_iter()
            .filter(|photo| !self.grid.cache.contains(&preview_key(photo)))
            .collect();
        let tile = self.tile_pixels();
        if !photos.is_empty()
            && let Some(worker) = &mut self.photo_worker
        {
            worker.request_warming(&photos, tile);
        }
    }
}
