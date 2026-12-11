//! Pending photo review and sync conflicts above the grid, and the grid itself.

use super::frame::FrameActions;
use crate::*;

/// Pending-review and sync-conflict list heights, in text units (design 13.4).
const LIST_HEIGHT: f32 = 15.5;

impl DesktopApp {
    pub(crate) fn review_panel(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        if !self.pending_review.is_empty() {
            ui.heading("Pending photo review");
            ui.label("A current file does not match the saved photo identity at this name. Reused camera filenames or replaced files can cause this. Saved decisions stay protected until you choose.");
            ui.add_enabled_ui(
                self.pending_job.is_none() && self.pending_sync.is_none(),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Apply to all: Same Photo...").clicked() {
                            act.bulk_identity = Some(PhotoRecoveryChoice::SamePhoto);
                        }
                        if ui.button("Apply to all: New Occupant...").clicked() {
                            act.bulk_identity = Some(PhotoRecoveryChoice::NewOccupant);
                        }
                    });
                },
            );
            eframe::egui::ScrollArea::vertical()
                .max_height(crate::appearance::text_units(ui.ctx(), LIST_HEIGHT))
                .show(ui, |ui| {
                    for entry in &self.pending_review {
                        let short_hash = entry
                            .candidate_hash
                            .get(..12)
                            .unwrap_or(&entry.candidate_hash);
                        let selected = self.selected_review.as_ref() == Some(entry);
                        if ui
                            .selectable_label(
                                selected,
                                format!("{} (candidate {short_hash})", entry.relative_path),
                            )
                            .on_hover_text(format!(
                                "Saved key: {}\nCandidate key: {}",
                                entry.previous_hash, entry.candidate_hash
                            ))
                            .clicked()
                        {
                            act.selected_review = Some(entry.clone());
                        }
                    }
                });
            if let Some(entry) = &self.selected_review {
                let old_size = entry
                    .previous_file_size
                    .map_or("Unknown".into(), |size| format!("{size} bytes"));
                ui.label(format!(
                    "Saved decision: {} stars, {}. Capture: {}, model: {}, size: {}",
                    entry.previous_rating,
                    if entry.previous_tagged {
                        "Keep"
                    } else {
                        "not kept"
                    },
                    entry.previous_capture_time.as_deref().unwrap_or("Unknown"),
                    entry.previous_model.as_deref().unwrap_or("Unknown"),
                    old_size,
                ));
                if let Some(shown) = &self.presented_review {
                    let candidate_size = entry
                        .file_size
                        .map_or("Unknown".into(), |size| format!("{size} bytes"));
                    ui.label(format!(
                        "Current candidate: capture: {}, model: {}, size: {}",
                        shown.metadata.capture_time.as_deref().unwrap_or("Unknown"),
                        shown.metadata.model.as_deref().unwrap_or("Unknown"),
                        candidate_size,
                    ));
                    ui.radio_value(
                        &mut self.review_choice,
                        Some(PhotoRecoveryChoice::SamePhoto),
                        "Same Photo: retain the saved rating and Keep flag",
                    );
                    ui.radio_value(
                        &mut self.review_choice,
                        Some(PhotoRecoveryChoice::NewOccupant),
                        "New Occupant: archive the saved decision; start unrated",
                    );
                    act.confirm_review = ui
                        .add_enabled(
                            self.review_choice.is_some(),
                            eframe::egui::Button::new("Confirm photo identity"),
                        )
                        .clicked();
                }
            }
            ui.horizontal(|ui| {
                act.previous_review = ui
                    .add_enabled(
                        !self.review_history.is_empty(),
                        eframe::egui::Button::new("Previous"),
                    )
                    .clicked();
                ui.label(format!("Page {}", self.review_history.len() + 1));
                act.next_review = ui
                    .add_enabled(self.review_has_more, eframe::egui::Button::new("Next"))
                    .clicked();
            });
        }
        if self.folder.is_some() && self.conflict_count > 0 {
            ui.heading(format!("Sync conflicts ({})", self.conflict_count));
            ui.label("These photos were given different decisions at the same moment here and in the folder database. Choose which decision to keep; both are kept until you choose, and Sync Now waits.");
            let stars = |rating: u8, tagged: bool| {
                format!(
                    "{rating} stars, {}",
                    if tagged { "Keep" } else { "not kept" }
                )
            };
            eframe::egui::ScrollArea::vertical()
                .id_salt("sync-conflicts")
                .max_height(crate::appearance::text_units(ui.ctx(), LIST_HEIGHT))
                .show(ui, |ui| {
                    for conflict in &self.conflicts {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "{}: this computer {}; folder database {}",
                                conflict.relative_path,
                                stars(conflict.local_rating, conflict.local_tagged),
                                stars(conflict.portable_rating, conflict.portable_tagged),
                            ));
                            if ui.button("Keep this computer's").clicked() {
                                act.resolve_conflict =
                                    Some((conflict.clone(), ConflictChoice::KeepLocal));
                            }
                            if ui.button("Use folder database's").clicked() {
                                act.resolve_conflict =
                                    Some((conflict.clone(), ConflictChoice::UsePortable));
                            }
                        });
                    }
                });
            let has_more = self.conflicts.len() == PORTABLE_CONFLICT_PAGE_LIMIT;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.conflict_after.is_some(),
                        eframe::egui::Button::new("First conflicts"),
                    )
                    .clicked()
                {
                    act.conflict_page = Some(None);
                }
                if ui
                    .add_enabled(has_more, eframe::egui::Button::new("More conflicts"))
                    .clicked()
                {
                    act.conflict_page =
                        Some(self.conflicts.last().map(|last| last.relative_path.clone()));
                }
            });
        }
        if let Some(error) = &self.conflict_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }

    /// Pending photo review or sync conflicts need the panel above the grid.
    pub(crate) fn review_panel_open(&self) -> bool {
        !self.pending_review.is_empty() || (self.folder.is_some() && self.conflict_count > 0)
    }

    pub(crate) fn grid_area(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        if self.folder.is_some() && !self.photo_page.is_empty() {
            let actions = self.photo_grid(ui);
            if actions.show.is_some() {
                act.selected_photo = actions.show;
            }
            if actions.select.is_some() {
                act.select = actions.select;
            }
            if actions.group_toggle.is_some() {
                act.group_toggle = actions.group_toggle;
            }
            if actions.group_collapse.is_some() {
                act.group_collapse = actions.group_collapse;
            }
            if actions.group_drop.is_some() {
                act.group_drop = actions.group_drop;
            }
            act.command = actions.command.or(act.command.take());
        } else if self.folder.is_some()
            && self.photo_page.is_empty()
            && self.photo_view.filter.is_active()
            && let Some(hidden) = self.filter_hidden_photos
        {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.label(format!(
                    "No photos match the applied filter ({hidden} photo(s) in this folder)."
                ));
                if ui
                    .button("Show All Photos")
                    .on_hover_text("Clear the Keep and stars filter")
                    .clicked()
                {
                    self.rating_mode = RatingMode::Any;
                    let mut view = self.photo_view;
                    view.filter.tag = TagFilter::All;
                    view.filter.rating = None;
                    act.view_change = Some(view);
                }
            });
        }
    }
}
