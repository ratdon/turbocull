//! The icon toolbar. Icons are painted, so each one is distinct at any scale and needs no
//! font glyph. Each icon has its own stable colour, for muscle memory. A toggle shows two
//! states: active (highlighted background, full colour) and inactive (no background, dimmed
//! colour). A command that cannot run is greyed and says why.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Icon {
    OpenFolder,
    CloseFolder,
    Scan,
    Sync,
    Previous,
    Next,
    ClearRating,
    OneStar,
    Keep,
    Fit,
    Actual,
    Rotate,
    Groups,
    Convert,
    Peaking,
    Histogram,
    AutoAdvance,
    Browser,
    Preview,
    Fullscreen,
    Settings,
    Filter,
    Sort,
}

impl Icon {
    /// The icon's own colour, before the theme adjustment of [`tint`].
    fn hue(self) -> egui::Color32 {
        use egui::Color32 as C;
        match self {
            Self::OpenFolder | Self::Browser => C::from_rgb(232, 170, 40),
            Self::CloseFolder => C::from_rgb(222, 96, 64),
            Self::Scan => C::from_rgb(40, 184, 200),
            Self::Sync => C::from_rgb(66, 133, 244),
            Self::Convert => C::from_rgb(156, 98, 230),
            Self::Previous | Self::Next => C::from_rgb(70, 160, 160),
            Self::ClearRating => C::from_rgb(150, 150, 160),
            Self::OneStar => crate::badges::rating_colour(1),
            Self::Keep => crate::badges::KEEP_GREEN,
            Self::Fit => C::from_rgb(90, 170, 240),
            Self::Actual => C::from_rgb(110, 110, 230),
            Self::Rotate => C::from_rgb(200, 150, 90),
            Self::Peaking => C::from_rgb(220, 70, 180),
            Self::Histogram => C::from_rgb(150, 190, 50),
            Self::Groups => C::from_rgb(238, 132, 32),
            Self::AutoAdvance => C::from_rgb(40, 180, 130),
            Self::Preview => C::from_rgb(180, 110, 220),
            Self::Fullscreen => C::from_rgb(30, 150, 210),
            Self::Settings => C::from_rgb(130, 140, 160),
            Self::Filter => C::from_rgb(230, 90, 130),
            Self::Sort => C::from_rgb(30, 170, 170),
        }
    }
}

/// Lightens a colour on a dark theme and darkens it on a light one, so it keeps contrast.
pub(crate) fn tint(colour: egui::Color32, dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        colour.lerp_to_gamma(egui::Color32::WHITE, 0.2)
    } else {
        colour.lerp_to_gamma(egui::Color32::BLACK, 0.2)
    }
}

/// Toolbar button size at icon size 100 %.
const BUTTON: egui::Vec2 = egui::vec2(28.0, 24.0);

