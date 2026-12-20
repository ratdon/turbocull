// Summary and error formatting functions - extracted from main.rs during modularization

use crate::platform::FolderSessionError;
use crate::platform::folder_lock::FolderLockError;
use crate::platform::transfer::{
    FolderTransfer, RoutedTransferReport, SourceDatabase, TransferReport,
};
use crate::types::JobOutcome;
use turbocull_core::db::CleanupBlock;
use turbocull_core::export::{ExportError, MAX_MAX_EDGE, MIN_MAX_EDGE};
use turbocull_core::naming::{NAME_TIMEZONE_HINT, NamingError, PLACEHOLDERS};
use turbocull_core::review::SortField;
use turbocull_core::transfer::{TransferError, TransferKind};

pub use crate::types::list_names;

mod xmp;
pub use xmp::{xmp_export_summary, xmp_import_summary, xmp_purge_summary, xmp_rebuild_summary};

/// Converts a `FolderSessionError` to a user-friendly string.
pub fn folder_error(error: FolderSessionError) -> String {
    match error {
        FolderSessionError::LocalStorageUnavailable => {
            "Cannot locate a user-local lock directory.".into()
        }
        FolderSessionError::Lock(FolderLockError::AlreadyOwned) => {
            "Another instance is working on the same directory.".into()
        }
        FolderSessionError::Lock(FolderLockError::IdentityUnavailable) => {
            "Cannot verify this folder's identity.".into()
        }
        FolderSessionError::Lock(FolderLockError::IdentityChanged) => {
            "Folder identity changed while opening; reopen the folder.".into()
        }
        FolderSessionError::Lock(FolderLockError::Io(error)) => {
            format!("Cannot open folder: {error}")
        }
        FolderSessionError::StateIo(error) => {
            format!("Cannot access local folder state: {error}")
        }
        FolderSessionError::InvalidLocalStatePath => {
            "Local folder state is not a regular database file; nothing was replaced.".into()
        }
        FolderSessionError::InvalidPortableStatePath => {
            "Folder database is not a regular database file; nothing was replaced.".into()
        }
        FolderSessionError::DatabaseAlreadyOpen => {
            "This folder's database is already open in this instance.".into()
        }
        FolderSessionError::DatabaseNotOpen => "This folder's database is not open.".into(),
        FolderSessionError::EarlierFolderState(earlier) => earlier_state_text(&earlier),
        FolderSessionError::EarlierStateNameTaken => {
            "The earlier folder's saved decisions could not be kept aside: another copy already uses that name. Nothing was changed.".into()
        }
        FolderSessionError::EarlierStateInUse => {
            "The earlier folder's saved decisions are in use by another window or instance; nothing was changed.".into()
        }
        FolderSessionError::LocalStateInUse => {
            "This folder's saved decisions are still in use; nothing was deleted. Try again when background work has finished.".into()
        }
        FolderSessionError::UnpublishedLocalCopy(local) => unpublished_local_copy_text(&local),
        FolderSessionError::DestinationUnpublishedLocalCopy(local) => {
            destination_unpublished_text(&local)
        }
        FolderSessionError::FolderDatabaseUnrecognized(error) => {
            unrecognized_folder_database_text(&error)
        }
        FolderSessionError::DirectMode => {
            "Decisions are saved directly in this folder's .turbocull.db; there is nothing to sync.".into()
        }
        FolderSessionError::PortableDatabaseBusy => {
            "Another instance is using this folder's database; try again when it finishes.".into()
        }
        FolderSessionError::PortableStateChanged => {
            "This folder's database changed while TurboCull read it; try Sync Now again.".into()
        }
        FolderSessionError::PortableIdentityUncertain => {
            "Cannot confirm this folder's database identity; nothing was changed.".into()
        }
        FolderSessionError::ReadOnlySource => {
            format!("{}.", crate::constants::READ_ONLY_FOLDER)
        }
        FolderSessionError::DestinationReadOnly => {
            format!("{}.", crate::constants::READ_ONLY_TARGETS)
        }
        FolderSessionError::SameFolder => {
            "Choose a destination folder that is not the open folder.".into()
        }
        FolderSessionError::NotAFolder(path) => {
            format!("{} is not an existing plain folder.", path.display())
        }
        FolderSessionError::NoMatchingPhotos => {
            "No photo present in this folder matches the folder database.".into()
        }
        FolderSessionError::MultiplePhotoCandidates(path) => format!(
            "{path} has several saved identity candidates. Review this photo individually, then try Apply to all again. Nothing was changed."
        ),
        FolderSessionError::RetainedSessionChanged => {
            "A local decision copy changed after it was listed; nothing was deleted.".into()
        }
        FolderSessionError::InterruptedOperations(count) => format!(
            "{count} interrupted operation(s) need folder changes to be resolved."
        ),
        FolderSessionError::DestinationUnavailable(path) => format!(
            "{} became unavailable; the job waits for your choice.",
            path.display()
        ),
        FolderSessionError::SyncCancelled => "Sync was cancelled.".into(),
        FolderSessionError::DestinationStateFromOtherFolder(folders) => other_folder_text(&folders),
        FolderSessionError::Transfer(error) => transfer_error(error),
        FolderSessionError::CollisionChoices(_) => {
            "Some destination names are taken; choose what to do with each.".into()
        }
        FolderSessionError::DecisionChoices(ties) => decision_question_text(ties.len()),
        FolderSessionError::Export(error) => export_error(error),
        FolderSessionError::ExportTarget(path) => {
            format!("{} is not an existing plain folder.", path.display())
        }
        FolderSessionError::Provider(
            turbocull_core::filesystem::ProviderError::Cancelled,
        ) => "Operation was cancelled.".into(),
        FolderSessionError::Provider(error) => format!("Source read error: {error:?}"),
        FolderSessionError::Database(error) => format!("Database error: {error:?}"),
        FolderSessionError::Preview(turbocull_core::preview::PreviewError::DecoderUnavailable) => {
            crate::constants::HEIF_DECODER_UNAVAILABLE.into()
        }
        FolderSessionError::Preview(turbocull_core::preview::PreviewError::Undecodable(
            message,
        )) => format!("HEIF could not be decoded: {message}"),
        FolderSessionError::Preview(turbocull_core::preview::PreviewError::Unavailable) => {
            crate::constants::NO_EMBEDDED_PREVIEW.into()
        }
        FolderSessionError::Preview(error) => {
            format!("Embedded preview unavailable: {error:?}")
        }
        FolderSessionError::FolderDriveUnavailable(reason) => drive_unavailable_text(&reason),
        FolderSessionError::DatabaseNotResponding(wait) => not_responding_text(wait),
        FolderSessionError::DatabaseWorkerOpen(reason) => worker_open_text(&reason),
    }
}

