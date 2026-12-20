//! Filter, Sort, Group and XMP dropdowns on the toolbar row (design 13.2). Filters always combine
//! with AND (owner decision 2026-10-14 (c)).

use super::frame::FrameActions;
use crate::commands::{Icon, tool_button};
use crate::*;
use eframe::egui;

const KEEP_CHOICES: [(TagFilter, &str); 3] = [
    (TagFilter::All, "All"),
    (TagFilter::Tagged, "Kept"),
    (TagFilter::Untagged, "Not kept"),
];

/// Filter, Group and Sort menu widths and the burst-gap box, in text units (design 13.4).
const FILTER_MENU: f32 = 15.5;
const GROUP_MENU: f32 = 17.0;
const SORT_MENU: f32 = 14.0;
const GAP_FIELD: f32 = 4.5;

impl DesktopApp {
    pub(crate) fn view_menus(&mut self, ui: &mut egui::Ui, act: &mut FrameActions) {
        ui.add_enabled_ui(self.selected_review.is_none(), |ui| {
            let mut view = self.photo_view;
            let filtered = view.filter.is_active();
            let scale = self.settings.appearance.icon_scale();
            let response = tool_button(ui, Icon::Filter, "Filter", Some(filtered), true, scale)
                .on_hover_text(self.filter_tip(&view));
            let mut rating_changed = false;
            dropdown(&response, |ui| {
                rating_changed = self.filter_menu(ui, &mut view);
            });
            if rating_changed {
                view.filter.rating = self.rating_mode.range(self.rating_stars);
            }
            let direction = match view.order.direction {
                SortDirection::Ascending => "ascending",
                SortDirection::Descending => "descending",
            };
            let response = tool_button(ui, Icon::Sort, "Sort", None, true, scale).on_hover_text(
                format!("Sort: {}, {direction}", sort_label(view.order.field)),
            );
            dropdown(&response, |ui| sort_menu(ui, &mut view));
            ui.separator();
            let response =
                ui.add_enabled(self.folder.is_some(), egui::Button::new("Group \u{23f7}"));
            dropdown(&response, |ui| self.group_menu(ui, act));
            if view != self.photo_view {
                act.view_change = Some(view);
            }
        });
        if self.folder.is_some() {
            let response = ui.button("XMP ⏷");
            dropdown(&response, |ui| self.xmp_menu(ui, act));
        }
    }

    fn filter_tip(&self, view: &PhotoView) -> String {
        let keep = KEEP_CHOICES
            .iter()
            .find(|(tag, _)| *tag == view.filter.tag)
            .map_or("All", |(_, label)| label);
        let stars = match self.rating_mode {
            RatingMode::Any => "any".to_owned(),
            mode => format!("{} {}", mode.label(), self.rating_stars),
        };
        format!("Filter: Keep {keep}, stars {stars}")
    }

