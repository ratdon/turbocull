//! Plain file jobs (design 10.5): Copy, Move, Rename, Copy + Rename and Move + Rename of a
//! whole folder without culling, by native file operations with the transfer safeguards
//! (PLF-05): staging, no-overwrite publication, a flush before each file counts as done, and
//! a move source removed only after its destination is durable. A rename template with a
//! capture field reads each photo's EXIF head once and keeps nothing (PLF-06). Each job locks
//! its folders (PLF-03), carries the source `.turbocull.db` rows under their new names
//! (PLF-07..PLF-09), and journals its plan and stages in the app-wide plain-job journal
//! before any change (PLF-15, ARC-35). An interrupted job offers Finish and Roll Back at the
//! next start (PLF-16).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::db::DatabaseError;
use turbocull_core::db::plain_journal::{PlainJobRecord, PlainJournal};
use turbocull_core::discovery::{DiscoveryError, PhotoFormat, read_photo_metadata};
use turbocull_core::filesystem::{FileRef, FileSystemProvider, ProviderError};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::NameTemplate;
use turbocull_core::transfer::{
    CollisionPolicy, DecisionChoice, PlainRequest, PlannedBundle, PlannedFile, STAGE_FILE_MOVED,
    STAGE_FILE_PUBLISHED, STAGE_FILE_TO_TEMPORARY, SourceEntry, TransferError, TransferKind,
    TransferPlan, fold_name, plain_photos, plan_plain, with_capture_fields,
};

use super::folder_lock::{FolderLock, try_lock_folder};
use super::native_provider::NativeProvider;
use super::transfer::{
    TransferProgress, list_root, publish_no_replace, regular_file, remove_staged, sync_folder,
};
use super::{FolderSessionError, NEXT_TEMP, fault};

mod files;
mod move_back;
mod preflight;
mod rename;
mod rename_rows;
mod replace;
mod rows;

pub use preflight::{Evidence, PlainCollision};

/// Bytes read and written per step of one file copy.
const COPY_BUFFER: usize = 1024 * 1024;
const FOLDER_DATABASE: &str = ".turbocull.db";

#[derive(Debug)]
pub enum PlainError {
    /// Source and destination are the same folder.
    SameFolder,
    /// **Read-only source folder** is on and the job would change the source folder (Move or
    /// Rename); nothing was changed (OWN-2026-12-01-b).
    ReadOnlySource(PathBuf),
    /// **Read-only source folder** is on and this computer holds edits of the source folder
    /// that its `.turbocull.db` does not have; nothing was changed. Ask, then run again with
    /// [`PlainOperation::source_decisions`] (PLF-10).
    NewerLocalEdits(PathBuf),
    /// This computer holds decisions of this folder that its `.turbocull.db` does not have
    /// yet; nothing was changed.
    UnpublishedLocalEdits(PathBuf),
    /// This folder cannot hold a `.turbocull.db`; nothing was changed.
    FolderNotWritable(PathBuf),
    /// The destination `.turbocull.db` already has records at these names or for these
    /// photos; nothing was changed.
    DatabaseOverlap(Vec<String>),
    /// Planned names are taken in the target folder; nothing was changed. Ask, then run again
    /// with [`PlainOperation::collisions`] and [`PlainOperation::same_photos`] (PLF-11..PLF-13).
    Collisions(Vec<PlainCollision>),
    /// Photos that **Replace** publishes over the same photo, whose target record holds a
    /// different decision saved at the same time; nothing was changed. Ask **Different
    /// decisions found**, then run again with [`PlainOperation::decisions`] (PLF-13, WC-6).
    DecisionTies(Vec<PlainCollision>),
    Folder(FolderSessionError),
}

impl From<FolderSessionError> for PlainError {
    fn from(error: FolderSessionError) -> Self {
        Self::Folder(error)
    }
}

impl From<DatabaseError> for PlainError {
    fn from(error: DatabaseError) -> Self {
        Self::Folder(FolderSessionError::Database(error))
    }
}

fn io_error(error: io::Error) -> PlainError {
    PlainError::Folder(FolderSessionError::StateIo(error))
}

/// The folders of a plain job, each locked for the job (PLF-03). A rename has no
/// destination: its files stay in the source folder.
pub struct PlainFolders {
    source: Arc<FolderLock>,
    destination: Option<Arc<FolderLock>>,
    /// Where the folder locks, sessions and control stores live.
    local_directory: PathBuf,
}

