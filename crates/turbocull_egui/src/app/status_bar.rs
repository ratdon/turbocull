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

fn dismiss_clicked(ui: &mut egui::Ui, text: &str, error: bool) -> bool {
    let colour = if error {
        ui.visuals().error_fg_color
    } else {
        ui.visuals().text_color()
    };
    ui.horizontal(|ui| {
        let clicked = ui
            .small_button("×")
            .on_hover_text("Dismiss message")
            .clicked();
        message_label(ui, text, colour);
        clicked
    })
    .inner
}

pub(super) fn message_row(ui: &mut egui::Ui, message: &mut Option<String>, error: bool) {
    if let Some(text) = message
        && dismiss_clicked(ui, text, error)
    {
        *message = None;
    }
}

fn status_line(
    ui: &mut egui::Ui,
    left: Vec<StatusElement>,
    right: Vec<StatusElement>,
    mut draw: impl FnMut(&mut egui::Ui, StatusElement, bool) -> bool,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(crate::appearance::control_row_height(ui));
        let rtl = egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true);
        ui.with_layout(rtl, |ui| {
            let mut drawn = false;
            for element in right.into_iter().rev() {
                drawn |= draw(ui, element, drawn);
            }
            if left.is_empty() {
                return;
            }
            // Avoid wrapping the left side into a sliver beside a long selection.
            if ui.available_size_before_wrap().x < ui.available_width() / 3.0 {
                ui.end_row();
                ui.set_row_height(ui.spacing().interact_size.y);
            }
            let ltr = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
            ui.with_layout(ltr, |ui| {
                let mut drawn = false;
                for element in left {
                    drawn |= draw(ui, element, drawn);
                }
            });
        });
    });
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
        let mut notices = Vec::new();
        for (index, (slot, error, visible)) in self.status_slots().into_iter().enumerate() {
            // Some errors also gate viewer actions. Hide the row, not the failure.
            let key = ui.make_persistent_id(("dismissed-status", index));
            let dismissed = ui.data(|data| data.get_temp::<egui::Id>(key));
            let current = slot.as_deref().map(egui::Id::new);
            if dismissed.is_some() && dismissed != current {
                ui.data_mut(|data| data.remove::<egui::Id>(key));
            }
            if visible
                && (error || self.settings.status_bar.messages)
                && dismissed != current
                && current.is_some()
            {
                notices.push((key, index, error));
            }
        }
        if !folder_row && !photo_row && notices.is_empty() {
            return;
        }
        notices.sort_by_key(|&(_, _, error)| !error);
        egui::Panel::bottom("status-bar").show(ui, |ui| {
            if !notices.is_empty() {
                crate::appearance::compact_rows(ui, "status-notices", 3, |ui| {
                    let slots = self.status_slots();
                    for (key, index, error) in notices {
                        if let Some(text) = slots[index].0.as_deref()
                            && dismiss_clicked(ui, text, error)
                        {
                            ui.data_mut(|data| data.insert_temp(key, egui::Id::new(text)));
                        }
                    }
                });
                if folder_row || photo_row {
                    ui.separator();
                }
            }
            let has_folder_rows = folder_row && self.folder_rows(ui, act);
            if photo_row {
                self.photo_row(ui, act, has_folder_rows);
            }
        });
    }

    fn folder_rows(&mut self, ui: &mut egui::Ui, act: &mut FrameActions) -> bool {
        let (positions, details): (Vec<_>, Vec<_>) = self
            .settings
            .status_bar
            .shown(StatusRow::Folder, StatusSide::Left)
            .into_iter()
            .filter(|&element| match element {
                StatusElement::Position => self.folder.is_some(),
                StatusElement::ScanCounts => self.scan_text().is_some(),
                StatusElement::SavedState => self.shows_saved_state(),
                _ => self.group_position_text(element).is_some(),
            })
            .partition(|element| {
                !matches!(
                    element,
                    StatusElement::ScanCounts | StatusElement::SavedState
                )
            });
        let mut right = self
            .settings
            .status_bar
            .shown(StatusRow::Folder, StatusSide::Right);
        if self.folder.is_none() {
            right.clear();
        }
        let has_positions = !positions.is_empty();
        if has_positions {
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(crate::appearance::control_row_height(ui));
                for (index, element) in positions.into_iter().enumerate() {
                    self.folder_element(ui, act, element, index != 0);
                }
                ui.separator();
            });
        }
        let has_details = !details.is_empty() || !right.is_empty();
        if has_details {
            if has_positions {
                ui.separator();
            }
            status_line(ui, details, right, |ui, element, separate| {
                self.folder_element(ui, act, element, separate)
            });
        }
        has_positions || has_details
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
                let Some(count) = self.grid.photo_count() else {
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
            StatusElement::MemberPosition | StatusElement::GroupPosition => {
                let Some(text) = self.group_position_text(element) else {
                    return false;
                };
                separator(ui);
                ui.weak(text);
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
    fn photo_row(&self, ui: &mut egui::Ui, act: &mut FrameActions, separate: bool) {
        let left = self
            .settings
            .status_bar
            .shown(StatusRow::Photo, StatusSide::Left);
        let right = self
            .settings
            .status_bar
            .shown(StatusRow::Photo, StatusSide::Right);
        if left.is_empty() && right.is_empty() {
            return;
        }
        if separate {
            ui.separator();
        }
        status_line(ui, left, right, |ui, element, separate| {
            self.photo_element(ui, act, element, separate)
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
    fn status_slots(&self) -> [(&Option<String>, bool, bool); 15] {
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
    }

    #[cfg(test)]
    pub(crate) fn status_messages(&self) -> Vec<(&str, bool)> {
        self.status_slots()
            .into_iter()
            .filter(|(_, _, shown)| *shown)
            .filter_map(|(text, error, _)| text.as_deref().map(|text| (text, error)))
            .collect()
    }

    pub(crate) fn group_position_text(&self, element: StatusElement) -> Option<String> {
        if !self.photo_view.stacks {
            return None;
        }
        let (member, size, number, total) =
            self.grid.group_position(self.selected_photo.as_ref()?)?;
        match element {
            StatusElement::MemberPosition => Some(format!("In group {member} of {size}")),
            StatusElement::GroupPosition => Some(format!("Group {number} of {total}")),
            _ => None,
        }
    }

    /// Count matching photos, not just the visible covers of collapsed groups.
    pub(crate) fn position_text(&self, count: usize) -> String {
        if self.selection.len() > 1 {
            return format!("{} of {count} selected", self.selection.len());
        }
        self.selected_photo
            .as_ref()
            .and_then(|photo| self.grid.photo_position(&photo.relative_path))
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
        let mut text = format!(
            "Scan: {} new, {} existing",
            progress.inserted, progress.existing
        );
        if progress.unchanged > 0 && progress.unchanged < progress.existing {
            text.push_str(&format!(" ({} not re-read)", progress.unchanged));
        }
        for (count, label) in [
            (progress.conflicts, "conflicts"),
            (progress.unknown, "unknown"),
            (progress.name_keyed, "by name"),
            (progress.invalid, "unreadable"),
            (progress.skipped, "other"),
        ] {
            if count > 0 {
                text.push_str(&format!(", {count} {label}"));
            }
        }
        if progress.complete {
            if progress.missing > 0 {
                text.push_str(&format!(", {} missing", progress.missing));
            }
            text.push_str(" (complete)");
        }
        Some(text)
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
