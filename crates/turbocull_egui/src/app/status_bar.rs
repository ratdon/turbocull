//! The bottom status bar: errors and messages, then the folder and selection row, then the
//! displayed photo. Failures also open an OK dialog; this bar keeps them visible afterwards.

use super::folder_bar::folder_label;
use super::frame::FrameActions;
use crate::*;
use eframe::egui;
use turbocull_core::settings::status_bar::{StatusElement, StatusRow, StatusSide};

/// Rows a long status message may wrap to before it ends in "…" (owner decision 2026-10-26).
const MESSAGE_ROWS: usize = 3;

fn message_label(ui: &mut egui::Ui, text: &str, colour: egui::Color32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job =
        egui::text::LayoutJob::simple(text.to_owned(), font, colour, ui.available_width());
    job.wrap.max_rows = MESSAGE_ROWS;
    let galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
    ui.add(egui::Label::new(galley)).on_hover_text(text);
}

impl DesktopApp {
    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui, act: &mut FrameActions) {
        let any = |row| {
            [StatusSide::Left, StatusSide::Right]
                .into_iter()
                .any(|side| !self.settings.status_bar.shown(row, side).is_empty())
        };
        let folder_row =
            any(StatusRow::Folder) && (self.folder.is_some() || self.scan_text().is_some());
        let photo_row =
            any(StatusRow::Photo) && self.folder.is_some() && self.selected_review.is_none();
        let show_messages = self.settings.status_bar.messages;
        let show_notice = |&(_, error): &(&str, bool)| error || show_messages;
        if !folder_row && !photo_row && !self.status_messages().iter().any(show_notice) {
            return;
        }
        egui::Panel::bottom("status-bar").show(ui, |ui| {
            let (errors, messages): (Vec<_>, Vec<_>) = self
                .status_messages()
                .into_iter()
                .filter(show_notice)
                .partition(|(_, error)| *error);
            if !errors.is_empty() || !messages.is_empty() {
                crate::appearance::compact_rows(ui, "status-notices", 3, |ui| {
                    for (text, _) in errors {
                        message_label(ui, text, ui.visuals().error_fg_color);
                    }
                    for (text, _) in messages {
                        message_label(ui, text, ui.visuals().text_color());
                    }
                });
                if folder_row || photo_row {
                    ui.separator();
                }
            }
            if folder_row {
                ui.horizontal(|ui| {
                    ui.set_min_height(crate::appearance::control_row_height(ui));
                    self.folder_row(ui, act);
                });
            }
            if photo_row {
                if folder_row {
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    ui.set_min_height(crate::appearance::control_row_height(ui));
                    self.photo_row(ui, act);
                });
            }
        });
    }

    /// Left side in the user's order, then the right side right-aligned in the user's order
    /// (owner decision 2026-10-26 (h)). A separator goes between two drawn elements.
    fn folder_row(&mut self, ui: &mut egui::Ui, act: &mut FrameActions) {
        let left = self
            .settings
            .status_bar
            .shown(StatusRow::Folder, StatusSide::Left);
        let right = self
            .settings
            .status_bar
            .shown(StatusRow::Folder, StatusSide::Right);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut drawn = false;
            for element in right.into_iter().rev() {
                drawn = self.folder_element(ui, act, element, drawn) || drawn;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let mut drawn = false;
                for element in left {
                    drawn = self.folder_element(ui, act, element, drawn) || drawn;
                }
            });
        });
    }

    /// Draws one folder-row element; `false` when it had nothing to show.
    fn folder_element(
        &mut self,
        ui: &mut egui::Ui,
        act: &mut FrameActions,
        element: StatusElement,
        separate: bool,
    ) -> bool {
        let separator = |ui: &mut egui::Ui| {
            if separate {
                ui.separator();
            }
        };
        match element {
            StatusElement::Position => {
                let Some(folder) = &self.folder else {
                    return false;
                };
                separator(ui);
                ui.scope(|ui| {
                    ui.set_max_width(ui.available_width() / 2.0);
                    folder_label(ui, folder.folder());
                });
                let Some(count) = self.grid.count() else {
                    return true;
                };
                ui.separator();
                ui.weak(self.position_text(count)).on_hover_text(format!(
                    "{count} photo(s) in this view; {} thumbnail(s) kept, {} MB{}",
                    self.grid.cache.len(),
                    self.grid.cache.bytes() / 1_000_000,
                    self.grid.view_size().map_or_else(String::new, |tiles| {
                        format!("; loading {tiles} per screen view")
                    }),
                ));
            }
            StatusElement::ScanCounts => {
                let Some(text) = self.scan_text() else {
                    return false;
                };
                separator(ui);
                ui.weak(text);
            }
            StatusElement::SavedState => {
                if !self.shows_saved_state() {
                    return false;
                }
                separator(ui);
                self.saved_state_items(ui);
            }
            StatusElement::Selection => {
                if self.folder.is_none() {
                    return false;
                }
                separator(ui);
                self.selection_items(ui, act);
            }
            _ => return false,
        }
        true
    }

    /// The displayed photo: held state, details, zoom and detail decoding on the left; what
    /// rating keys change on the right. Order and visibility follow the settings.
    fn photo_row(&self, ui: &mut egui::Ui, act: &mut FrameActions) {
        let left = self
            .settings
            .status_bar
            .shown(StatusRow::Photo, StatusSide::Left);
        let right = self
            .settings
            .status_bar
            .shown(StatusRow::Photo, StatusSide::Right);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut drawn = false;
            for element in right.into_iter().rev() {
                drawn = self.photo_element(ui, act, element, drawn) || drawn;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let mut drawn = false;
                for element in left {
                    drawn = self.photo_element(ui, act, element, drawn) || drawn;
                }
            });
        });
    }

    /// Draws one photo-row element; `false` when it had nothing to show.
    fn photo_element(
        &self,
        ui: &mut egui::Ui,
        act: &mut FrameActions,
        element: StatusElement,
        separate: bool,
    ) -> bool {
        let separator = |ui: &mut egui::Ui| {
            if separate {
                ui.separator();
            }
        };
        let texture = self.displayed_texture();
        match element {
            StatusElement::HeldState => {
                let Some(status) = self.held_status() else {
                    return false;
                };
                separator(ui);
                ui.label(format!("Displayed photo {status}"));
            }
            StatusElement::PhotoDetails => {
                let Some((summary, window)) = self.photo_summary() else {
                    return false;
                };
                separator(ui);
                ui.label(summary).on_hover_text(window);
            }
            StatusElement::Zoom => {
                let Some(view) = self.viewer_view() else {
                    return false;
                };
                separator(ui);
                ui.weak(format!(
                    "{:.0}% of preview pixels",
                    self.zoom.percent(&view)
                ));
            }
            StatusElement::DetailDecoding => {
                let Some((_, size)) = texture else {
                    return false;
                };
                separator(ui);
                self.detail_status(ui, size);
            }
            StatusElement::Skimming => {
                let skimming = self.skimming;
                let interval = self.skim_interval_ms != self.settings.navigation.skim_interval_ms;
                if !skimming && !interval {
                    return false;
                }
                separator(ui);
                if skimming {
                    ui.weak("Skimming: no detail decoding until you release the key");
                }
                if interval {
                    ui.weak(format!(
                        "Skim interval {} ms this session (saved {} ms)",
                        self.skim_interval_ms, self.settings.navigation.skim_interval_ms
                    ));
                }
            }
            StatusElement::Peaking => {
                let Some(status) = texture.and_then(|(id, _)| self.peaking_status(id)) else {
                    return false;
                };
                separator(ui);
                ui.weak(status).on_hover_text(analysis_view::ANALYSIS_NOTE);
            }
            StatusElement::OpenAnotherFolder => {
                let last = self.selected_photo.as_ref().is_some_and(|photo| {
                    !self.photo_page_has_next
                        && self
                            .photo_page
                            .last()
                            .is_some_and(|last| last.relative_path == photo.relative_path)
                });
                if !last {
                    return false;
                }
                separator(ui);
                act.open_another_folder = ui.small_button("Open another folder").clicked();
            }
            StatusElement::AutoAdvance => {
                if !self.settings.auto_advance {
                    return false;
                }
                separator(ui);
                ui.weak("Auto-advance on")
                    .on_hover_text("Rating or Keep on the displayed photo shows the next photo");
            }
            StatusElement::EditTarget => {
                separator(ui);
                ui.weak(self.edit_target_text());
            }
            _ => return false,
        }
        true
    }

    /// Messages and errors, oldest concern first; `true` marks an error.
    pub(crate) fn status_messages(&self) -> Vec<(&str, bool)> {
        let retained = !self.retained_prompt;
        let image = self.selected_review.is_none() && !self.layout.preview_open;
        [
            (&self.folder_error, true, true),
            (&self.retained_status, false, retained),
            (&self.retained_error, true, retained),
            (&self.sync_error, true, true),
            (&self.sync_message, false, true),
            (&self.conflict_status, false, true),
            (&self.job_error, true, true),
            (&self.job_message, false, true),
            (&self.low_memory_message, false, true),
            (&self.pending_review_error, true, true),
            (&self.review_error, true, true),
            (&self.review_status, false, true),
            (&self.selection_error, true, true),
            (&self.selection_status, false, true),
            (&self.image_error, true, image),
        ]
        .into_iter()
        .filter(|(_, _, shown)| *shown)
        .filter_map(|(text, error, _)| text.as_deref().map(|text| (text, error)))
        .collect()
    }

    /// "Photo N of M" in the current sort and filter, or "K of M selected" for more than one
    /// selected photo (owner decision 2026-10-26).
    pub(crate) fn position_text(&self, count: usize) -> String {
        if self.selection.len() > 1 {
            return format!("{} of {count} selected", self.selection.len());
        }
        self.selected_photo
            .as_ref()
            .and_then(|photo| self.grid.index_position(&photo.relative_path))
            .map_or_else(
                || format!("{count} photo(s)"),
                |index| format!("Photo {} of {count}", index + 1),
            )
    }

    fn scan_text(&self) -> Option<String> {
        let progress = self.scan_progress?;
        if progress.entries == 0 && !progress.complete {
            return None;
        }
        let missing = if progress.complete {
            format!(", {} missing (complete)", progress.missing)
        } else {
            String::new()
        };
        let unreadable = if progress.invalid == 0 {
            String::new()
        } else {
            format!(" ({} unreadable)", progress.invalid)
        };
        Some(format!(
            "Scan: {} new, {} existing ({} not re-read), {} conflicts, {} unknown, {} by name{unreadable}, {} other{missing}",
            progress.inserted,
            progress.existing,
            progress.unchanged,
            progress.conflicts,
            progress.unknown,
            progress.name_keyed,
            progress.skipped,
        ))
    }

    /// Selection summary with Select all and Clear, drawn right to left.
    fn selection_items(&self, ui: &mut egui::Ui, act: &mut FrameActions) {
        act.clear_selection = ui
            .add_enabled(
                self.has_targets(),
                egui::Button::new("Clear selection").small(),
            )
            .clicked();
        act.select_all = ui
            .add(egui::Button::new("Select all matching").small())
            .on_hover_text("Select every photo matching the current filter, on all pages")
            .clicked();
        let mut parts = Vec::new();
        if !self.selection.is_empty() {
            let summary = self.selection_summary;
            let rating = summary
                .uniform_rating()
                .map_or("mixed stars".to_owned(), |value| format!("{value} stars"));
            parts.push(format!(
                "{} selected: {rating}, {} of {} kept",
                self.selection.len(),
                summary.tagged,
                summary.found,
            ));
        }
        if !self.selected_groups.is_empty() {
            let mut groups = SelectionSummary::default();
            for id in &self.selected_groups {
                if let Some(group) = self.group_summaries.get(id) {
                    for (rating, count) in group.members.rating_counts.iter().enumerate() {
                        groups.found += count;
                        groups.rating_counts[rating] += count;
                    }
                    groups.tagged += group.members.tagged;
                }
            }
            let rating = groups
                .uniform_rating()
                .map_or("mixed stars".to_owned(), |value| format!("{value} stars"));
            parts.push(format!(
                "{} whole group(s): {} photos including hidden ones, {rating}, {} kept",
                self.selected_groups.len(),
                groups.found,
                groups.tagged,
            ));
        }
        if parts.is_empty() {
            ui.weak("No photos selected");
        } else {
            ui.strong(parts.join("; "));
        }
    }
}
