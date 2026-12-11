//! Filesystem steps of a transfer: staging, verification, publication without
//! overwrite, and per-member copy or native move.

use super::*;

/// A plain (non-link) directory at `path`: `Ok(false)` when absent.
pub(super) fn plain_directory(path: &Path) -> Result<bool, FolderSessionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(FolderSessionError::NotAFolder(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(FolderSessionError::StateIo(error)),
    }
}

pub(super) fn remove_empty_created(created: &[PathBuf]) {
    for folder in created.iter().rev() {
        let _ = fs::remove_dir(folder);
    }
}

pub(super) fn operation_id(kind: TransferKind) -> Result<String, FolderSessionError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| FolderSessionError::Database(DatabaseError::ClockUnavailable))?
        .as_nanos();
    Ok(format!(
        "{}-{nanos:x}-{:x}-{:x}",
        kind.as_str(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) fn journal_kind(kind: TransferKind) -> OperationKind {
    match kind {
        TransferKind::Copy => OperationKind::Copy,
        TransferKind::Move => OperationKind::Move,
        TransferKind::Rename => OperationKind::Rename,
    }
}

pub(super) fn provider_error(error: DiscoveryError) -> FolderSessionError {
    match error {
        DiscoveryError::Provider(error) => FolderSessionError::Provider(error),
        DiscoveryError::Metadata(_) => {
            FolderSessionError::Database(DatabaseError::InsufficientPhotoEvidence)
        }
    }
}

pub(crate) fn sync_folder(folder: &Path) -> Result<(), FolderSessionError> {
    #[cfg(unix)]
    File::open(folder)
        .and_then(|folder| folder.sync_all())
        .map_err(FolderSessionError::StateIo)?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

pub(super) fn collision(name: &str) -> FolderSessionError {
    FolderSessionError::Transfer(TransferError::Collision(vec![name.to_owned()]))
}

/// Regular-file metadata at `name`, `None` when absent; links and directories are refused.
pub(crate) fn regular_file(
    folder: &Path,
    name: &str,
) -> Result<Option<fs::Metadata>, FolderSessionError> {
    match fs::symlink_metadata(folder.join(name)) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(Some(metadata)),
        Ok(_) => Err(collision(name)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FolderSessionError::StateIo(error)),
    }
}

pub(crate) fn remove_staged(folder: &Path, name: &str) -> Result<(), FolderSessionError> {
    if regular_file(folder, name)?.is_some() {
        fs::remove_file(folder.join(name)).map_err(FolderSessionError::StateIo)?;
    }
    Ok(())
}

/// Renames the destination file that `file` replaces to its job-owned set-aside name, after
/// checking it still has the planned size and version.
pub(super) fn set_aside_prior(
    destination: &FolderSession,
    file: &PlannedFile,
) -> Result<(), FolderSessionError> {
    let Some(prior) = &file.replaces else {
        return Ok(());
    };
    let folder = destination.folder();
    let changed = || {
        FolderSessionError::Transfer(TransferError::DestinationChanged(
            file.destination_name.clone(),
        ))
    };
    let found = {
        let provider = destination.read_only_provider()?;
        verify_file(
            &provider,
            &provider.root(),
            folder,
            &file.destination_name,
            prior.size,
            false,
            &CancellationToken::default(),
        )
        .map_err(|_| changed())?
    };
    if found.is_none_or(|(_, version, _)| version != prior.version) {
        return Err(changed());
    }
    destination.verify_identity()?;
    publish_no_replace(
        &folder.join(&file.destination_name),
        folder,
        &prior.set_aside_name,
    )?;
    sync_folder(folder)
}

/// Puts a set-aside prior file back under its name when that name is free again.
/// Returns whether the set-aside file is still present.
pub(super) fn restore_prior(folder: &Path, file: &PlannedFile) -> Result<bool, FolderSessionError> {
    let Some(prior) = &file.replaces else {
        return Ok(false);
    };
    if regular_file(folder, &prior.set_aside_name)?.is_none() {
        return Ok(false);
    }
    if fs::symlink_metadata(folder.join(&file.destination_name)).is_ok() {
        return Ok(true);
    }
    publish_no_replace(
        &folder.join(&prior.set_aside_name),
        folder,
        &file.destination_name,
    )?;
    sync_folder(folder)?;
    Ok(false)
}

/// Moves `from` to `folder/to` without replacing anything already there.
pub(crate) fn publish_no_replace(
    from: &Path,
    folder: &Path,
    to: &str,
) -> Result<(), FolderSessionError> {
    let target = folder.join(to);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => collision(to),
            _ => FolderSessionError::StateIo(error),
        })?;
    if let Err(error) = fs::rename(from, &target) {
        if fs::symlink_metadata(&target)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
        {
            let _ = fs::remove_file(&target);
        }
        return Err(FolderSessionError::StateIo(error));
    }
    Ok(())
}