impl PlainFolders {
    pub fn source(&self) -> &Path {
        self.source.folder()
    }

    /// Where the files go: the source folder for a rename.
    pub fn destination(&self) -> &Path {
        self.target().folder()
    }

    fn target(&self) -> &FolderLock {
        self.destination.as_deref().unwrap_or(&self.source)
    }
}

fn require_folder(folder: &Path) -> Result<(), PlainError> {
    if fs::metadata(folder).is_ok_and(|metadata| metadata.is_dir()) {
        Ok(())
    } else {
        Err(FolderSessionError::NotAFolder(folder.to_owned()).into())
    }
}

fn lock(folder: &Path, lock_directory: &Path) -> Result<Arc<FolderLock>, PlainError> {
    Ok(Arc::new(
        try_lock_folder(folder, lock_directory).map_err(FolderSessionError::Lock)?,
    ))
}

/// Locks both folders of a plain copy or move. Refused, with nothing changed, when either is
/// not a plain existing folder, both are one folder, or either is open or locked in this or
/// another instance.
pub fn lock_folders(
    source: &Path,
    destination: &Path,
    lock_directory: &Path,
) -> Result<PlainFolders, PlainError> {
    for folder in [source, destination] {
        require_folder(folder)?;
    }
    if source.canonicalize().map_err(io_error)? == destination.canonicalize().map_err(io_error)? {
        return Err(PlainError::SameFolder);
    }
    Ok(PlainFolders {
        source: lock(source, lock_directory)?,
        destination: Some(lock(destination, lock_directory)?),
        local_directory: lock_directory.to_owned(),
    })
}

/// Locks the folder of a plain rename, refused like [`lock_folders`].
pub fn lock_source(source: &Path, lock_directory: &Path) -> Result<PlainFolders, PlainError> {
    require_folder(source)?;
    Ok(PlainFolders {
        source: lock(source, lock_directory)?,
        destination: None,
        local_directory: lock_directory.to_owned(),
    })
}

/// What a plain job does: Copy or Move (into [`lock_folders`] folders), or Rename (in a
/// [`lock_source`] folder). `naming` gives new names: required for Rename, optional for
/// Copy + Rename and Move + Rename.
pub struct PlainOperation {
    pub kind: TransferKind,
    pub naming: Option<NameTemplate>,
    pub sequence_start: u64,
    /// The **Read-only source folder** setting.
    pub read_only_source: bool,
    /// The answer to [`PlainError::NewerLocalEdits`]; `None` asks.
    pub source_decisions: Option<SourceDecisions>,
    /// The answer to [`PlainError::Collisions`] for the whole job: Skip, Replace (shown as
    /// Overwrite; Copy and Move only) or KeepBoth (shown as Rename); `None` asks.
    pub collisions: Option<CollisionPolicy>,
    /// The answer for the same photos in [`PlainError::Collisions`]: Skip or Replace (Copy
    /// and Move only); `None` asks.
    pub same_photos: Option<CollisionPolicy>,
    /// The answer to [`PlainError::DecisionTies`]; `None` asks.
    pub decisions: Option<DecisionChoice>,
}

/// Which decisions of a read-only source travel when this computer has newer edits (PLF-10).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceDecisions {
    /// **Use Edits on This Computer**.
    ThisComputer,
    /// **Use Folder Database**.
    FolderDatabase,
}

/// What a plain job asks the worker to do.
pub enum PlainWork {
    Run(PlainFolders, PlainOperation),
    /// Finish the interrupted job with this ID.
    Finish(String),
    /// Roll back the interrupted job with this ID.
    RollBack(String),
}

pub enum PlainEvent {
    Progress(TransferProgress),
    Finished(Box<Result<PlainReport, PlainError>>),
}

/// How a plain job ended. `Err` from a job means nothing was changed.
#[derive(Debug, Default)]
pub struct PlainReport {
    pub kind: TransferKind,
    pub photos: usize,
    pub files_total: usize,
    /// Files of the job at their final names and places, kept whatever happened after.
    pub files_published: usize,
    /// Root files that stayed in place: no photo and no companion (PLF-04).
    pub left_in_place: Vec<String>,
    /// Photos left out because their names are taken (the **Skip** answer).
    pub skipped: Vec<String>,
    pub cancelled: bool,
    pub rolled_back: bool,
    /// Job-owned temporary files a copy or move Roll Back removed.
    pub temporaries_removed: usize,
    /// Files a move Roll Back put back in the source folder.
    pub files_returned: usize,
    /// Photo rows the job carried into the destination `.turbocull.db` (PLF-07).
    pub photos_merged: usize,
    /// Files a rename Roll Back (or a cancelled rename) put back under their old names.
    pub names_restored: usize,
    /// Why the job stopped after its journal was written; finished files are kept.
    pub failed: Option<PlainError>,
    /// The job could not end cleanly, so the journal stays and the next start offers Finish
    /// and Roll Back.
    pub journal_kept: bool,
}

