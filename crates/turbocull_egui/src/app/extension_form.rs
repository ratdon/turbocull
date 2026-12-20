//! File-extension option of Copy, Move and Rename (owner decision 2026-11-18 (c)). It changes
//! only the primary file's extension spelling, never the file bytes, and resets at each
//! folder change because it is rare and easy to misuse.

use turbocull_core::transfer::{ExtensionChange, TransferError};

pub(crate) const EXTENSION_HELP: &str = "Changes only the extension of each photo file, not its contents. Same-name JPEGs and XMP sidecars keep their extensions. It applies only to photos of the same kind (RAW, JPEG or HEIF); other photos keep their extension. Leave the box unchanged or empty to keep each extension. Resets when another folder opens.";
pub(crate) const EXTENSION_CAUTION: &str = "Case-sensitive. Be careful with a new extension: the default app that opens these files can change.";
const CONVERT_HELP: &str = "Not available yet: saving in another format needs JPEG, JPEG XL, WebP and HEIC encoders. Copy, Move and Rename keep each file's format.";

/// One text box, pre-filled with the current photo's extension. While the text equals that
/// extension, or is empty, each file keeps its extension; other text is a custom extension.
#[derive(Clone, Debug, Default)]
pub(crate) struct ExtensionForm {
    pub(crate) text: String,
    prefill: String,
    /// The user emptied the box, so it is not pre-filled again until the folder changes.
    cleared: bool,
}

fn bare(text: &str) -> &str {
    let trimmed = text.trim();
    trimmed.strip_prefix('.').unwrap_or(trimmed)
}

impl ExtensionForm {
    pub(crate) fn edited(&self) -> bool {
        let text = bare(&self.text);
        !text.is_empty() && text != self.prefill
    }

    /// The job's extension rule, or why the typed text is refused.
    pub(crate) fn change(&self) -> Result<ExtensionChange, TransferError> {
        if self.edited() {
            ExtensionChange::custom(&self.text)
        } else {
            Ok(ExtensionChange::Keep)
        }
    }

    /// `current` is the displayed or first selected photo's extension, without its dot.
    pub(crate) fn show(&mut self, ui: &mut eframe::egui::Ui, current: Option<&str>) {
        if !self.edited() && !self.cleared {
            self.prefill = current.unwrap_or_default().to_owned();
            self.text.clone_from(&self.prefill);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("File extension").on_hover_text(EXTENSION_HELP);
            let response = ui
                .add(
                    eframe::egui::TextEdit::singleline(&mut self.text)
                        .hint_text("e.g. ARW or jpeg")
                        .desired_width(crate::appearance::em(ui.ctx()) * 6.0),
                )
                .on_hover_text(EXTENSION_HELP);
            if response.changed() {
                self.cleared = self.text.trim().is_empty();
            }
        });
        let caution = if self.edited() {
            EXTENSION_CAUTION
        } else {
            " "
        };
        crate::appearance::status_line(
            ui,
            eframe::egui::RichText::new(caution).color(ui.visuals().warn_fg_color),
        );
        ui.add_enabled_ui(false, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Convert to");
                eframe::egui::ComboBox::from_id_salt("tool-convert-format")
                    .selected_text("Keep the format")
                    .show_ui(ui, |ui| {
                        for format in ["JPEG", "JPEG XL", "WebP", "HEIC"] {
                            let _ = ui.selectable_label(false, format);
                        }
                    });
            })
            .response
            .on_disabled_hover_text(CONVERT_HELP);
        });
    }
}
