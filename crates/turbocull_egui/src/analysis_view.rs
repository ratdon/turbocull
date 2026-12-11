//! Focus peaking and the luma histogram in the viewer (design Sections 5.4 and 6). Peaking is
//! prepared on the GPU once the displayed image settles and is drawn only over the texture it
//! was computed from; the histogram comes with each decoded skim preview. Neither blocks
//! culling when unavailable.

use std::time::{Duration, Instant};

use eframe::{egui, egui_wgpu, wgpu};
use turbocull_core::analysis::{AnalysisSchedule, HISTOGRAM_BINS, LumaHistogram};
use turbocull_core::preview_window::DEFAULT_NAVIGATION_QUIET_MS;
use turbocull_core::settings::peaking::PeakingStyle;
use turbocull_core::settings::shortcuts::ShortcutAction;
use turbocull_egui::peaking::{PeakingParams, PeakingPass};

use super::{DesktopApp, preview_key, settings_window};

pub(super) const ANALYSIS_NOTE: &str = "Peaking and the histogram describe the camera's embedded preview as displayed, not RAW sensor data; peaking marks contrast edges, not a verified focus plane.";
const NO_RENDERER: &str = "Focus peaking needs the GPU renderer, which is not running.";
/// Histogram box in text units (design 13.4): 208 x 71.5 points at 100 %.
const HISTOGRAM_UNITS: egui::Vec2 = egui::vec2(16.0, 5.5);
/// Label row under the plot and the label font, in text units.
const LABEL_ROW: f32 = 1.2;
const LABEL_FONT: f32 = 10.0 / 13.0;
/// Points between the viewer edge and the box, and between the box edge and the plot.
const MARGIN: f32 = 8.0;
const INSET: f32 = 4.0;
/// Poll interval while a new texture waits for its first upload.
const UPLOAD_WAIT: Duration = Duration::from_millis(16);

struct Overlay {
    source: egui::TextureId,
    style: PeakingStyle,
    id: egui::TextureId,
    _texture: wgpu::Texture,
}

#[derive(Default)]
pub(super) struct AnalysisState {
    pub(super) peaking_on: bool,
    pub(super) histogram_on: bool,
    /// The peaking hold shortcut is down this frame.
    pub(super) peaking_held: bool,
    schedule: AnalysisSchedule<egui::TextureId>,
    overlay: Option<Overlay>,
    pass: Option<Result<PeakingPass, String>>,
    /// Peaking could not be prepared for this displayed texture.
    failed: Option<(egui::TextureId, String)>,
    renderer_missing: bool,
}

impl AnalysisState {
    pub(super) fn peaking_shown(&self) -> bool {
        self.peaking_on || self.peaking_held
    }

    /// The overlay computed from exactly `source` with `style`, if ready.
    fn overlay_for(&self, source: egui::TextureId, style: PeakingStyle) -> Option<egui::TextureId> {
        self.overlay
            .as_ref()
            .filter(|overlay| overlay.source == source && overlay.style == style)
            .map(|overlay| overlay.id)
    }
}

impl DesktopApp {
    pub(super) fn peaking_style(&self) -> PeakingStyle {
        self.settings.peaking_style.unwrap_or(PeakingStyle::DEFAULT)
    }

    fn analysis_quiet(&self) -> Duration {
        Duration::from_millis(u64::from(
            self.settings
                .profiled
                .analysis_quiet_ms
                .unwrap_or(DEFAULT_NAVIGATION_QUIET_MS),
        ))
    }

    /// The texture the viewer draws for the displayed photo: its inspection image when ready.
    pub(super) fn displayed_texture(&self) -> Option<(egui::TextureId, [usize; 2])> {
        if self.selected_review.is_some() {
            return None;
        }
        let shown = self.presented_photo.as_ref()?;
        Some(
            self.inspection
                .as_ref()
                .filter(|image| image.key == preview_key(&shown.photo))
                .map_or_else(
                    || (shown.texture.id(), shown.texture.size()),
                    |image| (image.texture.id(), image.texture.size()),
                ),
        )
    }

