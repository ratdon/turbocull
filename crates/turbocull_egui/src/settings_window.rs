//! Sectioned settings window (design Section 13.4): every change edits a draft. **Save**
//! validates, writes the OS-local default file and only then applies it; **Save to File**
//! and **Load from File** never touch the default or the active settings; **Reset** fills
//! the draft with factory values; **Close** discards the draft. Also maps configured
//! shortcuts (Section 13.3) onto egui key events.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use eframe::egui;
use turbocull_core::export::{MAX_MAX_EDGE, MIN_MAX_EDGE};
use turbocull_core::jobs::BackgroundPlan;
use turbocull_core::preview_sources::{SourceStatistics, SourceUse};
use turbocull_core::preview_window::{
    DEFAULT_NAVIGATION_QUIET_MS, DEFAULT_PREVIEW_WINDOW_BYTES, DEFAULT_RAPID_NAVIGATION_HZ,
};
use turbocull_core::settings::shortcuts::{Activation, Key, ShortcutAction, ShortcutBinding};
use turbocull_core::settings::sizing::SizingPolicy;
use turbocull_core::settings::{
    CollisionAction, GraphicsAdapter, Settings, SettingsError, SqliteDurability,
};
use turbocull_core::transfer::CollisionPolicy;
use turbocull_egui::platform::{self, SettingsStoreError};

use super::numeric::{self, Number, number};
use super::panes::{FullscreenPanel, mode_label};
use super::{DesktopApp, FINAL_SYNC_WAIT, grid::GridState};
use turbocull_core::preview_window::PreviewWindow;
use turbocull_core::settings::appearance::{MAX_SIZE_PERCENT, MIN_SIZE_PERCENT};
use turbocull_core::settings::layout::{
    InfoField, MAX_HIDE_DELAY_MS, MAX_INFO_ROWS, MAX_OPACITY_PERCENT, PanelMode,
};
use turbocull_core::settings::navigation::{
    MAX_SKIM_START_DELAY_MS, MAX_THUMBNAIL_VIEWS, MIN_SKIM_INTERVAL_MS, MIN_SKIM_START_DELAY_MS,
};
use turbocull_core::settings::peaking::PeakingStyle;
use turbocull_core::settings::touch::{
    MAX_ARROW_TRANSPARENCY_PERCENT, MAX_CONTROL_SIZE_PERCENT, MAX_TAP_ZONE_PERCENT,
    MIN_CONTROL_SIZE_PERCENT, MIN_TAP_ZONE_PERCENT,
};
use turbocull_core::settings::viewer::{
    InitialView, MAX_FIXED_ZOOM_PERCENT, MAX_HIDE_POINTER_SECS, MAX_PAN_STEP_PERCENT,
    MAX_PINNED_CACHE_SLOTS, MAX_ZOOM_STEP_PERCENT, MIN_FIXED_ZOOM_PERCENT, MIN_PAN_STEP_PERCENT,
    MIN_PINNED_CACHE_SLOTS, MIN_ZOOM_STEP_PERCENT,
};
use turbocull_core::thumbnails::thumbnail_tile_bytes;

mod pages;
mod sections;
mod shortcuts;

pub(super) use pages::Section;
use pages::section_ui;
use sections::*;
pub(super) use shortcuts::*;

const MIB: u64 = 1024 * 1024;
/// Shown on the Graphics adapter row and after a Save that changes it (design SET-53).
const GRAPHICS_ADAPTER_NOTE: &str = "The graphics adapter changes at the next start.";
/// Temp-data key of the last drawn page's free width between its content and the scroll
/// area's right edge, where the scroll bar sits.
#[cfg(test)]
pub(super) const PAGE_GUTTER_ID: &str = "settings-page-gutter";
/// Section list and settings-file field widths, in text units (design 13.4).
const SECTION_LIST_WIDTH: f32 = 13.0;
const FILE_FIELD_WIDTH: f32 = 20.0;

/// One editable shortcut; an empty key leaves the action unbound.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ShortcutRow {
    pub(super) action: ShortcutAction,
    pub(super) key: String,
    pub(super) shift: bool,
    pub(super) control: bool,
    pub(super) alt: bool,
    pub(super) command: bool,
}

