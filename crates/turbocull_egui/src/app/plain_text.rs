//! Texts of plain file jobs: refusals and the final report (design 10.5, PLF-02).

use super::plain_jobs::location;
use crate::*;
use turbocull_egui::platform::plain::{PlainError, PlainReport};

/// Words for a job kind in reports: past tense, name, lower-case name and kept-files word.
fn done_words(kind: TransferKind) -> [&'static str; 4] {
    match kind {
        TransferKind::Copy => ["Copied", "Copy", "copy", "copied"],
        TransferKind::Move => ["Moved", "Move", "move", "moved"],
        TransferKind::Rename => ["Renamed", "Rename", "rename", "renamed"],
    }
}

pub(super) fn plain_error(error: PlainError) -> String {
    match error {
        PlainError::SameFolder => "Choose a target folder other than the source folder.".into(),
        PlainError::ReadOnlySource(folder) => format!(
            "Read-only source folder is on, so {} must not change: only Copy and Copy + Rename can run. Nothing was changed.",
            location(&folder)
        ),
        PlainError::NewerLocalEdits(folder) => format!(
            "This computer has newer decisions for {} than its .turbocull.db; choose which ones go with the photos. Nothing was changed.",
            location(&folder)
        ),
        PlainError::UnpublishedLocalEdits(folder) => format!(
            "This computer has decisions for {} that its .turbocull.db does not have yet. Open the folder for culling to merge them first; nothing was changed.",
            location(&folder)
        ),
        PlainError::FolderNotWritable(folder) => format!(
            "{} cannot hold a .turbocull.db, so the decisions cannot travel; nothing was changed.",
            location(&folder)
        ),
        PlainError::DatabaseOverlap(names) => format!(
            "The target folder's .turbocull.db already has decisions for {} of these photos: {}. Nothing was changed.",
            names.len(),
            turbocull_egui::summaries::list_names(&names)
        ),
        PlainError::Collisions(list) => format!(
            "{} photo(s) have names that are already taken in the target folder. Nothing was changed.",
            list.len()
        ),
        PlainError::DecisionTies(list) => format!(
            "{} photo(s) already have a different decision in the target folder, saved at the same time. Nothing was changed.",
            list.len()
        ),
        PlainError::Folder(FolderSessionError::Lock(
            turbocull_egui::platform::folder_lock::FolderLockError::AlreadyOwned,
        )) => "One of the folders is open in this window, another job or another TurboCull; close it there first.".into(),
        PlainError::Folder(error) => DesktopApp::folder_error(error),
    }
}

/// The final report: a message, and an error when the job stopped early.
pub(super) fn report_text(report: PlainReport, took: &str) -> (Option<String>, Option<String>) {
    let [done, name, lower, kept_word] = done_words(report.kind);
    let kept = format!(
        "{} of {} files are {kept_word} and kept",
        report.files_published, report.files_total
    );
    let renaming = report.kind == TransferKind::Rename;
    let restored = format!(
        "{} file(s) have their old names again",
        report.names_restored
    );
    let mut error = report.failed.map(|error| {
        let after = if renaming && report.rolled_back {
            restored.clone()
        } else {
            kept.clone()
        };
        format!("The {lower} stopped: {} {after}.", plain_error(error))
    });
    let mut message = if renaming && report.rolled_back && error.is_none() {
        if report.cancelled {
            format!("Rename cancelled; {restored}.")
        } else {
            format!("Rolled back: {restored}.")
        }
    } else if report.rolled_back {
        let mut text = format!(
            "Rolled back: {} temporary file(s) removed",
            report.temporaries_removed
        );
        if report.files_returned > 0 {
            text.push_str(&format!(
                "; {} file(s) moved back to the source folder",
                report.files_returned
            ));
        }
        if report.files_published > 0 {
            text.push_str(&format!("; {kept} from before the interruption"));
        }
        text + "."
    } else if report.cancelled {
        format!("{name} cancelled; {kept}.")
    } else if error.is_none() {
        format!(
            "{done} {} photo(s), {} file(s){took}.",
            report.photos, report.files_published
        )
    } else {
        String::new()
    };
    if !report.skipped.is_empty() {
        message.push_str(&format!(
            " {} photo(s) were skipped because their names are taken: {}.",
            report.skipped.len(),
            turbocull_egui::summaries::list_names(&report.skipped)
        ));
    }
    if !report.left_in_place.is_empty() {
        message.push_str(&format!(
            " {} other file(s) stayed in the source folder: {}.",
            report.left_in_place.len(),
            turbocull_egui::summaries::list_names(&report.left_in_place)
        ));
    }
    if report.photos_merged > 0 {
        message.push_str(&format!(
            " Decisions of {} photo(s) went to the target folder's .turbocull.db.",
            report.photos_merged
        ));
    }
    if report.journal_kept {
        let text = "It could not end cleanly; the next start offers Finish and Roll Back.";
        error = Some(error.map_or_else(|| text.to_owned(), |error| format!("{error} {text}")));
    }
    let message = message.trim().to_owned();
    ((!message.is_empty()).then_some(message), error)
}
