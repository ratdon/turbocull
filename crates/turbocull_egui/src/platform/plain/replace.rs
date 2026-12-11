//! **Overwrite** in a plain Copy or Move (PLF-12, XFR-21, OWN-2026-12-01-e). Before a file is
//! published over an existing one, the existing file is checked against the size and version
//! seen while planning and set aside under a job-owned name. When the job ends, a set-aside
//! file whose replacement is published (and its rows merged) is discarded; any other is put
//! back under its name. Finish and Roll Back end the same way, so nothing is lost before the
//! replacement is in place.

use super::*;
use turbocull_core::filesystem::RelativeLocator;

/// Sets aside the target file that `file` replaces. Repeating it is harmless.
pub(super) fn set_aside(target: &FolderLock, file: &PlannedFile) -> Result<(), FolderSessionError> {
    let Some(prior) = &file.replaces else {
        return Ok(());
    };
    let folder = target.folder();
    if regular_file(folder, &file.destination_name)?.is_none()
        && regular_file(folder, &prior.set_aside_name)?.is_some()
    {
        return Ok(());
    }
    let changed = || {
        FolderSessionError::Transfer(TransferError::DestinationChanged(
            file.destination_name.clone(),
        ))
    };
    let provider = NativeProvider::new(target);
    let token = CancellationToken::default();
    let locator = RelativeLocator::new(vec![file.destination_name.clone()])
        .map_err(FolderSessionError::Provider)?;
    let metadata = provider
        .resolve_file(&provider.root(), &locator, &token)
        .and_then(|reference| provider.metadata(&reference, &token))
        .map_err(|_| changed())?;
    if metadata.size_bytes != Some(prior.size)
        || metadata.version.as_deref() != Some(prior.version.as_slice())
    {
        return Err(changed());
    }
    target.verify_identity().map_err(FolderSessionError::Lock)?;
    publish_no_replace(
        &folder.join(&file.destination_name),
        folder,
        &prior.set_aside_name,
    )?;
    sync_folder(folder)
}

/// True when `file` replaces a file that is not set aside yet, so the file at its name is
/// still the one it replaces.
pub(super) fn pending(folder: &Path, file: &PlannedFile) -> Result<bool, FolderSessionError> {
    match &file.replaces {
        Some(prior) => Ok(regular_file(folder, &prior.set_aside_name)?.is_none()),
        None => Ok(false),
    }
}

/// Ends the set-aside files of a job: discards those of `published` members and puts the
/// others back under their names. Refused, keeping the set-aside file, when another file took
/// the name meanwhile.
pub(super) fn settle(
    plan: &TransferPlan,
    published: &HashSet<u32>,
    folder: &Path,
) -> Result<(), FolderSessionError> {
    let mut changed = false;
    for (member, file) in members(plan) {
        let Some(prior) = &file.replaces else {
            continue;
        };
        if regular_file(folder, &prior.set_aside_name)?.is_none() {
            continue;
        }
        if published.contains(&member) {
            fs::remove_file(folder.join(&prior.set_aside_name))
                .map_err(FolderSessionError::StateIo)?;
        } else {
            publish_no_replace(
                &folder.join(&prior.set_aside_name),
                folder,
                &file.destination_name,
            )?;
        }
        changed = true;
    }
    if changed {
        sync_folder(folder)?;
    }
    Ok(())
}
