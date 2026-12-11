use crate::*;

impl DesktopApp {
    pub(crate) fn scan_copies_window(&mut self, context: &eframe::egui::Context) {
        if self.pending_scan.is_some() {
            return;
        }
        let Some(report) = &self.scan_copies else {
            return;
        };
        let mut delete = false;
        let mut cancel = false;
        let can_delete = report.can_delete() && self.folder_write_enabled;
        let shown = crate::native_window::Dialog::new("Multiple folder databases found", [660.0, 340.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(format!("Merged decisions from {} renamed database(s) into .turbocull.db.", report.merged()));
                if report.warnings().is_empty() {
                    ui.label("No conflicts found.");
                } else {
                    ui.label("Some records could not be merged safely. The renamed databases will be kept.");
                    eframe::egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                        for warning in report.warnings() {
                            ui.label(warning);
                        }
                    });
                }
                if report.missing_count() != 0 {
                    ui.label(format!("{} photo path(s) are in the databases but not in the folder.", report.missing_count()));
                    if can_delete {
                        ui.checkbox(&mut self.scan_copies_clean_missing, "Clean up missing rows");
                        if report.copies_have_missing() {
                            ui.label("Select this to confirm discarding the missing rows in the renamed copies.");
                        }
                    }
                } else if can_delete {
                    ui.label("No missing rows. It is safe to delete the renamed databases.");
                }
                ui.horizontal(|ui| {
                    if can_delete {
                        delete = ui.add_enabled(
                            !report.copies_have_missing() || self.scan_copies_clean_missing,
                            eframe::egui::Button::new("Delete renamed databases"),
                        ).clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if cancel || shown.close {
            self.scan_copies = None;
        } else if delete
            && !self.refuse_during_folder_job()
            && let (Some(folder), Some(report)) = (&self.folder, self.scan_copies.take())
        {
            match folder.delete_scan_copies(&report, self.scan_copies_clean_missing) {
                Ok((copies, rows)) => {
                    self.sync_message = Some(format!(
                        "Deleted {copies} renamed database(s) and {rows} missing row(s)."
                    ));
                }
                Err(error) => self.database_failure(
                    ErrorField::Folder,
                    format!(
                        "Database cleanup did not finish: {}",
                        Self::folder_error(error)
                    ),
                ),
            }
        }
    }
}
