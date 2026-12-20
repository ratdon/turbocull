//! Status-only OS window of a conversion of another folder (design EXP-51, PLF-02):
//! progress, speed, **Cancel** and the final report. Closing it does not cancel the job; the
//! job strip reopens it.

use crate::app::frame::FrameActions;
use crate::*;

/// Final reports kept open at once; the oldest closes first.
const MAX_REPORTS: usize = 8;

/// Whether a conversion has a status window, and whether it is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StatusWindow {
    /// A conversion of the open folder: the job strip only.
    #[default]
    None,
    Shown,
    /// Closed by the user; the job still runs and the strip offers **Show**.
    Hidden,
}

/// The final report of a conversion whose window was shown when it ended.
pub(crate) struct ConversionReport {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) message: Option<String>,
    pub(crate) error: Option<String>,
}

/// The window title for a conversion that reads `folder`.
pub(crate) fn status_title(folder: &std::path::Path) -> String {
    format!(
        "JPEG conversion of {}",
        turbocull_egui::platform::locations::display_name(folder)
    )
}

/// Progress fraction and text of one conversion, for the job strip and its window.
pub(crate) fn conversion_line(
    progress: ExportProgress,
    folder_name: Option<&str>,
    active: Duration,
) -> (f32, String) {
    let fraction = if progress.total == 0 {
        0.0
    } else {
        progress.done as f32 / progress.total as f32
    };
    let failed = if progress.failed == 0 {
        String::new()
    } else {
        format!(", {} without JPEG", progress.failed)
    };
    let what = match folder_name {
        Some(name) => format!("Converting {name} to JPEG"),
        None => "Converting to JPEG".to_owned(),
    };
    let text = if progress.total == 0 {
        format!("{what}: reading the source folder...")
    } else {
        format!(
            "{what}: {} of {}{failed} ({})",
            progress.done,
            progress.total,
            turbocull_egui::job_speed::progress_text(
                crate::app::conversion::conversion_amount(progress),
                active
            )
        )
    };
    (fraction, text)
}

impl DesktopApp {
    /// Opens a status window for the conversion `id` of another folder.
    pub(crate) fn give_status_window(&mut self, id: u64) {
        if let Some(job) = self.conversions.iter_mut().find(|job| job.id == id) {
            job.window = StatusWindow::Shown;
        }
    }

    /// Shows the status window of the running conversion `id` (it must have one).
    pub(crate) fn show_conversion(&mut self, id: u64) {
        if let Some(job) = self.conversions.iter_mut().find(|job| job.id == id)
            && job.window != StatusWindow::None
        {
            job.window = StatusWindow::Shown;
        }
    }

    /// Closes the status window of conversion `id`; the job keeps running.
    pub(crate) fn hide_conversion(&mut self, id: u64) {
        if let Some(job) = self.conversions.iter_mut().find(|job| job.id == id)
            && job.window == StatusWindow::Shown
        {
            job.window = StatusWindow::Hidden;
        }
    }

    /// Keeps the final report of conversion `job` (message, error) when its window was shown,
    /// so the window shows how it ended.
    pub(crate) fn keep_report(
        &mut self,
        job: Option<&crate::app::conversion::ConversionJob>,
        report: Option<(Option<String>, Option<String>)>,
    ) {
        let (Some(job), Some((message, error))) = (job, report) else {
            return;
        };
        if job.window != StatusWindow::Shown {
            return;
        }
        self.push_report(ConversionReport {
            id: job.id,
            title: status_title(&job.folder),
            message,
            error,
        });
    }

    /// Keeps a final report window open; the oldest closes first. Conversions and plain jobs
    /// share one ID counter, so a report's ID names one job.
    pub(crate) fn push_report(&mut self, report: ConversionReport) {
        if self.conversion_reports.len() >= MAX_REPORTS {
            self.conversion_reports.remove(0);
        }
        self.conversion_reports.push(report);
    }

    pub(crate) fn close_conversion_report(&mut self, id: u64) {
        self.conversion_reports.retain(|report| report.id != id);
    }

    /// Draws every shown status window and every final report.
    pub(crate) fn conversion_status_windows(
        &mut self,
        context: &eframe::egui::Context,
        act: &mut FrameActions,
    ) {
        let now = Instant::now();
        for job in &self.conversions {
            if job.window != StatusWindow::Shown {
                continue;
            }
            let title = status_title(&job.folder);
            let (fraction, text) = conversion_line(job.progress, None, job.clock.active(now));
            let cancelling = job.cancellation.is_cancelled();
            let shown = crate::native_window::Dialog::new(&title, [560.0, 220.0])
                .keyed(job.id)
                .closable()
                .show(context, |ui| {
                    ui.label(format!("Source: {}", job.folder.display()));
                    ui.label(format!("Target: {}", job.destination.display()));
                    ui.add(eframe::egui::ProgressBar::new(fraction).text(text));
                    ui.horizontal(|ui| {
                        if super::dialogs::pause_button(ui, &job.cancellation) {
                            act.pause_conversion = Some(job.id);
                        }
                        if ui
                            .add_enabled(!cancelling, eframe::egui::Button::new("Cancel"))
                            .on_hover_text("Stops after the current photo; finished JPEGs are kept")
                            .clicked()
                        {
                            act.cancel_conversion = Some(job.id);
                        }
                        if ui.button("Close").clicked() {
                            act.hide_conversion = Some(job.id);
                        }
                    });
                    if cancelling {
                        ui.weak("Cancelling after the current photo...");
                    }
                    ui.weak("Closing this window does not stop the conversion. The job strip in the main window shows it again.");
                });
            if shown.close {
                act.hide_conversion = Some(job.id);
            }
        }
        for report in &self.conversion_reports {
            let shown = crate::native_window::Dialog::new(&report.title, [560.0, 220.0])
                .keyed(report.id)
                .closable()
                .show(context, |ui| {
                    if let Some(message) = &report.message {
                        ui.label(message);
                    }
                    if let Some(error) = &report.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if ui.button("Close").clicked() {
                        act.close_conversion_report = Some(report.id);
                    }
                });
            if shown.close {
                act.close_conversion_report = Some(report.id);
            }
        }
    }
}
