//! Plain Rename in the source folder (PLF-05, PLF-06, PLF-16), in two steps as in the culling
//! rename: a file whose new name is no old name in the job takes it at once; the others
//! (swaps, chains, letter-case changes) first go to a job-owned temporary name. A cancel or
//! failure before every file left its old name puts all names back. With a `.turbocull.db`,
//! the rows take the new names once every file has its own (PLF-08, `rename_rows`). Finish
//! completes an interrupted rename; Roll Back puts every old name back, rows first.

use super::rename_rows::{self, RenameRows};
use super::*;

/// Files journalled per transaction while they leave their old names. An unjournalled file
/// is found by its name: a job-owned temporary name, or a new name no file held.
const JOURNAL_BATCH: usize = 64;
/// Roll Back put every new name back to its temporary name, so old names are free again.
const STAGE_RETURNED: &str = "returned_to_temporary";

pub(super) fn run(
    folders: &PlainFolders,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    rows: Option<&mut RenameRows>,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
    report: &mut PlainReport,
) {
    let left = leave_old_names(
        &folders.source,
        store,
        plan,
        &HashSet::new(),
        cancellation,
        on_progress,
    );
    let outcome = match left {
        Ok(()) => take_new_names(&folders.source, store, plan, report)
            .map_err(PlainError::from)
            .and_then(|()| rows_forward(rows, store, plan, &folders.source, cancellation)),
        Err(error) => {
            match error {
                FolderSessionError::Provider(ProviderError::Cancelled) => report.cancelled = true,
                error => report.failed = Some(error.into()),
            }
            restore_old_names(&folders.source, store, plan, report).map_err(PlainError::from)
        }
    };
    end(outcome, store, &plan.operation_id, report);
}

fn rows_forward(
    rows: Option<&mut RenameRows>,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    folder: &FolderLock,
    cancellation: &CancellationToken,
) -> Result<(), PlainError> {
    rows.map_or(Ok(()), |rows| {
        rows.forward(store, plan, folder, cancellation)
    })
}