/// The database worker could not open the folder database (plan B5f-4).
pub fn worker_open_text(reason: &str) -> String {
    format!("the folder database could not be opened ({reason}). Nothing was changed; try again")
}

/// A state read the database worker did not answer in time (plan B5b).
pub fn not_responding_text(wait: std::time::Duration) -> String {
    format!(
        "the folder database did not answer within {} s (the drive may be asleep or busy). Nothing was changed; try again",
        wait.as_secs_f32()
    )
}

/// Hover text of the folder bar's "Drive not responding" note (plan B5d).
pub fn drive_not_responding_text(waited: std::time::Duration) -> String {
    format!(
        "{}: the folder database has not answered for {} s (the drive may be asleep, busy or disconnected). The window stays usable; the shown photos and decisions stay as they are until it answers. Folder close waits for the drive.",
        crate::constants::DRIVE_NOT_RESPONDING,
        waited.as_secs()
    )
}

/// A folder database that could not be reopened after an idle close (design 14.0 item 9).
pub fn drive_unavailable_text(reason: &str) -> String {
    format!(
        "{} ({reason}). Nothing was saved. Decisions saved before are kept in the folder. Reconnect the drive, then press Retry in the folder bar.",
        crate::constants::FOLDER_DRIVE_UNAVAILABLE
    )
}

