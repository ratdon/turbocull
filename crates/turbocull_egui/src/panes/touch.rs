//! Touchscreen mode (design Section 13.6): touch rating rows, fullscreen side arrows and
//! pinch zoom with two-finger pan.

use turbocull_core::db::BulkEdit;
use turbocull_core::settings::touch::tapped_rating;

use super::*;
use crate::badges::TouchRows;

/// Side-arrow height limits at 100 % control size; between them it follows the screen.
const ARROW_HEIGHT: f32 = 96.0;
const ARROW_MIN_HEIGHT: f32 = 24.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum TouchTap {
    Star(u8),
    Keep,
}

impl DesktopApp {
    /// Fullscreen keeps the touch rows out of the edge band that reveals its panels.
    pub(crate) fn touch_margin(&self) -> egui::Vec2 {
        if self.layout.fullscreen {
            egui::Vec2::splat(REVEAL_DISTANCE + 8.0)
        } else {
            badges::TOUCH_PANE_MARGIN
        }
    }

    /// Paints the touch rows over `rect` and turns a tap into the same edit a rating key
    /// makes: the explicit selection when there is one, else the displayed photo.
    pub(super) fn touch_rows(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        actions: &mut PreviewActions,
    ) {
        let Some((rating, tagged)) = self.displayed_marks() else {
            return;
        };
        let to_selection = self.selected_review.is_none() && self.has_targets();
        let active = to_selection || self.displayed_editable();
        let rows = TouchRows::new(
            rect,
            self.touch_margin(),
            self.settings.touch.control_scale(),
        );
        let painter = ui.painter_at(rect);
        badges::paint_touch_rows(&painter, &rows, rating, tagged, active);
        let slots = rows
            .stars
            .iter()
            .enumerate()
            .map(|(index, slot)| (TouchTap::Star(index as u8 + 1), *slot))
            .chain([(TouchTap::Keep, rows.keep)]);
        let mut tapped = None;
        // No hover text: a tablet that sends taps as pointer moves would leave a tooltip
        // behind every tap (owner decision 2026-10-23 (b)).
        for (tap, slot) in slots {
            let label = match tap {
                TouchTap::Star(value) => format!("Star {value}"),
                TouchTap::Keep => "Keep flag".to_owned(),
            };
            let response = ui.interact(
                slot,
                ui.id().with(("touch-rows", tap)),
                egui::Sense::click(),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, active, label.clone())
            });
            if response.clicked() && active {
                tapped = Some(tap);
            }
        }
        let Some(tap) = tapped else {
            return;
        };
        match (tap, to_selection) {
            (TouchTap::Star(value), true) => {
                actions.bulk = Some(BulkEdit::Rating(tapped_rating(rating, value)));
            }
            (TouchTap::Star(value), false) => {
                actions.decision = Some(PhotoDecision::Rating(tapped_rating(rating, value)));
            }
            (TouchTap::Keep, true) => actions.bulk = Some(BulkEdit::ToggleKeep),
            (TouchTap::Keep, false) => actions.decision = Some(PhotoDecision::Tagged(!tagged)),
        }
    }

    /// Fullscreen `<` and `>` with their tap zones: a tap shows the previous or next photo
    /// as the arrow keys do. A drag that starts in a zone still pans the photo below.
    pub(super) fn side_arrows(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        actions: &mut PreviewActions,
    ) {
        if self.selected_photo.is_none() || self.selected_review.is_some() {
            return;
        }
        let touch = self.settings.touch;
        let zone = touch.zone_width(rect.width());
        let opacity = touch.arrow_opacity();
        let painter = ui.painter_at(rect);
        for next in [false, true] {
            let area = if next {
                egui::Rect::from_min_max(egui::pos2(rect.right() - zone, rect.top()), rect.max)
            } else {
                egui::Rect::from_min_max(rect.min, egui::pos2(rect.left() + zone, rect.bottom()))
            };
            if opacity > 0.0 {
                paint_chevron(&painter, area, next, opacity, touch.control_scale());
            }
            let response = ui.interact(
                area,
                ui.id().with(("side-arrow", next)),
                egui::Sense::click(),
            );
            response.widget_info(|| {
                let label = if next {
                    "Next photo zone"
                } else {
                    "Previous photo zone"
                };
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
            });
            response.context_menu(|ui| {
                actions.command = self.viewer_menu(ui).or(actions.command);
            });
            if response.clicked() {
                if next {
                    actions.next = true;
                } else {
                    actions.previous = true;
                }
            }
        }
    }

    /// Two-finger pinch zooms around the fingers' centre and moving them together pans.
    /// Returns whether a gesture was handled this frame.
    pub(super) fn touch_gesture(&mut self, ui: &egui::Ui, rect: egui::Rect, view: &View) -> bool {
        if !self.settings.touch.enabled {
            return false;
        }
        let Some(touch) = ui
            .input(egui::InputState::multi_touch)
            .filter(|touch| rect.contains(touch.center_pos))
        else {
            return false;
        };
        let centre = [
            touch.center_pos.x - rect.min.x,
            touch.center_pos.y - rect.min.y,
        ];
        let (min, size) = self.zoom.image_rect(view);
        let anchor = Some(centre).filter(|point| {
            (0..2).all(|axis| point[axis] >= min[axis] && point[axis] <= min[axis] + size[axis])
        });
        if touch.zoom_delta != 1.0 {
            self.change_zoom(view, |zoom| zoom.zoom_by(view, touch.zoom_delta, anchor));
        }
        let pan = touch.translation_delta;
        if pan != egui::Vec2::ZERO {
            self.change_zoom(view, |zoom| zoom.pan(view, [pan.x, pan.y]));
        }
        ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
        true
    }
}