/// Completes an interrupted rename. After a started Roll Back it continues the Roll Back,
/// because some old names may already be back.
pub(super) fn finish(
    mut store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    lock_directory: &Path,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<PlainReport, PlainError> {
    let folders = lock_source(Path::new(&record.source), lock_directory)?;
    let id = record.id.as_str();
    let mut report = PlainReport::of(plan);
    let mut rows = RenameRows::for_job(&store, id, &folders)?;
    let outcome =
        if !store.members(id, STAGE_RETURNED)?.is_empty() || rename_rows::returning(&store, id)? {
            restore(
                &folders.source,
                &mut store,
                plan,
                rows.as_mut(),
                &mut report,
            )
        } else {
            let recorded = store.members(id, STAGE_FILE_TO_TEMPORARY)?;
            leave_old_names(
                &folders.source,
                &mut store,
                plan,
                &recorded,
                cancellation,
                on_progress,
            )
            .and_then(|()| take_new_names(&folders.source, &mut store, plan, &mut report))
            .map_err(PlainError::from)
            .and_then(|()| {
                rows_forward(
                    rows.as_mut(),
                    &mut store,
                    plan,
                    &folders.source,
                    cancellation,
                )
            })
        };
    end(outcome, &mut store, id, &mut report);
    close(rows, &mut report);
    Ok(report)
}

/// Puts every old name of an interrupted rename back.
pub(super) fn roll_back(
    mut store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    lock_directory: &Path,
) -> Result<PlainReport, PlainError> {
    let folders = lock_source(Path::new(&record.source), lock_directory)?;
    let mut report = PlainReport::of(plan);
    let mut rows = RenameRows::for_job(&store, &record.id, &folders)?;
    let outcome = restore(
        &folders.source,
        &mut store,
        plan,
        rows.as_mut(),
        &mut report,
    );
    end(outcome, &mut store, &record.id, &mut report);
    close(rows, &mut report);
    Ok(report)
}

/// The rows take their old names first; a failure there keeps every file at its new name.
fn restore(
    folder: &FolderLock,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    rows: Option<&mut RenameRows>,
    report: &mut PlainReport,
) -> Result<(), PlainError> {
    if let Some(rows) = rows {
        rows.restore(store, plan)?;
    }
    restore_old_names(folder, store, plan, report).map_err(PlainError::from)
}

/// Closes the folder database; a failed close is reported and keeps nothing else from ending.
pub(super) fn close(rows: Option<RenameRows>, report: &mut PlainReport) {
    if let Some(Err(error)) = rows.map(RenameRows::close) {
        report.failed.get_or_insert(error);
    }
}

/// Removes the journal after a clean end; otherwise keeps it for the next start.
fn end(
    outcome: Result<(), PlainError>,
    store: &mut PlainJournal,
    id: &str,
    report: &mut PlainReport,
) {
    match outcome {
        Ok(()) => report.journal_kept = store.remove(id).is_err(),
        Err(error) => {
            report.journal_kept = true;
            match error {
                PlainError::Folder(FolderSessionError::Provider(ProviderError::Cancelled)) => {
                    report.cancelled = true;
                }
                error => {
                    report.failed.get_or_insert(error);
                }
            }
        }
    }
}

fn missing(file: &PlannedFile) -> FolderSessionError {
    FolderSessionError::Transfer(TransferError::SourceChanged(file.source_name.clone()))
}

/// Takes every member not in `recorded` off its old name: straight to its new name when it
/// is [`PlannedFile::direct`], else to its temporary name. A member already there is adopted.
fn leave_old_names(
    folder: &FolderLock,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    recorded: &HashSet<u32>,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<(), FolderSessionError> {
    let id = plan.operation_id.as_str();
    let directory = folder.folder();
    let mut progress = TransferProgress {
        files_total: plan.file_count(),
        files_done: recorded.len(),
        ..TransferProgress::default()
    };
    on_progress(progress);
    let mut unrecorded = Vec::new();
    let result = (|| {
        for (member, file) in members(plan) {
            if recorded.contains(&member) {
                continue;
            }
            if cancellation.is_cancelled() {
                return Err(FolderSessionError::Provider(ProviderError::Cancelled));
            }
            cancellation.wait_while_paused();
            let target = if file.direct {
                &file.destination_name
            } else {
                &file.staged_name
            };
            if regular_file(directory, &file.source_name)?.is_some() {
                folder.verify_identity().map_err(FolderSessionError::Lock)?;
                publish_no_replace(&directory.join(&file.source_name), directory, target)?;
                fault::reached(fault::PLAIN_RENAMED);
            } else if regular_file(directory, target)?.is_none() {
                return Err(missing(file));
            }
            unrecorded.push(member);
            if unrecorded.len() >= JOURNAL_BATCH {
                store
                    .record(id, &unrecorded, STAGE_FILE_TO_TEMPORARY)
                    .map_err(FolderSessionError::Database)?;
                unrecorded.clear();
            }
            progress.files_done += 1;
            on_progress(progress);
        }
        Ok(())
    })();
    let recorded = store
        .record(id, &unrecorded, STAGE_FILE_TO_TEMPORARY)
        .map_err(FolderSessionError::Database);
    let synced = sync_folder(directory);
    result.and(recorded).and(synced)
}

/// Every member left its old name: each temporary name becomes its new name. A member
/// already at its new name with the planned size is adopted. A member that cannot be
/// placed stays at its temporary name and fails the job.
fn take_new_names(
    folder: &FolderLock,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    report: &mut PlainReport,
) -> Result<(), FolderSessionError> {
    let id = plan.operation_id.as_str();
    let directory = folder.folder();
    let published = store
        .members(id, STAGE_FILE_PUBLISHED)
        .map_err(FolderSessionError::Database)?;
    let mut placed = Vec::new();
    let mut failure = None;
    for (member, file) in members(plan) {
        if file.direct || published.contains(&member) {
            continue;
        }
        let step = (|| {
            if regular_file(directory, &file.staged_name)?.is_some() {
                folder.verify_identity().map_err(FolderSessionError::Lock)?;
                publish_no_replace(
                    &directory.join(&file.staged_name),
                    directory,
                    &file.destination_name,
                )?;
                fault::reached(fault::PLAIN_RENAME_FINAL);
                Ok(())
            } else if regular_file(directory, &file.destination_name)?
                .is_some_and(|found| found.len() == file.size)
            {
                Ok(())
            } else {
                Err(missing(file))
            }
        })();
        match step {
            Ok(()) => placed.push(member),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    store
        .record(id, &placed, STAGE_FILE_PUBLISHED)
        .map_err(FolderSessionError::Database)?;
    sync_folder(directory)?;
    let direct = members(plan).filter(|(_, file)| file.direct).count();
    report.files_published = direct + published.len() + placed.len();
    failure.map_or(Ok(()), Err)
}

/// Puts every old name back. When every member had left its old name, some new names may
/// hold files, so each new name first goes back to its temporary name; the journal records
/// that before any old name is restored. A file that cannot go back stays where it is and
/// fails the Roll Back; the others are still restored.
fn restore_old_names(
    folder: &FolderLock,
    store: &mut PlainJournal,
    plan: &TransferPlan,
    report: &mut PlainReport,
) -> Result<(), FolderSessionError> {
    let id = plan.operation_id.as_str();
    let directory = folder.folder();
    let database = FolderSessionError::Database;
    report.rolled_back = true;
    let left = store
        .members(id, STAGE_FILE_TO_TEMPORARY)
        .map_err(database)?;
    let returned = store.members(id, STAGE_RETURNED).map_err(database)?;
    if left.len() == plan.file_count() && returned.is_empty() {
        for (_, file) in members(plan) {
            if file.direct || regular_file(directory, &file.staged_name)?.is_some() {
                continue;
            }
            match regular_file(directory, &file.destination_name)? {
                Some(found) if found.len() == file.size => {
                    folder.verify_identity().map_err(FolderSessionError::Lock)?;
                    publish_no_replace(
                        &directory.join(&file.destination_name),
                        directory,
                        &file.staged_name,
                    )?;
                }
                _ => return Err(missing(file)),
            }
        }
        sync_folder(directory)?;
        let all: Vec<u32> = members(plan).map(|(member, _)| member).collect();
        store.record(id, &all, STAGE_RETURNED).map_err(database)?;
    }
    let mut failure = None;
    for (_, file) in members(plan) {
        let from = if file.direct {
            &file.destination_name
        } else {
            &file.staged_name
        };
        let step = (|| {
            let Some(found) = regular_file(directory, from)? else {
                return Ok(());
            };
            if file.direct && found.len() != file.size {
                return Err(missing(file));
            }
            folder.verify_identity().map_err(FolderSessionError::Lock)?;
            publish_no_replace(&directory.join(from), directory, &file.source_name)?;
            report.names_restored += 1;
            Ok(())
        })();
        if let Err(error) = step {
            failure.get_or_insert(error);
        }
    }
    sync_folder(directory)?;
    report.files_published = 0;
    failure.map_or(Ok(()), Err)
}