/// Rating and Keep state of a whole group, for its header.
pub use crate::types::group_state_text;

/// Converts an `ExportError` to a user-friendly string.
pub fn export_error(error: ExportError) -> String {
    match error {
        ExportError::Empty => {
            "The source folder has no supported photos (RAW, JPEG or HEIF) to convert.".into()
        }
        ExportError::InvalidSettings => format!(
            "Size must be {MIN_MAX_EDGE}-{MAX_MAX_EDGE} pixels or 1-100 percent, and quality 1-100."
        ),
        ExportError::Naming(error) => naming_error(error),
        ExportError::Collision(names) => format!(
            "The target already has {}. Nothing was converted; choose Skip, Keep both, or another folder/name.",
            list_names(&names)
        ),
    }
}

/// Converts a `NamingError` to a user-friendly string.
pub fn naming_error(error: NamingError) -> String {
    match error {
        NamingError::Empty => "Enter a name template.".into(),
        NamingError::UnknownPlaceholder(token) => {
            format!("Unknown placeholder {{{token}}}. Use {PLACEHOLDERS}.")
        }
        NamingError::UnclosedPlaceholder => "A placeholder is missing its closing }.".into(),
        NamingError::InvalidDateFormat(format) => format!(
            "\"{format}\" is not a date/time format. Use yyyy yy MM dd HH mm ss with separators, e.g. {{date:dd-MM-yyyy}}."
        ),
        NamingError::MissingField { field, photo } => {
            format!("{photo} has no {field}; choose a template without it.")
        }
        NamingError::InvalidName(name) => format!(
            "{name} is not a valid file name on every desktop system (reserved name, bad character, or trailing dot/space)."
        ),
        NamingError::InvalidOffset(value) => {
            format!("{value} is not a UTC offset; use +HH:MM or -HH:MM between -14:00 and +14:00.")
        }
        NamingError::UnknownTimeZone(value) => {
            format!("{value} is not a UTC offset or a timezone name; use {NAME_TIMEZONE_HINT}.")
        }
        NamingError::AmbiguousLocalTime {
            zone,
            time,
            first,
            second,
        } => format!(
            "{time} happens twice in {zone} ({first} and {second}), so it cannot be converted without being told which; enter an explicit +HH:MM or -HH:MM offset for from."
        ),
        NamingError::NonexistentLocalTime { zone, time } => format!(
            "{time} never happens in {zone}, because the clocks go forward there; enter an explicit +HH:MM or -HH:MM offset for from."
        ),
    }
}

/// Converts a `TransferError` to a user-friendly string.
pub fn transfer_error(error: TransferError) -> String {
    match error {
        TransferError::EmptySelection => "No photos are selected.".into(),
        TransferError::InvalidOperationId | TransferError::InvalidPlan => {
            "The operation journal is invalid; no further files were changed.".into()
        }
        TransferError::NotRootArw(name) => {
            format!("{name} is not a supported photo directly in this folder.")
        }
        TransferError::DuplicateSelection(name) => format!("{name} is selected twice."),
        TransferError::SourceMissing(name) => {
            format!("{name} is no longer in the source folder; scan again.")
        }
        TransferError::SourceChanged(name) => {
            format!("{name} changed since it was scanned; scan again first.")
        }
        TransferError::AmbiguousCompanion(name) => format!(
            "Cannot tell which photo owns the companion files of {name}; nothing was changed."
        ),
        TransferError::Collision(names) => format!(
            "The destination already has {}. Choose Ask, Skip, Keep both or Replace, or another name/folder. Replace takes over only a plain file with exactly that name and no unresolved TurboCull state.",
            list_names(&names)
        ),
        TransferError::NeedsChoice(list) => collision_question_text(list.len()),
        TransferError::ReplaceUnsupported => {
            "Replace is available for copy and move only; choose another collision option to rename.".into()
        }
        TransferError::DestinationChanged(name) => format!(
            "{name} changed in the destination after planning, so it was not replaced; nothing further was changed."
        ),
        TransferError::Naming(error) => naming_error(error),
        TransferError::InvalidExtension(text) => format!(
            "\"{text}\" is not a supported photo extension (for example arw, dng, jpg, jpeg, heic); nothing was changed."
        ),
    }
}

