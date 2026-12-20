//! The conversion job: per-photo decode and encode, publication, and the worker loop.

use super::*;

/// Reasons for a refused size (design PRV-122, PRV-125): where free memory is known, only the
/// edge limit and the allocator refuse; elsewhere the fixed bounds do.
const JPEG_TOO_LARGE: &str =
    "JPEG is too large for the available memory (over 32 MiB where free memory is unknown)";
const HEIF_TOO_LARGE: &str = "HEIF is too large for the available memory (over 256 MiB or 120 megapixels where free memory is unknown)";

/// A plain (non-link) directory at `path`, `None` when absent.
pub(super) fn plain_folder(path: &Path) -> Result<Option<()>, FolderSessionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(Some(())),
        Ok(_) => Err(FolderSessionError::ExportTarget(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FolderSessionError::StateIo(error)),
    }
}

/// Folded names in `folder`; stale job-owned staged outputs are removed when `clean`.
pub(super) fn folder_names(
    folder: &Path,
    clean: bool,
) -> Result<HashSet<String>, FolderSessionError> {
    let mut names = HashSet::new();
    for entry in fs::read_dir(folder).map_err(FolderSessionError::StateIo)? {
        let entry = entry.map_err(FolderSessionError::StateIo)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // A file set aside by Overwrite holds an earlier output; a crash may leave it, and it
        // is kept for the user rather than removed with staged outputs.
        if clean
            && name.starts_with(STAGED_PREFIX)
            && name.ends_with(".tmp")
            && !name.ends_with("-replaced.tmp")
            && entry
                .file_type()
                .map_err(FolderSessionError::StateIo)?
                .is_file()
        {
            fs::remove_file(entry.path()).map_err(FolderSessionError::StateIo)?;
            continue;
        }
        names.insert(fold_name(&name));
    }
    Ok(names)
}

pub(super) fn sync_folder(folder: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(folder)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

/// Creates the missing target root with every missing folder above it, each made durable in
/// its parent.
fn create_root(root: &Path) -> Result<(), FolderSessionError> {
    let missing: Vec<&Path> = root
        .ancestors()
        .take_while(|folder| matches!(fs::symlink_metadata(folder), Err(error) if error.kind() == io::ErrorKind::NotFound))
        .collect();
    fs::create_dir_all(root).map_err(FolderSessionError::StateIo)?;
    for folder in missing.iter().rev() {
        if let Some(parent) = folder.parent() {
            sync_folder(parent).map_err(FolderSessionError::StateIo)?;
        }
    }
    match plain_folder(root)? {
        Some(()) => Ok(()),
        None => Err(FolderSessionError::ExportTarget(root.to_owned())),
    }
}

pub(super) fn reason(error: &FolderSessionError, what: &str) -> String {
    match error {
        FolderSessionError::Preview(PreviewError::DecoderUnavailable) => {
            crate::constants::HEIF_DECODER_UNAVAILABLE.into()
        }
        FolderSessionError::Preview(PreviewError::Undecodable(message)) => {
            format!("HEIF could not be decoded ({message})")
        }
        FolderSessionError::Preview(PreviewError::TooLarge) if what == "JPEG" => {
            JPEG_TOO_LARGE.into()
        }
        FolderSessionError::Preview(PreviewError::TooLarge) if what == "HEIF" => {
            HEIF_TOO_LARGE.into()
        }
        FolderSessionError::Preview(_) if what == "embedded preview" => {
            "no usable embedded preview".into()
        }
        FolderSessionError::Preview(_) => format!("not a readable {what}"),
        FolderSessionError::Database(
            DatabaseError::FileVersionMismatch | DatabaseError::PhotoEvidenceMismatch,
        ) => "changed since it was scanned".into(),
        FolderSessionError::Provider(ProviderError::Unsupported(what)) => {
            format!("unsupported ({what})")
        }
        FolderSessionError::Provider(
            ProviderError::Io(_) | ProviderError::InvalidReference | ProviderError::Offline,
        ) => "could not be read (moved, removed or offline)".into(),
        FolderSessionError::Transfer(_) => "output name already present".into(),
        error => format!("{error:?}"),
    }
}

pub(super) fn decode_reason(error: DecodeError, what: &str) -> String {
    match error {
        DecodeError::UnsupportedColor | DecodeError::InvalidProfile => {
            format!("{what} colour is not verified sRGB and has no usable profile")
        }
        DecodeError::TooLarge | DecodeError::Allocation => {
            format!("{what} is too large to convert")
        }
        error => format!("{what} could not be decoded ({error:?})"),
    }
}

/// Moves a finished staged file to `folder/name` without replacing anything; uses a hard
/// link where available so a crash never leaves a partial or empty output name.
pub(super) fn publish(staged: &Path, folder: &Path, name: &str) -> Result<(), FolderSessionError> {
    match fs::hard_link(staged, folder.join(name)) {
        Ok(()) => fs::remove_file(staged).map_err(FolderSessionError::StateIo),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(FolderSessionError::Transfer(
                turbocull_core::transfer::TransferError::Collision(vec![name.to_owned()]),
            ))
        }
        Err(_) => crate::platform::transfer::publish_no_replace(staged, folder, name),
    }
}