impl PlainReport {
    fn of(plan: &TransferPlan) -> Self {
        Self {
            kind: plan.kind,
            photos: plan.bundles.len(),
            files_total: plan.file_count(),
            skipped: plan.skipped.clone(),
            ..Self::default()
        }
    }
}

/// An unfinished plain job found in the journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterruptedJob {
    pub id: String,
    pub kind: TransferKind,
    /// The job gives files new names.
    pub renames: bool,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub files_done: usize,
    pub files_total: usize,
}

/// Runs `work` on its own thread. Progress events may be dropped; the last one and
/// `Finished` are always sent.
pub fn spawn_plain(
    work: PlainWork,
    journal: PathBuf,
    lock_directory: PathBuf,
    cancellation: CancellationToken,
) -> io::Result<Receiver<PlainEvent>> {
    let (sender, receiver) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("turbocull-plain-job".into())
        .spawn(move || {
            super::priority::lower_current_thread();
            let mut last = None;
            let mut on_progress = |progress| {
                last = Some(progress);
                let _ = sender.try_send(PlainEvent::Progress(progress));
            };
            let result = match work {
                PlainWork::Run(folders, operation) => run_plain(
                    folders,
                    &operation,
                    &journal,
                    &cancellation,
                    &mut on_progress,
                ),
                PlainWork::Finish(id) => finish(
                    &id,
                    &journal,
                    &lock_directory,
                    &cancellation,
                    &mut on_progress,
                ),
                PlainWork::RollBack(id) => roll_back(&id, &journal, &lock_directory),
            };
            if let Some(progress) = last {
                let _ = sender.send(PlainEvent::Progress(progress));
            }
            let _ = sender.send(PlainEvent::Finished(Box::new(result)));
        })?;
    Ok(receiver)
}

/// Unfinished plain jobs, oldest first. A missing journal file holds none.
pub fn interrupted_jobs(journal: &Path) -> Result<Vec<InterruptedJob>, PlainError> {
    if !journal.exists() {
        return Ok(Vec::new());
    }
    let store = PlainJournal::open(journal)?;
    let mut jobs = Vec::new();
    for record in store.jobs()? {
        let plan = decoded(&record)?;
        jobs.push(InterruptedJob {
            files_done: files_done(&store, &record.id, &plan)?,
            files_total: plan.file_count(),
            kind: plan.kind,
            renames: members(&plan).any(|(_, file)| file.destination_name != file.source_name),
            id: record.id,
            source: PathBuf::from(record.source),
            destination: PathBuf::from(record.destination),
        });
    }
    Ok(jobs)
}

/// Files of a journalled job at their final names and places.
fn files_done(store: &PlainJournal, id: &str, plan: &TransferPlan) -> Result<usize, PlainError> {
    if plan.kind != TransferKind::Rename {
        return Ok(files::Stages::read(store, id)?.done(plan.kind).len());
    }
    let left = store.members(id, STAGE_FILE_TO_TEMPORARY)?;
    let published = store.members(id, STAGE_FILE_PUBLISHED)?;
    Ok(members(plan)
        .filter(|(member, file)| {
            published.contains(member) || (file.direct && left.contains(member))
        })
        .count())
}