/// Height of a side arrow on a screen `screen_height` tall at control size `scale`. It never
/// exceeds the arrow's zone width or most of the screen height.
pub(crate) fn arrow_height(screen_height: f32, zone_width: f32, scale: f32) -> f32 {
    let wanted =
        (screen_height * 0.15 * scale).clamp(ARROW_MIN_HEIGHT * scale, ARROW_HEIGHT * scale);
    // The arrow is 0.56 of its height wide; keep it inside the zone and the screen.
    wanted
        .min(zone_width / 0.56 * 0.9)
        .min(screen_height * 0.9)
        .max(0.0)
}

/// A `<` (or `>` when `next`) centred in `area`, white over a dark outline so it stays
/// visible on light and dark photos.
fn paint_chevron(painter: &egui::Painter, area: egui::Rect, next: bool, opacity: f32, scale: f32) {
    let height = arrow_height(area.height(), area.width(), scale);
    if height < 4.0 {
        return;
    }
    let half = egui::vec2(height * 0.28, height * 0.5);
    let centre = area.center();
    let (tip, back) = if next {
        (centre.x + half.x, centre.x - half.x)
    } else {
        (centre.x - half.x, centre.x + half.x)
    };
    let points = vec![
        egui::pos2(back, centre.y - half.y),
        egui::pos2(tip, centre.y),
        egui::pos2(back, centre.y + half.y),
    ];
    let width = (height * 0.1).max(3.0);
    painter.add(egui::Shape::line(
        points.clone(),
        egui::Stroke::new(
            width + 3.0,
            egui::Color32::BLACK.gamma_multiply(opacity * 0.6),
        ),
    ));
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(width, egui::Color32::WHITE.gamma_multiply(opacity)),
    ));
}

#[cfg(test)]
mod tests {
    use super::arrow_height;

    #[test]
    fn arrow_height_follows_the_control_size_and_stays_in_its_zone() {
        assert_eq!(arrow_height(900.0, 210.0, 1.0), 96.0);
        assert_eq!(arrow_height(900.0, 210.0, 2.0), 192.0);
        assert_eq!(arrow_height(900.0, 210.0, 0.5), 48.0);
        // A short screen shrinks it, but not below the minimum for its size.
        assert_eq!(arrow_height(100.0, 210.0, 1.0), 24.0);
        // A narrow tap zone keeps the whole arrow inside it.
        let narrow = arrow_height(900.0, 40.0, 3.0);
        assert!(narrow * 0.56 <= 40.0, "{narrow}");
    }
}