/// Why a copy or move asks before starting separate state in its destination folders.
pub fn other_folder_text(folders: &[std::path::PathBuf]) -> String {
    format!(
        "This computer still holds TurboCull state for an earlier folder at {}. That folder was deleted or replaced, so the state does not belong to the folder there now. Nothing was changed.",
        list_names(
            &folders
                .iter()
                .map(|folder| folder.display().to_string())
                .collect::<Vec<_>>()
        )
    )
}

/// What the open-folder question says about an earlier folder's saved state.
pub fn earlier_state_text(earlier: &crate::platform::EarlierState) -> String {
    format!(
        "This computer holds saved decisions for an earlier folder at {} ({} of {} photo(s) decided{}). That folder was deleted or replaced, so they do not belong to the folder there now. Nothing was changed.",
        earlier.folder,
        earlier.decided_photos,
        earlier.photos,
        if earlier.pending_sync {
            "; some were never written to its .turbocull.db"
        } else {
            ""
        },
    )
}

/// Saved local decisions of this same folder that its `.turbocull.db` does not hold yet.
pub fn unpublished_local_copy_text(local: &crate::platform::EarlierState) -> String {
    format!(
        "This computer holds decisions for {} ({} of {} photo(s) decided) that are not in its .turbocull.db yet. Nothing was changed.",
        local.folder, local.decided_photos, local.photos,
    )
}

/// A copy/move destination with unpublished local decisions of that same folder.
pub fn destination_unpublished_text(local: &crate::platform::EarlierState) -> String {
    format!(
        "{} Open that folder and choose Merge Into Folder, then copy or move again.",
        unpublished_local_copy_text(local)
    )
}

/// The folder's `.turbocull.db` is not a database this version made (design Section 14.0
/// item 3; owner decision 2026-10-21: only current versions are supported).
pub fn unrecognized_folder_database_text(error: &turbocull_core::db::DatabaseError) -> String {
    format!(
        "This folder's .turbocull.db was not made by this version of TurboCull ({error:?}); it was left unchanged. Move that file out of the folder to open the folder."
    )
}

/// Collision question text.
pub fn collision_question_text(count: usize) -> String {
    format!(
        "{count} photo(s) would take names that already exist. Nothing has been changed; choose what to do with each."
    )
}