pub(crate) fn list_root(
    provider: &NativeProvider<'_>,
    cancellation: &CancellationToken,
) -> Result<Vec<(String, FileRef)>, FolderSessionError> {
    let root = provider.root();
    let mut scan = FolderScan::new(provider, &root);
    let mut files = Vec::new();
    loop {
        let page = scan
            .next_page(cancellation)
            .map_err(FolderSessionError::Provider)?;
        for entry in page.entries {
            if let EntryRef::File(file) = entry.reference {
                files.push((entry.display_name, file));
            }
        }
        if page.complete {
            return Ok(files);
        }
    }
}

/// Root entries with real size/version for the selected photos and possible companions.
pub(super) fn source_entries(
    provider: &NativeProvider<'_>,
    listed: Vec<(String, FileRef)>,
    selected: &[String],
    cancellation: &CancellationToken,
) -> Result<Vec<SourceEntry>, FolderSessionError> {
    let mut relevant: HashSet<String> = HashSet::new();
    for name in selected {
        let extension = PhotoFormat::of(name).map_or(4, |(_, length)| length);
        let name = fold_name(name);
        let stem = name
            .get(..name.len().saturating_sub(extension))
            .unwrap_or_default();
        relevant.extend(
            turbocull_core::transfer::RAW_COMPANION_EXTENSIONS
                .map(|extension| format!("{stem}.{extension}")),
        );
        relevant.insert(format!("{name}.xmp"));
        relevant.insert(name);
    }
    let mut entries = Vec::with_capacity(listed.len());
    for (name, file) in listed {
        if relevant.contains(&fold_name(&name)) {
            let metadata = provider
                .metadata(&file, cancellation)
                .map_err(FolderSessionError::Provider)?;
            entries.push(SourceEntry {
                name,
                size: metadata.size_bytes.ok_or(FolderSessionError::Provider(
                    ProviderError::Unsupported("file size"),
                ))?,
                version: metadata.version.unwrap_or_default(),
            });
        } else {
            entries.push(SourceEntry {
                name,
                size: 0,
                version: Vec::new(),
            });
        }
    }
    Ok(entries)
}

/// Size, version and re-read matching key of a regular file, if present with `size`.
pub(super) fn verify_file(
    provider: &NativeProvider<'_>,
    root: &FolderRef,
    folder: &Path,
    name: &str,
    size: u64,
    read_key: bool,
    cancellation: &CancellationToken,
) -> Result<Option<FileEvidence>, FolderSessionError> {
    if regular_file(folder, name)?.is_none() {
        return Ok(None);
    }
    let locator =
        RelativeLocator::new(vec![name.to_owned()]).map_err(FolderSessionError::Provider)?;
    let reference = provider
        .resolve_file(root, &locator, cancellation)
        .map_err(FolderSessionError::Provider)?;
    let metadata = provider
        .metadata(&reference, cancellation)
        .map_err(FolderSessionError::Provider)?;
    let (Some(found), Some(version)) = (metadata.size_bytes, metadata.version) else {
        return Ok(None);
    };
    if found != size || version.is_empty() {
        return Ok(None);
    }
    let key = match PhotoFormat::of(name).filter(|_| read_key) {
        Some((format, _)) => {
            let camera = read_photo_metadata(provider, &reference, format, cancellation)
                .map_err(provider_error)?;
            metadata_hash(&locator, &camera)
        }
        None => None,
    };
    Ok(Some((found, version, key)))
}
pub(super) fn transferred(
    bundle: &PlannedBundle,
    file: &PlannedFile,
    size: u64,
    version: Vec<u8>,
    key: Option<String>,
) -> TransferredPhoto {
    let mut photo = bundle.photo.clone();
    if file.destination_name != photo.relative_path {
        photo.original_filename = photo
            .original_filename
            .take()
            .or_else(|| Some(photo.relative_path.clone()));
    }
    photo.relative_path = file.destination_name.clone();
    photo.metadata_hash = key.unwrap_or_default();
    TransferredPhoto {
        replaces_prior: file.replaces.is_some(),
        photo,
        file_size: size,
        file_version: version,
    }
}

pub(super) fn stage_evidence(
    database: &turbocull_core::db::LocalDatabase,
    id: &str,
    stage: &str,
) -> Result<Option<Vec<u8>>, FolderSessionError> {
    let mut after = 0;
    loop {
        let page = database
            .operation_progress(id, after)
            .map_err(FolderSessionError::Database)?;
        let Some(last) = page.last() else {
            return Ok(None);
        };
        after = last.sequence;
        if let Some(found) = page.into_iter().find(|progress| progress.stage == stage) {
            return Ok(Some(found.evidence.unwrap_or_default()));
        }
    }
}

