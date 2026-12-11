//! Help pages and bug-report helpers (owner decision 2026-10-31 (c)): **Getting Started**,
//! **What TurboCull Saves Where**, **Copy Diagnostic Info**, **Open Data Folder**,
//! **Report a Bug** and **Third-Party Notices**.

use std::path::{Path, PathBuf};

use turbocull_core::problems::ProblemKind;
#[cfg(not(test))]
use turbocull_egui::platform::open::open_in_browser;

use super::*;

/// The newest problem lines that **Copy Diagnostic Info** includes.
const DIAGNOSTIC_PROBLEMS: usize = 20;
const NOTICES_FILE: &str = "THIRD-PARTY-NOTICES.txt";
const LICENCES_FOLDER: &str = "LICENSES";
const BUG_REPORT_URL: &str =
    "https://github.com/ratdon/TurboCull/issues/new?template=bug_report.yml";

#[cfg(not(test))]
fn open_with_system(path: &Path) -> std::io::Result<()> {
    turbocull_egui::platform::open::open_with_system(path)
}

#[cfg(test)]
thread_local! {
    /// What the tests asked the system to open; tests never start a file manager.
    pub(crate) static OPENED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static OPENED_URLS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn open_in_browser(url: &str) -> std::io::Result<()> {
    OPENED_URLS.with(|opened| opened.borrow_mut().push(url.to_owned()));
    Ok(())
}

#[cfg(test)]
fn open_with_system(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    OPENED.with(|opened| opened.borrow_mut().push(path.to_owned()));
    Ok(())
}

/// The folder beside the running program, where packages ship the notices and licences.
fn program_folder() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_owned)
}

