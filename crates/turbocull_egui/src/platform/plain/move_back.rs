//! Roll Back of a plain Move (PLF-16, OWN-2026-12-01): when the source folder still exists,
//! every file of the job goes back to its old name there, by one native rename on one volume,
//! else by a durable copy and then removal at the target. A check before any change refuses
//! the Roll Back, with nothing changed, when a file of the job is missing or another file
//! holds a name. When the source folder is gone, moved files stay at the target.

use super::*;

/// Marks a started move Roll Back, so Finish continues the Roll Back.
const STAGE_RETURNING: &str = "move_returning";

/// What the Roll Back does with one member.
enum Step {
    /// Move the target file back to its old name.
    Return,
    /// The source is in place; remove the job's equal copy at the target.
    RemoveCopy,
}

/// A started move Roll Back exists for this job.
pub(super) fn started(store: &PlainJournal, id: &str) -> Result<bool, DatabaseError> {
    Ok(!store.members(id, STAGE_RETURNING)?.is_empty())
}

/// Moves every file of an interrupted move back to the existing source folder; with
/// `databases`, its rows go back first ([`rows::Databases::take_back`]).
pub(super) fn roll_back(
    store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    folders: &PlainFolders,
    databases: Option<rows::Databases>,
) -> Result<PlainReport, PlainError> {
    rows::with_databases(databases, |databases| {
        return_all(store, record, plan, folders, databases)
    })
}

fn return_all(
    mut store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    folders: &PlainFolders,
    databases: Option<&mut rows::Databases>,
) -> Result<PlainReport, PlainError> {
    let (source, target) = (folders.source(), folders.destination());
    let published = files::Stages::read(&store, &record.id)?.published;
    let mut steps = Vec::new();
    for (member, file) in members(plan) {
        if let Some(step) = step(member, file, &published, source, target)? {
            steps.push((member, file, step));
        }
    }
    let all: Vec<u32> = members(plan).map(|(member, _)| member).collect();
    store.record(&record.id, &all, STAGE_RETURNING)?;
    if let Some(databases) = databases {
        databases.take_back(&store, &record.id, plan)?;
    }
    let mut removed = 0;
    for folder in [source, target] {
        removed += remove_temporaries(plan, folder)?;
    }
    let mut returned = 0;
    for (_, file, step) in steps {
        for lock in [&*folders.source, folders.target()] {
            lock.verify_identity().map_err(FolderSessionError::Lock)?;
        }
        match step {
            Step::Return => return_file(file, source, target)?,
            Step::RemoveCopy => {
                fs::remove_file(target.join(&file.destination_name)).map_err(io_error)?;
                sync_folder(target)?;
            }
        }
        returned += usize::from(matches!(step, Step::Return));
    }
    // Every file the job replaced gets its name back.
    replace::settle(plan, &HashSet::new(), target)?;
    store.remove(&record.id)?;
    Ok(PlainReport {
        rolled_back: true,
        temporaries_removed: removed,
        files_returned: returned,
        ..PlainReport::of(plan)
    })
}

/// The step for one member, from what is at its old and new name. `None`: nothing to do.
fn step(
    member: u32,
    file: &PlannedFile,
    published: &HashSet<u32>,
    source: &Path,
    target: &Path,
) -> Result<Option<Step>, PlainError> {
    let ours = published.contains(&member);
    if !ours && replace::pending(target, file)? {
        // The file at the new name is the one this file would replace.
        return Ok(None);
    }
    let at_source = regular_file(source, &file.source_name)?.is_some();
    let collision = || {
        PlainError::from(FolderSessionError::Transfer(TransferError::Collision(
            vec![file.source_name.clone()],
        )))
    };
    let Some(found) = regular_file(target, &file.destination_name)? else {
        return if ours && !at_source {
            Err(FolderSessionError::Transfer(TransferError::SourceChanged(
                file.source_name.clone(),
            ))
            .into())
        } else {
            Ok(None)
        };
    };
    let at_target = target.join(&file.destination_name);
    if at_source {
        if files::same_bytes(&source.join(&file.source_name), &at_target).map_err(io_error)? {
            Ok(Some(Step::RemoveCopy))
        } else {
            Err(collision())
        }
    } else if ours || found.len() == file.size {
        Ok(Some(Step::Return))
    } else {
        Err(collision())
    }
}

/// Moves one target file back to its old name without replacing anything.
fn return_file(file: &PlannedFile, source: &Path, target: &Path) -> Result<(), PlainError> {
    let from = target.join(&file.destination_name);
    if !fault::other_volume() {
        match publish_no_replace(&from, source, &file.source_name) {
            Ok(()) => {
                sync_folder(source)?;
                sync_folder(target)?;
                fault::reached(fault::PLAIN_RETURNED);
                return Ok(());
            }
            Err(FolderSessionError::StateIo(error))
                if error.kind() == io::ErrorKind::CrossesDevices => {}
            Err(error) => return Err(error.into()),
        }
    }
    let staged = source.join(&file.staged_name);
    let copied = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        let written = io::copy(&mut File::open(&from)?, &mut output)?;
        output.sync_all()?;
        Ok(written)
    })()
    .map_err(io_error);
    let published = copied.and_then(|written| {
        if written != fs::metadata(&from).map_err(io_error)?.len() {
            return Err(FolderSessionError::Transfer(TransferError::SourceChanged(
                file.destination_name.clone(),
            ))
            .into());
        }
        Ok(publish_no_replace(&staged, source, &file.source_name)?)
    });
    let cleanup = remove_staged(source, &file.staged_name);
    published?;
    cleanup?;
    sync_folder(source)?;
    fault::reached(fault::PLAIN_RETURNED);
    fs::remove_file(&from).map_err(io_error)?;
    Ok(sync_folder(target)?)
}

/// Removes every job-owned staged file in `folder`; returns how many existed.
fn remove_temporaries(plan: &TransferPlan, folder: &Path) -> Result<usize, FolderSessionError> {
    let mut removed = 0;
    for (_, file) in members(plan) {
        if regular_file(folder, &file.staged_name)?.is_some() {
            remove_staged(folder, &file.staged_name)?;
            removed += 1;
        }
    }
    Ok(removed)
}
