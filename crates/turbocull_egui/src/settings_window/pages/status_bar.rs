//! Settings > Panes and fullscreen (Advanced): what the status bar shows and in which order
//! (owner decision 2026-10-26 (h)). Errors always show; they have no row here.

use super::*;
use turbocull_core::settings::status_bar::{StatusBarSettings, StatusRow};

pub(super) fn status_bar_rows(ui: &mut egui::Ui, status: &mut StatusBarSettings, advanced: bool) {
    row(ui, advanced, "Status bar messages", |ui| {
        ui.checkbox(
            &mut status.messages,
            "Show messages\n(job done, sync, review)",
        )
        .on_hover_text("Errors always show in the status bar.");
    });
    for (row_kind, label) in [
        (StatusRow::Folder, "Status bar folder row"),
        (StatusRow::Photo, "Status bar photo row"),
    ] {
        row(ui, advanced, label, |ui| item_list(ui, status, row_kind))
    }
}

/// One checkbox per element, with Up and Down buttons that move it within its row.
fn item_list(ui: &mut egui::Ui, status: &mut StatusBarSettings, row_kind: StatusRow) {
    let id = match row_kind {
        StatusRow::Folder => "settings-status-folder",
        StatusRow::Photo => "settings-status-photo",
    };
    let mut moved = None;
    egui::Grid::new(id).num_columns(3).show(ui, |ui| {
        let items = status.row_mut(row_kind);
        let last = items.len().saturating_sub(1);
        for (index, item) in items.iter_mut().enumerate() {
            ui.checkbox(&mut item.visible, item.element.label());
            if ui
                .add_enabled(index > 0, egui::Button::new("Up").small())
                .clicked()
            {
                moved = Some((index, true));
            }
            if ui
                .add_enabled(index < last, egui::Button::new("Down").small())
                .clicked()
            {
                moved = Some((index, false));
            }
            ui.end_row();
        }
    })
    .response
    .on_hover_text("Elements on the right of the bar stay on the right; the order applies within each side.");
    if let Some((index, up)) = moved {
        status.move_item(row_kind, index, up);
    }
}