pub(super) fn stage_members(
    database: &turbocull_core::db::LocalDatabase,
    id: &str,
    stage: &str,
) -> Result<HashSet<usize>, FolderSessionError> {
    let mut after = 0;
    let mut members = HashSet::new();
    loop {
        let page = database
            .operation_progress(id, after)
            .map_err(FolderSessionError::Database)?;
        let Some(last) = page.last() else {
            return Ok(members);
        };
        after = last.sequence;
        members.extend(
            page.iter()
                .filter(|progress| progress.stage == stage)
                .filter_map(|progress| progress.member_index)
                .filter_map(|index| usize::try_from(index).ok()),
        );
    }
}

/// Member indices recorded as durable at the destination. Pre-member evidence listed
/// bundle indices; only their ARWs are trusted.
pub(super) fn committed_members(plan: &TransferPlan, evidence: &[u8]) -> Option<HashSet<usize>> {
    let text = std::str::from_utf8(evidence).ok()?;
    let (members, list) = match text.strip_prefix("members:") {
        Some(list) => (true, list),
        None => (false, text),
    };
    list.split(',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let index: usize = part.parse().ok()?;
            if members {
                (index < plan.file_count()).then_some(index)
            } else {
                (index < plan.bundles.len()).then(|| plan.member_index(index, 0))
            }
        })
        .collect()
}

/// Moves a source file into the destination with one rename when both folders are on the
/// same volume. Returns `Ok(false)`, with nothing moved, when the volumes differ.
pub(super) fn move_member_natively(
    source: &dyn FileSystemProvider,
    reference: &FileRef,
    file: &PlannedFile,
    source_folder: &Path,
    destination: &FolderSession,
    cancellation: &CancellationToken,
) -> Result<bool, FolderSessionError> {
    if cancellation.is_cancelled() {
        return Err(FolderSessionError::Provider(ProviderError::Cancelled));
    }
    let changed =
        || FolderSessionError::Transfer(TransferError::SourceChanged(file.source_name.clone()));
    let current = source
        .metadata(reference, cancellation)
        .map_err(|error| match error {
            ProviderError::InvalidReference => changed(),
            error => FolderSessionError::Provider(error),
        })?;
    if current.version.as_deref() != Some(file.source_version.as_slice())
        || current.size_bytes != Some(file.size)
    {
        return Err(changed());
    }
    destination.verify_identity()?;
    set_aside_prior(destination, file)?;
    match publish_no_replace(
        &source_folder.join(&file.source_name),
        destination.folder(),
        &file.destination_name,
    ) {
        Ok(()) => {
            sync_folder(destination.folder())?;
            sync_folder(source_folder)?;
            Ok(true)
        }
        Err(error) => {
            restore_prior(destination.folder(), file)?;
            match error {
                FolderSessionError::StateIo(error)
                    if error.kind() == io::ErrorKind::CrossesDevices =>
                {
                    Ok(false)
                }
                error => Err(error),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn copy_member(
    source: &dyn FileSystemProvider,
    reference: &FileRef,
    file: &PlannedFile,
    destination: &FolderSession,
    buffer: &mut [u8],
    cancellation: &CancellationToken,
    progress: &mut TransferProgress,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<(), FolderSessionError> {
    destination.verify_identity()?;
    let folder = destination.folder();
    let staged = folder.join(&file.staged_name);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => collision(&file.staged_name),
            _ => FolderSessionError::StateIo(error),
        })?;
    let result = (|| {
        let changed =
            || FolderSessionError::Transfer(TransferError::SourceChanged(file.source_name.clone()));
        let mut input = source
            .open_read(reference, cancellation)
            .map_err(|error| match error {
                ProviderError::InvalidReference => changed(),
                error => FolderSessionError::Provider(error),
            })?;
        let mut written = 0_u64;
        loop {
            let count = input
                .read_chunk(buffer, cancellation)
                .map_err(FolderSessionError::Provider)?;
            if count == 0 {
                break;
            }
            written += count as u64;
            if count > buffer.len() || written > file.size {
                return Err(changed());
            }
            fault::write_failure()
                .and_then(|()| output.write_all(&buffer[..count]))
                .map_err(FolderSessionError::StateIo)?;
            progress.bytes_done += count as u64;
            on_progress(*progress);
            cancellation.wait_while_paused();
        }
        if written != file.size {
            return Err(changed());
        }
        output.sync_all().map_err(FolderSessionError::StateIo)?;
        let after = source
            .metadata(reference, cancellation)
            .map_err(|error| match error {
                ProviderError::InvalidReference => changed(),
                error => FolderSessionError::Provider(error),
            })?;
        if after.version.as_deref() != Some(file.source_version.as_slice()) {
            return Err(changed());
        }
        Ok(())
    })();
    drop(output);
    if result.is_ok() {
        fault::reached(fault::TRANSFER_STAGED);
    }
    let published = result.and_then(|()| {
        set_aside_prior(destination, file)?;
        destination.verify_identity()?;
        publish_no_replace(&staged, folder, &file.destination_name).inspect_err(|_| {
            let _ = restore_prior(folder, file);
        })
    });
    let cleanup = remove_staged(folder, &file.staged_name);
    published?;
    cleanup?;
    sync_folder(folder)
}
