//! Preview pane, detached preview window and fullscreen (design Section 13.1). Every
//! surface draws the same displayed photo and edits only it; hiding, resizing, detaching
//! or entering fullscreen never changes the displayed photo, the selection or the zoom.

use std::time::{Duration, Instant};

use eframe::egui;
use turbocull_core::db::{PhotoDecision, ReviewablePhoto};
use turbocull_core::inspection::{View, Zoom, zoom_multiplier};
use turbocull_core::layout::{
    DEFAULT_BROWSER_WIDTH, DEFAULT_PREVIEW_WIDTH, Edge, REVEAL_DISTANCE, Reveal, filmstrip_range,
    info_rows, near_edge, side_pane_range, step_width,
};
use turbocull_core::settings::layout::{InfoFields, LayoutSettings, PanelMode};
use turbocull_core::settings::shortcuts::ShortcutAction;
use turbocull_core::settings::viewer::InitialView;

use super::analysis_view::ANALYSIS_NOTE;
use super::commands::Command;
use super::{DesktopApp, badges, preview_key, same_record, settings_window};

mod fullscreen;
mod touch;
mod viewer;

/// Radius of the rating star drawn at the top right of a viewer.
const MARK_RADIUS: f32 = 16.0;
/// In points: the viewer holds the photo, not text (design 13.4).
const MIN_VIEWER_HEIGHT: f32 = 120.0;
const FILMSTRIP_TILE: [f32; 2] = [96.0, 72.0];
/// Fullscreen EXIF panel width, in text units.
const EXIF_PANE_WIDTH: f32 = 20.0;
const BROWSER_PANEL: &str = "folder-browser";
const PREVIEW_PANEL: &str = "preview-pane";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FullscreenPanel {
    Filmstrip,
    Exif,
    Status,
    InfoBar,
}

impl FullscreenPanel {
    pub(super) const ALL: [Self; 4] = [Self::Filmstrip, Self::Exif, Self::Status, Self::InfoBar];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Filmstrip => "Filmstrip",
            Self::Exif => "EXIF Pane",
            Self::Status => "Status Strip",
            Self::InfoBar => "Info Bar",
        }
    }

    fn edge(self) -> Edge {
        match self {
            Self::Filmstrip => Edge::Top,
            Self::Exif => Edge::Right,
            Self::Status => Edge::Bottom,
            Self::InfoBar => Edge::Left,
        }
    }

    /// Where the panel starts (until the user moves it): its pivot and screen point.
    fn home(self, screen: egui::Rect) -> (egui::Align2, egui::Pos2) {
        match self {
            Self::Filmstrip => (egui::Align2::CENTER_TOP, screen.center_top()),
            Self::Exif => (egui::Align2::RIGHT_CENTER, screen.right_center()),
            Self::Status => (egui::Align2::CENTER_BOTTOM, screen.center_bottom()),
            Self::InfoBar => (egui::Align2::LEFT_TOP, screen.left_top()),
        }
    }

    pub(super) fn index(self) -> usize {
        self as usize
    }
}

pub(super) fn mode_label(mode: PanelMode) -> &'static str {
    match mode {
        PanelMode::Hidden => "Hidden",
        PanelMode::AutoHide => "Auto-Hide",
        PanelMode::Pinned => "Pinned",
    }
}

/// Colour of a panel's pin icon: highlighted while pinned.
pub(super) fn pin_colour(pinned: bool, visuals: &egui::Visuals) -> egui::Color32 {
    if pinned {
        visuals.warn_fg_color
    } else {
        visuals.weak_text_color()
    }
}

/// A popup frame whose background, border and shadow have `percent` opacity.
fn panel_frame(style: &egui::Style, percent: u8) -> egui::Frame {
    let factor = f32::from(percent) / 100.0;
    let mut frame = egui::Frame::popup(style);
    frame.fill = frame.fill.gamma_multiply(factor);
    frame.stroke.color = frame.stroke.color.gamma_multiply(factor);
    frame.shadow.color = frame.shadow.color.gamma_multiply(factor);
    frame
}

