//! Tools dialogs (owner decision 2026-10-14 (c)): Rename, Copy, Move and Convert Timezone act
//! on the selection, or on the displayed photo when nothing else is selected.

use super::dialogs::{convert_layout, help_splitter, template_help};
use super::file_jobs::collision_policy_combo;
use super::frame::FrameActions;
use super::templates::{template_field, uses_sequence};
use crate::commands::{Command, Tool};
use crate::pickers::TRANSFER_TARGET;
use crate::*;
use turbocull_core::recent_templates::TemplateKind;

impl DesktopApp {
    pub(crate) fn open_tool(&mut self, tool: Tool) {
        match tool {
            Tool::Copy => self.transfer_kind = TransferKind::Copy,
            Tool::Move => self.transfer_kind = TransferKind::Move,
            Tool::Timezone if !self.name_timezone.enabled => {
                self.name_timezone.enabled = true;
                let offset = self.displayed_capture_offset();
                self.name_timezone.prefill_from(offset.as_deref());
            }
            Tool::Rename | Tool::Timezone => {}
        }
        if tool.renames_in_place() && self.collision_policy == CollisionPolicy::Replace {
            self.collision_policy = CollisionPolicy::Ask;
        }
        self.create_folder_prompt = None;
        self.job_error = None;
        self.tool_dialog = Some(tool);
    }

    /// A started job closes its dialog; a refusal or the create-folder question keeps it open.
    pub(crate) fn close_tool_after_start(&mut self) {
        if self.pending_job.is_some() {
            self.tool_dialog = None;
        }
    }

    fn tool_scope_text(&self) -> String {
        if self.has_targets() && self.selected_groups.is_empty() {
            format!("Acts on the {} selected photo(s).", self.selection.len())
        } else if self.has_targets() {
            "Acts on the selected photos and every member of the selected groups.".into()
        } else if let Some(photo) = &self.selected_photo {
            format!("Acts on the displayed photo, {}.", photo.relative_path)
        } else {
            "No photo is selected or displayed.".into()
        }
    }