/// Runs a plain job on every root photo of the source with its companions and sidecars
/// (PLF-04). A template with a capture field reads each photo's EXIF head once (PLF-06).
/// Nothing changes before the plan is journalled.
pub fn run_plain(
    folders: PlainFolders,
    operation: &PlainOperation,
    journal: &Path,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<PlainReport, PlainError> {
    let renaming = operation.kind == TransferKind::Rename;
    if renaming != folders.destination.is_none() {
        return Err(FolderSessionError::Transfer(TransferError::InvalidPlan).into());
    }
    let folder_database = regular_file(folders.source(), FOLDER_DATABASE)?.is_some();
    let source_rows = if operation.read_only_source {
        // Only a copy leaves the source folder unchanged (OWN-2026-12-01-b).
        if operation.kind != TransferKind::Copy {
            return Err(PlainError::ReadOnlySource(folders.source().to_owned()));
        }
        // With no folder `.turbocull.db` the job does no database work and asks nothing,
        // even when this computer holds edits of the folder (OWN-2026-12-01-c).
        if !folder_database {
            None
        } else {
            match (
                rows::newer_local_edits(&folders)?,
                operation.source_decisions,
            ) {
                (true, None) => {
                    return Err(PlainError::NewerLocalEdits(folders.source().to_owned()));
                }
                (true, Some(SourceDecisions::ThisComputer)) => Some(rows::SourceRows::ThisComputer),
                _ => Some(rows::SourceRows::FolderDatabase),
            }
        }
    } else {
        folder_database.then_some(rows::SourceRows::Direct)
    };
    let id = plain_id()?;
    let provider = NativeProvider::new(&folders.source);
    let listed = list_root(&provider, cancellation)?;
    let mut entries = Vec::with_capacity(listed.len());
    for (name, file) in &listed {
        let metadata = provider
            .metadata(file, cancellation)
            .map_err(FolderSessionError::Provider)?;
        entries.push(SourceEntry {
            name: name.clone(),
            size: metadata.size_bytes.ok_or(FolderSessionError::Provider(
                ProviderError::Unsupported("file size"),
            ))?,
            version: metadata.version.unwrap_or_default(),
        });
    }
    let mut occupied = HashSet::new();
    for entry in fs::read_dir(folders.destination()).map_err(io_error)? {
        occupied.insert(fold_name(
            &entry.map_err(io_error)?.file_name().to_string_lossy(),
        ));
    }
    let references: HashMap<String, FileRef> = listed.into_iter().collect();
    let opened = preflight::Opened::open(&folders, source_rows, renaming)?;
    let prepared = (|| {
        if let Some(rows) = opened.rows() {
            // A name with a record in the target database is taken too (PLF-12).
            let names = rows.target_names()?;
            occupied.extend(names.iter().map(|name| fold_name(name)));
        }
        let photos = capture_fields(operation, &provider, &references, &entries, cancellation)?;
        let job = preflight::Preflight {
            id: &id,
            operation,
            entries: &entries,
            occupied: &occupied,
            target: folders.target(),
            rows: opened.rows(),
        };
        let planned = preflight::plan(&job, photos)?;
        if planned.plan.bundles.is_empty() {
            return Ok((planned, None));
        }
        opened.check(&planned.plan)?;
        let location = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| FolderSessionError::Database(DatabaseError::InvalidOperationJournal))
        };
        let record = PlainJobRecord {
            id: id.clone(),
            source: location(folders.source())?,
            destination: location(folders.destination())?,
            plan: planned.plan.to_json(),
            created_at: now()?,
        };
        let mut store = open_journal(journal)?;
        if let Some(mode) = source_rows {
            let photos: Vec<u32> = rows::photos(&planned.plan)
                .into_iter()
                .map(|(primary, _)| primary)
                .collect();
            store.prepare_with(&record, &photos, mode.stage())?;
        } else {
            store.prepare(&record)?;
        }
        Ok((planned, Some(store)))
    })();
    let (planned, store) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            opened.discard();
            return Err(error);
        }
    };
    let mut report = PlainReport {
        left_in_place: planned.left_in_place,
        ..PlainReport::of(&planned.plan)
    };
    let Some(mut store) = store else {
        opened.discard();
        return Ok(report);
    };
    let (mut databases, mut own_rows) = match opened {
        preflight::Opened::None => (None, None),
        preflight::Opened::Transfer(databases) => (Some(databases), None),
        preflight::Opened::Rename(rows) => (None, Some(rows)),
    };
    if renaming {
        rename::run(
            &folders,
            &mut store,
            &planned.plan,
            own_rows.as_mut(),
            cancellation,
            on_progress,
            &mut report,
        );
        rename::close(own_rows, &mut report);
    } else {
        let job = files::Job {
            folders: &folders,
            provider: &provider,
            references: &references,
            id: &id,
            plan: &planned.plan,
        };
        let stages = files::Stages::default();
        let rows = databases.as_mut();
        job.run(
            &mut store,
            stages,
            rows,
            cancellation,
            on_progress,
            &mut report,
        );
    }
    close_databases(databases, &mut report);
    Ok(report)
}