/// Title (also the drag handle) and pin button of a fullscreen panel; true when the pin
/// was clicked.
fn panel_header(ui: &mut egui::Ui, panel: FullscreenPanel, pinned: bool) -> bool {
    ui.horizontal(|ui| {
        // Not selectable: a selectable label would take the drag instead of the panel.
        ui.add(
            egui::Label::new(egui::RichText::new(format!("⠇ {}", panel.label())).weak())
                .selectable(false),
        )
        .on_hover_text("Drag to move this panel");
        let colour = pin_colour(pinned, ui.visuals());
        ui.add(egui::Button::new(egui::RichText::new("📌").color(colour)).frame(false))
            .on_hover_text(if pinned {
                "Pinned: stays shown. Click to auto-hide it again."
            } else {
                "Pin: keep this panel shown"
            })
            .clicked()
    })
    .inner
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Pane {
    Browser,
    Preview,
}

/// Session layout; starts from the layout settings.
pub(super) struct LayoutState {
    pub(super) browser_open: bool,
    pub(super) preview_open: bool,
    pub(super) preview_detached: bool,
    pub(super) fullscreen: bool,
    pub(super) panels: [PanelMode; 4],
    /// Background opacity of each fullscreen panel, in percent.
    pub(super) opacity: [u8; 4],
    pub(super) info_fields: InfoFields,
    pub(super) info_rows: u8,
    /// Changing it gives every fullscreen panel a new area, back at its home position.
    position_generation: u32,
    pub(super) hide_delay: Duration,
    /// Chosen side-pane widths in text units (design 13.4), so a text-size change scales
    /// them; a pane is drawn at its width clamped to the room left.
    browser_units: f32,
    preview_units: f32,
    /// Width of the area the side panes share, from the last frame.
    total_width: f32,
    /// One text unit in points, from the last frame.
    unit: f32,
    reveals: [Reveal; 4],
    /// Auto-hiding panels the pointer was over in the last frame.
    hovered: [bool; 4],
    /// Fullscreen panels drawn in the last frame.
    pub(super) shown: [bool; 4],
    /// Fullscreen file-job strip: always auto-hiding.
    jobs: Reveal,
    jobs_hovered: bool,
    pub(super) jobs_visible: bool,
    /// Height of the floating status strip in the last frame, when it was shown.
    status_height: Option<f32>,
    /// Input time of the last fullscreen pointer input; `None` until the first fullscreen frame.
    pointer_active_at: Option<f64>,
}

impl LayoutState {
    pub(super) fn new(settings: &LayoutSettings) -> Self {
        let mut state = Self {
            browser_open: settings.folder_browser,
            preview_open: settings.preview_pane,
            preview_detached: false,
            fullscreen: false,
            panels: [PanelMode::AutoHide; 4],
            opacity: [0; 4],
            info_fields: settings.info_fields,
            info_rows: settings.info_rows,
            position_generation: 0,
            hide_delay: Duration::ZERO,
            browser_units: DEFAULT_BROWSER_WIDTH,
            preview_units: DEFAULT_PREVIEW_WIDTH,
            total_width: 0.0,
            unit: 13.0,
            reveals: [Reveal::default(); 4],
            hovered: [false; 4],
            shown: [false; 4],
            jobs: Reveal::default(),
            jobs_hovered: false,
            jobs_visible: false,
            status_height: None,
            pointer_active_at: None,
        };
        state.apply(settings);
        state
    }

    /// Saved layout changed: take its visibility, look and timing, keep widths and positions.
    pub(super) fn apply(&mut self, settings: &LayoutSettings) {
        self.browser_open = settings.folder_browser;
        self.preview_open = settings.preview_pane;
        self.panels = [
            settings.filmstrip,
            settings.exif_pane,
            settings.status_strip,
            settings.info_bar,
        ];
        let opacity = settings.opacity;
        self.opacity = [
            opacity.filmstrip,
            opacity.exif_pane,
            opacity.status_strip,
            opacity.info_bar,
        ];
        self.info_fields = settings.info_fields;
        self.info_rows = settings.info_rows;
        self.hide_delay = Duration::from_millis(settings.hide_delay_ms.into());
    }

    pub(super) fn panel(&self, panel: FullscreenPanel) -> PanelMode {
        self.panels[panel.index()]
    }

    pub(super) fn set_panel(&mut self, panel: FullscreenPanel, mode: PanelMode) {
        self.panels[panel.index()] = mode;
    }

    /// The pin button: pinned panels go back to auto-hiding, others are pinned.
    pub(super) fn toggle_pin(&mut self, panel: FullscreenPanel) {
        let mode = match self.panel(panel) {
            PanelMode::Pinned => PanelMode::AutoHide,
            PanelMode::Hidden | PanelMode::AutoHide => PanelMode::Pinned,
        };
        self.set_panel(panel, mode);
    }

    pub(super) fn reset_panel_positions(&mut self) {
        self.position_generation = self.position_generation.wrapping_add(1);
    }

    pub(super) fn panel_area_id(&self, panel: FullscreenPanel) -> egui::Id {
        egui::Id::new(("fullscreen-panel", panel.index(), self.position_generation))
    }

    /// Fullscreen file-job strip: revealed near the bottom edge (above the status strip when
    /// that shows) and floating over the photo, so it never takes photo space. In touchscreen
    /// mode (`touch_running` is `Some`) the pointer never reveals it: it shows only while a
    /// job runs (owner decision 2026-10-23 (b)).
    pub(super) fn fullscreen_jobs(
        &mut self,
        ui: &egui::Ui,
        touch_running: Option<bool>,
        body: impl FnOnce(&mut egui::Ui),
    ) {
        let context = ui.ctx().clone();
        let (mode, wanted) = match touch_running {
            Some(true) => (PanelMode::Pinned, true),
            Some(false) => (PanelMode::Hidden, false),
            None => (
                PanelMode::AutoHide,
                pointer_near(&context, ui.max_rect(), Edge::Bottom) || self.jobs_hovered,
            ),
        };
        self.jobs_visible = update_reveal(&mut self.jobs, mode, wanted, self.hide_delay, &context);
        if !self.jobs_visible {
            self.jobs_hovered = false;
            return;
        }
        let lift = self.status_height.map_or(0.0, |height| height + 4.0);
        let width = (ui.max_rect().width() * 0.8).max(320.0);
        let response = egui::Area::new(egui::Id::new("fullscreen-jobs-overlay"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -lift))
            .order(egui::Order::Foreground)
            .show(&context, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(width);
                    crate::appearance::fixed_rows(ui, "fullscreen-job-rows", 2, body);
                })
            })
            .response;
        self.jobs_hovered = response.contains_pointer();
    }

    /// Chosen width of `pane` in points at the last frame's text size.
    pub(super) fn width(&self, pane: Pane) -> f32 {
        self.unit
            * match pane {
                Pane::Browser => self.browser_units,
                Pane::Preview => self.preview_units,
            }
    }

    fn set_width(&mut self, pane: Pane, points: f32) {
        let units = points / self.unit;
        match pane {
            Pane::Browser => self.browser_units = units,
            Pane::Preview => self.preview_units = units,
        }
    }

    fn range(&self, pane: Pane) -> (f32, f32) {
        let other = match pane {
            Pane::Browser if self.preview_open && !self.preview_detached => {
                self.width(Pane::Preview)
            }
            Pane::Preview if self.browser_open => self.width(Pane::Browser),
            _ => 0.0,
        };
        side_pane_range(self.total_width, other, self.unit)
    }

    /// Keyboard resize: widens (positive) or narrows the pane by whole steps. Only that pane
    /// and the grid change width.
    pub(super) fn step(&mut self, pane: Pane, steps: i32) {
        let width = step_width(self.width(pane), steps, self.range(pane), self.unit);
        self.set_width(pane, width);
    }
}

