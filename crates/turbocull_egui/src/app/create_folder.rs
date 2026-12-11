//! The one question before a job writes into a target folder that does not exist (owner
//! decision 2026-10-15 (f)). It lists every missing folder of the path; the answer holds for
//! the whole job, and folders named by the Folder name template are still created as needed.
//! **Don't Create** asks once more, because the job cannot run without the folder: Cancel Job
//! or Create Folders and Continue.

use std::path::{Path, PathBuf};

use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreateFor {
    Transfer,
    Conversion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CreateFolderPrompt {
    pub(crate) job: CreateFor,
    pub(crate) target: PathBuf,
    /// Folders to create, outermost first; the last one is `target`.
    pub(crate) missing: Vec<PathBuf>,
    /// The user chose Don't Create; the prompt now asks Cancel Job or Create and Continue.
    pub(crate) declined: bool,
}

/// `Ok(None)` when `target` is a folder; `Ok(Some(missing))` with the missing folders,
/// outermost first; `Err` with the reason it can be neither used nor created.
pub(crate) fn missing_folders(target: &Path) -> Result<Option<Vec<PathBuf>>, String> {
    let mut missing = Vec::new();
    for folder in target.ancestors() {
        match std::fs::metadata(folder) {
            Ok(metadata) if metadata.is_dir() => break,
            Ok(_) if folder == target => {
                return Err(format!("{} is not a folder.", target.display()));
            }
            Ok(_) => {
                return Err(format!(
                    "{} is a file, so {} cannot be created.",
                    folder.display(),
                    target.display()
                ));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                if folder.parent().is_none() {
                    return Err(format!(
                        "{} is not available, so {} cannot be created.",
                        folder.display(),
                        target.display()
                    ));
                }
                missing.push(folder.to_path_buf());
            }
            Err(error) => return Err(format!("Cannot check {}: {error}", folder.display())),
        }
    }
    if missing.is_empty() {
        return Ok(None);
    }
    missing.reverse();
    Ok(Some(missing))
}

enum Answer {
    Create,
    Decline,
    Cancel,
}

impl DesktopApp {
    /// `true` when `target` exists. A missing target opens the question and returns `false`;
    /// so does a target that cannot be used, after its reason is shown with the job.
    pub(crate) fn target_ready(&mut self, job: CreateFor, target: &Path) -> bool {
        match missing_folders(target) {
            Ok(None) => true,
            Ok(Some(missing)) => {
                self.create_folder_prompt = Some(CreateFolderPrompt {
                    job,
                    target: target.to_path_buf(),
                    missing,
                    declined: false,
                });
                false
            }
            Err(reason) => {
                match job {
                    CreateFor::Transfer => self.refuse_transfer(reason),
                    CreateFor::Conversion => self.conversion_failure(reason),
                }
                false
            }
        }
    }

    pub(crate) fn create_folder_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &self.create_folder_prompt else {
            return;
        };
        let mut answer = None;
        let shown = crate::native_window::Dialog::new("Create target folder?", [560.0, 300.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                let target = prompt.target.display();
                if prompt.declined {
                    ui.label(format!(
                        "You chose not to create {target}. The job cannot write anything without it."
                    ));
                    ui.label("Cancel the job, or create the folders and continue?");
                } else {
                    ui.label(format!("{target} does not exist. These folders will be created:"));
                    eframe::egui::ScrollArea::vertical()
                        .max_height(crate::native_window::pane_height(ui, 9.0, 3.0))
                        .show(ui, |ui| {
                            for folder in &prompt.missing {
                                ui.monospace(folder.display().to_string());
                            }
                        });
                    ui.weak("The answer holds for this whole job; folders named by Folder name are created under it as needed.");
                }
                ui.horizontal(|ui| {
                    let create = if prompt.declined {
                        "Create Folders and Continue"
                    } else {
                        "Create Folders"
                    };
                    if ui.button(create).clicked() {
                        answer = Some(Answer::Create);
                    }
                    if prompt.declined {
                        if ui.button("Cancel Job").clicked() {
                            answer = Some(Answer::Cancel);
                        }
                    } else if ui.button("Don't Create").clicked() {
                        answer = Some(Answer::Decline);
                    }
                });
            });
        if shown.close {
            answer = Some(Answer::Cancel);
        }
        match answer {
            Some(Answer::Create) => self.answer_create_folder(true),
            Some(Answer::Decline) => {
                if let Some(prompt) = &mut self.create_folder_prompt {
                    prompt.declined = true;
                }
            }
            Some(Answer::Cancel) => self.answer_create_folder(false),
            None => {}
        }
    }

    /// Create starts the job with permission to create the folders; Cancel starts nothing.
    pub(crate) fn answer_create_folder(&mut self, create: bool) {
        let Some(prompt) = self.create_folder_prompt.take() else {
            return;
        };
        match (prompt.job, create) {
            (CreateFor::Transfer, true) => {
                self.start_transfer(prompt.target, true);
                self.close_tool_after_start();
            }
            (CreateFor::Conversion, true) => {
                self.convert_create_root = true;
                self.begin_conversion();
            }
            (CreateFor::Transfer, false) => {
                self.job_message =
                    Some("Cancelled; no folder was created and nothing changed.".into());
            }
            (CreateFor::Conversion, false) => {
                self.convert_message =
                    Some("Cancelled; no folder was created and nothing was converted.".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_folders_lists_the_whole_missing_path_outermost_first() {
        let root = std::env::temp_dir().join(format!(
            "turbocull-create-folder-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(missing_folders(&root), Ok(None));
        let deep = root.join("a").join("b").join("c");
        assert_eq!(
            missing_folders(&deep),
            Ok(Some(vec![
                root.join("a"),
                root.join("a").join("b"),
                deep.clone()
            ]))
        );
        let file = root.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(
            missing_folders(&file)
                .unwrap_err()
                .contains("is not a folder")
        );
        assert!(
            missing_folders(&file.join("below"))
                .unwrap_err()
                .contains("is a file")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
