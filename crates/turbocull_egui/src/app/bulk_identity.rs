//! Second confirmation for an identity choice across every pending review page.

use crate::*;

impl DesktopApp {
    pub(crate) fn ask_bulk_identity(&mut self, choice: PhotoRecoveryChoice) {
        if self.refuse_during_file_job() {
            return;
        }
        if self.pending_sync.is_some() {
            self.review_error = Some(SYNC_BUSY_MESSAGE.into());
            return;
        }
        let Some(folder) = &self.folder else {
            return;
        };
        match folder.read_identity_snapshot(self.page_load.read_wait) {
            Ok(entries) if !entries.is_empty() => {
                self.review_error = None;
                self.bulk_identity_prompt = Some((choice, entries));
            }
            Ok(_) => self.refresh_review(),
            // The drive did not answer in time: nothing was asked or changed (plan B5f-5b-1).
            Err(error) if error.database_unreachable() => {
                self.review_error = Some(format!(
                    "Cannot prepare Apply to all: {}",
                    Self::folder_error(error)
                ));
            }
            Err(error) => self.database_failure(
                ErrorField::Review,
                format!("Cannot prepare Apply to all: {}", Self::folder_error(error)),
            ),
        }
    }

    pub(crate) fn bulk_identity_window(&mut self, context: &eframe::egui::Context) {
        let Some((choice, entries)) = &self.bulk_identity_prompt else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let shown = crate::native_window::Dialog::new("Apply photo identity to all?", [620.0, 320.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "Apply this choice to all {} pending photos in this folder, across every review page. Filters and selection do not limit this action.",
                    entries.len()
                ));
                match choice {
                    PhotoRecoveryChoice::SamePhoto => {
                        ui.label("Same Photo: carry each saved rating, Keep flag and group to the current file, even when its capture time or size differs.");
                        ui.colored_label(ui.visuals().error_fg_color,
                            "Use this only if every current file is the same photo. Reused camera filenames can refer to different photos.");
                    }
                    PhotoRecoveryChoice::NewOccupant => {
                        ui.label("New Occupant: archive the previous decisions and start each current file unrated, not kept and ungrouped.");
                    }
                }
                ui.label("Previous decisions stay archived in the database. This cannot restore overwritten photos. Photo files are never changed.");
                ui.label("Each file is checked again. Cancel or an error stops the job; completed choices stay saved and remaining conflicts stay pending.");
                ui.horizontal_wrapped(|ui| {
                    confirm = ui.button("Confirm Apply to all").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if cancel || shown.close {
            self.bulk_identity_prompt = None;
        } else if confirm {
            self.continue_bulk_identity();
        }
    }

    pub(crate) fn continue_bulk_identity(&mut self) {
        let Some((choice, alternatives)) = self.bulk_identity_prompt.take() else {
            return;
        };
        self.clear_review_selection();
        self.start_job_for(
            FileJob::RecoverIdentities {
                alternatives,
                choice,
            },
            "Photo identity recovery",
            false,
            Vec::new(),
        );
    }
}