/// One toolbar button named `label` for screen readers. `active` is `Some` for a toggle.
/// `scale` is the icon size (settings `appearance`); 1.0 is the normal size.
pub(crate) fn tool_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    active: Option<bool>,
    enabled: bool,
    scale: f32,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(BUTTON * scale, sense);
    response.widget_info(|| match active {
        Some(on) => egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, on, label),
        None => egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label),
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let on = active == Some(true);
    let visuals = ui.visuals();
    let corner = egui::CornerRadius::same(4);
    let painter = ui.painter();
    if on {
        painter.rect(
            rect,
            corner,
            visuals.selection.bg_fill,
            visuals.selection.stroke,
            egui::StrokeKind::Inside,
        );
    } else if enabled && response.hovered() {
        let widget = &visuals.widgets.hovered;
        painter.rect(
            rect,
            corner,
            widget.weak_bg_fill,
            widget.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    let colour = if !enabled {
        visuals
            .widgets
            .noninteractive
            .fg_stroke
            .color
            .gamma_multiply(0.45)
    } else if active == Some(false) {
        tint(icon.hue(), visuals.dark_mode).gamma_multiply(0.5)
    } else {
        tint(icon.hue(), visuals.dark_mode)
    };
    let backdrop = if on {
        visuals.selection.bg_fill
    } else {
        visuals.panel_fill
    };
    paint_icon(
        painter,
        rect.shrink2(egui::vec2(6.0, 4.0) * scale),
        icon,
        on,
        colour,
        backdrop,
        scale,
    );
    response
}

fn paint_icon(
    painter: &egui::Painter,
    r: egui::Rect,
    icon: Icon,
    on: bool,
    colour: egui::Color32,
    backdrop: egui::Color32,
    scale: f32,
) {
    use egui::{Pos2, Shape, Stroke, pos2, vec2};
    let stroke = Stroke::new(1.5 * scale, colour);
    let thin = Stroke::new(scale, colour);
    let at = |x: f32, y: f32| pos2(r.left() + r.width() * x, r.top() + r.height() * y);
    let line = |points: Vec<Pos2>| painter.add(Shape::line(points, stroke));
    let fill = |points: Vec<Pos2>| {
        painter.add(Shape::convex_polygon(points, colour, Stroke::NONE));
    };
    let glyph = |text: &str, size: f32| {
        painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(size * scale),
            colour,
        );
    };
    let frame = |rect: egui::Rect| {
        painter.rect_stroke(rect, 2.0, thin, egui::StrokeKind::Inside);
    };
    let folder = || {
        line(vec![
            at(0.0, 0.2),
            at(0.35, 0.2),
            at(0.45, 0.35),
            at(1.0, 0.35),
            at(1.0, 1.0),
            at(0.0, 1.0),
            at(0.0, 0.2),
        ]);
    };
    match icon {
        Icon::OpenFolder => {
            folder();
            line(vec![at(0.5, 0.5), at(0.5, 0.85)]);
            line(vec![at(0.33, 0.67), at(0.67, 0.67)]);
        }
        Icon::CloseFolder => {
            folder();
            line(vec![at(0.36, 0.52), at(0.64, 0.84)]);
            line(vec![at(0.64, 0.52), at(0.36, 0.84)]);
        }
        Icon::Scan => {
            let centre = at(0.42, 0.42);
            painter.circle_stroke(centre, r.height() * 0.36, stroke);
            line(vec![at(0.68, 0.68), at(0.95, 0.98)]);
        }
        Icon::Sync => {
            line(vec![at(0.05, 0.3), at(0.95, 0.3)]);
            fill(vec![at(0.95, 0.3), at(0.7, 0.08), at(0.7, 0.52)]);
            line(vec![at(0.95, 0.72), at(0.05, 0.72)]);
            fill(vec![at(0.05, 0.72), at(0.3, 0.5), at(0.3, 0.94)]);
        }
        Icon::Previous => fill(vec![at(0.75, 0.05), at(0.75, 0.95), at(0.2, 0.5)]),
        Icon::Next => fill(vec![at(0.25, 0.05), at(0.25, 0.95), at(0.8, 0.5)]),
        Icon::ClearRating => glyph("☆", 16.0),
        Icon::OneStar => glyph("★", 16.0),
        Icon::Keep => {
            painter.add(Shape::line(
                vec![at(0.1, 0.55), at(0.4, 0.85), at(0.92, 0.15)],
                Stroke::new(2.2 * scale, colour),
            ));
        }
        Icon::Fit => glyph("Fit", 11.0),
        Icon::Actual => glyph("1:1", 11.0),
        Icon::Rotate => {
            // Three quarters of a circle from the left, clockwise over the top, with the
            // arrowhead pointing on down the right side.
            let centre = r.center();
            let radius = r.height() * 0.38;
            let arc: Vec<Pos2> = (0..=12)
                .map(|step| {
                    let angle = std::f32::consts::PI * (1.0 + step as f32 / 12.0 * 1.25);
                    centre + vec2(angle.cos(), angle.sin()) * radius
                })
                .collect();
            let end = *arc.last().unwrap_or(&centre);
            line(arc);
            fill(vec![
                end + vec2(-radius * 0.45, -radius * 0.1),
                end + vec2(radius * 0.45, -radius * 0.1),
                end + vec2(0.0, radius * 0.55),
            ]);
        }
        Icon::Groups => {
            frame(egui::Rect::from_min_max(at(0.3, 0.0), at(1.0, 0.6)));
            frame(egui::Rect::from_min_max(at(0.15, 0.2), at(0.85, 0.8)));
            let front = egui::Rect::from_min_max(at(0.0, 0.4), at(0.7, 1.0));
            if on {
                painter.rect_filled(front, 2.0, colour);
            } else {
                painter.rect_filled(front, 2.0, backdrop);
                frame(front);
            }
        }
        Icon::Convert => {
            frame(r);
            fill(vec![at(0.1, 0.85), at(0.42, 0.4), at(0.7, 0.85)]);
            fill(vec![at(0.5, 0.85), at(0.7, 0.58), at(0.9, 0.85)]);
            painter.circle_filled(at(0.75, 0.28), r.height() * 0.1, colour);
        }
        Icon::Peaking => {
            painter.circle_stroke(r.center(), r.height() * 0.32, stroke);
            for (from, to) in [
                ((0.5, 0.0), (0.5, 0.22)),
                ((0.5, 0.78), (0.5, 1.0)),
                ((0.12, 0.5), (0.3, 0.5)),
                ((0.7, 0.5), (0.88, 0.5)),
            ] {
                line(vec![at(from.0, from.1), at(to.0, to.1)]);
            }
            painter.circle_filled(r.center(), 1.6 * scale, colour);
        }
        Icon::Histogram => {
            for (index, height) in [0.35, 0.7, 1.0, 0.55, 0.25].iter().enumerate() {
                let left = 0.04 + index as f32 * 0.19;
                painter.rect_filled(
                    egui::Rect::from_min_max(at(left, 1.0 - height), at(left + 0.14, 1.0)),
                    0.0,
                    colour,
                );
            }
        }
        Icon::AutoAdvance => {
            fill(vec![at(0.05, 0.1), at(0.05, 0.9), at(0.48, 0.5)]);
            fill(vec![at(0.48, 0.1), at(0.48, 0.9), at(0.91, 0.5)]);
            line(vec![at(0.97, 0.1), at(0.97, 0.9)]);
        }
        Icon::Browser | Icon::Preview => {
            frame(r);
            let (left, right) = if icon == Icon::Browser {
                (0.0, 0.38)
            } else {
                (0.62, 1.0)
            };
            let pane = egui::Rect::from_min_max(at(left, 0.0), at(right, 1.0));
            if on {
                painter.rect_filled(pane, 2.0, colour);
            } else {
                let x = if icon == Icon::Browser { right } else { left };
                painter.line_segment([at(x, 0.0), at(x, 1.0)], thin);
            }
        }
        Icon::Fullscreen => {
            let arm = 0.32;
            for (cx, cy, dx, dy) in [
                (0.0, 0.0, 1.0, 1.0),
                (1.0, 0.0, -1.0, 1.0),
                (0.0, 1.0, 1.0, -1.0),
                (1.0, 1.0, -1.0, -1.0),
            ] {
                // Corners point outward to enter fullscreen and inward to leave it.
                let (x, y, sx, sy) = if on {
                    (cx + dx * arm, cy + dy * arm, -dx, -dy)
                } else {
                    (cx, cy, dx, dy)
                };
                let corner = at(x, y);
                line(vec![
                    corner + vec2(sx * arm * r.width(), 0.0),
                    corner,
                    corner + vec2(0.0, sy * arm * r.height()),
                ]);
            }
        }
        Icon::Settings => glyph("⚙", 16.0),
        Icon::Filter => {
            fill(vec![
                at(0.0, 0.05),
                at(1.0, 0.05),
                at(0.6, 0.5),
                at(0.4, 0.5),
            ]);
            painter.rect_filled(
                egui::Rect::from_min_max(at(0.4, 0.45), at(0.6, 0.95)),
                0.0,
                colour,
            );
        }
        Icon::Sort => {
            for (index, length) in [0.45, 0.65, 0.85].iter().enumerate() {
                let y = 0.2 + index as f32 * 0.3;
                line(vec![at(0.0, y), at(*length * 0.7, y)]);
            }
            line(vec![at(0.85, 0.05), at(0.85, 0.9)]);
            fill(vec![at(0.85, 1.0), at(0.65, 0.68), at(1.0, 0.68)]);
        }
    }
}