    pub(crate) fn tool_dialog_window(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        let Some(tool) = self.tool_dialog else {
            return;
        };
        if self.folder.is_none() {
            self.tool_dialog = None;
            return;
        }
        let mut close = false;
        let shown = crate::native_window::Dialog::new(tool.title(), [1000.0, 680.0])
            .closable()
            .show(ui.ctx(), |ui| {
                let layout = convert_layout(ui.ctx(), "tools");
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(layout.form);
                        eframe::egui::ScrollArea::vertical()
                            .id_salt("tool-form-scroll")
                            .max_height(layout.height)
                            .show(ui, |ui| self.tool_form(ui, tool, layout.field));
                    });
                    help_splitter(ui, "tools", &layout);
                    eframe::egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(layout.help);
                            eframe::egui::ScrollArea::vertical()
                                .id_salt("tool-template-help")
                                .max_height(layout.height)
                                .show(ui, |ui| {
                                    let leaf = (!tool.renames_in_place())
                                        .then_some(&mut self.leaf_template);
                                    template_help(
                                        ui,
                                        &mut self.name_template,
                                        leaf,
                                        &mut self.tool_help_adds_to_folder,
                                    );
                                });
                        });
                    });
                });
                ui.separator();
                close = self.tool_buttons(ui, tool, act);
            });
        if shown.close || close {
            self.tool_dialog = None;
        }
    }

    /// The start button follows the Rename option: Copy, Copy & Rename, Move, Move & Rename,
    /// Rename. Returns true when the dialog is closed.
    fn tool_buttons(&self, ui: &mut eframe::egui::Ui, tool: Tool, act: &mut FrameActions) -> bool {
        let (command, label) = match tool {
            Tool::Copy | Tool::Move => {
                let verb = if tool == Tool::Move { "Move" } else { "Copy" };
                let label = if self.rename_during_transfer {
                    format!("{verb} & Rename")
                } else {
                    verb.to_owned()
                };
                (Command::TransferSelected, label)
            }
            Tool::Rename | Tool::Timezone => (Command::RenameSelected, "Rename".to_owned()),
        };
        let mut close = false;
        ui.horizontal(|ui| {
            let state = self.command_state(command);
            let response = ui.add_enabled(state.is_ok(), eframe::egui::Button::new(label));
            let response = match state {
                Err(reason) => response.on_disabled_hover_text(reason),
                Ok(()) => response,
            };
            if response.clicked() {
                act.command = Some(command);
            }
            close = ui.button("Close").clicked();
        });
        close
    }

    fn tool_form(&mut self, ui: &mut eframe::egui::Ui, tool: Tool, field: f32) {
        ui.label(self.tool_scope_text());
        let transfer = !tool.renames_in_place();
        let renaming = !transfer || self.rename_during_transfer;
        let numbered = (renaming && uses_sequence(&self.name_template))
            || (transfer && uses_sequence(&self.leaf_template));
        let extension = self.folder_extension.clone();
        eframe::egui::Grid::new("tool-form")
            .num_columns(2)
            .show(ui, |ui| {
                if transfer {
                    ui.label("Target folder");
                    ui.horizontal(|ui| {
                        TRANSFER_TARGET.field(
                            ui,
                            &mut self.destination_path,
                            field,
                            &self.recent_paths,
                        );
                    });
                    ui.end_row();
                    ui.label("Folder name");
                    let leaf = template_field(
                        ui,
                        &mut self.leaf_template,
                        TemplateKind::Folder,
                        &self.recent_templates,
                        field,
                        "optional, e.g. {date}",
                        None,
                    )
                    .on_hover_text("Optional folder under the target, one per value of its placeholders. Empty puts the photos in the target folder itself. Every folder is checked for collisions before anything changes.");
                    if leaf.has_focus() {
                        self.tool_help_adds_to_folder = true;
                    }
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.rename_during_transfer, "Give the photos new names")
                        .on_hover_text("Name them with File name below; unticked keeps each photo's own name");
                    ui.end_row();
                }
                if renaming {
                    ui.label("File name");
                    let name = template_field(
                        ui,
                        &mut self.name_template,
                        TemplateKind::File,
                        &self.recent_templates,
                        field,
                        "e.g. {date}_{seq:4}",
                        extension.as_deref(),
                    )
                    .on_hover_text("See the placeholders on the right. Each photo keeps its own extension unless File extension under More options changes it; {name} keeps the current name.");
                    if name.has_focus() {
                        self.tool_help_adds_to_folder = false;
                    }
                } else {
                    super::dialogs::empty_form_row(ui, "File name");
                }
                ui.end_row();
                if numbered {
                    ui.label("Sequence start");
                    numeric::number(
                        ui,
                        FILE_JOB_SCOPE,
                        "Sequence start",
                        &mut self.sequence_start,
                        0..=999_999_999,
                        "",
                        Some(1),
                    )
                    .on_hover_text("The first number {seq} gives; it counts up across the job");
                } else {
                    super::dialogs::empty_form_row(ui, "Sequence start");
                    numeric::forget(ui.ctx(), FILE_JOB_SCOPE, "Sequence start");
                }
                ui.end_row();
                ui.label("When a name is taken");
                collision_policy_combo(ui, "tool-collisions", &mut self.collision_policy, transfer);
                ui.end_row();
            });
        self.file_job_invalid = numeric::problems(ui.ctx(), FILE_JOB_SCOPE);
        if transfer {
            let warning = if self.collision_policy == CollisionPolicy::Replace {
                REPLACE_HELP
            } else {
                " "
            };
            crate::appearance::status_line(
                ui,
                eframe::egui::RichText::new(warning).color(ui.visuals().warn_fg_color),
            );
            tool_example(ui, self.leaf_examples(), "Folders");
        }
        let names = if renaming {
            self.name_examples()
        } else {
            Ok(Vec::new())
        };
        tool_example(ui, names, "Example");
        self.poll_frame_reads(ui.ctx());
        crate::appearance::status_line(
            ui,
            eframe::egui::RichText::new(self.job_error.as_deref().unwrap_or(" "))
                .color(ui.visuals().error_fg_color),
        );
        let capture_offset = self.displayed_capture_offset();
        eframe::egui::CollapsingHeader::new("More options")
            .id_salt(("tool-options", tool.title()))
            .default_open(tool == Tool::Timezone)
            .show(ui, |ui| {
                let (verb, help) = if transfer {
                    (
                        if tool == Tool::Move { "Move" } else { "Copy" },
                        "Same-name JPEGs next to a RAW and XMP sidecars go with each photo and keep matching names. Off handles only the photos themselves. Ratings and Keep always go with the photos.",
                    )
                } else {
                    (
                        "Rename",
                        "Same-name JPEGs next to a RAW and XMP sidecars get the matching new name. Off renames only the photos themselves.",
                    )
                };
                ui.checkbox(
                    &mut self.sync_decisions_sidecars_companions,
                    format!("{verb} same-name JPEGs and XMP sidecars too"),
                )
                .on_hover_text(help);
                let current = self.current_extension();
                self.extension_form.show(ui, current.as_deref());
                self.name_timezone.show(ui, capture_offset.as_deref());
            });
    }
}

fn tool_example(ui: &mut eframe::egui::Ui, example: Result<Vec<String>, String>, label: &str) {
    let text = match example {
        Ok(found) if !found.is_empty() => {
            eframe::egui::RichText::new(format!("{label}: {}", found.join(", "))).weak()
        }
        Ok(_) => eframe::egui::RichText::new(" "),
        Err(error) => eframe::egui::RichText::new(error).color(ui.visuals().warn_fg_color),
    };
    crate::appearance::status_line(ui, text);
}
