//! Plain Copy and Move into another folder, with or without new names (PLF-05). Each file is
//! staged, flushed and published without replacing anything. A move takes a file by one
//! native rename when both folders share a volume; otherwise it copies the file and removes
//! the source only after the copy is durable. Finish adopts what an interruption left;
//! Roll Back removes temporary files, keeps finished copies and returns moved files (PLF-16).

use super::*;

/// Journal stages of a copy or move.
#[derive(Default)]
pub(super) struct Stages {
    /// At its destination name and durable.
    pub(super) published: HashSet<u32>,
    /// Move only: its source is gone. Implies `published`.
    pub(super) moved: HashSet<u32>,
}

impl Stages {
    pub(super) fn read(store: &PlainJournal, id: &str) -> Result<Self, DatabaseError> {
        let moved = store.members(id, STAGE_FILE_MOVED)?;
        let mut published = store.members(id, STAGE_FILE_PUBLISHED)?;
        published.extend(&moved);
        Ok(Self { published, moved })
    }

    /// Members that need no more work.
    pub(super) fn done(&self, kind: TransferKind) -> &HashSet<u32> {
        if kind == TransferKind::Move {
            &self.moved
        } else {
            &self.published
        }
    }
}

/// One journalled copy or move on its locked folders.
pub(super) struct Job<'a> {
    pub(super) folders: &'a PlainFolders,
    pub(super) provider: &'a NativeProvider<'a>,
    pub(super) references: &'a HashMap<String, FileRef>,
    pub(super) id: &'a str,
    pub(super) plan: &'a TransferPlan,
}

