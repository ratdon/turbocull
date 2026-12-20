//! Numeric and sizing editors shared by the settings pages.

use super::*;

pub(super) fn mebibytes(
    ui: &mut egui::Ui,
    scope: egui::Id,
    label: &str,
    bytes: &mut u64,
    range: RangeInclusive<u64>,
    default: Option<u64>,
) -> egui::Response {
    let mut value = bytes.div_ceil(MIB);
    let before = value;
    let response = number(
        ui,
        scope,
        label,
        &mut value,
        range,
        " MiB",
        default.map(|bytes| bytes / MIB),
    );
    if value != before {
        *bytes = value.saturating_mul(MIB);
    }
    response
}

/// A profiled setting: unset uses the built-in provisional value shown beside it.
pub(super) fn optional<T: Number>(
    ui: &mut egui::Ui,
    scope: egui::Id,
    label: &str,
    value: &mut Option<T>,
    fallback: T,
    range: RangeInclusive<T>,
    suffix: &str,
) -> egui::Response {
    ui.horizontal(|ui| {
        let mut set = value.is_some();
        if ui.checkbox(&mut set, "Set").changed() {
            *value = set.then_some(value.unwrap_or(fallback));
        }
        match value {
            Some(value) => {
                number(ui, scope, label, value, range, suffix, Some(fallback));
            }
            None => {
                numeric::forget(ui.ctx(), scope, label);
                ui.weak(format!("built-in {fallback}{suffix}"));
            }
        }
    })
    .response
}

pub(super) fn optional_mebibytes(
    ui: &mut egui::Ui,
    scope: egui::Id,
    label: &str,
    value: &mut Option<u64>,
    fallback: u64,
    max_mib: u64,
) {
    ui.horizontal(|ui| {
        let mut set = value.is_some();
        if ui.checkbox(&mut set, "Set").changed() {
            *value = set.then_some(value.unwrap_or(fallback));
        }
        match value {
            Some(bytes) => {
                mebibytes(ui, scope, label, bytes, 1..=max_mib, Some(fallback));
            }
            None => {
                numeric::forget(ui.ctx(), scope, label);
                ui.weak(format!("built-in {} MiB", fallback / MIB));
            }
        }
    });
}

pub(super) fn sizing_editor(
    ui: &mut egui::Ui,
    scope: egui::Id,
    id: &str,
    name: &str,
    policy: &mut SizingPolicy,
    allow_full: bool,
) {
    ui.horizontal(|ui| {
        let label = match policy {
            SizingPolicy::Adaptive => "Adaptive\n(fit the viewer)",
            SizingPolicy::FixedPixels { .. } => "Fixed pixels",
            SizingPolicy::Fraction(_) => "Fraction of the preview",
            SizingPolicy::FullPreview => "Full preview",
        };
        egui::ComboBox::from_id_salt(id)
            .selected_text(label)
            .show_ui(ui, |ui| {
                ui.selectable_value(policy, SizingPolicy::Adaptive, "Adaptive\n(fit the viewer)");
                if !matches!(policy, SizingPolicy::FixedPixels { .. }) {
                    ui.selectable_value(
                        policy,
                        SizingPolicy::FixedPixels {
                            width: 2048,
                            height: 1536,
                        },
                        "Fixed pixels",
                    );
                }
                if !matches!(policy, SizingPolicy::Fraction(_)) {
                    ui.selectable_value(
                        policy,
                        SizingPolicy::Fraction(50),
                        "Fraction of the preview",
                    );
                }
                if allow_full {
                    ui.selectable_value(policy, SizingPolicy::FullPreview, "Full preview");
                }
            });
        let [width_label, height_label, percent_label] =
            [" width", " height", " fraction"].map(|part| format!("{name}{part}"));
        if !matches!(policy, SizingPolicy::FixedPixels { .. }) {
            numeric::forget(ui.ctx(), scope, &width_label);
            numeric::forget(ui.ctx(), scope, &height_label);
        }
        if !matches!(policy, SizingPolicy::Fraction(_)) {
            numeric::forget(ui.ctx(), scope, &percent_label);
        }
        match policy {
            SizingPolicy::FixedPixels { width, height } => {
                number(ui, scope, &width_label, width, 1..=8192, "", None);
                ui.label("x");
                number(ui, scope, &height_label, height, 1..=8192, " px", None);
            }
            SizingPolicy::Fraction(percent) => {
                number(ui, scope, &percent_label, percent, 1..=100, " %", None);
            }
            SizingPolicy::Adaptive | SizingPolicy::FullPreview => {}
        }
    });
}
