//! The OK dialog for failures that stopped a whole job (owner decision 2026-10-19). Per-photo
//! problems of a job that continued stay in the job area and the failure log only.

use crate::*;

/// Failures kept for the OK dialog; more stay in the failure log only.
const MAX_BLOCKING_FAILURES: usize = 8;

impl DesktopApp {
    /// Shows a failure that stopped a whole job until the user presses OK.
    pub(crate) fn report_blocking(&mut self, title: &'static str, text: String) {
        if self.blocking_failures.len() < MAX_BLOCKING_FAILURES {
            self.blocking_failures.push_back((title, text));
        }
    }

    pub(crate) fn blocking_failure_window(&mut self, context: &eframe::egui::Context) {
        let Some((title, text)) = self.blocking_failures.front() else {
            return;
        };
        let mut ok = false;
        let shown = crate::native_window::Dialog::new(title, [560.0, 240.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.colored_label(ui.visuals().error_fg_color, text.as_str());
                ui.weak("It is also kept in the Problems list.");
                ok = ui.button("OK").clicked();
            });
        if ok || shown.close {
            self.blocking_failures.pop_front();
        }
    }
}
