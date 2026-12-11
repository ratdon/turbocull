//! Folder close off the window thread (plan B5e; design Section 14.0 item 10). The close stops
//! the database worker and closes the connection on the folder's drive, which can stall. It
//! runs on its own thread; the window waits briefly, then shows "Closing the folder..." and
//! stays usable. A folder open waits for the close, and an app quit waits too, with
//! **Quit Without Waiting**.

use crate::*;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::locations::display_name;
use turbocull_egui::summaries::cleanup_reason;

pub(crate) const FOLDER_CLOSING: &str = "Closing the folder...";
pub(crate) const QUIT_WITHOUT_WAITING: &str = "Quit Without Waiting";
/// A close that ends within this wait finishes in the same frame, as before.
const CLOSE_WAIT: Duration = Duration::from_millis(250);
/// Window tests close synchronously unless a test shortens the wait.
const TEST_CLOSE_WAIT: Duration = Duration::from_secs(10);
const CLOSE_INTERRUPTED: &str = "Folder closed. The close stopped before it finished; every committed decision stays saved, and the next open checks the folder database.";

/// A folder close running on its thread, and what waits for it.
#[derive(Debug)]
pub(crate) struct Closing {
    /// The folder being closed and the channel of its close notice.
    pub(crate) running: Option<(PathBuf, Receiver<String>)>,
    pub(crate) wait: Duration,
    /// The app quits when the close ends.
    pub(crate) quit: bool,
    /// A folder open asked for during the close; it starts when the close ends.
    pub(crate) open: Option<(PathBuf, LocalStateAccess, OpenStorage)>,
}

impl Default for Closing {
    fn default() -> Self {
        Self {
            running: None,
            wait: if cfg!(test) {
                TEST_CLOSE_WAIT
            } else {
                CLOSE_WAIT
            },
            quit: false,
            open: None,
        }
    }
}

/// Closes `folder` and says what happened to this computer's copy of its decisions.
pub(crate) fn close_notice(folder: FolderSession, durability: SqliteDurability) -> String {
    let direct = folder.is_direct();
    match folder.close_and_clean_up(durability) {
        Ok(SessionCleanup::Removed) => "Folder closed. The folder database holds every decision, so this computer's working copy was removed.".into(),
        Ok(SessionCleanup::ClosedInFolder) => "Folder closed. Decisions are saved in the folder's .turbocull.db.".into(),
        Ok(SessionCleanup::RemovedFromFolder) => "Folder closed. No decision was left in the folder after the move, so its .turbocull.db was removed.".into(),
        Ok(SessionCleanup::Retained(block)) => format!(
            "Folder closed. Decisions stay saved on this computer: {}.",
            cleanup_reason(block)
        ),
        Err(error) if direct => format!(
            "Folder closed. Every committed decision is in the folder's .turbocull.db or its log beside it, which the next open replays ({}).",
            DesktopApp::folder_error(error)
        ),
        Err(error) => format!(
            "Folder closed. Decisions stay saved on this computer ({}).",
            DesktopApp::folder_error(error)
        ),
    }
}

impl DesktopApp {
    /// True while a folder close runs on its thread.
    pub(crate) fn closing(&self) -> bool {
        self.switch.closing.running.is_some()
    }

    /// Closes `folder` on a background thread. Returns the close notice when the close ends
    /// within the wait; otherwise `None`, and [`Self::check_closing`] adopts it later.
    pub(crate) fn close_session(&mut self, folder: FolderSession) -> Option<String> {
        let path = folder.folder().to_path_buf();
        let durability = self.settings.sqlite_durability;
        // Kept here, so the close still runs on this thread when no thread can start.
        let slot = Arc::new(Mutex::new(Some(folder)));
        let theirs = Arc::clone(&slot);
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("turbocull-close".into())
            .spawn(move || {
                let folder = theirs.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(folder) = folder {
                    let _ = sender.send(close_notice(folder, durability));
                }
            });
        if spawned.is_err() {
            let folder = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
            return folder.map(|folder| close_notice(folder, durability));
        }
        match receiver.recv_timeout(self.switch.closing.wait) {
            Ok(notice) => Some(notice),
            Err(RecvTimeoutError::Disconnected) => Some(CLOSE_INTERRUPTED.into()),
            Err(RecvTimeoutError::Timeout) => {
                self.switch.closing.running = Some((path, receiver));
                None
            }
        }
    }

    /// Adopts a finished close: its notice, the local-copy list, then a quit or a folder
    /// open that waited for it.
    pub(crate) fn check_closing(&mut self, context: &eframe::egui::Context) {
        let Some((_, receiver)) = &self.switch.closing.running else {
            return;
        };
        let notice = match receiver.try_recv() {
            Ok(notice) => notice,
            Err(TryRecvError::Disconnected) => CLOSE_INTERRUPTED.into(),
            Err(TryRecvError::Empty) => {
                context.request_repaint_after(Duration::from_millis(100));
                return;
            }
        };
        self.switch.closing.running = None;
        self.sync_message = Some(notice);
        self.check_retained_sessions();
        if std::mem::take(&mut self.switch.closing.quit) {
            self.quit_now(context);
            return;
        }
        if let Some((path, access, storage)) = self.switch.closing.open.take() {
            self.open_folder_with(path, access, storage);
        }
    }

    /// A folder open during a close waits for it. Returns false when no close runs.
    pub(crate) fn open_after_closing(
        &mut self,
        path: PathBuf,
        access: LocalStateAccess,
        storage: OpenStorage,
    ) -> bool {
        if !self.closing() {
            return false;
        }
        self.folder_error = None;
        self.switch.closing.open = Some((path, access, storage));
        true
    }

    /// An app quit during a close waits for it. Returns false when no close runs.
    pub(crate) fn quit_after_closing(&mut self) -> bool {
        if !self.closing() {
            return false;
        }
        self.switch.closing.quit = true;
        self.switch.closing.open = None;
        true
    }

    pub(crate) fn quit_now(&mut self, context: &eframe::egui::Context) {
        self.app_closing = true;
        context.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
    }

    /// The folder bar while a close runs.
    pub(crate) fn closing_row(&self, ui: &mut eframe::egui::Ui) {
        let Some((path, _)) = &self.switch.closing.running else {
            return;
        };
        ui.spinner();
        ui.label(FOLDER_CLOSING).on_hover_text(format!(
            "Closing {} on its drive. TurboCull stays usable; a folder you open now opens when the close ends.",
            display_name(path)
        ));
    }

    /// Shown while an app quit waits for a folder close.
    pub(crate) fn quit_waiting_window(&mut self, context: &eframe::egui::Context) {
        let Some((path, _)) = &self.switch.closing.running else {
            return;
        };
        if !self.switch.closing.quit {
            return;
        }
        let mut quit = false;
        crate::native_window::Dialog::new("Closing folder", [520.0, 180.0])
            .prompt()
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Closing {} before TurboCull quits. Its drive is slow to answer.",
                        display_name(path)
                    ));
                });
                ui.weak("Every committed decision is already saved. If you quit now, the next open of this folder checks its database.");
                quit = ui.button(QUIT_WITHOUT_WAITING).clicked();
            });
        if quit {
            self.quit_now(context);
        }
    }
}
