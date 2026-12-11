//! Idle close of the direct-mode folder database (design Section 14.0 item 9).

use turbocull_egui::constants::{FOLDER_DRIVE_UNAVAILABLE, IDLE_DATABASE_CLOSE};
use turbocull_egui::platform::ReopenEnd;

use super::page_load::PAGE_POLL;
use crate::*;

/// Part of the refusal while the reopen after an idle close is still running
/// (`summaries::not_responding_text`).
const DATABASE_DID_NOT_ANSWER: &str = "did not answer within";

impl DesktopApp {
    /// Closes the open folder's database after [`IDLE_DATABASE_CLOSE`] without input and
    /// without a database use (a thumbnail that arrives also uses it), while no folder open,
    /// scan, sync, file job, conversion or close is in progress. The folder lock stays held;
    /// the next database use reopens the file. Returns how long until it is due.
    pub(crate) fn maybe_idle_close(&mut self, now: Instant) -> Option<Duration> {
        let folder = self.folder.as_ref()?;
        if !folder.is_direct()
            || folder.database_idle_closed()
            || self.pending_folder.is_some()
            || self.pending_scan.is_some()
            || self.pending_sync.is_some()
            || self.jobs_running()
            || self.close_request.is_some()
            || self.close_after_sync.is_some()
            || self.commit_pending()
        {
            return None;
        }
        let idle = now
            .saturating_duration_since(self.last_activity)
            .min(folder.database_unused_for(now));
        if idle < IDLE_DATABASE_CLOSE {
            return Some(IDLE_DATABASE_CLOSE - idle);
        }
        let durability = self.settings.sqlite_durability;
        let folder = self.folder.as_mut()?;
        if let Err(error) = folder.close_idle_database(durability) {
            let text = format!(
                "The folder database closed for idleness without a clean checkpoint; it reopens at the next action: {}",
                Self::folder_error(error)
            );
            self.record_problem(ProblemKind::DatabaseFailed, text, None);
        }
        None
    }

    /// Each frame: gives the folder session the window's read wait for a reopen after an idle
    /// close, and adopts a reopen that ended after the action that started it was refused
    /// (plan B5f-5a). A late reopen lists the view again around the shown photo; a failed one
    /// shows the drive-unavailable bar (reported by [`Self::report_unavailable_drive`]).
    pub(crate) fn check_database_reopen(&mut self, context: &eframe::egui::Context) {
        let Some(folder) = self.folder.as_ref() else {
            return;
        };
        folder.set_reopen_wait(self.page_load.read_wait);
        match folder.poll_reopen() {
            Some(ReopenEnd::Opened) => {
                if self
                    .folder_error
                    .as_ref()
                    .is_some_and(|text| text.contains(DATABASE_DID_NOT_ANSWER))
                {
                    self.folder_error = None;
                }
                self.database_reachable_again();
            }
            Some(ReopenEnd::Failed) => {}
            None if folder.database_waiting(Instant::now()).is_some() => {
                context.request_repaint_after(PAGE_POLL);
            }
            None => {}
        }
    }

    /// Records a failed reopen of the folder database in **Problems**, once per failure.
    pub(crate) fn report_unavailable_drive(&mut self) {
        let Some(reason) = self
            .folder
            .as_ref()
            .and_then(FolderSession::take_unreported_unavailable)
        else {
            return;
        };
        let text = turbocull_egui::summaries::drive_unavailable_text(&reason);
        self.record_problem(ProblemKind::DatabaseFailed, text, None);
    }

    /// Retry in the folder bar: reopens the folder database after a failed reopen. On success
    /// the view is listed again around the shown photo; another failure keeps the bar.
    pub(crate) fn retry_folder_database(&mut self) {
        let Some(folder) = self.folder.as_mut() else {
            return;
        };
        if let Err(error) = folder.retry_database() {
            let text = Self::folder_error(error);
            self.folder_error = Some(text);
            return;
        }
        self.folder_error = None;
        self.database_reachable_again();
    }

    /// The folder database answers again: clears a refusal that blamed the drive and lists
    /// the view again around the shown photo.
    fn database_reachable_again(&mut self) {
        if self.image_error.as_ref().is_some_and(|text| {
            text.contains(FOLDER_DRIVE_UNAVAILABLE) || text.contains(DATABASE_DID_NOT_ANSWER)
        }) {
            self.image_error = None;
        }
        self.relist_in_place();
    }
}
