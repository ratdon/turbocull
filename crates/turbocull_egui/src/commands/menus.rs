//! Menu entries, the menu bar, toolbar, viewer menu and tile context menu.

use super::*;

impl DesktopApp {
    /// One menu entry; a disabled entry explains itself on hover.
    pub(super) fn menu_item(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        command: Command,
        checked: Option<bool>,
        picked: &mut Option<Command>,
    ) {
        let state = self.command_state(command);
        let mut button = match checked {
            Some(checked) => egui::Button::selectable(checked, label),
            None => egui::Button::new(label),
        };
        if let Some(keys) = self.command_shortcut(command) {
            button = button.shortcut_text(keys);
        }
        let response = ui.add_enabled(state.is_ok(), button);
        let response = match state {
            Err(reason) => response.on_disabled_hover_text(reason),
            Ok(()) => response,
        };
        if response.clicked() {
            *picked = Some(command);
        }
    }

    pub(super) fn rating_items(
        &self,
        ui: &mut egui::Ui,
        displayed: bool,
        picked: &mut Option<Command>,
    ) {
        for value in 0..=5 {
            let label = if value == 0 {
                "Clear Rating".to_owned()
            } else {
                format!("{value} Star{}", if value == 1 { "" } else { "s" })
            };
            let command = if displayed {
                Command::RateDisplayed(value)
            } else {
                Command::Rate(value)
            };
            self.menu_item(ui, &label, command, None, picked);
        }
        let keep = if displayed {
            Command::ToggleKeepDisplayed
        } else {
            Command::ToggleKeep
        };
        self.menu_item(ui, "Toggle Keep", keep, None, picked);
    }

    pub(super) fn zoom_items(&self, ui: &mut egui::Ui, picked: &mut Option<Command>) {
        self.menu_item(ui, "Fit", Command::ZoomFit, None, picked);
        self.menu_item(
            ui,
            "100% (Preview Pixels)",
            Command::ZoomActual,
            None,
            picked,
        );
        self.menu_item(ui, "Zoom In", Command::ZoomIn, None, picked);
        self.menu_item(ui, "Zoom Out", Command::ZoomOut, None, picked);
        ui.menu_button("Show This Photo At", |ui| {
            for initial in InitialView::ALL {
                let checked = self.zoom_follow == Some(initial);
                self.menu_item(
                    ui,
                    initial.label(),
                    Command::InitialView(initial),
                    Some(checked),
                    picked,
                );
            }
        });
        self.menu_item(ui, "Full Preview Detail", Command::FullDetail, None, picked);
        self.menu_item(
            ui,
            "Rotate 90° Clockwise",
            Command::RotateClockwise,
            None,
            picked,
        );
        let (peaking, histogram) = (self.analysis.peaking_on, self.analysis.histogram_on);
        self.menu_item(
            ui,
            "Focus Peaking",
            Command::TogglePeaking,
            Some(peaking),
            picked,
        );
        self.menu_item(
            ui,
            "Luma Histogram",
            Command::ToggleHistogram,
            Some(histogram),
            picked,
        );
    }