    /// Once per frame before drawing: tracks the hold key and navigation, and prepares the
    /// peaking overlay of a settled displayed image. Returns when to look again.
    pub(super) fn prepare_analysis(
        &mut self,
        context: &egui::Context,
        render_state: Option<&egui_wgpu::RenderState>,
        now: Instant,
    ) -> Option<Duration> {
        let keys_on = !context.text_edit_focused() && self.settings_dialog.is_none();
        let held = |action| {
            keys_on && settings_window::shortcut_held(context, &self.settings.shortcuts, action)
        };
        self.analysis.peaking_held = held(ShortcutAction::PeakingHold);
        let navigation_held = held(ShortcutAction::Previous) || held(ShortcutAction::Next);
        let displayed = self.displayed_texture().map(|(id, _)| id);
        let style = self.peaking_style();
        let quiet = self.analysis_quiet();
        let analysis = &mut self.analysis;
        analysis.schedule.observe(displayed, now);
        let Some(render_state) = render_state else {
            analysis.renderer_missing = true;
            return None;
        };
        analysis.renderer_missing = false;
        if let Some(overlay) = analysis
            .overlay
            .take_if(|overlay| Some(overlay.source) != displayed || overlay.style != style)
        {
            render_state.renderer.write().free_texture(&overlay.id);
        }
        let Some(&source) = analysis.schedule.settled(now, quiet, navigation_held) else {
            return analysis.schedule.remaining(now, quiet);
        };
        if analysis.overlay.is_some()
            || analysis
                .failed
                .as_ref()
                .is_some_and(|(id, _)| *id == source)
        {
            return None;
        }
        let pass = analysis.pass.get_or_insert_with(|| {
            PeakingPass::new(&render_state.adapter, &render_state.device)
                .map_err(|error| error.to_string())
        });
        let Ok(pass) = pass else {
            return None;
        };
        let texture = self
            .presented_photo
            .as_ref()
            .filter(|shown| shown.texture.id() == source)
            .and_then(|shown| shown.texture.native().cloned())
            .or_else(|| {
                render_state
                    .renderer
                    .read()
                    .texture(&source)
                    .and_then(|texture| texture.texture.clone())
            });
        let Some(texture) = texture else {
            return Some(UPLOAD_WAIT);
        };
        match pass.run(
            &render_state.device,
            &render_state.queue,
            &texture,
            PeakingParams::from_style(style),
        ) {
            Ok(overlay) => {
                let view = overlay.create_view(&wgpu::TextureViewDescriptor::default());
                let id = render_state.renderer.write().register_native_texture(
                    &render_state.device,
                    &view,
                    wgpu::FilterMode::Linear,
                );
                analysis.overlay = Some(Overlay {
                    source,
                    style,
                    id,
                    _texture: overlay,
                });
                analysis.failed = None;
            }
            Err(error) => analysis.failed = Some((source, error.to_string())),
        }
        None
    }

    /// Why peaking is not drawn over `source` right now, when it is wanted.
    pub(super) fn peaking_status(&self, source: egui::TextureId) -> Option<String> {
        let analysis = &self.analysis;
        if !analysis.peaking_shown() || analysis.overlay_for(source, self.peaking_style()).is_some()
        {
            return None;
        }
        if analysis.renderer_missing {
            return Some(NO_RENDERER.into());
        }
        if let Some(Err(error)) = &analysis.pass {
            return Some(format!("Focus peaking unavailable: {error}."));
        }
        if let Some((id, error)) = &analysis.failed
            && *id == source
        {
            return Some(format!(
                "Focus peaking unavailable for this image: {error}."
            ));
        }
        Some("Focus peaking: waiting for navigation to settle".into())
    }