/// Overwrite (owner decision 2026-10-14): the existing regular file is renamed aside to a
/// job-owned name, the finished output is published, and only then is the old file removed.
/// A failed publication puts the old file back.
pub(super) fn publish_replacing(
    staged: &Path,
    folder: &Path,
    name: &str,
    aside: &Path,
) -> Result<(), FolderSessionError> {
    let target = folder.join(name);
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::rename(&target, aside).map_err(FolderSessionError::StateIo)?;
        }
        Ok(_) => return Err(FolderSessionError::ExportTarget(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(FolderSessionError::StateIo(error)),
    }
    match publish(staged, folder, name) {
        Ok(()) => {
            if fs::symlink_metadata(aside).is_ok() {
                fs::remove_file(aside).map_err(FolderSessionError::StateIo)?;
            }
            Ok(())
        }
        Err(error) => {
            if fs::symlink_metadata(aside).is_ok() {
                let _ = fs::rename(aside, &target);
            }
            Err(error)
        }
    }
}

pub(super) enum ItemError {
    Session(FolderSessionError),
    Decode(DecodeError),
}

impl From<FolderSessionError> for ItemError {
    fn from(error: FolderSessionError) -> Self {
        Self::Session(error)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Converted {
    assumed_srgb: bool,
    copied: bool,
    caveats: crate::preview_decode::ImageCaveats,
}

/// Reads, decodes, encodes (or keeps a compliant JPEG's bytes), stages and publishes one
/// output; a failure removes its staged file.
#[allow(clippy::too_many_arguments)]
pub(super) fn convert_one(
    snapshot: &ConversionSnapshot,
    input: &ConversionInput,
    item: &ExportItem,
    lock: &FolderLock,
    id: &str,
    position: usize,
    options: &ExportOptions,
    codecs: &mut JpegCodecs,
    cancellation: &CancellationToken,
) -> Result<Converted, ItemError> {
    let folder = lock.folder().to_path_buf();
    let staged = folder.join(staged_name(id, position));
    let result = (|| -> Result<Converted, ItemError> {
        let loaded = snapshot.load(input, cancellation)?;
        let size = options.settings.size;
        let copied = size != OutputSize::FullResolution
            && loaded.bare
            && is_output_compliant(&loaded.preview, size);
        let mut caveats = crate::preview_decode::ImageCaveats::default();
        let jpeg = if copied {
            loaded.preview.jpeg
        } else {
            let image = codecs
                .decode(&loaded.preview, size)
                .map_err(ItemError::Decode)?;
            drop(loaded.preview);
            caveats = image.caveats;
            codecs
                .encode(&image, options.settings.quality)
                .map_err(ItemError::Decode)?
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .map_err(FolderSessionError::StateIo)?;
        file.write_all(&jpeg)
            .and_then(|()| file.sync_all())
            .map_err(FolderSessionError::StateIo)?;
        drop(file);
        lock.verify_identity().map_err(FolderSessionError::Lock)?;
        if item.replaces {
            let aside = folder.join(format!("{STAGED_PREFIX}{id}-{position}-replaced.tmp"));
            publish_replacing(&staged, &folder, &item.output_name, &aside)?;
        } else {
            publish(&staged, &folder, &item.output_name)?;
        }
        Ok(Converted {
            assumed_srgb: loaded.assumed_srgb,
            copied,
            caveats,
        })
    })();
    if result.is_err() && fs::symlink_metadata(&staged).is_ok() {
        let _ = fs::remove_file(&staged);
    }
    result
}

pub(super) fn job_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    )
}

pub(super) fn remove_created(created: &[PathBuf]) {
    for folder in created.iter().rev() {
        let _ = fs::remove_dir(folder);
    }
}

/// Converts a frozen snapshot. Planning errors (settings, names, collisions, unusable or
/// locked folders) change nothing; after that, a failed photo is reported and the job
/// continues. Cancellation stops between photos and keeps finished outputs.
pub fn convert_to_jpeg(
    snapshot: &ConversionSnapshot,
    options: &ExportOptions,
    cancellation: &CancellationToken,
    mut on_progress: impl FnMut(ExportProgress),
) -> Result<ExportReport, FolderSessionError> {
    options
        .settings
        .validate()
        .map_err(FolderSessionError::Export)?;
    let root = &options.root;
    if !root.is_absolute() {
        return Err(FolderSessionError::ExportTarget(root.clone()));
    }
    if plain_folder(root)?.is_none() {
        if !options.create_root {
            return Err(FolderSessionError::ExportTarget(root.clone()));
        }
        create_root(root)?;
    }
    let photos = &snapshot.inputs;
    let inputs: Vec<ExportPhoto> = photos.iter().map(ConversionInput::export_photo).collect();
    let resolved = resolve_leaves(&inputs, options.leaf.as_ref(), options.sequence_start)
        .map_err(FolderSessionError::Export)?;
    let leaves = resolved.names;
    let distinct = distinct_leaves(&leaves);
    let source = snapshot.folder();
    let plan = |clean: bool| -> Result<_, FolderSessionError> {
        let mut occupied = HashMap::new();
        for leaf in &distinct {
            let folder = root.join(leaf);
            if plain_folder(&folder)?.is_some() {
                if folder.canonicalize().map_err(FolderSessionError::StateIo)? == source {
                    return Err(FolderSessionError::SameFolder);
                }
                occupied.insert(fold_name(leaf), folder_names(&folder, clean)?);
            }
        }
        plan_export(
            &inputs,
            &leaves,
            &options.naming,
            options.sequence_start,
            options.policy,
            &occupied,
        )
        .map_err(FolderSessionError::Export)
    };
    plan(false)?;

    let mut created = Vec::new();
    let mut locks: HashMap<String, FolderLock> = HashMap::new();
    let prepared = (|| {
        for leaf in &distinct {
            let folder = root.join(leaf);
            if plain_folder(&folder)?.is_none() {
                match fs::create_dir(&folder) {
                    Ok(()) => created.push(folder.clone()),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(FolderSessionError::StateIo(error)),
                }
                plain_folder(&folder)?;
            }
        }
        if !created.is_empty() {
            sync_folder(root).map_err(FolderSessionError::StateIo)?;
        }
        for leaf in &distinct {
            let lock = try_lock_folder(&root.join(leaf), &options.lock_directory)
                .map_err(FolderSessionError::Lock)?;
            if lock.folder() == source {
                return Err(FolderSessionError::SameFolder);
            }
            locks.insert(leaf.clone(), lock);
        }
        plan(true)
    })();
    let plan = match prepared {
        Ok(plan) => plan,
        Err(error) => {
            drop(locks);
            remove_created(&created);
            return Err(error);
        }
    };

    let id = job_id();
    let fallback: HashSet<usize> = resolved
        .fallback
        .iter()
        .chain(&plan.fallback)
        .copied()
        .collect();
    let mut fell_back = Vec::new();
    let mut report = ExportReport {
        skipped: plan
            .skipped
            .iter()
            .map(|index| photos[*index].relative_path().to_owned())
            .collect(),
        companions: snapshot.companions.clone(),
        rendered_kept: snapshot.rendered_kept.clone(),
        ..ExportReport::default()
    };
    let mut progress = ExportProgress {
        total: plan.items.len(),
        ..ExportProgress::default()
    };
    on_progress(progress);
    let workers = options.workers.clamp(1, MAX_CONVERSION_WORKERS);
    // The latest start sets the shared pool size; every running job draws from it (EXP-50).
    options.slots.set_capacity(workers);
    let workers = workers.min(plan.items.len().max(1));
    let next = AtomicUsize::new(0);
    let mut used: HashSet<&str> = HashSet::new();
    let mut written = Vec::new();
    let mut failed = Vec::new();
    let mut assumed = Vec::new();
    let mut copied = Vec::new();
    let mut hdr = Vec::new();
    let mut unverified = Vec::new();
    let mut unrotated = Vec::new();
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::sync_channel(workers);
        for _ in 0..workers {
            let sender = sender.clone();
            let (next, plan, locks, id) = (&next, &plan, &locks, &id);
            scope.spawn(move || {
                priority::lower_current_thread();
                let mut codecs = JpegCodecs::default();
                while next.load(Ordering::Relaxed) < plan.items.len() {
                    cancellation.wait_while_paused();
                    if cancellation.is_cancelled() {
                        break;
                    }
                    cancellation.yield_to_navigation();
                    // One shared slot per photo, so the decode gate counts only the workers
                    // that can decode now, across all jobs.
                    let Some(_pooled) = options.slots.acquire(&|| cancellation.is_cancelled())
                    else {
                        break;
                    };
                    // A pause during admission must not tie up another conversion's slot.
                    if cancellation.is_paused() {
                        continue;
                    }
                    let _slot = crate::decode_memory::register_worker();
                    let position = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = plan.items.get(position) else {
                        break;
                    };
                    let lock = &locks[&item.leaf];
                    let result = convert_one(
                        snapshot,
                        &photos[item.input],
                        item,
                        lock,
                        id,
                        position,
                        options,
                        &mut codecs,
                        cancellation,
                    );
                    if sender.send((position, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (position, result) in receiver {
            let item = &plan.items[position];
            let input = &photos[item.input];
            match result {
                Ok(converted) => {
                    progress.done += 1;
                    used.insert(item.leaf.as_str());
                    written.push((
                        position,
                        output_relative_name(&item.leaf, &item.output_name),
                    ));
                    if item.replaces {
                        report
                            .replaced
                            .push(output_relative_name(&item.leaf, &item.output_name));
                    }
                    if fallback.contains(&item.input) {
                        fell_back.push((position, input.relative_path().to_owned()));
                    }
                    if converted.assumed_srgb {
                        assumed.push((position, input.relative_path().to_owned()));
                    }
                    if converted.copied {
                        copied.push((position, input.relative_path().to_owned()));
                    }
                    if converted.caveats.hdr_unmapped {
                        hdr.push((position, input.relative_path().to_owned()));
                    }
                    if converted.caveats.colour_unverified {
                        unverified.push((position, input.relative_path().to_owned()));
                    }
                    if converted.caveats.orientation_ignored {
                        unrotated.push((position, input.relative_path().to_owned()));
                    }
                }
                Err(ItemError::Session(FolderSessionError::Provider(ProviderError::Cancelled))) => {
                    report.cancelled = true
                }
                Err(error) => {
                    progress.done += 1;
                    progress.failed += 1;
                    failed.push((
                        position,
                        input.relative_path().to_owned(),
                        match error {
                            ItemError::Session(error) => reason(&error, input.source_label()),
                            ItemError::Decode(error) => decode_reason(error, input.source_label()),
                        },
                    ));
                }
            }
            on_progress(progress);
        }
    });
    report.cancelled |= cancellation.is_cancelled() && progress.done < plan.items.len();
    written.sort_unstable_by_key(|(position, _)| *position);
    failed.sort_unstable_by_key(|(position, _, _)| *position);
    for list in [
        &mut assumed,
        &mut copied,
        &mut fell_back,
        &mut hdr,
        &mut unverified,
        &mut unrotated,
    ] {
        list.sort_unstable_by_key(|(position, _)| *position);
    }
    report.hdr_unmapped = hdr.into_iter().map(|(_, name)| name).collect();
    report.colour_unverified = unverified.into_iter().map(|(_, name)| name).collect();
    report.orientation_ignored = unrotated.into_iter().map(|(_, name)| name).collect();
    report.fallback = fell_back.into_iter().map(|(_, name)| name).collect();
    report.written = written.into_iter().map(|(_, name)| name).collect();
    report.replaced.sort_unstable();
    report.assumed_srgb = assumed.into_iter().map(|(_, name)| name).collect();
    report.copied_unchanged = copied.into_iter().map(|(_, name)| name).collect();
    report.failed = failed
        .into_iter()
        .map(|(_, name, reason)| (name, reason))
        .collect();
    for leaf in &distinct {
        let folder = locks[leaf].folder().to_path_buf();
        if used.contains(leaf.as_str()) {
            let _ = sync_folder(&folder);
            report.folders.push(folder);
        }
    }
    drop(locks);
    let unused: Vec<PathBuf> = created
        .into_iter()
        .filter(|folder| !used.iter().any(|leaf| root.join(leaf) == *folder))
        .collect();
    remove_created(&unused);
    Ok(report)
}