/// What the user asked for in a preview surface.
#[derive(Default)]
pub(super) struct PreviewActions {
    pub(super) previous: bool,
    pub(super) next: bool,
    pub(super) open_another_folder: bool,
    pub(super) cancel_review: bool,
    pub(super) decision: Option<PhotoDecision>,
    /// A touch tap on the selection (design 13.6), like a rating key.
    pub(super) bulk: Option<turbocull_core::db::BulkEdit>,
    pub(super) show: Option<ReviewablePhoto>,
    pub(super) command: Option<Command>,
}

impl PreviewActions {
    pub(super) fn merge(&mut self, other: Self) {
        self.previous |= other.previous;
        self.next |= other.next;
        self.open_another_folder |= other.open_another_folder;
        self.cancel_review |= other.cancel_review;
        self.decision = other.decision.or(self.decision.take());
        self.bulk = other.bulk.or(self.bulk.take());
        self.show = other.show.or(self.show.take());
        self.command = other.command.or(self.command.take());
    }
}

fn stars(rating: u8) -> String {
    (1..=5)
        .map(|value| if value <= rating { '★' } else { '☆' })
        .collect()
}

/// Plain mouse-wheel notches this frame (positive zooms in). Trackpad scrolling counts in
/// proportion to its distance (one notch per egui line of 40 points); Ctrl/Cmd-scroll is
/// left to egui's own zoom.
fn wheel_notches(input: &egui::InputState) -> f32 {
    input
        .events
        .iter()
        .map(|event| match event {
            egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if !(modifiers.command || modifiers.ctrl) => match unit {
                egui::MouseWheelUnit::Line => delta.y,
                egui::MouseWheelUnit::Point => delta.y / 40.0,
                egui::MouseWheelUnit::Page => delta.y * 4.0,
            },
            _ => 0.0,
        })
        .sum()
}

fn pointer_near(context: &egui::Context, area: egui::Rect, edge: Edge) -> bool {
    context
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|position| {
            near_edge(
                [position.x, position.y],
                [area.min.x, area.min.y],
                [area.max.x, area.max.y],
                edge,
                REVEAL_DISTANCE,
            )
        })
}

