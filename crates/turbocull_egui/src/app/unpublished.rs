//! A direct-mode open found decisions of this same folder on this computer that are not in
//! its `.turbocull.db` yet (design Section 14.0 item 4). The window asks **Merge Into
//! Folder** or **Cancel**; read-only choices are future scope (owner decision 2026-10-21).

use std::path::PathBuf;

use crate::*;

/// The question about this computer's unpublished decisions of a folder being opened.
pub(crate) struct UnpublishedPrompt {
    pub(crate) path: PathBuf,
    pub(crate) text: String,
}

impl DesktopApp {
    pub(crate) fn ask_unpublished(
        &mut self,
        path: PathBuf,
        local: &turbocull_egui::platform::EarlierState,
    ) {
        self.unpublished_prompt = Some(UnpublishedPrompt {
            path,
            text: turbocull_egui::summaries::unpublished_local_copy_text(local),
        });
    }

    pub(crate) fn unpublished_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &self.unpublished_prompt else {
            return;
        };
        let mut merge = None;
        let shown = crate::native_window::Dialog::new("Decisions not in the folder yet", [640.0, 260.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(prompt.text.as_str());
                ui.label("Merge Into Folder: adds them to the folder's .turbocull.db (for each photo the newer edit wins), keeps this computer's copy, then opens the folder. Cancel: nothing changes.");
                ui.horizontal(|ui| {
                    if ui.button("Merge Into Folder").clicked() {
                        merge = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        merge = Some(false);
                    }
                });
            });
        if shown.close {
            merge = Some(false);
        }
        let Some(merge) = merge else {
            return;
        };
        let Some(prompt) = self.unpublished_prompt.take() else {
            return;
        };
        if merge {
            self.open_folder_with(
                prompt.path,
                LocalStateAccess::Open,
                OpenStorage::MergeIntoFolder,
            );
        } else {
            self.folder_error = None;
        }
    }
}
