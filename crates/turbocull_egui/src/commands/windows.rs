//! Help windows and the Problems window.

use super::*;
use crate::native_window::{Dialog, pane_height};

impl DesktopApp {
    /// The Help menu windows.
    pub(crate) fn help_window(&mut self, context: &egui::Context) {
        let Some(page) = self.help_page else {
            return;
        };
        let (title, size) = match page {
            HelpPage::Shortcuts => ("Keyboard Shortcuts", [560.0, 640.0]),
            HelpPage::About => ("About TurboCull", [460.0, 240.0]),
            HelpPage::GettingStarted => ("Getting Started", [620.0, 520.0]),
            HelpPage::SavedData => ("What TurboCull Saves Where", [640.0, 560.0]),
            HelpPage::Diagnostics => ("Diagnostic Info", [620.0, 480.0]),
            HelpPage::ThirdPartyNotices => ("Third-Party Notices", [560.0, 260.0]),
        };
        let mut open = None;
        let shown = Dialog::new(title, size)
            .closable()
            .show(context, |ui| match page {
                HelpPage::Shortcuts => {
                    egui::Grid::new("shortcut-help").num_columns(2).show(ui, |ui| {
                        for action in ShortcutAction::ALL {
                            ui.label(settings_window::action_label(action));
                            ui.label(
                                settings_window::help_shortcut_text(&self.settings.shortcuts, action)
                                    .unwrap_or_else(|| "not set".into()),
                            );
                            ui.end_row();
                        }
                        for (label, keys) in [
                            ("Initial view or 100%", "double-click the photo"),
                            ("Zoom (a quarter step per notch)", if cfg!(target_os = "macos") { "scroll over the photo, Command (⌘)-scroll, pinch" } else { "scroll over the photo, Ctrl/Cmd-scroll, pinch" }),
                            ("Pan when zoomed", "drag the photo"),
                            ("Select a tile for bulk actions", if cfg!(target_os = "macos") { "Command (⌘)-click" } else { "Cmd/Ctrl-click" }),
                            ("Select a range", if cfg!(target_os = "macos") { "Shift (⇧)-click, Shift (⇧)+previous/next at fit" } else { "Shift-click, Shift+previous/next at fit" }),
                            ("Select all matching photos (fixed)", settings_window::SELECT_ALL_HINT),
                            ("Clear the selection, leave fullscreen (fixed)", "Esc"),
                            ("Command menu", "right-click the photo or a tile"),
                        ] {
                            ui.label(label);
                            ui.label(keys);
                            ui.end_row();
                        }
                    });
                    ui.weak("Rating keys change the selection when there is one, otherwise the displayed photo. Change keys in Settings > Keyboard shortcuts.");
                    ui.weak(crate::analysis_view::ANALYSIS_NOTE);
                }
                HelpPage::About => Self::about_ui(ui),
                HelpPage::GettingStarted => self.getting_started_ui(ui),
                HelpPage::SavedData => open = self.saved_data_ui(ui),
                HelpPage::Diagnostics => self.diagnostics_ui(ui),
                HelpPage::ThirdPartyNotices => open = self.notices_ui(ui),
            });
        if let Some(path) = open {
            self.open_external(&path);
        }
        if shown.close {
            self.help_page = None;
        }
    }

    fn about_ui(ui: &mut egui::Ui) {
        let icon_id = egui::Id::new("turbocull-about-icon");
        let cached = ui.data(|data| data.get_temp::<egui::TextureHandle>(icon_id));
        let icon = cached.unwrap_or_else(|| {
            let size = 128;
            let rgba = turbocull_egui::icon_art::icon_rgba(size);
            let icon = ui.ctx().load_texture(
                "TurboCull app icon",
                egui::ColorImage::from_rgba_unmultiplied([size as usize; 2], &rgba),
                egui::TextureOptions::LINEAR,
            );
            ui.data_mut(|data| data.insert_temp(icon_id, icon.clone()));
            icon
        });
        ui.horizontal(|ui| {
            ui.image((icon.id(), egui::Vec2::splat(64.0)));
            ui.vertical(|ui| {
                ui.heading("TurboCull");
                ui.weak(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.label(format!("Author: {}", env!("CARGO_PKG_AUTHORS")));
            });
        });
        ui.separator();
        ui.label("Review photos with ratings, Keep flags and groups. Save culling decisions on this computer and in each folder's .turbocull.db.");
        ui.add_space(ui.spacing().item_spacing.y);
        ui.strong("Licence");
        ui.label(env!("CARGO_PKG_LICENSE"));
        ui.weak("Choose any of these licences. Third-party components keep their own licences.");
    }

    /// The **Problems** list: everything that failed this run, newest first, with repeats
    /// grouped (owner decision 2026-10-03: nothing fails silently). Opening it marks the
    /// entries read; nothing here blocks anything.
    pub(crate) fn problems_window(&mut self, context: &egui::Context) {
        if !self.problems_open {
            return;
        }
        self.problems.mark_read();
        let shown = Dialog::new("Problems", [680.0, 540.0])
            .closable()
            .show(context, |ui| {
                let count = self.problems.entries().count();
                let summary = if count == 0 {
                    "Nothing has failed this session.".into()
                } else {
                    format!(
                        "{count} entries, {} unresolved. Newest first; repeats are grouped.",
                        self.problems.unresolved()
                    )
                };
                crate::appearance::status_line(ui, summary);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(count > 0, egui::Button::new("Copy"))
                        .clicked()
                    {
                        ui.ctx().copy_text(self.problems.to_text());
                    }
                    if ui
                        .add_enabled(count > 0, egui::Button::new("Clear"))
                        .clicked()
                    {
                        self.problems.clear();
                    }
                    if let Some(path) = &self.problem_log {
                        ui.weak(format!("Also written to {}", path.display()));
                    } else {
                        ui.weak("No log file is configured for this run.");
                    }
                });
                if self.problems.entries().next().is_none() {
                    return;
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(pane_height(ui, 32.5, 7.0))
                    .show(ui, |ui| {
                        for (micros, entry) in self.problems.entries() {
                            // Long paths wrap rather than widen the window; a resolved
                            // failure is dimmed so the ongoing ones stand out.
                            let color = if entry.resolved {
                                egui::Color32::from_gray(140)
                            } else {
                                ui.visuals().error_fg_color
                            };
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(
                                    egui::RichText::new(entry.line(*micros)).color(color).weak(),
                                ))
                                .on_hover_text("Recorded when it happened; repeats are counted.");
                            });
                        }
                    });
                ui.separator();
                if self.problems.dropped() > 0 {
                    ui.label(format!(
                        "{} older entries were dropped: the log holds {}.",
                        self.problems.dropped(),
                        turbocull_core::problems::ProblemLog::CAPACITY
                    ));
                }
                if self.problems.unwritten() > 0 {
                    ui.label(format!(
                        "{} entries could not be written to {}.",
                        self.problems.unwritten(),
                        self.problem_log
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|| "the log file".into())
                    ));
                }
            });
        if shown.close {
            self.problems_open = false;
        }
    }
}