/// Closes the job's folder databases; a failed close is reported.
fn close_databases(databases: Option<rows::Databases>, report: &mut PlainReport) {
    if let Some(Err(error)) = databases.map(rows::Databases::close) {
        report.failed.get_or_insert(error);
    }
}

/// The job's photos; a template with a capture field reads each photo's EXIF head once
/// (PLF-06), any other reads no photo bytes.
fn capture_fields(
    operation: &PlainOperation,
    provider: &NativeProvider<'_>,
    references: &HashMap<String, FileRef>,
    entries: &[SourceEntry],
    cancellation: &CancellationToken,
) -> Result<Vec<turbocull_core::transfer::TransferPhoto>, PlainError> {
    let mut photos = plain_photos(entries);
    if let Some(template) = &operation.naming
        && template.reads_capture_fields()
    {
        for photo in &mut photos {
            let (Some((format, _)), Some(reference)) = (
                PhotoFormat::of(&photo.relative_path),
                references.get(&photo.relative_path),
            ) else {
                continue;
            };
            fault::reached(fault::PLAIN_CAPTURE_READ);
            let metadata = read_photo_metadata(provider, reference, format, cancellation).map_err(
                |error| match error {
                    DiscoveryError::Provider(error) => FolderSessionError::Provider(error),
                    DiscoveryError::Metadata(_) => FolderSessionError::Transfer(
                        TransferError::SourceChanged(photo.relative_path.clone()),
                    ),
                },
            )?;
            with_capture_fields(photo, metadata);
        }
    }
    Ok(photos)
}

/// Finishes an interrupted plain job from its journalled stages; repeating it is harmless.
pub fn finish(
    id: &str,
    journal: &Path,
    lock_directory: &Path,
    cancellation: &CancellationToken,
    on_progress: &mut impl FnMut(TransferProgress),
) -> Result<PlainReport, PlainError> {
    let store = open_journal(journal)?;
    let (record, plan) = journalled(&store, id)?;
    match plan.kind {
        TransferKind::Rename => rename::finish(
            store,
            &record,
            &plan,
            lock_directory,
            cancellation,
            on_progress,
        ),
        _ => files::finish(
            store,
            &record,
            &plan,
            lock_directory,
            cancellation,
            on_progress,
        ),
    }
}

/// Rolls back an interrupted plain job: a copy removes its temporary files and keeps finished
/// files; a move also puts its files back when the source folder exists; a rename puts every
/// old name back (PLF-16).
pub fn roll_back(
    id: &str,
    journal: &Path,
    lock_directory: &Path,
) -> Result<PlainReport, PlainError> {
    let store = open_journal(journal)?;
    let (record, plan) = journalled(&store, id)?;
    match plan.kind {
        TransferKind::Rename => rename::roll_back(store, &record, &plan, lock_directory),
        _ => files::roll_back(store, &record, &plan, lock_directory),
    }
}

/// Every planned file with its journal member index, in plan order.
fn members(plan: &TransferPlan) -> impl Iterator<Item = (u32, &PlannedFile)> {
    plan.bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .enumerate()
        .map(|(index, file)| (u32::try_from(index).unwrap_or(u32::MAX), file))
}

fn open_journal(path: &Path) -> Result<PlainJournal, PlainError> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io_error)?;
    }
    Ok(PlainJournal::open(path)?)
}

/// The journalled job `id` and its plan; a plan that does not decode is refused.
fn journalled(
    store: &PlainJournal,
    id: &str,
) -> Result<(PlainJobRecord, TransferPlan), PlainError> {
    let record = store.job(id)?.ok_or(DatabaseError::OperationNotFound)?;
    let plan = decoded(&record)?;
    Ok((record, plan))
}

fn decoded(record: &PlainJobRecord) -> Result<TransferPlan, PlainError> {
    match TransferPlan::from_json(&record.plan) {
        Ok(plan) if plan.operation_id == record.id => Ok(plan),
        _ => Err(DatabaseError::InvalidOperationJournal.into()),
    }
}

fn now() -> Result<i64, FolderSessionError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs()).ok())
        .ok_or(FolderSessionError::Database(
            DatabaseError::ClockUnavailable,
        ))
}

/// A unique plain-job ID, valid as a transfer operation ID.
fn plain_id() -> Result<String, FolderSessionError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| FolderSessionError::Database(DatabaseError::ClockUnavailable))?
        .as_nanos();
    Ok(format!(
        "plain-{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ))
}