pub(super) struct SettingsDialog {
    /// Everything except shortcuts, which live in `rows` while editing.
    pub(super) draft: Settings,
    pub(super) rows: Vec<ShortcutRow>,
    pub(super) section: Section,
    /// Advanced shows every row; Basic (the default) only what most users set.
    pub(super) advanced: bool,
    pub(super) file_path: String,
    /// Save to File found an existing file; it is replaced only after a second click.
    pub(super) replace_file: Option<PathBuf>,
    pub(super) message: Option<String>,
    pub(super) error: Option<String>,
    /// Numeric entries that are not valid values, from the last drawn frame.
    pub(super) invalid: Vec<String>,
    /// **Local Decision Copies...** was clicked; the main window opens the list.
    pub(super) open_local_copies: bool,
    /// Changes when the draft is replaced, so typed entries start from the new values.
    generation: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SettingsCommand {
    Save,
    SaveToFile,
    ConfirmReplace,
    CancelReplace,
    LoadFromFile,
    Reset,
    Close,
}

impl SettingsDialog {
    pub(super) fn new(settings: &Settings) -> Self {
        Self {
            draft: settings.clone(),
            rows: shortcut_rows(&settings.shortcuts),
            section: Section::Culling,
            advanced: false,
            file_path: String::new(),
            replace_file: None,
            message: None,
            error: None,
            invalid: Vec::new(),
            open_local_copies: false,
            generation: 0,
        }
    }

    /// Numeric fields of the current draft.
    pub(super) fn scope(&self) -> egui::Id {
        egui::Id::new(("settings-draft", self.generation))
    }

    fn replace_draft(&mut self, settings: Settings) {
        self.rows = shortcut_rows(&settings.shortcuts);
        self.draft = settings;
        self.invalid.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    /// The draft as complete settings, or why it cannot be saved.
    pub(super) fn checked(&self) -> Result<Settings, String> {
        if !self.invalid.is_empty() {
            return Err(format!(
                "Correct these entries first: {}.",
                self.invalid.join(", ")
            ));
        }
        let mut shortcuts = Vec::new();
        for row in &self.rows {
            let text = row.key.trim();
            if text.is_empty() {
                continue;
            }
            let key = parse_key(text).ok_or_else(|| {
                format!(
                    "\"{text}\" is not a key for {}: {KEY_HELP}",
                    action_label(row.action)
                )
            })?;
            let binding = ShortcutBinding {
                shift: row.shift,
                control: row.control,
                alt: row.alt,
                command: row.command,
                ..ShortcutBinding::new(row.action, key)
            };
            shortcuts.push(binding);
        }
        let settings = Settings {
            shortcuts,
            ..self.draft.clone()
        };
        settings
            .validate()
            .map_err(|error| settings_error_text(&error))?;
        Ok(settings)
    }
}

impl DesktopApp {
    pub(crate) fn record_shortcut_conflicts(
        &mut self,
        conflicts: &[(ShortcutAction, ShortcutAction)],
    ) {
        for &(missing, existing) in conflicts {
            self.record_problem(
                turbocull_core::problems::ProblemKind::ShortcutConflict,
                format!(
                    "{} has no shortcut because its default conflicts with {}.",
                    action_label(missing),
                    action_label(existing)
                ),
                Some(action_label(missing)),
            );
        }
    }

    pub(super) fn open_settings(&mut self) {
        if self.settings_dialog.is_none() {
            self.settings_dialog = Some(SettingsDialog::new(&self.settings));
        }
    }

