//! Settings pages for keys, file jobs, folders, focus peaking and performance.

use super::*;

const SHORTCUT_GROUPS: [&str; 6] = [
    "Rating and Keep",
    "Moving between photos",
    "Zoom, pan and focus aids",
    "Window, panes and groups",
    "Tools",
    "Folder and application",
];

pub(in super::super) fn shortcuts_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    ui.weak(format!(
        "Keys: {KEY_HELP} Esc (clear selection, leave fullscreen) and {SELECT_ALL_HINT} (select all) are fixed."
    ));
    let action_width = ui.available_width() * 0.4;
    for group in SHORTCUT_GROUPS {
        ui.add_space(4.0);
        ui.strong(group);
        egui::Grid::new(("settings-shortcuts", group))
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                for row in dialog
                    .rows
                    .iter_mut()
                    .filter(|row| action_group(row.action) == group)
                {
                    if cfg!(target_os = "macos") {
                        ui.add_sized(
                            [action_width, 0.0],
                            egui::Label::new(action_label(row.action)).wrap(),
                        );
                    } else {
                        ui.label(action_label(row.action));
                    }
                    let key_width = crate::appearance::text_units(ui.ctx(), 6.0);
                    ui.add(egui::TextEdit::singleline(&mut row.key).desired_width(key_width));
                    // The modifier boxes wrap within the row at a large text size.
                    let action = action_label(row.action);
                    wrapped(ui, |ui| {
                        for (name, label, held) in [
                            ("Shift", SHIFT_LABEL, &mut row.shift),
                            ("Ctrl", CONTROL_LABEL, &mut row.control),
                            ("Alt", ALT_LABEL, &mut row.alt),
                            ("Cmd", COMMAND_LABEL, &mut row.command),
                        ] {
                            part(ui, ("shortcut", &action, name), |ui| {
                                ui.checkbox(held, label)
                            });
                        }
                    });
                    ui.end_row();
                }
            });
    }
}

pub(in super::super) fn jobs_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-jobs").num_columns(2).show(ui, |ui| {
        row(ui, true, "When a name is taken", |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut draft.collision_action, CollisionAction::Ask, "Ask once per job");
                ui.radio_value(&mut draft.collision_action, CollisionAction::Skip, "Skip the photo");
                ui.radio_value(&mut draft.collision_action, CollisionAction::Rename, "Keep both (add -1, -2 ...)");
            })
            .response
            .on_hover_text("The starting choice for copy, move and rename; each dialog can change it for one job.");
        });
        row(ui, true, "JPEG longest edge", |ui| {
            number(ui, scope, "JPEG conversion longest edge", &mut draft.jpeg_max_edge, 1..=16_384, " px", Some(defaults.jpeg_max_edge))
                .on_hover_text(format!("Starting size for Convert to JPEG. Conversion uses {MIN_MAX_EDGE}-{MAX_MAX_EDGE} px and never enlarges."));
        });
        row(ui, true, "Convert after folder open", |ui| {
            ui.checkbox(&mut draft.offer_conversion_on_open, "Offer Convert Folder to JPEG when a folder with RAW files opens")
                .on_hover_text("On by default. Off: conversion starts only from the toolbar or the Tools menu.");
        });
        row(ui, advanced, "Copy buffer", |ui| {
            mebibytes(ui, scope, "Copy buffer", &mut draft.copy_buffer_bytes, 1..=64, Some(defaults.copy_buffer_bytes))
                .on_hover_text("Bytes read and written at a time when copying photos.");
        });
        row(ui, advanced, "Conversion workers", |ui| {
            optional(ui, scope, "Conversion workers", &mut draft.profiled.worker_count, 2, 1..=64, "")
                .on_hover_text("Leave unset to use this machine's share of the background worker budget. At most 4 are ever used.");
        });
    });
}

pub(in super::super) fn folders_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let scope = dialog.scope();
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-folders").num_columns(2).show(ui, |ui| {
        row(ui, true, "Open folders read-only", |ui| {
            ui.checkbox(&mut draft.read_only_source, "Never change the open folder")
                .on_hover_text("Off by default. On: no folder database sync, move, rename or XMP in the open folder; decisions are still saved on this computer.");
        });
        row(ui, true, "Copy and move targets", |ui| {
            ui.checkbox(&mut draft.read_only_targets, "Never write to copy and move targets")
                .on_hover_text("Off by default. On: copy and move are refused.");
        });
        row(ui, true, "Database actions", |ui| {
            ui.checkbox(&mut draft.show_database_actions, "Show database actions in direct mode")
                .on_hover_text("Off by default. A writable folder keeps its decisions in its own .turbocull.db, so the database status and the Database menu are hidden. On: they show for every folder.");
        });
        row(ui, true, "Idle database sync after", |ui| {
            number(ui, scope, "Idle database sync after", &mut draft.idle_sync_secs, 1..=86_400, " s", Some(defaults.idle_sync_secs))
                .on_hover_text("Writes the folder database (.turbocull.db) after this long without input.");
        });
        row(ui, true, "Final sync wait on close", |ui| {
            optional(ui, scope, "Final sync wait on close", &mut draft.profiled.shutdown_sync_timeout_ms, FINAL_SYNC_WAIT.as_millis() as u32, 1..=300_000, " ms");
        });
        row(ui, true, "Ask about saved copies above", |ui| {
            mebibytes(ui, scope, "Ask about local copies above", &mut draft.unsynced_prompt_bytes, 1..=u64::MAX / MIB, Some(defaults.unsynced_prompt_bytes))
                .on_hover_text("Decisions this computer keeps for folders that are not open; above this size TurboCull lists them so old ones can be deleted.");
        });
        row(ui, true, "Local decision copies", |ui| {
            if ui
                .button("Local Decision Copies...")
                .on_hover_text("Decisions this computer keeps for folders, including copies from read-only use and earlier folders kept aside; select old ones to delete them")
                .clicked()
            {
                dialog.open_local_copies = true;
            }
        });
        row(ui, true, "Saved decisions durability", |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut draft.sqlite_durability, SqliteDurability::Full, "Full (safest)");
                ui.radio_value(&mut draft.sqlite_durability, SqliteDurability::Normal, "Normal (faster)")
                    .on_hover_text("A power loss can lose the last few committed decisions. Applies to folders opened afterwards.");
            });
        });
    });
}