    /// Draws the peaking overlay over `image` and the histogram in the corner of `viewer`.
    pub(super) fn draw_analysis(
        &self,
        painter: &egui::Painter,
        viewer: egui::Rect,
        image: egui::Rect,
        source: egui::TextureId,
        histogram: Option<&LumaHistogram>,
        turns: turbocull_core::rotation::QuarterTurns,
    ) {
        if self.analysis.peaking_shown()
            && let Some(overlay) = self.analysis.overlay_for(source, self.peaking_style())
        {
            crate::app::rotation::paint_turned(painter, overlay, image, turns);
        }
        if self.analysis.histogram_on
            && let Some(histogram) = histogram
        {
            draw_histogram(painter, viewer, histogram);
        }
    }
}

/// The box, its plot and the label font size for one text unit `em`, in the bottom right of
/// `viewer`: the rating star and Keep flag hold the top right.
fn histogram_layout(viewer: egui::Rect, em: f32) -> (egui::Rect, egui::Rect, f32) {
    let size = HISTOGRAM_UNITS * em;
    let area = egui::Rect::from_min_size(viewer.max - size - egui::Vec2::splat(MARGIN), size);
    let plot = egui::Rect::from_min_max(
        area.min + egui::Vec2::splat(INSET),
        area.max - egui::vec2(INSET, LABEL_ROW * em),
    );
    (area, plot, LABEL_FONT * em)
}

fn draw_histogram(painter: &egui::Painter, viewer: egui::Rect, histogram: &LumaHistogram) {
    let (area, plot, font) = histogram_layout(viewer, crate::appearance::em(painter.ctx()));
    painter.rect_filled(area, 4.0, egui::Color32::from_black_alpha(170));
    let column = plot.width() / HISTOGRAM_BINS as f32;
    let stroke = egui::Stroke::new(column.max(1.0), egui::Color32::from_gray(220));
    for (bin, height) in histogram.heights().into_iter().enumerate() {
        if height > 0.0 {
            let x = plot.min.x + (bin as f32 + 0.5) * column;
            painter.line_segment(
                [
                    egui::pos2(x, plot.max.y),
                    egui::pos2(x, plot.max.y - height * plot.height()),
                ],
                stroke,
            );
        }
    }
    let (black, white) = histogram.clipped();
    painter.text(
        egui::pos2(area.min.x + INSET, area.max.y - 2.0),
        egui::Align2::LEFT_BOTTOM,
        histogram_label(black, white),
        egui::FontId::proportional(font),
        egui::Color32::from_gray(230),
    );
}

fn histogram_label(black: f32, white: f32) -> String {
    format!(
        "Preview luma  black {:.1}%  white {:.1}%",
        black * 100.0,
        white * 100.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_histogram_box_and_label_are_in_text_units_at_each_text_size() {
        let context = egui::Context::default();
        let viewer = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(1200.0, 800.0));
        for (percent, body) in [(75, 9.75), (100, 13.0), (200, 26.0)] {
            crate::appearance::apply_text_scale(&context, percent as f32 / 100.0);
            let mut output = context.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            let em = crate::appearance::em(&context);
            assert!((em - body).abs() < 1e-4, "{percent} %");
            let (area, plot, font) = histogram_layout(viewer, em);
            assert!((area.width() - 16.0 * body).abs() < 1e-3, "{percent} %");
            assert!((area.height() - 5.5 * body).abs() < 1e-3, "{percent} %");
            assert_eq!(area.max, viewer.max - egui::Vec2::splat(MARGIN));
            assert!(
                area.contains_rect(plot) && plot.height() > 0.0,
                "{percent} %"
            );
            // The widest label fits in the box and its row under the plot.
            let label = context.fonts_mut(|fonts| {
                fonts.layout_no_wrap(
                    histogram_label(1.0, 1.0),
                    egui::FontId::proportional(font),
                    egui::Color32::WHITE,
                )
            });
            let size = label.size();
            assert!(
                size.x + 2.0 * INSET <= area.width(),
                "{percent} %: {size:?}"
            );
            assert!(
                size.y + 2.0 <= area.max.y - plot.max.y,
                "{percent} %: {size:?}"
            );
        }
    }
}
