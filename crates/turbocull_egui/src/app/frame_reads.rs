//! Reads the window draws every frame (plan B5f-5b-2): the local-copy sync status and the
//! job targets' naming fields. They go through the session's database worker and never wait
//! longer than [`super::page_load::PageLoad::wait`], and only while nothing is known yet; the
//! latest answer is shown meanwhile. A shown answer is asked again at most once per
//! [`FRAME_READ_REFRESH`]: the sync status always (local-copy state; its jobs and syncs end
//! without input), the naming fields only after user input since the answer, so an untouched
//! window does not keep the folder database open.

use std::time::{Duration, Instant};

use turbocull_core::db::SyncStatus;
use turbocull_core::transfer::TransferPhoto;
use turbocull_egui::platform::worker_frame::Fetched;

use super::page_load::PAGE_POLL;
use crate::*;

/// How old a shown per-frame answer may get before it is asked again.
pub(crate) const FRAME_READ_REFRESH: Duration = Duration::from_secs(1);

impl DesktopApp {
    /// The open local-copy folder's sync status as last answered; `None` in direct mode, with
    /// no folder, or while the first answer is on its way. An error is shown as text; after one,
    /// only user input asks again.
    pub(crate) fn shown_sync_status(&self) -> Option<Result<SyncStatus, String>> {
        let folder = self.folder.as_ref().filter(|folder| !folder.is_direct())?;
        let activity = self.last_activity;
        let fetched = folder.frame_sync_status(
            |shown| stale(shown, Instant::now()) && (shown.value.is_ok() || activity > shown.at),
            self.page_load.wait,
        )?;
        Some(fetched.value)
    }

    /// The naming fields of `keys` as last answered: `Ok(None)` while the first answer is on
    /// its way.
    pub(crate) fn shown_transfer_photos(
        &self,
        keys: &[turbocull_core::review::PhotoRecordKey],
    ) -> Result<Option<Vec<TransferPhoto>>, String> {
        let Some(folder) = &self.folder else {
            return Ok(None);
        };
        if keys.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let activity = self.last_activity;
        folder
            .frame_transfer_preview(
                keys,
                |shown| stale(shown, Instant::now()) && activity > shown.at,
                self.page_load.wait,
            )
            .map(|fetched| fetched.value)
            .transpose()
    }

    /// Repaints until a per-frame read on its way is answered.
    pub(crate) fn poll_frame_reads(&self, context: &eframe::egui::Context) {
        if self
            .folder
            .as_ref()
            .is_some_and(FolderSession::frame_read_waiting)
        {
            context.request_repaint_after(PAGE_POLL);
        }
    }
}

fn stale<T>(shown: &Fetched<T>, now: Instant) -> bool {
    now.saturating_duration_since(shown.at) >= FRAME_READ_REFRESH
}
