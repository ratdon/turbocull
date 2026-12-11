//! Switching folders while background work runs (2026-11-24 (b) plan, B0): a JPEG conversion
//! never blocks a switch, a copy, move or rename continues on its folder (TASK_138), another
//! file job keeps the folder open until the user chooses, and an open during a scan asks
//! before it cancels the scan.

use crate::*;
use std::path::Path;
use turbocull_egui::platform::locations::display_name;

pub(crate) const CONVERSION_READS_FOLDER: &str = "JPEG conversion is still reading this folder; open it when the conversion finishes, or cancel the conversion.";

/// Folder-switch requests that wait for a running job or scan.
#[derive(Debug, Default)]
pub(crate) struct FolderSwitch {
    /// **Wait and Close** for a file job: the folder stays open until the job ends and the
    /// user chooses (owner decision 2026-11-24 (b)).
    pub(crate) after_job: Option<AfterJob>,
    /// A folder chosen while a scan runs, waiting for **Cancel Scan and Open** or
    /// **Keep Scanning**.
    pub(crate) scan_prompt: Option<PathBuf>,
    /// The scan was cancelled to close the folder (and open `open_after_close`, if set) or the
    /// app; the close runs when the scan returns.
    pub(crate) after_scan: Option<CloseTarget>,
    /// A folder close running on its own thread (plan B5e).
    pub(crate) closing: crate::app::closing::Closing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AfterJob {
    /// The folder to open; `None` only closes the open folder.
    pub(crate) open: Option<PathBuf>,
    pub(crate) label: &'static str,
}

/// The user's answer in the after-job bar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum AfterJobChoice {
    #[default]
    None,
    Proceed,
    Stay,
}

impl DesktopApp {
    /// Jobs that must end before `target` closes. A conversion holds its own photo list and
    /// folder lock and writes no decision, so it never blocks a folder close; it blocks only
    /// the app close. A copy, move or rename continues on its folder after the close
    /// (TASK_138).
    pub(crate) fn close_blocked_by_jobs(&self, target: CloseTarget) -> bool {
        match target {
            CloseTarget::Folder => self.pending_job.is_some() && !self.job_outlives_folder(),
            CloseTarget::App => self.jobs_running(),
        }
    }

    /// True while a conversion reads `path` (the open folder it started from, or a separate
    /// source folder). That folder cannot be opened for culling until the conversion ends.
    pub(crate) fn conversion_reads(&self, path: &Path) -> bool {
        self.conversions.iter().any(|job| job.reads(path))
    }

    pub(crate) fn apply_after_job(
        &mut self,
        choice: AfterJobChoice,
        context: &eframe::egui::Context,
    ) {
        match choice {
            AfterJobChoice::None => {}
            AfterJobChoice::Stay => self.switch.after_job = None,
            AfterJobChoice::Proceed => {
                let Some(after) = self.switch.after_job.take() else {
                    return;
                };
                match after.open {
                    Some(path) => self.open_from_browser(path, context),
                    None => {
                        if self.request_close(CloseTarget::Folder) {
                            self.close_with_final_sync(CloseTarget::Folder, false, context);
                        }
                    }
                }
            }
        }
    }

    /// Asks before a scan is cancelled to open another folder. A cancelled scan keeps every
    /// decision; the next open scans the folder again.
    pub(crate) fn scan_switch_window(&mut self, context: &eframe::egui::Context) {
        let Some(path) = self.switch.scan_prompt.clone() else {
            return;
        };
        let mut open = false;
        let mut keep = false;
        let shown = crate::native_window::Dialog::new("Folder scan running", [560.0, 200.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "Cancel the scan and open {}?",
                    display_name(&path)
                ));
                ui.weak("Every decision already made stays saved. The next open of this folder scans it again.");
                ui.horizontal(|ui| {
                    open = ui.button("Cancel Scan and Open").clicked();
                    keep = ui.button("Keep Scanning").clicked();
                });
            });
        if keep || shown.close {
            self.switch.scan_prompt = None;
        } else if open {
            self.switch.scan_prompt = None;
            if self.scanning_path.is_none() {
                // The scan ended while the question was shown: the usual close flow applies.
                self.open_from_browser(path, context);
                return;
            }
            if let Some(token) = &self.scan_cancellation {
                token.cancel();
            }
            self.open_after_close = Some(path);
            self.switch.after_scan = Some(CloseTarget::Folder);
            context.request_repaint();
        }
    }

    /// A folder or app close during a scan cancels the scan first; the close runs when the
    /// scan has released its session. Returns false when no scan runs.
    pub(crate) fn close_after_scan_ends(&mut self, target: CloseTarget) -> bool {
        if self.pending_scan.is_none() {
            return false;
        }
        if let Some(token) = &self.scan_cancellation {
            token.cancel();
        }
        // An app close outranks a folder close.
        if self.switch.after_scan != Some(CloseTarget::App) {
            self.switch.after_scan = Some(target);
        }
        true
    }

    /// The scan returned after a close was asked during it: close now. The chosen folder, if
    /// any, opens when this one is released.
    pub(crate) fn close_after_scan(
        &mut self,
        target: CloseTarget,
        context: &eframe::egui::Context,
    ) {
        self.scan_progress = None;
        self.folder_error = None;
        if self.request_close(target) {
            self.close_with_final_sync(target, false, context);
        }
    }
}

/// The bar under the job strip: what happens when the file job ends, then the choice.
pub(crate) fn after_job_bar(
    ui: &mut eframe::egui::Ui,
    after: Option<&AfterJob>,
    job_running: bool,
) -> AfterJobChoice {
    let Some(after) = after else {
        return AfterJobChoice::None;
    };
    let target = after.open.as_ref().map(|path| display_name(path));
    let mut choice = AfterJobChoice::None;
    ui.horizontal_wrapped(|ui| {
        if job_running {
            ui.label(match &target {
                Some(name) => format!(
                    "When {} finishes, you can open {name}. Culling continues here.",
                    after.label.to_lowercase()
                ),
                None => format!(
                    "When {} finishes, you can close this folder. Culling continues here.",
                    after.label.to_lowercase()
                ),
            });
            if ui.button("Don't Close").clicked() {
                choice = AfterJobChoice::Stay;
            }
            return;
        }
        ui.strong(format!("{} finished.", after.label));
        let proceed = match &target {
            Some(name) => format!("Open {name} Now"),
            None => "Close Folder Now".to_owned(),
        };
        if ui.button(proceed).clicked() {
            choice = AfterJobChoice::Proceed;
        }
        if ui.button("Stay").clicked() {
            choice = AfterJobChoice::Stay;
        }
    });
    choice
}
