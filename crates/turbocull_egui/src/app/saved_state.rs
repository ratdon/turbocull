//! Saved decisions on this computer (design Section 14.1, owner decisions 2026-10-19 (c)):
//! saved state of the same folder resumes without a question; saved state of an earlier
//! folder at the same path asks once whether to keep it aside or delete it; and the open
//! folder's resumed state can be discarded from the status bar after a confirmation.

use std::path::PathBuf;

use crate::*;

/// The question about an earlier folder's saved state at a path being opened or written.
pub(crate) struct EarlierPrompt {
    /// The folder being opened, or `None` for the destinations of the last copy or move.
    pub(crate) open: Option<PathBuf>,
    pub(crate) text: String,
    /// Delete was pressed once; the second step asks for confirmation.
    pub(crate) confirm_delete: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Answer {
    KeepAside,
    Delete,
    Cancel,
}

impl DesktopApp {
    pub(crate) fn ask_earlier_state(&mut self, open: Option<PathBuf>, text: String) {
        self.earlier_prompt = Some(EarlierPrompt {
            open,
            text,
            confirm_delete: false,
        });
    }

    pub(crate) fn earlier_state_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &mut self.earlier_prompt else {
            return;
        };
        let verb = if prompt.open.is_some() {
            "Open"
        } else {
            "Continue"
        };
        let mut answer = None;
        let shown = crate::native_window::Dialog::new("Earlier saved decisions found", [640.0, 300.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(prompt.text.as_str());
                if prompt.confirm_delete {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Delete them permanently? They may be the only record of those ratings and Keep flags. Photos are never touched.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button(format!("Delete and {verb}")).clicked() {
                            answer = Some(Answer::Delete);
                        }
                        if ui.button("Back").clicked() {
                            prompt.confirm_delete = false;
                        }
                    });
                    return;
                }
                ui.label("Keep aside: they stay on this computer unchanged, listed under Database > Local Decision Copies, and come back if that earlier folder returns. Delete: use this for stale copies you no longer need.");
                ui.horizontal(|ui| {
                    if ui.button(format!("Keep Aside and {verb}")).clicked() {
                        answer = Some(Answer::KeepAside);
                    }
                    if ui.button("Delete...").clicked() {
                        prompt.confirm_delete = true;
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(Answer::Cancel);
                    }
                });
            });
        if shown.close {
            answer = Some(Answer::Cancel);
        }
        let Some(answer) = answer else {
            return;
        };
        let Some(prompt) = self.earlier_prompt.take() else {
            return;
        };
        let access = match answer {
            Answer::KeepAside => LocalStateAccess::SetAsideEarlier,
            Answer::Delete => LocalStateAccess::DeleteEarlier,
            Answer::Cancel => {
                match prompt.open {
                    Some(_) => self.folder_error = None,
                    None => self.job_message = Some("Cancelled; nothing was changed.".into()),
                }
                return;
            }
        };
        match prompt.open {
            Some(path) => self.open_folder_at(path, access),
            None => self.continue_last_job_with(access),
        }
    }

    /// Runs the last copy or move again with the user's answer about earlier saved state.
    fn continue_last_job_with(&mut self, access: LocalStateAccess) {
        let Some((mut job, targets, label, marks_busy)) = self.last_job.clone() else {
            return;
        };
        if let FileJob::Transfer { target, .. } = &mut job {
            target.earlier_state = access;
        }
        self.rerun_job(job, label, marks_busy, targets);
    }

    /// The open folder runs on resumed saved state.
    pub(crate) fn shows_saved_state(&self) -> bool {
        self.folder
            .as_ref()
            .is_some_and(|folder| !folder.is_direct() && folder.resumed_saved_state())
    }

    /// Status bar note and button while the open folder runs on resumed saved state.
    pub(crate) fn saved_state_items(&mut self, ui: &mut eframe::egui::Ui) {
        if !self.shows_saved_state() {
            return;
        }
        ui.weak("Resumed saved decisions").on_hover_text(
            "This folder's decisions from an earlier session on this computer were resumed",
        );
        if ui
            .small_button("Discard Saved State...")
            .on_hover_text("Forget this computer's saved decisions for this folder and reopen it from its .turbocull.db")
            .clicked()
        {
            self.discard_prompt = true;
        }
    }

    pub(crate) fn discard_window(&mut self, context: &eframe::egui::Context) {
        if !self.discard_prompt {
            return;
        }
        let busy = self.jobs_running()
            || self.pending_sync.is_some()
            || self.pending_scan.is_some()
            || self.close_after_sync.is_some();
        let mut discard = false;
        let mut cancel = false;
        let shown = crate::native_window::Dialog::new("Discard saved decisions", [600.0, 240.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label("Discard this computer's saved decisions for this folder and reopen it? The folder then starts from its .turbocull.db, or empty without one. The folder database and the photos are not changed.");
                let pending = self
                    .shown_sync_status()
                    .is_some_and(|status| status.is_ok_and(|status| status.pending));
                self.poll_frame_reads(ui.ctx());
                if pending {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Some decisions are not in the folder's .turbocull.db yet; they will be lost.",
                    );
                }
                if busy {
                    ui.weak("Wait for the running job, scan or sync to finish first.");
                }
                ui.horizontal(|ui| {
                    discard = ui
                        .add_enabled(!busy, eframe::egui::Button::new("Discard and Reopen"))
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if cancel || shown.close {
            self.discard_prompt = false;
        } else if discard {
            self.discard_prompt = false;
            self.discard_saved_state();
        }
    }

    /// Deletes the open folder's saved state and opens the folder again.
    pub(crate) fn discard_saved_state(&mut self) {
        let Some(folder) = self.folder.take() else {
            return;
        };
        self.clear_viewer();
        let path = folder.folder().to_path_buf();
        match folder.discard_local_state() {
            Ok(path) => {
                self.close_folder(false);
                self.sync_message =
                    Some("Saved decisions on this computer were discarded; reopening.".into());
                self.open_after_close = Some(path);
                self.open_after_close_when_ready();
            }
            Err(error) => {
                // The session ended with the failed attempt; reopening resumes the kept state.
                self.close_folder(false);
                self.open_after_close = Some(path);
                self.open_after_close_when_ready();
                let text = format!("Saved decisions were kept: {}", Self::folder_error(error));
                let text = self.problem(ProblemKind::DatabaseFailed, text, None);
                self.report_blocking("Discard failed", text);
            }
        }
    }
}