    /// Returns whether the star filter changed.
    fn filter_menu(&mut self, ui: &mut egui::Ui, view: &mut PhotoView) -> bool {
        ui.set_min_width(crate::appearance::text_units(ui.ctx(), FILTER_MENU));
        ui.strong("Keep");
        ui.horizontal(|ui| {
            for (tag, label) in KEEP_CHOICES {
                ui.selectable_value(&mut view.filter.tag, tag, label);
            }
        });
        ui.separator();
        ui.strong("Stars");
        let before = (self.rating_mode, self.rating_stars);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.rating_mode == RatingMode::Any, "Any")
                .clicked()
            {
                self.rating_mode = RatingMode::Any;
            }
            for stars in 0..=5u8 {
                let chosen = self.rating_mode != RatingMode::Any && self.rating_stars == stars;
                let hover = if stars == 0 {
                    "Unrated".to_owned()
                } else {
                    format!("{stars} stars")
                };
                let response = badges::swatch(ui, chosen, &hover, |painter, rect| {
                    if stars == 0 {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "0",
                            egui::FontId::proportional(14.0),
                            egui::Color32::GRAY,
                        );
                    } else {
                        badges::paint_rating(painter, rect.center(), rect.height() / 2.0, stars);
                    }
                });
                if response.clicked() {
                    self.rating_stars = stars;
                    if self.rating_mode == RatingMode::Any {
                        self.rating_mode = RatingMode::Exactly;
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.rating_mode != RatingMode::Any, |ui| {
                for mode in RatingMode::COMPARISONS {
                    ui.selectable_value(&mut self.rating_mode, mode, mode.label());
                }
            });
        });
        before != (self.rating_mode, self.rating_stars)
    }

    fn group_menu(&mut self, ui: &mut egui::Ui, act: &mut FrameActions) {
        ui.set_min_width(crate::appearance::text_units(ui.ctx(), GROUP_MENU));
        if ui
            .add_enabled(self.has_targets(), egui::Button::new("Group Selected"))
            .on_hover_text("Put the selected photos in one group. Ungrouped photos join the one group some of them are already in; photos from two different groups are refused.")
            .clicked()
        {
            act.group_action = Some(GroupAction::Group);
            ui.close();
        }
        if ui
            .add_enabled(self.has_targets(), egui::Button::new("Ungroup Selected"))
            .on_hover_text("Take the selected photos (all members of a selected group) out of their groups. A group left with one photo is removed.")
            .clicked()
        {
            act.group_action = Some(GroupAction::Ungroup);
            ui.close();
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Burst gap");
            ui.add(
                egui::TextEdit::singleline(&mut self.group_gap)
                    .hint_text("ms")
                    .desired_width(crate::appearance::text_units(ui.ctx(), GAP_FIELD)),
            )
            .on_hover_text(format!(
                "Largest time between two photos of one burst, in milliseconds (0 to {MAX_STACK_GAP_MS}). Photos whose capture time has no subseconds are only grouped when the gap covers the whole second."
            ));
            ui.label("ms");
        });
        if ui
            .add_enabled(self.job_busy.is_empty(), egui::Button::new("Group Bursts"))
            .on_hover_text("Group ungrouped photos taken within the gap of each other, in capture order. Existing groups are never changed; photos without a capture time stay ungrouped.")
            .clicked()
        {
            act.group_action = Some(GroupAction::Bursts);
            ui.close();
        }
        if ui
            .add_enabled(self.job_busy.is_empty(), egui::Button::new("Ungroup Bursts"))
            .on_hover_text("Remove groups created by Group Bursts in this folder. Keep manual and manually edited groups.")
            .clicked()
        {
            act.group_action = Some(GroupAction::UngroupBursts);
            ui.close();
        }
    }
}

/// Sort fields, with the direction arrow at the top right.
fn sort_menu(ui: &mut egui::Ui, view: &mut PhotoView) {
    ui.set_width(crate::appearance::text_units(ui.ctx(), SORT_MENU));
    ui.horizontal(|ui| {
        ui.strong("Sort by");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let descending = view.order.direction == SortDirection::Descending;
            let tip = if descending {
                "Descending; click for ascending. Unknown values stay last."
            } else {
                "Ascending; click for descending. Unknown values stay last."
            };
            if direction_arrow(ui, descending).on_hover_text(tip).clicked() {
                view.order.direction = if descending {
                    SortDirection::Ascending
                } else {
                    SortDirection::Descending
                };
            }
        });
    });
    ui.separator();
    for field in SORT_FIELDS {
        ui.selectable_value(&mut view.order.field, field, sort_label(field));
    }
}

/// An up arrow for ascending, a down arrow for descending.
fn direction_arrow(ui: &mut egui::Ui, descending: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 20.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            if descending {
                "Descending"
            } else {
                "Ascending"
            },
        )
    });
    let visuals = ui.style().interact(&response);
    ui.painter().rect(
        rect,
        4.0,
        visuals.weak_bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let colour = visuals.fg_stroke.color;
    let r = rect.shrink2(egui::vec2(7.0, 4.0));
    let (tip, base) = if descending {
        (r.bottom(), r.top())
    } else {
        (r.top(), r.bottom())
    };
    let head = r.height() * 0.45 * if descending { -1.0 } else { 1.0 };
    ui.painter().line_segment(
        [
            egui::pos2(r.center().x, base),
            egui::pos2(r.center().x, tip),
        ],
        egui::Stroke::new(1.5, colour),
    );
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(r.center().x, tip),
            egui::pos2(r.right(), tip + head),
            egui::pos2(r.left(), tip + head),
        ],
        colour,
        egui::Stroke::NONE,
    ));
    response
}

/// A dropdown under `button` that stays open until a click outside it or an explicit close.
/// Opening it closes any other dropdown.
fn dropdown(button: &egui::Response, content: impl FnOnce(&mut egui::Ui)) {
    if button.clicked()
        && !egui::Popup::is_id_open(&button.ctx, egui::Popup::default_response_id(button))
    {
        egui::Popup::close_all(&button.ctx);
    }
    egui::Popup::menu(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(content);
}
