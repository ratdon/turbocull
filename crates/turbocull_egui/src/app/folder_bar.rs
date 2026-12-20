//! Supplemental folder row: open-folder input, folder activity and warnings, and optional
//! database controls. Also draws the XMP menu contents and confirmation dialog.

use super::frame::FrameActions;
use crate::commands::Command;
use crate::pickers::{DECISIONS_COPY_FOLDER, MERGE_DECISIONS_FILE, OPEN_FOLDER};
use crate::*;

/// Open Folder field and XMP question text widths, in text units (design 13.4).
const OPEN_FOLDER_FIELD: f32 = 28.0;
const XMP_TEXT_WIDTH: f32 = 32.5;

impl DesktopApp {
    pub(crate) fn folder_header(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        ui.separator();
        let row = ui.spacing().interact_size.y.max(
            ui.text_style_height(&eframe::egui::TextStyle::Button)
                + 2.0 * ui.spacing().button_padding.y,
        );
        let height = 2.0 * row + ui.spacing().item_spacing.y;
        eframe::egui::ScrollArea::vertical()
            .min_scrolled_height(height)
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| self.folder_controls(ui, act));
        self.poll_frame_reads(ui.ctx());
        self.xmp_confirm_window(ui.ctx(), act);
    }

    fn folder_controls(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        if self.folder.is_some() {
            self.open_folder_row(ui, act);
        } else {
            ui.horizontal_wrapped(|ui| {
                if let Some(path) = &self.scanning_path {
                    folder_label(ui, path);
                    ui.spinner();
                    ui.label("Scanning for supported photos...");
                    act.cancel_scan = ui.button("Cancel Scan").clicked();
                } else if let Some(path) = &self.syncing_path {
                    folder_label(ui, path);
                    ui.spinner();
                    ui.label("Updating the folder database...");
                    act.cancel_sync = ui
                        .button("Cancel Sync")
                        .on_hover_text("Cancels after the snapshot is staged; nothing is published")
                        .clicked();
                } else {
                    self.no_folder_row(ui, act);
                }
            });
        }
    }

    fn open_folder_row(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        let Some(folder) = &self.folder else {
            return;
        };
        let scan = self.scan_note();
        let unavailable = folder.database_unavailable();
        let stalled = self.drive_not_responding(Instant::now());
        let database_actions = self.database_actions_shown();
        if scan.is_none()
            && unavailable.is_none()
            && stalled.is_none()
            && self.folder_write_enabled
            && !database_actions
        {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let mut shown = false;
            let mut separate = |ui: &mut eframe::egui::Ui| {
                if shown {
                    ui.separator();
                }
                shown = true;
            };
            if let Some(note) = scan {
                separate(ui);
                ui.spinner();
                ui.label(note).on_hover_text(
                    "Checked photos are listed as the scan finds them; culling can continue",
                );
                act.cancel_scan = ui.button("Cancel Scan").clicked();
            }
            if let Some(reason) = unavailable {
                separate(ui);
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    turbocull_egui::constants::FOLDER_DRIVE_UNAVAILABLE,
                )
                .on_hover_text(turbocull_egui::summaries::drive_unavailable_text(&reason));
                act.retry_database = ui
                    .button("Retry")
                    .on_hover_text("Reopens this folder's database after the drive is back")
                    .clicked();
            }
            if let Some(waited) = stalled {
                separate(ui);
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    turbocull_egui::constants::DRIVE_NOT_RESPONDING,
                )
                .on_hover_text(turbocull_egui::summaries::drive_not_responding_text(waited));
            }
            if !self.folder_write_enabled {
                separate(ui);
                ui.weak("Read-only")
                    .on_hover_text(turbocull_egui::constants::READ_ONLY_FOLDER);
            }
            if database_actions {
                separate(ui);
                self.database_controls(ui, act);
            }
        });
    }

    fn database_controls(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        let Some(folder) = &self.folder else {
            return;
        };
        let syncing = self.pending_sync.is_some();
        let direct = folder.is_direct();
        let database = if syncing {
            Ok(None)
        } else if direct {
            // No query: in direct mode it would reopen a database closed for idleness.
            Ok(Some("Database: in this folder".to_owned()))
        } else {
            match self.shown_sync_status() {
                Some(Ok(status)) if status.pending || !folder.portable_present() => {
                    Ok(Some("Database: pending".to_owned()))
                }
                Some(Ok(status)) => Ok(Some(format!(
                    "Database: generation {}",
                    status.last_published_generation
                ))),
                Some(Err(error)) => Err(error),
                // Read through the database worker; the first answer is on its way.
                None => Ok(Some("Database: ...".to_owned())),
            }
        };
        match database {
            Ok(None) => {
                ui.spinner();
                ui.label("Syncing database")
                    .on_hover_text("Publishing in the background; culling continues");
            }
            Ok(Some(text)) => {
                let help = if direct {
                    "Decisions are saved directly in this folder's .turbocull.db; nothing to sync"
                } else {
                    "Portable decision database (.turbocull.db) in this folder"
                };
                ui.label(text).on_hover_text(help);
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, "Database error")
                    .on_hover_text(error);
            }
        }
        ui.separator();
        let busy = syncing || self.pending_scan.is_some();
        ui.menu_button("Database ⏷", |ui| {
            self.database_menu(ui, busy, direct, act)
        });
    }

    fn database_menu(
        &mut self,
        ui: &mut eframe::egui::Ui,
        syncing: bool,
        direct: bool,
        act: &mut FrameActions,
    ) {
        let save_help = if direct {
            "Saves a dated copy of this folder's decisions in another folder"
        } else {
            "For a folder that cannot be written (e.g. a locked card): saves a dated copy of its decisions elsewhere. This folder's database stays pending."
        };
        if ui
            .add_enabled(
                !syncing,
                eframe::egui::Button::new("Save Decisions Copy to Folder..."),
            )
            .on_hover_text(save_help)
            .clicked()
        {
            ui.close();
            if let Some(directory) = DECISIONS_COPY_FOLDER.browse(&self.decisions_copy_folder) {
                self.decisions_copy_folder = directory.display().to_string();
                act.database_action = Some(SyncAction::SaveCopy(directory));
            }
        }
        if ui
            .add_enabled(!syncing, eframe::egui::Button::new("Merge Decisions From File..."))
            .on_hover_text("Merges a saved copy back: only photos matching this folder are used, and the newer decision wins")
            .clicked()
        {
            ui.close();
            if let Some(file) = MERGE_DECISIONS_FILE.browse(&self.merge_decisions_path) {
                self.merge_decisions_path = file.display().to_string();
                act.database_action = Some(SyncAction::MergeFile(file));
            }
        }
        ui.separator();
        if ui
            .button("Local Decision Copies...")
            .on_hover_text("Saved decisions this computer keeps for folders that are not open, including earlier folders kept aside; select old ones to delete them")
            .clicked()
        {
            ui.close();
            self.show_local_copies();
        }
    }

    pub(super) fn xmp_menu(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        ui.weak("Star ratings and Keep flags in XMP sidecars");
        if ui
            .selectable_label(!self.xmp_whole_folder, "Selected photos")
            .clicked()
        {
            self.xmp_whole_folder = false;
        }
        if ui
            .selectable_label(self.xmp_whole_folder, "Whole folder")
            .clicked()
        {
            self.xmp_whole_folder = true;
        }
        ui.separator();
        let items = [
            (
                XmpAction::Export,
                Command::ExportXmp,
                "Export Ratings and Keep Flags...",
                "Writes ratings and Keep flags without changing photos or unrelated sidecar fields.",
            ),
            (
                XmpAction::Import,
                Command::ImportXmp,
                "Import Ratings and Keep Flags...",
                "Reads sidecars and updates the working database; sidecars and photos do not change.",
            ),
            (
                XmpAction::Purge,
                Command::PurgeXmp,
                "Purge XMP...",
                "Deletes only proven TurboCull-owned, unchanged sidecars. May remove just the TurboCull marker from other sidecars. Database decisions do not change.",
            ),
            (
                XmpAction::Rebuild,
                Command::RebuildXmp,
                "Rebuild Database From XMP...",
                "Backs up the working database, then restores ratings and Keep flags from sidecars.",
            ),
        ];
        for (action, command, label, help) in items {
            let state = self.command_state(command);
            if ui
                .add_enabled(state.is_ok(), eframe::egui::Button::new(label))
                .on_hover_text(help)
                .on_disabled_hover_text(state.err().unwrap_or(help))
                .clicked()
            {
                act.xmp_request = Some(action);
                ui.close();
            }
        }
    }

    fn xmp_confirm_window(&self, context: &eframe::egui::Context, act: &mut FrameActions) {
        let Some((action, targets)) = &self.xmp_confirm else {
            return;
        };
        let count = targets.len();
        let text = match action {
            XmpAction::Purge => format!(
                "Purge XMP for {count} photo(s)? Only proven TurboCull-owned, unchanged sidecars are deleted. Other sidecars are kept; where safe, only the TurboCull marker is removed."
            ),
            XmpAction::Export => {
                format!("Export star ratings and Keep flags for {count} photo(s) to XMP sidecars?")
            }
            XmpAction::Import => format!(
                "Import star ratings and Keep flags for {count} photo(s)? Missing or unsupported values leave the corresponding field unchanged. Older TurboCull sidecars do not override newer decisions. Groups do not change."
            ),
            XmpAction::Rebuild => format!(
                "Restore ratings and Keep flags from XMP for {count} photo(s)? A backup of {} is created first. A sidecar with extra fields wins; otherwise the latest wins. Missing or unsupported values leave the corresponding field unchanged.",
                if self.direct_mode() {
                    "the folder database (.turbocull.db.backup-<time> in this folder)"
                } else {
                    "the local database"
                }
            ),
        };
        let shown = crate::native_window::Dialog::new("Confirm XMP Action", [480.0, 200.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.set_max_width(crate::appearance::text_units(ui.ctx(), XMP_TEXT_WIDTH));
                ui.label(text);
                ui.horizontal(|ui| {
                    act.xmp_continue = ui.button("Continue").clicked();
                    act.xmp_cancel = ui.button("Cancel").clicked();
                });
            });
        act.xmp_cancel |= shown.close;
    }

    fn no_folder_row(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        let pending = self.pending_folder.is_some()
            || self.pending_sync.is_some()
            || self.folder_job_running()
            || self.closing()
            || !self.stopping_workers.is_empty();
        ui.add_enabled_ui(!pending, |ui| {
            ui.label("Folder");
            let width = crate::appearance::text_units(ui.ctx(), OPEN_FOLDER_FIELD);
            let (field, picked) =
                OPEN_FOLDER.field(ui, &mut self.folder_path, width, &self.recent_paths);
            let entered =
                field.lost_focus() && ui.input(|input| input.key_pressed(eframe::egui::Key::Enter));
            act.open = ui.button("Open").clicked() || picked || entered;
        });
        if !self.stopping_workers.is_empty() {
            ui.spinner();
            ui.label("Finishing preview reads...");
        } else if self.closing() {
            self.closing_row(ui);
        } else if pending {
            ui.spinner();
            ui.label("Opening folder...");
        }
    }
}

pub(super) fn folder_label(ui: &mut eframe::egui::Ui, path: &std::path::Path) {
    let text = path.display().to_string();
    let name = turbocull_egui::platform::locations::display_name(path);
    ui.add(
        eframe::egui::Label::new(eframe::egui::RichText::new(format!("🗁 {name}")).strong())
            .truncate(),
    )
    .on_hover_text(text);
}