impl DesktopApp {
    /// Whether a toggle command is on now; `None` for a plain command.
    fn toggle_state(&self, command: Command) -> Option<bool> {
        match command {
            Command::ToggleGroups => Some(self.photo_view.stacks),
            Command::TogglePeaking => Some(self.analysis.peaking_on),
            Command::ToggleHistogram => Some(self.analysis.histogram_on),
            Command::ToggleAutoAdvance => Some(self.settings.auto_advance),
            Command::ToggleBrowser => Some(self.layout.browser_open),
            Command::TogglePreview => Some(self.layout.preview_open),
            Command::ToggleFullscreen => Some(self.layout.fullscreen),
            _ => None,
        }
    }

    /// Icon buttons for frequent commands; tooltips name them, their keys and their state.
    pub(crate) fn toolbar(&self, ui: &mut egui::Ui) -> Option<Command> {
        let mut picked = None;
        let scale = self.settings.appearance.icon_scale();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut tool = |ui: &mut egui::Ui, icon: Icon, name: &str, command: Command| {
                let state = self.command_state(command);
                let active = self.toggle_state(command);
                let mut tip = match self.command_shortcut(command) {
                    Some(keys) => format!("{name} ({keys})"),
                    None => name.to_owned(),
                };
                match (active, &state) {
                    (_, Err(reason)) => tip = format!("{name}: {reason}"),
                    (Some(true), _) => tip.push_str(": on"),
                    (Some(false), _) => tip.push_str(": off"),
                    (None, _) => {}
                }
                let response =
                    tool_button(ui, icon, name, active, state.is_ok(), scale).on_hover_text(tip);
                if state.is_ok() && response.clicked() {
                    picked = Some(command);
                }
            };
            tool(ui, Icon::OpenFolder, "Open Folder", Command::OpenFolder);
            tool(ui, Icon::CloseFolder, "Close Folder", Command::CloseFolder);
            tool(ui, Icon::Scan, "Scan Photos", Command::ScanPhotos);
            if !self.direct_mode() {
                tool(ui, Icon::Sync, "Sync Now", Command::SyncNow);
            }
            tool(
                ui,
                Icon::Convert,
                "Convert Folder to JPEG",
                Command::ConvertFolder,
            );
            ui.separator();
            tool(ui, Icon::Previous, "Previous Photo", Command::Previous);
            tool(ui, Icon::Next, "Next Photo", Command::Next);
            tool(ui, Icon::ClearRating, "Clear Rating", Command::Rate(0));
            tool(ui, Icon::OneStar, "1 Star", Command::Rate(1));
            tool(ui, Icon::Keep, "Toggle Keep", Command::ToggleKeep);
            ui.separator();
            tool(ui, Icon::Fit, "Fit", Command::ZoomFit);
            tool(
                ui,
                Icon::Actual,
                "100% (Preview Pixels)",
                Command::ZoomActual,
            );
            tool(
                ui,
                Icon::Rotate,
                "Rotate 90° Clockwise",
                Command::RotateClockwise,
            );
            tool(ui, Icon::Peaking, "Focus Peaking", Command::TogglePeaking);
            tool(
                ui,
                Icon::Histogram,
                "Luma Histogram",
                Command::ToggleHistogram,
            );
            ui.separator();
            tool(ui, Icon::Groups, "Show Groups", Command::ToggleGroups);
            tool(
                ui,
                Icon::AutoAdvance,
                "Auto-Advance After Rating",
                Command::ToggleAutoAdvance,
            );
            ui.separator();
            tool(ui, Icon::Browser, "Folder Browser", Command::ToggleBrowser);
            tool(ui, Icon::Preview, "Preview Pane", Command::TogglePreview);
            tool(
                ui,
                Icon::Fullscreen,
                "Fullscreen",
                Command::ToggleFullscreen,
            );
            ui.separator();
            tool(ui, Icon::Settings, "Settings", Command::Settings);
        });
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_colours_are_distinct_except_for_paired_commands() {
        let icons = [
            Icon::OpenFolder,
            Icon::CloseFolder,
            Icon::Scan,
            Icon::Sync,
            Icon::Previous,
            Icon::ClearRating,
            Icon::OneStar,
            Icon::Keep,
            Icon::Fit,
            Icon::Actual,
            Icon::Rotate,
            Icon::Groups,
            Icon::Convert,
            Icon::Peaking,
            Icon::Histogram,
            Icon::AutoAdvance,
            Icon::Preview,
            Icon::Fullscreen,
            Icon::Settings,
            Icon::Filter,
            Icon::Sort,
        ];
        for (index, icon) in icons.iter().enumerate() {
            for other in &icons[index + 1..] {
                assert_ne!(icon.hue(), other.hue(), "{icon:?} and {other:?}");
            }
        }
        // Pairs share a colour on purpose: the folder browser shows folders; Previous/Next.
        assert_eq!(Icon::Browser.hue(), Icon::OpenFolder.hue());
        assert_eq!(Icon::Next.hue(), Icon::Previous.hue());
        for dark in [true, false] {
            assert_ne!(tint(Icon::Sync.hue(), dark), Icon::Sync.hue());
        }
    }
}