impl Job<'_> {
    /// Copies or moves every member not done, then carries the rows of finished photos when
    /// the job has `databases` (also after a cancel or failure). However it stops, it removes
    /// the temporary file of the member in progress, then the journal; when that cleanup or a
    /// database step fails the journal stays for the next start.
    pub(super) fn run(
        &self,
        store: &mut PlainJournal,
        mut stages: Stages,
        databases: Option<&mut rows::Databases>,
        cancellation: &CancellationToken,
        on_progress: &mut impl FnMut(TransferProgress),
        report: &mut PlainReport,
    ) {
        let kind = self.plan.kind;
        let mut progress = TransferProgress {
            files_total: self.plan.file_count(),
            bytes_total: self.plan.byte_count(),
            ..TransferProgress::default()
        };
        let mut buffer = vec![0; COPY_BUFFER];
        let photos = rows::photos(self.plan);
        let firsts: HashSet<u32> = photos.iter().map(|(primary, _)| *primary).collect();
        let uncancellable = CancellationToken::default();
        let outcome = (|| {
            for (member, file) in members(self.plan) {
                if stages.done(kind).contains(&member) {
                    progress.bytes_done += file.size;
                } else {
                    // A cancel stops only before a photo's first file, so a photo's files
                    // travel together.
                    let cancellation = if firsts.contains(&member) {
                        cancellation
                    } else {
                        &uncancellable
                    };
                    if cancellation.is_cancelled() {
                        return Err(FolderSessionError::Provider(ProviderError::Cancelled));
                    }
                    cancellation.wait_while_paused();
                    let reference = self.references.get(&file.source_name);
                    if !stages.published.contains(&member) {
                        let reference = reference.ok_or_else(|| changed(file))?;
                        replace::set_aside(self.folders.target(), file)?;
                        let native = kind == TransferKind::Move
                            && !fault::other_volume()
                            && self.move_natively(reference, file, cancellation)?;
                        if native {
                            progress.bytes_done += file.size;
                            fault::reached(fault::PLAIN_MOVED);
                            store
                                .record(self.id, &[member], STAGE_FILE_MOVED)
                                .map_err(FolderSessionError::Database)?;
                            stages.moved.insert(member);
                        } else {
                            self.copy_file(
                                reference,
                                file,
                                &mut buffer,
                                cancellation,
                                &mut progress,
                                on_progress,
                            )?;
                            store
                                .record(self.id, &[member], STAGE_FILE_PUBLISHED)
                                .map_err(FolderSessionError::Database)?;
                            fault::reached(fault::PLAIN_PUBLISHED);
                        }
                        stages.published.insert(member);
                    }
                    if kind == TransferKind::Move && !stages.moved.contains(&member) {
                        self.remove_source(reference, file, cancellation)?;
                        store
                            .record(self.id, &[member], STAGE_FILE_MOVED)
                            .map_err(FolderSessionError::Database)?;
                        stages.moved.insert(member);
                    }
                }
                progress.files_done += 1;
                on_progress(progress);
            }
            Ok(())
        })();
        report.files_published = stages.done(kind).len();
        match outcome {
            Ok(()) => {}
            Err(FolderSessionError::Provider(ProviderError::Cancelled)) => report.cancelled = true,
            Err(error) => report.failed = Some(error.into()),
        }
        let mut settled = true;
        if let Some(databases) = databases {
            // Rows of finished photos always merge, also after a cancel.
            let target = self.folders.target();
            match databases.settle(
                store,
                self.id,
                self.plan,
                stages.done(kind),
                target,
                &CancellationToken::default(),
            ) {
                Ok(count) => report.photos_merged += count,
                Err(error) => {
                    settled = false;
                    report.failed.get_or_insert(error);
                }
            }
        }
        let cleaned =
            remove_temporaries(self.plan, &stages.published, self.folders.destination()).is_ok();
        // Set-aside files end only after the rows of their replacements are merged.
        let priors = settled
            && replace::settle(self.plan, &stages.published, self.folders.destination()).is_ok();
        // A photo with some files done and others not (a failure mid-photo) keeps the job
        // recoverable until Finish or Roll Back settles it.
        let split = photos.iter().any(|(_, files)| {
            files.iter().any(|member| stages.published.contains(member))
                && !files
                    .iter()
                    .all(|member| stages.done(kind).contains(member))
        });
        report.journal_kept = split || !priors || !cleaned || store.remove(self.id).is_err();
    }

    /// Takes a source file to its destination name with one rename when both folders are on
    /// one volume. Returns `Ok(false)`, with nothing moved, when the volumes differ.
    fn move_natively(
        &self,
        reference: &FileRef,
        file: &PlannedFile,
        cancellation: &CancellationToken,
    ) -> Result<bool, FolderSessionError> {
        let current = self
            .provider
            .metadata(reference, cancellation)
            .map_err(|error| provider_error(error, file))?;
        if current.version.as_deref() != Some(file.source_version.as_slice())
            || current.size_bytes != Some(file.size)
        {
            return Err(changed(file));
        }
        for lock in [&*self.folders.source, self.folders.target()] {
            lock.verify_identity().map_err(FolderSessionError::Lock)?;
        }
        let folder = self.folders.destination();
        match publish_no_replace(
            &self.folders.source().join(&file.source_name),
            folder,
            &file.destination_name,
        ) {
            Ok(()) => {
                sync_folder(folder)?;
                sync_folder(self.folders.source())?;
                Ok(true)
            }
            Err(FolderSessionError::StateIo(error))
                if error.kind() == io::ErrorKind::CrossesDevices =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Removes a copied source file once its destination is durable. A source that is
    /// already gone counts as removed; a changed one stays and stops the job.
    fn remove_source(
        &self,
        reference: Option<&FileRef>,
        file: &PlannedFile,
        cancellation: &CancellationToken,
    ) -> Result<(), FolderSessionError> {
        let source = self.folders.source();
        if regular_file(source, &file.source_name)?.is_none() {
            return Ok(());
        }
        let current = self
            .provider
            .metadata(reference.ok_or_else(|| changed(file))?, cancellation)
            .map_err(|error| provider_error(error, file))?;
        if current.version.as_deref() != Some(file.source_version.as_slice()) {
            return Err(changed(file));
        }
        self.folders
            .source
            .verify_identity()
            .map_err(FolderSessionError::Lock)?;
        fs::remove_file(source.join(&file.source_name)).map_err(FolderSessionError::StateIo)?;
        sync_folder(source)
    }

    /// Streams one file to its staged name, checks its size and unchanged source version,
    /// flushes it, then publishes it without replacing anything.
    fn copy_file(
        &self,
        reference: &FileRef,
        file: &PlannedFile,
        buffer: &mut [u8],
        cancellation: &CancellationToken,
        progress: &mut TransferProgress,
        on_progress: &mut impl FnMut(TransferProgress),
    ) -> Result<(), FolderSessionError> {
        let destination = self.folders.target();
        destination
            .verify_identity()
            .map_err(FolderSessionError::Lock)?;
        let folder = destination.folder();
        let staged = folder.join(&file.staged_name);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
            .map_err(FolderSessionError::StateIo)?;
        let written = (|| {
            let mut input = self
                .provider
                .open_read(reference, cancellation)
                .map_err(|error| provider_error(error, file))?;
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
                    return Err(changed(file));
                }
                fault::write_failure()
                    .and_then(|()| output.write_all(&buffer[..count]))
                    .map_err(FolderSessionError::StateIo)?;
                progress.bytes_done += count as u64;
                on_progress(*progress);
                cancellation.wait_while_paused();
            }
            if written != file.size {
                return Err(changed(file));
            }
            output.sync_all().map_err(FolderSessionError::StateIo)?;
            let after = self
                .provider
                .metadata(reference, cancellation)
                .map_err(FolderSessionError::Provider)?;
            if after.version.as_deref() != Some(file.source_version.as_slice()) {
                return Err(changed(file));
            }
            Ok(())
        })();
        drop(output);
        if written.is_ok() {
            fault::reached(fault::PLAIN_STAGED);
        }
        let published = written.and_then(|()| {
            destination
                .verify_identity()
                .map_err(FolderSessionError::Lock)?;
            publish_no_replace(&staged, folder, &file.destination_name)
        });
        let cleanup = remove_staged(folder, &file.staged_name);
        published?;
        cleanup?;
        sync_folder(folder)
    }
}

