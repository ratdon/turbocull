//! Name-template fields shared by the copy, move, rename and conversion dialogs (owner
//! decisions 2026-10-19 (c), 2026-10-26 item 12): recent plain names on a click in each field,
//! a list of recently used templates beside it, the fixed
//! extension after a file-name field, and Sequence start only for templates that number.

use eframe::egui;
use turbocull_core::recent_templates::{RecentTemplates, TemplateKind};

use crate::*;

/// True when a template numbers the photos, so Sequence start changes the names.
pub(crate) fn uses_sequence(template: &str) -> bool {
    template.contains("{seq}") || template.contains("{seq:")
}

/// Room for the recent-templates button, and per extension the gap and one monospace
/// character, and the narrowest text box, in text units (design 13.4).
const LIST_BUTTON: f32 = 2.75;
const EXTENSION_GAP: f32 = 1.0;
const EXTENSION_CHAR: f32 = 0.62;
const TEXT_BOX_MIN: f32 = 6.0;

/// Width of a template text box when the whole field, with its button and extension, has
/// `width` points; `em` is one text unit in points.
fn text_box_width(em: f32, width: f32, extension: Option<&str>) -> f32 {
    let extension = extension.map_or(0.0, |extension| {
        EXTENSION_GAP + EXTENSION_CHAR * extension.chars().count() as f32
    });
    (width - (LIST_BUTTON + extension) * em).max(TEXT_BOX_MIN * em)
}

/// A template text box, a button listing the recent templates of `kind`, and `extension`
/// (if any) as fixed text after it. A click in the box lists the recent plain names of `kind`
/// (owner decision 2026-10-26, item 12). Returns the text box's response.
pub(crate) fn template_field(
    ui: &mut egui::Ui,
    text: &mut String,
    kind: TemplateKind,
    recent: &RecentTemplates,
    width: f32,
    hint: &str,
    extension: Option<&str>,
) -> egui::Response {
    ui.horizontal(|ui| {
        let em = crate::appearance::em(ui.ctx());
        let response = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(text_box_width(em, width, extension)),
        );
        plain_name_list(&response, text, kind, recent);
        let what = match kind {
            TemplateKind::Folder => "folder-name",
            TemplateKind::File => "file-name",
        };
        let mut templates = recent.templates(kind).peekable();
        ui.add_enabled_ui(templates.peek().is_some(), |ui| {
            ui.menu_button("⏷", |ui| {
                ui.weak("Recently used templates");
                for template in templates {
                    if ui.add(egui::Button::selectable(false, template)).clicked() {
                        *text = template.to_owned();
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(format!("Recently used {what} templates"))
            .on_disabled_hover_text(format!("No {what} template used yet"));
        });
        if let Some(extension) = extension {
            ui.label(egui::RichText::new(extension).monospace())
                .on_hover_text("The extension is kept as it is and cannot be changed here");
        }
        response
    })
    .inner
}

/// Recent plain names of `kind` under the clicked text box; a click fills it in.
fn plain_name_list(
    field: &egui::Response,
    text: &mut String,
    kind: TemplateKind,
    recent: &RecentTemplates,
) {
    let mut names = recent.plain_names(kind).peekable();
    if names.peek().is_none() {
        return;
    }
    let id = field.id.with("recent-plain-names");
    let mut chosen = None;
    egui::Popup::from_response(field)
        .id(id)
        .open_memory(field.clicked().then_some(egui::SetOpenCommand::Bool(true)))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(field.rect.width())
        .show(|ui| {
            ui.weak("Recent names");
            for name in names {
                if ui
                    .add(egui::Button::selectable(false, name).truncate())
                    .on_hover_text(name)
                    .clicked()
                {
                    chosen = Some(name.to_owned());
                }
            }
        });
    if let Some(name) = chosen {
        egui::Popup::close_id(&field.ctx, id);
        *text = name;
    }
}

impl DesktopApp {
    /// Puts the templates a job just started with first in the shared lists and saves them. A
    /// list that cannot be saved is recorded as a problem; the job itself goes on.
    pub(crate) fn remember_templates(&mut self, folder: Option<&str>, file: Option<&str>) {
        let mut changed = false;
        if let Some(template) = folder {
            changed |= self
                .recent_templates
                .remember(TemplateKind::Folder, template);
        }
        if let Some(template) = file {
            changed |= self.recent_templates.remember(TemplateKind::File, template);
        }
        let Some(path) = self.recent_templates_file.clone().filter(|_| changed) else {
            return;
        };
        if let Err(error) = platform::save_recent_templates(&path, &self.recent_templates) {
            self.record_problem(
                ProblemKind::SettingsNotSaved,
                format!("Recent name templates were not saved: {error}"),
                Some(path.display().to_string()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_box_reserve_and_minimum_are_in_text_units() {
        for em in [9.75_f32, 13.0, 26.0] {
            let width = 30.0 * em;
            let plain = text_box_width(em, width, None);
            assert!((plain - (30.0 - LIST_BUTTON) * em).abs() < 1e-3, "{em}");
            let with_jpg = text_box_width(em, width, Some(".jpg"));
            let reserve = (LIST_BUTTON + EXTENSION_GAP + 4.0 * EXTENSION_CHAR) * em;
            assert!((with_jpg - (width - reserve)).abs() < 1e-3, "{em}");
            assert!((text_box_width(em, 0.0, Some(".jpg")) - TEXT_BOX_MIN * em).abs() < 1e-3);
        }
    }
}