    pub(super) fn settings_window(&mut self, context: &egui::Context) {
        let Some(dialog) = &mut self.settings_dialog else {
            return;
        };
        let recent = &self.recent_paths;
        let check = dialog.checked();
        let folder_photos = self.grid.count();
        let sources = &self.preview_sources;
        let no_dedicated_gpu = self.no_dedicated_gpu;
        let tile_long_edge = self
            .settings
            .thumbnail_width
            .max(self.settings.thumbnail_height) as u32;
        let mut command = None;
        let shown = crate::native_window::Dialog::new("Settings", [860.0, 640.0])
            .closable()
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    let basic = ui
                        .selectable_label(!dialog.advanced, egui::RichText::new("Basic").heading())
                        .on_hover_text("The settings most users change");
                    let advanced = ui
                        .selectable_label(dialog.advanced, egui::RichText::new("Advanced").heading())
                        .on_hover_text("Every setting of every section");
                    if basic.clicked() {
                        dialog.advanced = false;
                    }
                    if advanced.clicked() {
                        dialog.advanced = true;
                    }
                });
                if !dialog.advanced && !dialog.section.has_basic() {
                    dialog.section = Section::Culling;
                }
                ui.separator();
                let height = crate::native_window::pane_height(ui, 29.0, 11.0);
                let section_list = crate::appearance::text_units(ui.ctx(), SECTION_LIST_WIDTH);
                ui.horizontal_top(|ui| {
                    // A fixed row height: the vertical separator would otherwise fill the
                    // window's height and grow the window every frame.
                    ui.set_height(height);
                    ui.vertical(|ui| {
                        ui.set_width(section_list);
                        for section in Section::ALL {
                            if dialog.advanced || section.has_basic() {
                                ui.selectable_value(&mut dialog.section, section, section.label());
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        let page = egui::ScrollArea::vertical()
                            .id_salt(("settings-page", dialog.section.label()))
                            .max_height(height)
                            .show(ui, |ui| {
                                // Floating bars paint over the content; keep their full
                                // expanded width free right of the widest settings row.
                                let scroll = ui.spacing().scroll;
                                let gutter =
                                    scroll.bar_inner_margin + scroll.bar_width + scroll.bar_outer_margin;
                                ui.horizontal_top(|ui| {
                                    let content = ui.vertical(|ui| {
                                        ui.set_max_width((ui.available_width() - gutter).max(0.0));
                                        section_ui(ui, dialog, folder_photos, sources, tile_long_edge, no_dedicated_gpu);
                                    });
                                    ui.add_space(gutter);
                                    content.response.rect.right()
                                })
                                .inner
                            });
                        #[cfg(test)]
                        ui.data_mut(|data| {
                            data.insert_temp(
                                egui::Id::new(PAGE_GUTTER_ID),
                                page.inner_rect.right() - page.inner,
                            );
                        });
                        #[cfg(not(test))]
                        let _ = page;
                    });
                });
                dialog.invalid = numeric::problems(ui.ctx(), dialog.scope());
                ui.separator();
                crate::appearance::status_line(
                    ui,
                    egui::RichText::new(check.as_ref().err().map_or(" ", String::as_str))
                        .color(ui.visuals().warn_fg_color),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(check.is_ok(), egui::Button::new("Save"))
                        .on_hover_text("Save as this computer's settings and use them now")
                        .clicked()
                    {
                        command = Some(SettingsCommand::Save);
                    }
                    if ui.button("Reset").on_hover_text("Factory values in this draft; nothing is saved").clicked() {
                        command = Some(SettingsCommand::Reset);
                    }
                    if ui.button("Close").on_hover_text("Discards changes that were not saved").clicked() {
                        command = Some(SettingsCommand::Close);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Settings file");
                    crate::pickers::SETTINGS_FILE.field(
                        ui,
                        &mut dialog.file_path,
                        crate::appearance::text_units(ui.ctx(), FILE_FIELD_WIDTH),
                        recent,
                    );
                    if ui
                        .add_enabled(check.is_ok(), egui::Button::new("Save to File"))
                        .on_hover_text("Writes this draft to the file; this computer's settings stay as they are")
                        .clicked()
                    {
                        command = Some(SettingsCommand::SaveToFile);
                    }
                    if ui
                        .button("Load from File")
                        .on_hover_text("Reads the file into this draft; nothing is used until Save")
                        .clicked()
                    {
                        command = Some(SettingsCommand::LoadFromFile);
                    }
                });
                crate::appearance::fixed_rows(ui, "settings-notices", 2, |ui| {
                    if let Some(path) = &dialog.replace_file {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                format!("{} already exists.", path.display()),
                            );
                            if ui.button("Replace It").clicked() {
                                command = Some(SettingsCommand::ConfirmReplace);
                            }
                            if ui.button("Keep It").clicked() {
                                command = Some(SettingsCommand::CancelReplace);
                            }
                        });
                    }
                    if let Some(error) = &dialog.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if let Some(message) = &dialog.message {
                        ui.label(message);
                    }
                });
            });
        if std::mem::take(&mut dialog.open_local_copies) {
            self.show_local_copies();
        }
        if shown.close {
            command = Some(SettingsCommand::Close);
        }
        if let Some(command) = command {
            self.settings_command(command);
        }
    }

    pub(super) fn settings_command(&mut self, command: SettingsCommand) {
        let default_path = self.settings_path.clone();
        let Some(dialog) = &mut self.settings_dialog else {
            return;
        };
        dialog.message = None;
        dialog.error = None;
        let mut used = None;
        let mut shortcut_conflicts = Vec::new();
        match command {
            SettingsCommand::Close => {
                self.settings_dialog = None;
            }
            SettingsCommand::Reset => {
                dialog.replace_draft(Settings::default());
                dialog.message =
                    Some("Factory values loaded into the draft. Save to use them.".into());
            }
            SettingsCommand::CancelReplace => {
                dialog.replace_file = None;
            }
            SettingsCommand::LoadFromFile => {
                dialog.replace_file = None;
                let path = PathBuf::from(dialog.file_path.trim());
                if !path.is_absolute() {
                    dialog.error = Some("Enter the full path of a settings file.".into());
                    return;
                }
                match platform::load_settings_file_with_report(&path) {
                    Ok(loaded) => {
                        shortcut_conflicts = loaded.shortcut_conflicts;
                        dialog.replace_draft(loaded.settings);
                        dialog.message = Some(format!(
                            "Loaded {} into the draft. Save to use it.",
                            path.display()
                        ));
                        used = Some(path);
                    }
                    Err(error) => dialog.error = Some(store_error_text(error, &path)),
                }
            }
            SettingsCommand::SaveToFile | SettingsCommand::ConfirmReplace => {
                let settings = match dialog.checked() {
                    Ok(settings) => settings,
                    Err(problem) => {
                        dialog.error = Some(problem);
                        return;
                    }
                };
                let path = PathBuf::from(dialog.file_path.trim());
                let confirmed = command == SettingsCommand::ConfirmReplace
                    && dialog.replace_file.as_ref() == Some(&path);
                dialog.replace_file = None;
                if !path.is_absolute() || path.file_name().is_none() {
                    dialog.error = Some("Enter the full path of a settings file.".into());
                    return;
                }
                if default_path.as_ref().is_some_and(|default| {
                    default == &path
                        || default
                            .canonicalize()
                            .is_ok_and(|default| path.canonicalize().ok() == Some(default))
                }) {
                    dialog.error = Some(
                        "That is this computer's settings file; use Save to change it.".into(),
                    );
                    return;
                }
                if !path.parent().is_some_and(Path::is_dir) {
                    dialog.error =
                        Some(format!("The folder for {} does not exist.", path.display()));
                    return;
                }
                match std::fs::symlink_metadata(&path) {
                    Ok(metadata) if !metadata.is_file() => {
                        dialog.error = Some(format!("{} is not a file.", path.display()));
                        return;
                    }
                    Ok(_) if !confirmed => {
                        dialog.replace_file = Some(path);
                        return;
                    }
                    _ => {}
                }
                match platform::save_settings(&path, &settings) {
                    Ok(()) => {
                        dialog.message = Some(format!(
                            "Saved the draft to {}. This computer's settings are unchanged.",
                            path.display()
                        ));
                        used = Some(path);
                    }
                    Err(error) => dialog.error = Some(store_error_text(error, &path)),
                }
            }
            SettingsCommand::Save => {
                dialog.replace_file = None;
                let settings = match dialog.checked() {
                    Ok(settings) => settings,
                    Err(problem) => {
                        dialog.error = Some(problem);
                        return;
                    }
                };
                let message = match &default_path {
                    Some(path) => match platform::save_settings(path, &settings) {
                        Ok(()) => "Saved and in use.".to_owned(),
                        Err(error) => {
                            dialog.error = Some(format!(
                                "Not saved, and the settings in use are unchanged: {}",
                                store_error_text(error, path)
                            ));
                            return;
                        }
                    },
                    None => "In use until TurboCull closes (no settings file location).".into(),
                };
                dialog.message = Some(
                    if settings.graphics_adapter == self.settings.graphics_adapter {
                        message
                    } else {
                        format!("{message} {GRAPHICS_ADAPTER_NOTE}")
                    },
                );
                self.apply_settings(settings);
            }
        }
        if let Some(path) = used {
            self.remember_path(&crate::pickers::SETTINGS_FILE, &path);
        }
        self.record_shortcut_conflicts(&shortcut_conflicts);
    }

    /// Uses saved settings now; caches whose sizes changed start over.
    pub(super) fn apply_settings(&mut self, settings: Settings) {
        let previous_extent = self.neighbour_page_extent();
        let previous = std::mem::replace(&mut self.settings, settings);
        let current = self.settings.clone();
        if (
            previous.thumbnail_width,
            previous.thumbnail_height,
            previous.thumbnail_limit,
            previous.thumbnail_memory_bytes,
        ) != (
            current.thumbnail_width,
            current.thumbnail_height,
            current.thumbnail_limit,
            current.thumbnail_memory_bytes,
        ) {
            self.grid = GridState::new(&current);
        }
        let window_changed =
            previous.profiled.preview_cache_bytes != current.profiled.preview_cache_bytes;
        let pinned_cache_changed =
            previous.viewer.pinned_cache_slots != current.viewer.pinned_cache_slots;
        if pinned_cache_changed {
            self.pinned_previews
                .set_slot_limit(current.viewer.pinned_cache_slots, self.grid.spare_memory());
            self.pinned_previews.poll_budget(self.grid.spare_memory());
        }
        if window_changed {
            self.nearby = PreviewWindow::new(
                current
                    .profiled
                    .preview_cache_bytes
                    .unwrap_or(DEFAULT_PREVIEW_WINDOW_BYTES),
            );
        }
        if window_changed || previous_extent != self.neighbour_page_extent() {
            self.load_neighbour_pages();
        }
        if window_changed
            || previous.neighbor_previews != current.neighbor_previews
            || pinned_cache_changed
        {
            self.refresh_nearby();
        }
        if previous.collision_action != current.collision_action {
            self.collision_policy = collision_default(current.collision_action);
        }
        if previous.jpeg_max_edge != current.jpeg_max_edge {
            self.convert.size_pixels = conversion_edge(&current);
        }
        if previous.profiled.stack_gap_ms != current.profiled.stack_gap_ms {
            self.group_gap = current
                .profiled
                .stack_gap_ms
                .map_or_else(String::new, |gap| gap.to_string());
        }
        if previous.layout != current.layout {
            self.layout.apply(&current.layout);
        }
        if previous.navigation.skim_interval_ms != current.navigation.skim_interval_ms {
            self.skim_interval_ms = current.navigation.skim_interval_ms;
        }
        if (
            previous.navigation.thumbnail_views_ahead,
            previous.navigation.thumbnail_views_behind,
            previous.navigation.load_all_thumbnails,
            previous.navigation.ignore_thumbnail_limits,
        ) != (
            current.navigation.thumbnail_views_ahead,
            current.navigation.thumbnail_views_behind,
            current.navigation.load_all_thumbnails,
            current.navigation.ignore_thumbnail_limits,
        ) {
            self.grid.replan_views();
        }
        if previous.read_only_source != current.read_only_source {
            self.folder_write_enabled = self.folder.is_some() && !current.read_only_source;
        }
    }

    pub(super) fn final_sync_wait(&self) -> std::time::Duration {
        self.settings
            .profiled
            .shutdown_sync_timeout_ms
            .map_or(FINAL_SYNC_WAIT, |milliseconds| {
                std::time::Duration::from_millis(milliseconds.into())
            })
    }
}

#[cfg(test)]
mod tests;