fn changed(file: &PlannedFile) -> FolderSessionError {
    FolderSessionError::Transfer(TransferError::SourceChanged(file.source_name.clone()))
}

fn provider_error(error: ProviderError, file: &PlannedFile) -> FolderSessionError {
    match error {
        ProviderError::InvalidReference => changed(file),
        error => FolderSessionError::Provider(error),
    }
}

/// Finishes an interrupted copy or move: removes its leftover temporary files and adopts a
/// file it published but could not journal: same bytes as its source, or, for a move whose
/// source is gone, the planned size. Then it does the rest.
pub(super) fn finish(
    mut store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    lock_directory: &Path,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<PlainReport, PlainError> {
    let id = record.id.as_str();
    let folders = lock_folders(
        Path::new(&record.source),
        Path::new(&record.destination),
        lock_directory,
    )?;
    if move_back::started(&store, id)? {
        let databases = rows::Databases::for_job(&store, id, &folders)?;
        return move_back::roll_back(store, record, plan, &folders, databases);
    }
    let mut stages = Stages::read(&store, id)?;
    let (source, destination) = (folders.source(), folders.destination());
    if plan.kind == TransferKind::Move {
        // A published file whose source is still there is removed at the source only while
        // the destination still holds the same bytes; else Finish refuses, nothing changed.
        for (member, file) in members(plan) {
            if stages.published.contains(&member)
                && !stages.moved.contains(&member)
                && regular_file(source, &file.source_name)?.is_some()
                && !destination_kept(source, destination, file)?
            {
                return Err(
                    FolderSessionError::Transfer(TransferError::DestinationChanged(
                        file.destination_name.clone(),
                    ))
                    .into(),
                );
            }
        }
    }
    let (mut published, mut moved) = (Vec::new(), Vec::new());
    for (member, file) in members(plan) {
        if stages.published.contains(&member) {
            continue;
        }
        remove_staged(destination, &file.staged_name)?;
        // The file at the name is still the one this file replaces.
        if replace::pending(destination, file)? {
            continue;
        }
        let Some(found) = regular_file(destination, &file.destination_name)? else {
            continue;
        };
        let target = destination.join(&file.destination_name);
        if regular_file(source, &file.source_name)?.is_some() {
            if same_bytes(&source.join(&file.source_name), &target).map_err(io_error)? {
                published.push(member);
                continue;
            }
        } else if plan.kind == TransferKind::Move && found.len() == file.size {
            moved.push(member);
            continue;
        }
        return Err(FolderSessionError::Transfer(TransferError::Collision(vec![
            file.destination_name.clone(),
        ]))
        .into());
    }
    store.record(id, &published, STAGE_FILE_PUBLISHED)?;
    store.record(id, &moved, STAGE_FILE_MOVED)?;
    stages.published.extend(published.iter().chain(&moved));
    stages.moved.extend(moved);
    let provider = NativeProvider::new(&folders.source);
    let references = list_root(&provider, cancellation)?.into_iter().collect();
    let mut databases = rows::Databases::for_job(&store, id, &folders)?;
    let mut report = PlainReport::of(plan);
    let job = Job {
        folders: &folders,
        provider: &provider,
        references: &references,
        id,
        plan,
    };
    let rows = databases.as_mut();
    job.run(
        &mut store,
        stages,
        rows,
        cancellation,
        on_progress,
        &mut report,
    );
    close_databases(databases, &mut report);
    Ok(report)
}

/// Rolls back an interrupted copy or move: removes its temporary files. A copy keeps the
/// files it already published (PLF-16) and carries their rows. A move puts its files and rows
/// back when the source folder exists ([`move_back`]); otherwise its moved files stay at the
/// target.
pub(super) fn roll_back(
    mut store: PlainJournal,
    record: &PlainJobRecord,
    plan: &TransferPlan,
    lock_directory: &Path,
) -> Result<PlainReport, PlainError> {
    let (id, source) = (record.id.as_str(), Path::new(&record.source));
    let destination = Path::new(&record.destination);
    if source.is_dir() && (plan.kind == TransferKind::Move || rows::planned(&store, id)?) {
        let folders = lock_folders(source, destination, lock_directory)?;
        let databases = rows::Databases::for_job(&store, id, &folders)?;
        if plan.kind == TransferKind::Move {
            return move_back::roll_back(store, record, plan, &folders, databases);
        }
        return rows::with_databases(databases, |databases| {
            let stages = Stages::read(&store, id)?;
            let removed = remove_temporaries(plan, &stages.published, folders.destination())?;
            sync_folder(folders.destination())?;
            let mut merged = 0;
            if let Some(databases) = databases {
                let target = folders.target();
                let token = CancellationToken::default();
                merged =
                    databases.settle(&mut store, id, plan, &stages.published, target, &token)?;
            }
            replace::settle(plan, &stages.published, folders.destination())?;
            store.remove(id)?;
            Ok(PlainReport {
                files_published: stages.published.len(),
                rolled_back: true,
                temporaries_removed: removed,
                photos_merged: merged,
                ..PlainReport::of(plan)
            })
        });
    }
    let destination =
        try_lock_folder(destination, lock_directory).map_err(FolderSessionError::Lock)?;
    let stages = Stages::read(&store, &record.id)?;
    let removed = remove_temporaries(plan, &stages.published, destination.folder())?;
    sync_folder(destination.folder())?;
    replace::settle(plan, &stages.published, destination.folder())?;
    store.remove(&record.id)?;
    Ok(PlainReport {
        files_published: stages.done(plan.kind).len(),
        rolled_back: true,
        temporaries_removed: removed,
        ..PlainReport::of(plan)
    })
}

/// Removes the staged file of every member not in `done`; returns how many existed.
fn remove_temporaries(
    plan: &TransferPlan,
    done: &HashSet<u32>,
    folder: &Path,
) -> Result<usize, FolderSessionError> {
    let mut removed = 0;
    for (member, file) in members(plan) {
        if !done.contains(&member) && regular_file(folder, &file.staged_name)?.is_some() {
            remove_staged(folder, &file.staged_name)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// The destination name still holds a file with the bytes of its source.
fn destination_kept(
    source: &Path,
    destination: &Path,
    file: &PlannedFile,
) -> Result<bool, PlainError> {
    if regular_file(destination, &file.destination_name)?.is_none() {
        return Ok(false);
    }
    same_bytes(
        &source.join(&file.source_name),
        &destination.join(&file.destination_name),
    )
    .map_err(io_error)
}

pub(super) fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    loop {
        let count = a.read(&mut left)?;
        if count == 0 {
            return Ok(true);
        }
        b.read_exact(&mut right[..count])?;
        if left[..count] != right[..count] {
            return Ok(false);
        }
    }
}