pub fn decision_question_text(count: usize) -> String {
    format!(
        "{count} photo(s) already have a different decision at the destination, saved at the same time. Nothing has been changed; choose which decision to keep."
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::conversion_summary;
    use crate::platform::export::ExportReport;
    use std::path::PathBuf;

    #[test]
    fn conversion_summary_shows_drive_paths_without_the_verbatim_prefix() {
        let report = ExportReport {
            written: vec!["jpeg/photo.jpg".into()],
            folders: vec![PathBuf::from(r"\\?\D:\photos\jpeg")],
            ..ExportReport::default()
        };
        let (summary, _) = conversion_summary(report);
        assert_eq!(
            summary,
            r"Converted 1 photo(s) to JPEG in D:\photos\jpeg. Originals were not changed."
        );
    }
}

/// Conversion summary.
pub fn conversion_summary(
    report: crate::platform::export::ExportReport,
) -> (String, Option<String>) {
    let folders: Vec<String> = report
        .folders
        .iter()
        .map(|folder| {
            use std::path::{Component, Prefix};

            match folder.components().next() {
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) =>
                {
                    crate::platform::locations::plain_path(folder)
                        .display()
                        .to_string()
                }
                _ => folder.display().to_string(),
            }
        })
        .collect();
    let mut message = format!("Converted {} photo(s) to JPEG", report.written.len());
    if !folders.is_empty() {
        message.push_str(&format!(" in {}", list_names(&folders)));
    }
    message.push_str(". Originals were not changed.");
    if !report.skipped.is_empty() {
        message.push_str(&format!(
            " Skipped (name already present): {}.",
            list_names(&report.skipped)
        ));
    }
    if !report.replaced.is_empty() {
        message.push_str(&format!(
            " Overwrote existing: {}.",
            list_names(&report.replaced)
        ));
    }
    if !report.copied_unchanged.is_empty() {
        message.push_str(&format!(
            " Already compliant, copied unchanged: {}.",
            list_names(&report.copied_unchanged)
        ));
    }
    if !report.assumed_srgb.is_empty() {
        message.push_str(&format!(
            " Assumed sRGB (no colour profile or tag): {}.",
            list_names(&report.assumed_srgb)
        ));
    }
    let caveats = [
        (&report.hdr_unmapped, crate::constants::HDR_UNMAPPED_WARNING),
        (
            &report.colour_unverified,
            "Colour unverified (not sRGB, no profile; converted as sRGB)",
        ),
        (
            &report.orientation_ignored,
            "Orientation tag not valid (converted unrotated)",
        ),
    ];
    for (names, text) in caveats.into_iter().filter(|(names, _)| !names.is_empty()) {
        message.push_str(&format!(" {text}: {}.", list_names(names)));
    }
    if !report.companions.is_empty() {
        message.push_str(&format!(
            " Not converted, JPEG or HEIF of a RAW with the same name: {}.",
            list_names(&report.companions)
        ));
    }
    if !report.rendered_kept.is_empty() {
        message.push_str(&format!(
            " This folder has RAW files, so its JPEG and HEIF files were not converted again; copy them if you need them: {}.",
            list_names(&report.rendered_kept)
        ));
    }
    let mut problems = Vec::new();
    if report.cancelled {
        problems.push("Cancelled; finished JPEGs were kept.".to_owned());
    }
    if !report.fallback.is_empty() {
        problems.push(format!(
            "No capture metadata for the name template, so the source name was kept (folder {}): {}.",
            turbocull_core::export::FALLBACK_LEAF,
            list_names(&report.fallback)
        ));
    }
    if !report.failed.is_empty() {
        let failed: Vec<String> = report
            .failed
            .iter()
            .map(|(name, reason)| format!("{name} ({reason})"))
            .collect();
        problems.push(format!("No JPEG for {}.", list_names(&failed)));
    }
    (message, (!problems.is_empty()).then(|| problems.join(" ")))
}