/// Updates an auto-hiding reveal and repaints when it is due to hide.
fn update_reveal(
    reveal: &mut Reveal,
    mode: PanelMode,
    wanted: bool,
    delay: Duration,
    context: &egui::Context,
) -> bool {
    let now = Instant::now();
    let visible = reveal.update(mode, wanted, now, delay);
    if let Some(remaining) = reveal.remaining(now) {
        context.request_repaint_after(remaining);
    }
    visible
}

impl DesktopApp {
    /// Draws the open side panes; each leaves the grid at least its minimum width.
    pub(super) fn show_side_panes(
        &mut self,
        ui: &mut egui::Ui,
    ) -> (super::browser::BrowserActions, PreviewActions) {
        let mut browser = super::browser::BrowserActions::default();
        let mut preview = PreviewActions::default();
        self.layout.total_width = ui.available_width();
        self.layout.unit = crate::appearance::em(ui.ctx());
        let context = ui.ctx().clone();
        // The layout owns each width: egui's stored panel size only follows a drag of the
        // pane edge, so nothing else (a narrow first frame, a photo change) can reset it.
        let side_panel = |panel: egui::Panel, id: &str, width: f32, (min, max): (f32, f32)| {
            let held = context.is_being_dragged(egui::Id::new(id).with("__resize"));
            let panel = panel.resizable(true).size_range(min..=max);
            let panel = if held {
                panel
            } else {
                panel.exact_size(width.clamp(min, max))
            };
            (panel, held)
        };
        if self.layout.browser_open {
            let (panel, held) = side_panel(
                egui::Panel::left(BROWSER_PANEL),
                BROWSER_PANEL,
                self.layout.width(Pane::Browser),
                self.layout.range(Pane::Browser),
            );
            let response = panel.show(ui, |ui| self.folder_browser(ui));
            browser = response.inner;
            if held {
                self.layout
                    .set_width(Pane::Browser, response.response.rect.width());
            }
        }
        if self.layout.preview_open && !self.layout.preview_detached {
            let (panel, held) = side_panel(
                egui::Panel::right(PREVIEW_PANEL),
                PREVIEW_PANEL,
                self.layout.width(Pane::Preview),
                self.layout.range(Pane::Preview),
            );
            let response = panel.show(ui, |ui| self.preview_pane(ui));
            preview = response.inner;
            if held {
                self.layout
                    .set_width(Pane::Preview, response.response.rect.width());
            }
        }
        (browser, preview)
    }

    /// The detached preview in its own native window (an embedded window where the
    /// backend has only one). Closing it docks the preview again.
    pub(super) fn detached_preview(&mut self, context: &egui::Context) -> PreviewActions {
        let mut actions = PreviewActions::default();
        let mut reattach = false;
        let viewport = crate::native_window::application_viewport(
            egui::ViewportBuilder::default()
                .with_title("TurboCull Preview")
                .with_inner_size([900.0, 700.0]),
        );
        context.show_viewport_immediate(
            egui::ViewportId::from_hash_of("turbocull-preview"),
            viewport,
            |ui, class| {
                reattach |= ui.ctx().input(|input| input.viewport().close_requested());
                if class == egui::ViewportClass::EmbeddedWindow {
                    actions = self.preview_pane(ui);
                } else {
                    actions = egui::CentralPanel::default()
                        .show(ui, |ui| self.preview_pane(ui))
                        .inner;
                }
            },
        );
        if reattach {
            self.layout.preview_detached = false;
        }
        actions
    }

    /// Docked or detached preview: only the photo, with floating zoom controls and its stars
    /// and Keep. Photo information is in the status bar.
    pub(super) fn preview_pane(&mut self, ui: &mut egui::Ui) -> PreviewActions {
        let mut actions = PreviewActions::default();
        if let Some(review) = &self.selected_review {
            ui.horizontal(|ui| {
                ui.strong(format!("Review: {}", review.relative_path));
                actions.cancel_review = ui.button("Back to photos").clicked();
            });
        }
        if self.selected_review.is_none() && self.presented_photo.is_none() {
            if let Some(error) = &self.image_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if self.selected_photo.is_none() {
                ui.weak(if self.folder.is_none() {
                    "No folder open"
                } else if self.pending_scan.is_some() {
                    "Checking photos; they appear here as they are checked"
                } else if self.photo_view.filter.is_active() {
                    "No reviewable root photos match the current filter"
                } else {
                    "No reviewable photos in this folder"
                });
            }
        }
        let area = egui::vec2(
            ui.available_width(),
            ui.available_height().max(MIN_VIEWER_HEIGHT),
        );
        self.viewer_image(ui, area, true, &mut actions);
        actions
    }
}

#[cfg(test)]
mod tests;
