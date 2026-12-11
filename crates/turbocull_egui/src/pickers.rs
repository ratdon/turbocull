//! Every path the user enters: one [`PathSpec`] per use, so its hint, dialog title, file
//! filter and recent-path kind are defined here and nowhere else. A field is a text box
//! (typed or pasted paths still work), the shared recent-paths list under it while it is
//! clicked, and a **Browse...** button for the native dialog (Windows IFileDialog, macOS
//! NSOpenPanel, XDG portal on Linux), which can create a new folder.

use std::path::{Path, PathBuf};

use eframe::egui;
use turbocull_core::recent_paths::{PathKind, RecentPaths};

#[derive(Clone, Copy)]
pub(crate) enum Pick {
    Folder,
    /// An existing file; the filter name and extensions without dots.
    OpenFile(&'static str, &'static [&'static str]),
    /// A new or existing file to write.
    SaveFile(&'static str, &'static [&'static str]),
}

/// One kind of path entry.
#[derive(Clone, Copy)]
pub(crate) struct PathSpec {
    pub(crate) pick: Pick,
    /// Shown in the empty text box.
    pub(crate) hint: &'static str,
    /// Title of the native dialog.
    pub(crate) title: &'static str,
}

pub(crate) const OPEN_FOLDER: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "folder to cull",
    title: "Open folder for culling",
};
pub(crate) const CONVERT_SOURCE: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "the open folder, or another folder",
    title: "Source folder for the JPEGs",
};
pub(crate) const CONVERT_TARGET: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "target folder for the JPEGs",
    title: "Target folder for the JPEGs",
};
pub(crate) const TRANSFER_TARGET: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "target root folder",
    title: "Target folder",
};
pub(crate) const PLAIN_SOURCE: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "folder to copy from",
    title: "Source folder for the file operation",
};
pub(crate) const PLAIN_TARGET: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "folder to copy into",
    title: "Target folder for the file operation",
};
pub(crate) const SETTINGS_FILE: PathSpec = PathSpec {
    pick: Pick::SaveFile("Settings", &["json"]),
    hint: "settings .json file",
    title: "Settings file",
};
pub(crate) const DECISIONS_COPY_FOLDER: PathSpec = PathSpec {
    pick: Pick::Folder,
    hint: "folder for the decisions copy",
    title: "Folder for the decisions copy",
};
pub(crate) const MERGE_DECISIONS_FILE: PathSpec = PathSpec {
    pick: Pick::OpenFile("Decision databases", &["db"]),
    hint: "decisions copy to merge",
    title: "Decisions copy to merge",
};

/// Paths that differ only in letter case are one path on this platform's usual file systems.
pub(crate) const FOLD_PATH_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// Where the dialog starts: the typed folder, or the nearest existing parent of the typed path.
fn start_folder(text: &str) -> Option<PathBuf> {
    let path = Path::new(text.trim());
    if text.trim().is_empty() {
        return None;
    }
    path.ancestors()
        .find(|candidate| candidate.is_dir())
        .map(Path::to_path_buf)
}

impl PathSpec {
    pub(crate) fn kind(&self) -> PathKind {
        match self.pick {
            Pick::Folder => PathKind::Folder,
            Pick::OpenFile(..) | Pick::SaveFile(..) => PathKind::File,
        }
    }

    fn extensions(&self) -> &'static [&'static str] {
        match self.pick {
            Pick::Folder => &[],
            Pick::OpenFile(_, extensions) | Pick::SaveFile(_, extensions) => extensions,
        }
    }

    /// Shows the native dialog and returns the chosen path. Blocks until the dialog closes.
    pub(crate) fn browse(&self, current: &str) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .set_title(self.title)
            .set_can_create_directories(true);
        if let Some(folder) = start_folder(current) {
            dialog = dialog.set_directory(folder);
        }
        match self.pick {
            Pick::Folder => dialog.pick_folder(),
            Pick::OpenFile(name, extensions) => dialog
                .add_filter(name, extensions)
                .add_filter("All files", &["*"])
                .pick_file(),
            Pick::SaveFile(name, extensions) => {
                if let Some(file) = Path::new(current.trim()).file_name() {
                    dialog = dialog.set_file_name(file.to_string_lossy());
                }
                dialog.add_filter(name, extensions).save_file()
            }
        }
    }

    /// The text box and Browse button. Returns the text box's response and whether a path was
    /// picked (Browse or a recent path), which is then already written into `text`.
    pub(crate) fn field(
        &self,
        ui: &mut egui::Ui,
        text: &mut String,
        width: f32,
        recent: &RecentPaths,
    ) -> (egui::Response, bool) {
        let response = ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(self.hint)
                .desired_width(width),
        );
        let mut picked = self.recent_list(&response, text, recent);
        let tip = match self.pick {
            Pick::Folder => "Choose a folder; the dialog can also create a new one",
            Pick::OpenFile(..) => "Choose a file",
            Pick::SaveFile(..) => "Choose a file to write; the dialog can also create a new folder",
        };
        if ui.button("🗁 Browse...").on_hover_text(tip).clicked()
            && let Some(path) = self.browse(text)
        {
            *text = path.display().to_string();
            picked = true;
        }
        (response, picked)
    }

    /// Recent paths of this field's kind under the clicked text box; a click fills it in.
    fn recent_list(&self, field: &egui::Response, text: &mut String, recent: &RecentPaths) -> bool {
        let id = field.id.with("recent-paths");
        let mut entries = recent.matching(self.kind(), self.extensions()).peekable();
        if entries.peek().is_none() {
            return false;
        }
        let mut chosen = None;
        egui::Popup::from_response(field)
            .id(id)
            .open_memory(field.clicked().then_some(egui::SetOpenCommand::Bool(true)))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(field.rect.width())
            .show(|ui| {
                ui.weak("Recent");
                for path in entries {
                    if ui
                        .add(egui::Button::selectable(false, path).truncate())
                        .on_hover_text(path)
                        .clicked()
                    {
                        chosen = Some(path.to_owned());
                    }
                }
            });
        match chosen {
            Some(path) => {
                egui::Popup::close_id(&field.ctx, id);
                *text = path;
                true
            }
            None => false,
        }
    }
}

impl crate::DesktopApp {
    /// Puts a path the user just used first in the shared list and saves the list. A list that
    /// cannot be saved is recorded as a problem; the action itself goes on.
    pub(crate) fn remember_path(&mut self, spec: &PathSpec, path: &Path) {
        let text = path.display().to_string();
        if !self
            .recent_paths
            .remember(spec.kind(), &text, FOLD_PATH_CASE)
        {
            return;
        }
        let Some(file) = self.recent_paths_file.clone() else {
            return;
        };
        if let Err(error) = turbocull_egui::platform::save_recent_paths(&file, &self.recent_paths) {
            self.record_problem(
                turbocull_core::problems::ProblemKind::SettingsNotSaved,
                format!("Recent paths were not saved: {error}"),
                Some(file.display().to_string()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_start_in_the_nearest_existing_folder() {
        let temp = std::env::temp_dir();
        assert_eq!(start_folder(""), None);
        assert_eq!(
            start_folder(&temp.display().to_string()),
            Some(temp.clone())
        );
        let missing = temp.join("turbocull-no-such-folder").join("deeper");
        assert_eq!(start_folder(&missing.display().to_string()), Some(temp));
    }
}