pub(in super::super) fn peaking_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let scope = dialog.scope();
    let draft = &mut dialog.draft;
    ui.label(crate::analysis_view::ANALYSIS_NOTE);
    let mut custom = draft.peaking_style.is_some();
    if ui
        .checkbox(&mut custom, "Custom focus peaking style")
        .on_hover_text("Unset uses the built-in provisional style shown below.")
        .changed()
    {
        draft.peaking_style = custom.then_some(PeakingStyle::DEFAULT);
    }
    let mut shown = draft.peaking_style.unwrap_or(PeakingStyle::DEFAULT);
    ui.add_enabled_ui(custom, |ui| {
        egui::Grid::new("settings-analysis")
            .num_columns(2)
            .show(ui, |ui| {
                row(ui, true, "Peaking colour", |ui| {
                    ui.color_edit_button_srgb(&mut shown.rgb);
                });
                row(ui, true, "Peaking opacity", |ui| {
                    number(
                        ui,
                        scope,
                        "Peaking opacity",
                        &mut shown.opacity_percent,
                        1..=100,
                        " %",
                        Some(PeakingStyle::DEFAULT.opacity_percent),
                    );
                });
                row(ui, true, "Peaking threshold", |ui| {
                    number(
                        ui,
                        scope,
                        "Peaking threshold",
                        &mut shown.threshold,
                        1..=255,
                        "",
                        Some(PeakingStyle::DEFAULT.threshold),
                    )
                    .on_hover_text("Lower marks weaker edges (and more noise).");
                });
            });
    });
    if custom {
        draft.peaking_style = Some(shown);
    }
}

/// The graphics adapter setting, then reference information that is not a setting: the
/// worker budget and the embedded image sizes decoded this session.
pub(in super::super) fn performance_page(
    ui: &mut egui::Ui,
    dialog: &mut SettingsDialog,
    sources: &SourceStatistics,
    tile_long_edge: u32,
    no_dedicated_gpu: bool,
) {
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-performance")
        .num_columns(2)
        .show(ui, |ui| {
            row(ui, true, "Graphics adapter", |ui| {
                ui.add_enabled_ui(!no_dedicated_gpu, |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut draft.graphics_adapter,
                            GraphicsAdapter::PowerSaving,
                            "Power saving",
                        );
                        ui.radio_value(
                            &mut draft.graphics_adapter,
                            GraphicsAdapter::HighPerformance,
                            "High performance",
                        );
                    });
                });
            });
        });
    ui.weak("Power saving prefers integrated graphics to use less power.");
    ui.weak("High performance prefers a dedicated GPU for drawing and may use more power.");
    if no_dedicated_gpu {
        ui.label("No dedicated GPU detected. There is no dedicated GPU to switch to.");
    } else {
        ui.weak(GRAPHICS_ADAPTER_NOTE);
    }
    ui.weak("Both modes decode JPEGs on the CPU.");
    ui.separator();
    ui.label("Background workers").on_hover_text(
        "One shared budget (design Section 2.1): the logical cores left after the \
         reservation for culling are handed out in this order, so a class that asks \
         for more than is left runs on fewer workers and yields more often.",
    );
    ui.label(BackgroundPlan::here().describe());
    ui.separator();
    ui.label("Embedded images decoded this session (most frequent first)")
        .on_hover_text(
            "Counted while browsing, not a setting. A tile needs the smallest embedded \
             image that covers it, so these are the resolutions the camera offers.",
        );
    egui::Grid::new("settings-preview-sources")
        .num_columns(3)
        .show(ui, |ui| {
            for use_ in SourceUse::ALL {
                ui.label(format!("{} ({})", use_.label(), sources.total(use_)));
                let summary = sources.summary(use_);
                if summary.is_empty() {
                    ui.label("none yet");
                } else {
                    for line in summary {
                        ui.label(line);
                    }
                }
                ui.end_row();
            }
        });
    if let Some(hint) = sources.tile_hint(tile_long_edge) {
        ui.label(hint);
    }
    if sources.total_overflow() > 0 {
        ui.label(format!(
            "{} further decodes are not counted separately; more than {} distinct sizes \
             were seen.",
            sources.total_overflow(),
            SourceStatistics::MAX_ENTRIES
        ));
    }
}