impl DesktopApp {
    /// The folder of the settings file, `problems.log` and the recent lists.
    pub(super) fn data_folder(&self) -> Option<PathBuf> {
        self.settings_path
            .as_deref()?
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_owned)
    }

    /// Opens `path` with the system handler; a failure goes to **Problems**.
    pub(crate) fn open_external(&mut self, path: &Path) {
        if let Err(error) = open_with_system(path) {
            self.record_problem(
                ProblemKind::OpenFailed,
                format!("The system could not open it: {error}"),
                Some(path.display().to_string()),
            );
        }
    }

    pub(super) fn open_bug_report(&mut self) {
        if let Err(error) = open_in_browser(BUG_REPORT_URL) {
            self.record_problem(
                ProblemKind::OpenFailed,
                format!("Could not open the bug report form: {error}"),
                Some(BUG_REPORT_URL.to_owned()),
            );
        }
    }

    fn key_text(&self, action: ShortcutAction) -> String {
        settings_window::shortcut_text(&self.settings.shortcuts, action)
            .unwrap_or_else(|| "no key".into())
    }

    /// Plain text for a bug report: versions, platform, graphics, sizes and recent problems.
    /// It holds no photo and no setting value beyond those listed.
    pub(super) fn diagnostic_report(&self, max_texture_side: usize) -> String {
        let mut lines = vec![
            format!("TurboCull {}", env!("CARGO_PKG_VERSION")),
            format!(
                "Platform: {} {} ({})",
                std::env::consts::OS,
                std::env::consts::ARCH,
                std::env::consts::FAMILY
            ),
            format!(
                "Graphics: {}",
                self.graphics.as_deref().unwrap_or("not recorded")
            ),
            format!("Viewer texture limit: {max_texture_side} px per side"),
            format!(
                "Settings: version {}, text size {} %, icon size {} %, touchscreen mode {}",
                turbocull_core::settings::VERSION,
                self.settings.appearance.text_size_percent,
                self.settings.appearance.icon_size_percent,
                if self.settings.touch.enabled {
                    "on"
                } else {
                    "off"
                }
            ),
            format!(
                "HEIF decoder: {}",
                if turbocull_egui::heif_decoder::libheif().is_ok() {
                    "available"
                } else {
                    "not available"
                }
            ),
            format!(
                "Folder: {}",
                match &self.folder {
                    None => "none open",
                    Some(_) if self.direct_mode() => "open, writes to its .turbocull.db",
                    Some(_) => "open, decisions kept on this computer",
                }
            ),
            format!(
                "Problems this session: {} entries, {} unresolved",
                self.problems.entries().count(),
                self.problems.unresolved()
            ),
        ];
        lines.extend(
            self.problems
                .entries()
                .take(DIAGNOSTIC_PROBLEMS)
                .map(|(micros, entry)| format!("  {}", entry.line(*micros))),
        );
        lines.join("\n")
    }

    pub(super) fn getting_started_ui(&self, ui: &mut egui::Ui) {
        let key = |action| self.key_text(action);
        let steps = [
            (
                "Open a folder",
                format!(
                    "File > Open Folder... ({}), or click a folder in the folder browser ({} shows it). TurboCull lists supported RAW, JPEG and HEIF (including HEIC and HIF) photos. RAW files need a usable embedded preview to be shown. Subfolders are not included.",
                    key(ShortcutAction::OpenFolder),
                    key(ShortcutAction::ToggleBrowser)
                ),
            ),
            (
                "Look at each photo",
                format!(
                    "{} and {} show the previous and next photo; hold the key to skim. {} switches between the first view and 100 %; a double-click on the photo does the same.",
                    key(ShortcutAction::Previous),
                    key(ShortcutAction::Next),
                    key(ShortcutAction::ZoomToggle)
                ),
            ),
            (
                "Rate and keep",
                format!(
                    "{} to {} give stars, {} clears them, and {} turns Keep on or off. With photos selected, the keys change every selected photo; otherwise the displayed photo. Each decision is saved before it shows.",
                    key(ShortcutAction::Rate(1)),
                    key(ShortcutAction::Rate(5)),
                    key(ShortcutAction::Rate(0)),
                    key(ShortcutAction::ToggleKeep)
                ),
            ),
            (
                "Filter, sort and select",
                if cfg!(target_os = "macos") {
                    "Use the Filter and Sort buttons above the grid. Edit > Select All Matching selects every photo the filter shows; Command (⌘)-click and Shift (⇧)-click change the selection."
                } else {
                    "Use the Filter and Sort buttons above the grid. Edit > Select All Matching selects every photo the filter shows; Ctrl-click and Shift-click change the selection."
                }.to_owned(),
            ),
            (
                "Copy or move the chosen photos",
                format!(
                    "Tools > Copy... ({}) or Tools > Move... ({}). The ratings, Keep and groups go with the photos. Move removes a photo from its folder only after the copy is safe.",
                    key(ShortcutAction::CopyDialog),
                    key(ShortcutAction::MoveDialog)
                ),
            ),
            (
                "Rename",
                format!(
                    "Tools > Rename... ({}) gives the selected photos new names from a template; it refuses names that already exist.",
                    key(ShortcutAction::RenameDialog)
                ),
            ),
            (
                "Convert to JPEG",
                format!(
                    "File > Convert Folder to JPEG... ({}) writes JPEGs from the photos' previews into a separate folder you choose. The originals do not change.",
                    key(ShortcutAction::ConvertDialog)
                ),
            ),
        ];
        egui::Grid::new("getting-started")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (number, (title, text)) in steps.iter().enumerate() {
                    ui.strong(format!("{}. {title}", number + 1));
                    ui.add(egui::Label::new(text.as_str()).wrap());
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        ui.weak(format!(
            "Help > Keyboard Shortcuts ({}) lists every key. Settings > Keyboard shortcuts changes them.",
            key(ShortcutAction::ShortcutHelp)
        ));
    }

    /// Returns a path the user asked to open.
    pub(super) fn saved_data_ui(&self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut open = None;
        let mut place = |ui: &mut egui::Ui, title: &str, path: Option<PathBuf>, text: &str| {
            ui.strong(title);
            match path {
                Some(path) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(path.display().to_string());
                        if ui
                            .add_enabled(path.exists(), egui::Button::new("Open"))
                            .on_disabled_hover_text("Nothing has been saved there yet")
                            .clicked()
                        {
                            open = Some(path.clone());
                        }
                    });
                }
                None => {
                    ui.weak("Not used in this run.");
                }
            }
            ui.label(text);
            ui.add_space(6.0);
        };
        ui.heading("On this computer");
        place(
            ui,
            "Settings folder",
            self.data_folder(),
            "settings.json (settings), problems.log (the Problems list), recent-paths.json and recent-templates.json (recent folders and names), last-view.json (the last filter and sort).",
        );
        place(
            ui,
            "Decision copies",
            self.local_directory
                .as_ref()
                .map(|folder| folder.join("sessions")),
            "One database for each folder that is open read-only or has decisions not yet written to its folder. Remove old ones with Local Decision Copies... in Settings > Folders and files (Advanced).",
        );
        ui.heading("In each photo folder");
        ui.label(".turbocull.db holds the ratings, Keep and groups of that folder's photos, so they travel with the folder. TurboCull writes it only into a writable folder; with Open folders read-only (Settings > Folders and files) it writes nothing into photo folders.");
        ui.label("XMP sidecars are written or removed only by the XMP commands in the Tools menu. Converted JPEGs go only into the folder you choose.");
        ui.add_space(6.0);
        ui.heading("Your photos");
        ui.label("TurboCull never deletes a photo. It changes photo files only when you ask: Rename changes names; Move moves photos after the copies are safe; Rotate saves a lossless quarter turn only into a plain JPEG with no orientation tag (other photos turn on screen only).");
        open
    }

    pub(super) fn diagnostics_ui(&self, ui: &mut egui::Ui) {
        ui.label("This text is on the clipboard. Paste it into your bug report.");
        ui.weak("Check it before you share it: problem lines can name your folders and photos.");
        ui.add(
            egui::TextEdit::multiline(&mut self.diagnostic_text.as_str())
                .font(egui::TextStyle::Monospace)
                .desired_width(f32::INFINITY),
        );
        if ui.button("Copy Again").clicked() {
            ui.ctx().copy_text(self.diagnostic_text.clone());
        }
    }

    /// Returns a path the user asked to open.
    pub(super) fn notices_ui(&self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut open = None;
        ui.label(format!(
            "TurboCull is licensed under {} (The Unlicense, MIT or Apache 2.0, at your option).",
            env!("CARGO_PKG_LICENSE")
        ));
        ui.label("The components it is built with keep their own licences and notices.");
        let folder = program_folder();
        let notices = folder.as_ref().map(|folder| folder.join(NOTICES_FILE));
        match notices.filter(|path| path.is_file()) {
            Some(path) => {
                ui.monospace(path.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button("Open Notices").clicked() {
                        open = Some(path.clone());
                    }
                    let licences = folder.as_ref().map(|folder| folder.join(LICENCES_FOLDER));
                    if let Some(licences) = licences.filter(|path| path.is_dir())
                        && ui.button("Open Licences Folder").clicked()
                    {
                        open = Some(licences);
                    }
                });
            }
            None => {
                ui.weak(format!(
                    "This build has no {NOTICES_FILE} beside the program. The packaged zip and archives ship it with the {LICENCES_FOLDER} folder; a development build does not."
                ));
            }
        }
        open
    }
}