    /// File, Edit, View, Tools and Help menus.
    pub(crate) fn menu_bar(&self, ui: &mut egui::Ui) -> Option<Command> {
        let mut picked = None;
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                self.menu_item(ui, "Open Folder...", Command::OpenFolder, None, &mut picked);
                ui.separator();
                self.menu_item(ui, "Scan Photos", Command::ScanPhotos, None, &mut picked);
                if !self.direct_mode() {
                    self.menu_item(ui, "Sync Now", Command::SyncNow, None, &mut picked);
                }
                self.menu_item(
                    ui,
                    "Convert Folder to JPEG...",
                    Command::ConvertFolder,
                    None,
                    &mut picked,
                );
                ui.separator();
                self.menu_item(ui, "Close Folder", Command::CloseFolder, None, &mut picked);
                self.menu_item(ui, "Settings...", Command::Settings, None, &mut picked);
                ui.separator();
                self.menu_item(ui, "Quit", Command::Quit, None, &mut picked);
            });
            ui.menu_button("Edit", |ui| {
                ui.weak(self.edit_target_text());
                self.rating_items(ui, false, &mut picked);
                ui.separator();
                self.menu_item(
                    ui,
                    "Select All Matching",
                    Command::SelectAll,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "Clear Selection",
                    Command::ClearSelection,
                    None,
                    &mut picked,
                );
                ui.separator();
                self.menu_item(
                    ui,
                    "Group Selected",
                    Command::GroupSelected,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "Ungroup Selected",
                    Command::UngroupSelected,
                    None,
                    &mut picked,
                );
            });
            ui.menu_button("View", |ui| {
                self.menu_item(ui, "Previous Photo", Command::Previous, None, &mut picked);
                self.menu_item(ui, "Next Photo", Command::Next, None, &mut picked);
                ui.separator();
                self.zoom_items(ui, &mut picked);
                ui.separator();
                let groups = self.photo_view.stacks;
                self.menu_item(
                    ui,
                    "Show Groups",
                    Command::ToggleGroups,
                    Some(groups),
                    &mut picked,
                );
                let advance = self.settings.auto_advance;
                self.menu_item(
                    ui,
                    "Auto-Advance After Rating",
                    Command::ToggleAutoAdvance,
                    Some(advance),
                    &mut picked,
                );
                ui.separator();
                self.layout_items(ui, &mut picked);
            });
            ui.menu_button("Tools", |ui| {
                self.tool_items(ui, &mut picked);
                self.menu_item(
                    ui,
                    "File operations...",
                    Command::FileOperations,
                    None,
                    &mut picked,
                );
                ui.separator();
                self.menu_item(
                    ui,
                    "Export Ratings and Keep Flags to XMP...",
                    Command::ExportXmp,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "Import Ratings and Keep Flags from XMP...",
                    Command::ImportXmp,
                    None,
                    &mut picked,
                );
                self.menu_item(ui, "Purge XMP...", Command::PurgeXmp, None, &mut picked);
                self.menu_item(
                    ui,
                    "Rebuild Database From XMP...",
                    Command::RebuildXmp,
                    None,
                    &mut picked,
                );
                ui.separator();
                let unread = self.problems.unread();
                let problems_label = if unread == 0 {
                    "Problems".to_string()
                } else {
                    format!("Problems ({unread} new)")
                };
                self.menu_item(ui, &problems_label, Command::Problems, None, &mut picked);
            });
            ui.menu_button("Help", |ui| {
                // Grouped by purpose, alphabetical within each group.
                self.menu_item(
                    ui,
                    "Getting Started",
                    Command::GettingStarted,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "Keyboard Shortcuts",
                    Command::Shortcuts,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "What TurboCull Saves Where",
                    Command::SavedData,
                    None,
                    &mut picked,
                );
                ui.separator();
                self.menu_item(
                    ui,
                    "Copy Diagnostic Info",
                    Command::CopyDiagnostics,
                    None,
                    &mut picked,
                );
                self.menu_item(
                    ui,
                    "Open Data Folder",
                    Command::OpenDataFolder,
                    None,
                    &mut picked,
                );
                self.menu_item(ui, "Report a Bug", Command::ReportBug, None, &mut picked);
                ui.separator();
                self.menu_item(ui, "About TurboCull", Command::About, None, &mut picked);
                self.menu_item(
                    ui,
                    "Third-Party Notices",
                    Command::ThirdPartyNotices,
                    None,
                    &mut picked,
                );
            });
        });
        picked
    }

    /// Rename, Copy, Move, Convert to JPEG and Convert Timezone dialogs.
    pub(super) fn tool_items(&self, ui: &mut egui::Ui, picked: &mut Option<Command>) {
        for tool in [Tool::Rename, Tool::Copy, Tool::Move] {
            let label = format!("{}...", tool.title());
            self.menu_item(ui, &label, Command::OpenTool(tool), None, picked);
        }
        self.menu_item(
            ui,
            "Convert to JPEG...",
            Command::ConvertFolder,
            None,
            picked,
        );
        self.menu_item(
            ui,
            "Convert Timezone...",
            Command::OpenTool(Tool::Timezone),
            None,
            picked,
        );
    }

    /// Right-click menu of the viewer: always the displayed photo.
    pub(crate) fn viewer_menu(&mut self, ui: &mut egui::Ui) -> Option<Command> {
        let mut picked = None;
        if let Some(shown) = &self.presented_photo {
            ui.weak(&shown.photo.relative_path);
        }
        self.rating_items(ui, true, &mut picked);
        ui.separator();
        self.menu_item(ui, "Previous Photo", Command::Previous, None, &mut picked);
        self.menu_item(ui, "Next Photo", Command::Next, None, &mut picked);
        ui.separator();
        self.zoom_items(ui, &mut picked);
        if self
            .selected_photo
            .as_ref()
            .is_some_and(|photo| self.uses_full_preview(photo))
        {
            ui.weak(format!(
                "Full preview slots: {} effective / {} requested",
                self.pinned_previews.effective_slots(),
                self.settings.viewer.pinned_cache_slots,
            ));
        }
        if self.layout.fullscreen {
            let mut pinned = self.pinned_zoom.is_some();
            if ui.checkbox(&mut pinned, "Pin Zoom and Pan").changed() {
                self.toggle_pinned_preview();
                ui.close();
            }
            ui.separator();
            self.panel_items(ui, &mut picked);
            self.menu_item(
                ui,
                "Exit Fullscreen",
                Command::ToggleFullscreen,
                None,
                &mut picked,
            );
        }
        picked
    }

    /// Hide, auto-hide or pin each fullscreen panel, or move them all back home.
    pub(super) fn panel_items(&self, ui: &mut egui::Ui, picked: &mut Option<Command>) {
        for panel in FullscreenPanel::ALL {
            ui.menu_button(panel.label(), |ui| {
                for mode in PanelMode::ALL {
                    let checked = self.layout.panel(panel) == mode;
                    self.menu_item(
                        ui,
                        mode_label(mode),
                        Command::SetPanel(panel, mode),
                        Some(checked),
                        picked,
                    );
                }
            });
        }
        self.menu_item(
            ui,
            "Reset Panel Positions",
            Command::ResetPanelPositions,
            None,
            picked,
        );
    }

    /// Pane visibility, detaching, fullscreen and keyboard pane resizing.
    pub(super) fn layout_items(&self, ui: &mut egui::Ui, picked: &mut Option<Command>) {
        let layout = &self.layout;
        self.menu_item(
            ui,
            "Folder Browser",
            Command::ToggleBrowser,
            Some(layout.browser_open),
            picked,
        );
        self.menu_item(
            ui,
            "Preview Pane",
            Command::TogglePreview,
            Some(layout.preview_open),
            picked,
        );
        self.menu_item(
            ui,
            "Preview in Separate Window",
            Command::DetachPreview,
            Some(layout.preview_detached),
            picked,
        );
        self.menu_item(
            ui,
            "Fullscreen",
            Command::ToggleFullscreen,
            Some(layout.fullscreen),
            picked,
        );
        ui.menu_button("Pane Width", |ui| {
            self.menu_item(
                ui,
                "Wider Folder Browser",
                Command::ResizePane(Pane::Browser, 1),
                None,
                picked,
            );
            self.menu_item(
                ui,
                "Narrower Folder Browser",
                Command::ResizePane(Pane::Browser, -1),
                None,
                picked,
            );
            self.menu_item(
                ui,
                "Wider Preview Pane",
                Command::ResizePane(Pane::Preview, 1),
                None,
                picked,
            );
            self.menu_item(
                ui,
                "Narrower Preview Pane",
                Command::ResizePane(Pane::Preview, -1),
                None,
                picked,
            );
        });
        ui.menu_button("Fullscreen Panels", |ui| self.panel_items(ui, picked));
    }

    /// Right-click menu of a grid tile. Bulk entries act on the explicit selection only, so
    /// the menu says whether this tile is part of it.
    pub(crate) fn tile_menu(
        &self,
        ui: &mut egui::Ui,
        photo: &turbocull_core::db::ReviewablePhoto,
        show: &mut bool,
        toggle_select: &mut bool,
    ) -> Option<Command> {
        let mut picked = None;
        ui.weak(&photo.relative_path);
        *show |= ui.button("Show This Photo").clicked();
        let chosen = self.selection.contains(&crate::record_key(photo));
        *toggle_select |= ui
            .button(if chosen { "Deselect" } else { "Select" })
            .clicked();
        ui.separator();
        ui.weak(if self.has_targets() {
            if chosen {
                format!(
                    "Selected photos ({}), including this one",
                    self.selection.len()
                )
            } else {
                format!(
                    "Selected photos ({}); this photo is not selected",
                    self.selection.len()
                )
            }
        } else {
            "Select photos to rate, group or copy several at once".to_owned()
        });
        ui.add_enabled_ui(self.has_targets(), |ui| {
            ui.menu_button("Rate Selected", |ui| {
                self.rating_items(ui, false, &mut picked)
            });
        });
        self.menu_item(
            ui,
            "Group Selected",
            Command::GroupSelected,
            None,
            &mut picked,
        );
        self.menu_item(
            ui,
            "Ungroup Selected",
            Command::UngroupSelected,
            None,
            &mut picked,
        );
        ui.separator();
        self.tool_items(ui, &mut picked);
        picked
    }
}