/// Job summary.
pub fn job_summary(outcome: JobOutcome) -> (Option<String>, Option<String>) {
    let (message, mut problems) = match outcome {
        JobOutcome::RecoverIdentities(report) => {
            let message = format!(
                "Resolved {} of {} photo identity conflict(s). Previous decisions were archived. Photo files were not changed.",
                report.resolved, report.total
            );
            let problems = report.stopped.map(|(path, error)| format!(
                "Stopped at {path}: {} Completed choices stay saved; remaining conflicts are still pending. Scan again if file evidence changed.",
                folder_error(error)
            )).into_iter().collect();
            (message, problems)
        }
        JobOutcome::Transfer {
            destination,
            kind,
            report,
        } => transfer_summary(&destination, kind, *report),
        JobOutcome::Rename(report) if report.cancelled => (
            "Rename cancelled; every file kept its name and decision.".to_owned(),
            report.problems,
        ),
        JobOutcome::Rename(report) => {
            let mut message = format!("Renamed {} photo(s)", report.renamed.len());
            if let Some((old, new)) = report.renamed.first() {
                message.push_str(&format!(" (for example {old} to {new})"));
            }
            message.push_str("; their decisions moved with them.");
            if !report.skipped.is_empty() {
                message.push_str(&format!(
                    " Skipped (name already present): {}.",
                    list_names(&report.skipped)
                ));
            }
            (message, report.problems)
        }
        JobOutcome::XmpExport(report) => xmp_export_summary(report),
        JobOutcome::XmpPurge(report) => xmp_purge_summary(report),
        JobOutcome::XmpImport(report) => xmp_import_summary(report),
        JobOutcome::XmpRebuild(report) => xmp_rebuild_summary(report),
        JobOutcome::Rotate(outcome) => (rotate_summary(outcome), Vec::new()),
    };
    problems.retain(|problem| !problem.is_empty());
    (
        Some(message),
        (!problems.is_empty()).then(|| problems.join(" ")),
    )
}

/// Transfer summary.
pub fn transfer_summary(
    destination: &std::path::Path,
    kind: TransferKind,
    routed: RoutedTransferReport,
) -> (String, Vec<String>) {
    let verb = if kind == TransferKind::Move {
        "Moved"
    } else {
        "Copied"
    };
    let folder_count = routed.folders.len();
    let mut report = TransferReport::default();
    let mut folders = Vec::new();
    let mut published = Vec::new();
    let mut unpublished = Vec::new();
    let mut in_folder = 0;
    for FolderTransfer {
        folder,
        report: part,
    } in routed.folders
    {
        in_folder += usize::from(part.decisions_in_folder);
        report.transferred.extend(part.transferred);
        report.skipped.extend(part.skipped);
        report.incomplete.extend(part.incomplete);
        report.replaced.extend(part.replaced);
        report.sources_removed.extend(part.sources_removed);
        report.sources_kept.extend(part.sources_kept);
        report.moved_natively += part.moved_natively;
        if let Some(stopped) = part.stopped {
            report.stopped.get_or_insert(stopped);
        }
        match part.destination_sync {
            Some(Ok(status)) => published.push(status.last_published_generation),
            Some(Err(error)) => unpublished.push((folder.clone(), error)),
            None => {}
        }
        folders.push(folder);
    }
    let done = if kind == TransferKind::Move {
        report.sources_removed.len()
    } else {
        report.transferred.len()
    };
    let place = match folders.as_slice() {
        [folder] => folder.display().to_string(),
        _ => format!(
            "{folder_count} folders under {} ({})",
            destination.display(),
            list_names(
                &folders
                    .iter()
                    .map(|folder| folder
                        .file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned()))
                    .collect::<Vec<_>>()
            )
        ),
    };
    let mut message = format!("{verb} {done} photo(s) with their decisions to {place}.");
    if kind == TransferKind::Move && report.moved_natively != 0 {
        message.push_str(&format!(
            " {} file(s) were moved within the same volume without copying.",
            report.moved_natively
        ));
    }
    if !report.skipped.is_empty() {
        message.push_str(&format!(
            " Skipped (name already present): {}.",
            list_names(&report.skipped)
        ));
    }
    if !report.replaced.is_empty() {
        message.push_str(&format!(
            " Replaced the previous destination file(s): {}.",
            list_names(&report.replaced)
        ));
    }
    let mut problems = Vec::new();
    match in_folder {
        0 => {}
        1 if folder_count == 1 => {
            message.push_str(" Decisions saved in the destination folder's .turbocull.db.")
        }
        count => message.push_str(&format!(
            " Decisions saved in the .turbocull.db of {count} destination folder(s)."
        )),
    }
    match published.as_slice() {
        [] => {}
        [generation] if folder_count == 1 => message.push_str(&format!(
            " Destination portable database published (generation {generation})."
        )),
        _ => message.push_str(&format!(
            " Portable databases published in {} folder(s).",
            published.len()
        )),
    }
    for (folder, error) in unpublished {
        problems.push(format!(
            "Destination portable database not published in {}: {} Open that folder and Sync Now.",
            folder.display(),
            folder_error(error)
        ));
    }
    if let Some(error) = report.stopped {
        problems.push(match error {
            FolderSessionError::Provider(turbocull_core::filesystem::ProviderError::Cancelled) => {
                "Cancelled.".to_owned()
            }
            error => format!("Stopped: {}", folder_error(error)),
        });
    }
    if let Some((folder, error)) = routed.failed {
        problems.push(format!(
            "Stopped at {}: {} Nothing was changed there.",
            folder.display(),
            folder_error(error)
        ));
    }
    if !routed.not_started.is_empty() {
        problems.push(format!(
            "Not started after that: {}.",
            list_names(
                &routed
                    .not_started
                    .iter()
                    .map(|folder| folder.display().to_string())
                    .collect::<Vec<_>>()
            )
        ));
    }
    if !report.incomplete.is_empty() {
        problems.push(format!(
            "Not transferred: {}.",
            list_names(&report.incomplete)
        ));
    }
    if kind == TransferKind::Move && !report.sources_kept.is_empty() {
        problems.push(format!(
            "Kept in the source folder with their decisions: {}.",
            list_names(&report.sources_kept)
        ));
    }
    match routed.source_database {
        Some(Ok(SourceDatabase::Removed)) => message.push_str(
            " The source folder holds no more decisions, so its database file was removed.",
        ),
        Some(Ok(SourceDatabase::Published(_))) => {
            message.push_str(" The source folder database no longer lists the moved photos.")
        }
        Some(Ok(SourceDatabase::InFolder { removed_at_close })) => {
            message.push_str(" The source folder database no longer lists the moved photos.");
            if removed_at_close {
                message.push_str(
                    " It holds no more decisions, so it is removed when the folder closes.",
                );
            }
        }
        Some(Err(error)) => problems.push(format!(
            "Source folder database not updated: {} It still lists the moved photos until Sync Now succeeds there.",
            folder_error(error)
        )),
        Some(Ok(SourceDatabase::Absent)) | None => {}
    }
    (message, problems)
}

