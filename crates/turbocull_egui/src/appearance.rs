//! Text size (settings `appearance`, owner decision 2026-10-31 (c)). The text size is
//! applied to every egui text style, so labels, buttons, menus and dialogs follow it. Text
//! painted at a fixed size elsewhere reads [`text_scale`]. Icon size is passed to the
//! painters that draw icons; thumbnails follow neither value.
//!
//! A box that holds text is sized in text units (design 13.4, owner decision 2026-10-31
//! (e)): one unit is the applied Body text size, see [`text_units`].

use std::collections::BTreeMap;

use eframe::egui;

#[cfg(target_os = "macos")]
pub(crate) fn install_shortcut_symbols(context: &egui::Context) -> std::io::Result<()> {
    let data = std::fs::read("/System/Library/Fonts/Apple Symbols.ttf")?;
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "macos-symbols".into(),
        egui::FontData::from_owned(data).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("macos-symbols".into());
    context.set_fonts(fonts);
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn setup_shortcut_symbols(context: &egui::Context, app: &mut super::DesktopApp) {
    if let Err(error) = install_shortcut_symbols(context) {
        app.record_problem(
            turbocull_core::problems::ProblemKind::OpenFailed,
            format!("macOS shortcut symbols may not display: {error}"),
            None,
        );
    }
}

fn body_size(styles: &BTreeMap<egui::TextStyle, egui::FontId>) -> Option<f32> {
    styles.get(&egui::TextStyle::Body).map(|font| font.size)
}

/// One text unit in points: the applied Body text size (13 at 100 %).
pub(crate) fn em(context: &egui::Context) -> f32 {
    body_size(&context.global_style().text_styles)
        .or_else(|| body_size(&egui::Style::default().text_styles))
        .unwrap_or(13.0)
}

/// `units` text units in points.
pub(crate) fn text_units(context: &egui::Context, units: f32) -> f32 {
    units * em(context)
}

pub(crate) fn control_row_height(ui: &egui::Ui) -> f32 {
    let padding = ui.spacing().button_padding.y * 2.0;
    // A single-line text edit has two points of padding at each edge.
    ui.spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Button) + padding)
        .max(ui.text_style_height(&egui::TextStyle::Body) + 4.0)
}

pub(crate) fn status_line(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) {
    ui.add(egui::Label::new(text).truncate());
}

pub(crate) fn fixed_scroll(
    ui: &mut egui::Ui,
    id: &str,
    height: f32,
    contents: impl FnOnce(&mut egui::Ui),
) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, contents);
}

pub(crate) fn fixed_rows(
    ui: &mut egui::Ui,
    id: &str,
    rows: u16,
    contents: impl FnOnce(&mut egui::Ui),
) {
    fixed_scroll(ui, id, rows_height(ui, rows), contents);
}

pub(crate) fn compact_rows(
    ui: &mut egui::Ui,
    id: &str,
    max_rows: u16,
    contents: impl FnOnce(&mut egui::Ui),
) {
    let height = rows_height(ui, max_rows);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, contents);
}

fn rows_height(ui: &egui::Ui, rows: u16) -> f32 {
    f32::from(rows) * control_row_height(ui)
        + f32::from(rows.saturating_sub(1)) * ui.spacing().item_spacing.y
}

fn scaled_styles(scale: f32) -> BTreeMap<egui::TextStyle, egui::FontId> {
    egui::Style::default()
        .text_styles
        .into_iter()
        .map(|(style, mut font)| {
            font.size *= scale;
            (style, font)
        })
        .collect()
}

/// Sets every text style to `scale` times egui's default size. Returns whether it changed
/// anything; the current pass was already laid out with the old sizes.
pub(crate) fn apply_text_scale(context: &egui::Context, scale: f32) -> bool {
    let wanted = scaled_styles(scale);
    if context.global_style().text_styles == wanted {
        return false;
    }
    context.all_styles_mut(|style| style.text_styles = wanted.clone());
    true
}

/// The applied text scale: the Body size over egui's default Body size.
pub(crate) fn text_scale(context: &egui::Context) -> f32 {
    let normal = egui::Style::default()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or(1.0, |font| font.size);
    context
        .global_style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or(1.0, |font| font.size / normal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_style_follows_the_scale_and_reapplying_changes_nothing() {
        let context = egui::Context::default();
        let normal = egui::Style::default().text_styles;
        assert!(apply_text_scale(&context, 1.5));
        assert!(!apply_text_scale(&context, 1.5));
        let applied = context.global_style().text_styles.clone();
        for (style, font) in &normal {
            assert!(
                (applied[style].size - font.size * 1.5).abs() < 1e-4,
                "{style:?}"
            );
        }
        assert!((text_scale(&context) - 1.5).abs() < 1e-4);
        assert!(apply_text_scale(&context, 1.0));
        assert!((text_scale(&context) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_text_unit_is_the_applied_body_size() {
        let context = egui::Context::default();
        for (percent, body) in [(75, 9.75), (100, 13.0), (200, 26.0)] {
            apply_text_scale(&context, percent as f32 / 100.0);
            assert!((em(&context) - body).abs() < 1e-4, "{percent} %");
            assert!(
                (text_units(&context, 2.5) - body * 2.5).abs() < 1e-3,
                "{percent} %"
            );
        }
    }
}