/// Sort field label.
pub fn sort_label(field: SortField) -> &'static str {
    crate::types::sort_label(field)
}

/// Cleanup reason.
pub fn cleanup_reason(block: CleanupBlock) -> &'static str {
    match block {
        CleanupBlock::UnfinishedWork => {
            "an unfinished file operation or photo identity choice still needs them"
        }
        CleanupBlock::Conflicts => "sync conflicts still need a choice",
        CleanupBlock::NotPublished => {
            "the folder has no database with them yet (Sync Now publishes them)"
        }
        CleanupBlock::PortableDiffers => "the folder database does not match them yet",
        CleanupBlock::NoVerifiedPhoto => {
            "no photo present in the folder matches the folder database"
        }
        CleanupBlock::StillOpen => "another task was still using them",
    }
}

/// Formats a byte count in MiB.
pub fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// The status line for a Rotate command (design Section 13.5).
pub fn rotate_summary(outcome: crate::platform::rotate::RotateOutcome) -> String {
    match outcome {
        crate::platform::rotate::RotateOutcome::Saved => {
            "Rotated 90° clockwise and saved: the JPEG's coded image was turned losslessly; decisions are kept.".into()
        }
        crate::platform::rotate::RotateOutcome::DisplayOnly(reason) => {
            display_only_rotation(reason)
        }
    }
}

/// The status line for a turn shown on screen only.
pub fn display_only_rotation(reason: turbocull_core::rotation::DisplayOnlyReason) -> String {
    format!(
        "Rotated for display only ({}). The file is not changed; the turn ends when another photo is shown.",
        reason.message()
    )
}
