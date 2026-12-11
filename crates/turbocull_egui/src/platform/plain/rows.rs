//! Folder databases in plain Copy and Move (design 10.5, PLF-07, PLF-09, OWN-2026-12-01-b).
//! When the source has a `.turbocull.db`, both folders open in direct mode for the job. The
//! photo rows of the job's files travel by name with their open records. A check before any
//! change refuses records the destination already has. The rows of finished photos merge in
//! one transaction after the files; a move then retires them at the source. The plain-job
//! journal records each step per photo, so Finish and Roll Back repeat or undo it. While
//! **Read-only source folder** is on, the source is only read (PLF-10).

use super::*;
use crate::platform::{FolderSession, LocalStateAccess};
use turbocull_core::db::{LocalDatabase, PlainRows};
use turbocull_core::settings::SqliteDurability;

/// The job's photos whose rows travel (their primary members), recorded with the plan.
const STAGE_ROWS_PLANNED: &str = "rows_planned";
/// Photos whose rows are in the destination database.
pub(super) const STAGE_ROWS_MERGED: &str = "rows_merged";
/// Move: photos whose source rows are retired.
pub(super) const STAGE_ROWS_RETIRED: &str = "rows_retired";
/// Move: photos whose source rows may be retired. Recorded before the source commit, so Roll
/// Back brings them back even when the app stopped before [`STAGE_ROWS_RETIRED`].
const STAGE_ROWS_RETIRING: &str = "rows_retiring";
/// Plain jobs write folder databases with full durability.
const DURABILITY: SqliteDurability = SqliteDurability::Full;

/// The primary member of each photo (its first planned file), with the photo's members.
pub(super) fn photos(plan: &TransferPlan) -> Vec<(u32, Vec<u32>)> {
    let mut next = 0_u32;
    plan.bundles
        .iter()
        .map(|bundle| {
            let primary = next;
            next = next.saturating_add(u32::try_from(bundle.files.len()).unwrap_or(u32::MAX));
            (primary, (primary..next).collect())
        })
        .collect()
}

/// Where a plain job reads its source rows. The plan's photos are journalled under this
/// mode's stage, so Finish and Roll Back read them from the same place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SourceRows {
    /// The source `.turbocull.db` in direct mode; a move retires rows there.
    Direct,
    /// Read-only source: this computer's copy of the folder's decisions, merged with the
    /// folder database as a culling open in local-copy mode does (PLF-10).
    ThisComputer,
    /// Read-only source: the folder `.turbocull.db`, opened read-only.
    FolderDatabase,
}

impl SourceRows {
    const ALL: [Self; 3] = [Self::Direct, Self::ThisComputer, Self::FolderDatabase];

    pub(super) fn stage(self) -> &'static str {
        match self {
            Self::Direct => STAGE_ROWS_PLANNED,
            Self::ThisComputer => "rows_planned_this_computer",
            Self::FolderDatabase => "rows_planned_folder_read_only",
        }
    }

    /// The journalled mode of job `id`; `None` when it planned no database work.
    fn of_job(store: &PlainJournal, id: &str) -> Result<Option<Self>, DatabaseError> {
        for mode in Self::ALL {
            if !store.members(id, mode.stage())?.is_empty() {
                return Ok(Some(mode));
            }
        }
        Ok(None)
    }
}

/// The job journalled database work.
pub(super) fn planned(store: &PlainJournal, id: &str) -> Result<bool, DatabaseError> {
    Ok(SourceRows::of_job(store, id)?.is_some())
}

/// True when this computer holds decisions of the source folder that its `.turbocull.db`
/// does not have yet (PLF-10).
pub(super) fn newer_local_edits(folders: &PlainFolders) -> Result<bool, PlainError> {
    let session = FolderSession::with_lock(Arc::clone(&folders.source), &folders.local_directory)?;
    Ok(session.unpublished_local_copy()?.is_some())
}

/// The source side of [`Databases`].
enum Source {
    /// Direct mode, or this computer's copy of a read-only source.
    Session(FolderSession),
    /// The folder database of a read-only source.
    ReadOnly(LocalDatabase),
}

/// Both folder databases of a plain copy or move. The destination is open in direct mode;
/// the source as [`SourceRows`] says.
pub(super) struct Databases {
    mode: SourceRows,
    source: Source,
    destination: FolderSession,
}

impl Databases {
    /// The databases of a journalled job that planned database work, when its source rows
    /// are still there; `None` otherwise. A read-only job whose local copy is gone reads the
    /// folder database instead.
    pub(super) fn for_job(
        store: &PlainJournal,
        id: &str,
        folders: &PlainFolders,
    ) -> Result<Option<Self>, PlainError> {
        let Some(mode) = SourceRows::of_job(store, id)? else {
            return Ok(None);
        };
        let folder_database = regular_file(folders.source(), FOLDER_DATABASE)?.is_some();
        let mode = match mode {
            SourceRows::ThisComputer
                if FolderSession::with_lock(
                    Arc::clone(&folders.source),
                    &folders.local_directory,
                )?
                .local_state_exists()? =>
            {
                mode
            }
            SourceRows::Direct if folder_database => mode,
            SourceRows::ThisComputer | SourceRows::FolderDatabase if folder_database => {
                SourceRows::FolderDatabase
            }
            _ => return Ok(None),
        };
        Self::open(folders, mode).map(Some)
    }

    /// Opens the source rows as `mode` says and the destination `.turbocull.db` (created when
    /// missing). Refused, with nothing changed, when the destination cannot hold it or this
    /// computer has decisions of a folder in direct mode that its database does not have yet.
    pub(super) fn open(folders: &PlainFolders, mode: SourceRows) -> Result<Self, PlainError> {
        let source = match mode {
            SourceRows::Direct => Source::Session(open_session(folders, &folders.source, false)?),
            SourceRows::ThisComputer => {
                let mut session = FolderSession::with_lock(
                    Arc::clone(&folders.source),
                    &folders.local_directory,
                )?;
                session.open_local_database(DURABILITY, LocalStateAccess::Open)?;
                Source::Session(session)
            }
            SourceRows::FolderDatabase => Source::ReadOnly(LocalDatabase::open_folder_read_only(
                &folders.source().join(FOLDER_DATABASE),
            )?),
        };
        let destination = match &folders.destination {
            Some(lock) => open_session(folders, lock, true),
            None => Err(FolderSessionError::Transfer(TransferError::InvalidPlan).into()),
        };
        match destination {
            Ok(destination) => Ok(Self {
                mode,
                source,
                destination,
            }),
            Err(error) => {
                let _ = close_source(source);
                Err(error)
            }
        }
    }

    /// The source rows at `names`.
    fn source_rows(&self, names: &[String]) -> Result<PlainRows, PlainError> {
        Ok(match &self.source {
            Source::Session(session) => session.db()?.plain_rows(names)?,
            Source::ReadOnly(database) => database.plain_rows(names)?,
        })
    }

    /// The source session for a move's changes; refused for a read-only source.
    fn writable_source(&mut self) -> Result<&mut FolderSession, PlainError> {
        match (&mut self.source, self.mode) {
            (Source::Session(session), SourceRows::Direct) => Ok(session),
            _ => Err(FolderSessionError::ReadOnlySource.into()),
        }
    }

    /// Refuses the job, with nothing changed, when the destination database has a record at
    /// a name of a carried row or a photo with its matching key. Records at the names the job
    /// overwrites do not count: the merge retires them (OWN-2026-12-01-e).
    pub(super) fn check(&self, plan: &TransferPlan) -> Result<(), PlainError> {
        let all: Vec<&PlannedBundle> = plan.bundles.iter().collect();
        let rows = carried(self.source_rows(&source_names(&all))?, &all)?;
        let overlap = self
            .destination
            .db()?
            .plain_overlap(&rows, &self.overwritten(&all)?)?;
        if overlap.is_empty() {
            Ok(())
        } else {
            Err(PlainError::DatabaseOverlap(overlap))
        }
    }

    /// The destination records at the names that `bundles` overwrite.
    fn overwritten(&self, bundles: &[&PlannedBundle]) -> Result<PlainRows, PlainError> {
        let names: Vec<String> = bundles
            .iter()
            .flat_map(|bundle| &bundle.files)
            .filter(|file| file.replaces.is_some())
            .map(|file| file.destination_name.clone())
            .collect();
        if names.is_empty() {
            return Ok(PlainRows::default());
        }
        Ok(self.destination.db()?.plain_rows(&names)?)
    }

    /// Merges the rows of every photo whose files are all in `done` and not merged yet, then,
    /// for a move, retires them at the source. Returns how many photo rows it merged. A row
    /// keeps its version (the destination file's) only when its recorded version is the
    /// version the job checked before it changed the file.
    pub(super) fn settle(
        &mut self,
        store: &mut PlainJournal,
        id: &str,
        plan: &TransferPlan,
        done: &HashSet<u32>,
        target: &FolderLock,
        cancellation: &CancellationToken,
    ) -> Result<usize, PlainError> {
        let finished: Vec<(u32, &PlannedBundle)> = photos(plan)
            .into_iter()
            .zip(&plan.bundles)
            .filter(|((_, members), _)| members.iter().all(|member| done.contains(member)))
            .map(|((primary, _), bundle)| (primary, bundle))
            .collect();
        let merged = store.members(id, STAGE_ROWS_MERGED)?;
        let (fresh, bundles) = unzip(finished.iter().filter(|(p, _)| !merged.contains(p)));
        let mut count = 0;
        if !fresh.is_empty() {
            let mut rows = self.source_rows(&source_names(&bundles))?;
            let files: HashMap<&str, &PlannedFile> = bundles
                .iter()
                .flat_map(|bundle| &bundle.files)
                .map(|file| (file.source_name.as_str(), file))
                .collect();
            refresh_versions(&mut rows, &files, target, cancellation)?;
            // An overwritten file's record is retired in the same step (as XFR-42); the
            // record of the same photo settles its decision first (PLF-13).
            let overwritten = self.overwritten(&bundles)?;
            count = self.destination.db_mut()?.merge_plain_rows(
                &overwritten,
                &carried(rows, &bundles)?,
                Some(id),
                plan.decisions,
            )?;
            store.record(id, &fresh, STAGE_ROWS_MERGED)?;
            fault::reached(fault::PLAIN_ROWS);
        }
        if plan.kind == TransferKind::Move {
            let retired = store.members(id, STAGE_ROWS_RETIRED)?;
            let (members, bundles) = unzip(finished.iter().filter(|(p, _)| !retired.contains(p)));
            if !members.is_empty() {
                let rows = self.source_rows(&source_names(&bundles))?;
                let source = self.writable_source()?;
                store.record(id, &members, STAGE_ROWS_RETIRING)?;
                source.db_mut()?.remove_plain_rows(&rows, Some(id))?;
                source.note_moved_sources();
                fault::reached(fault::PLAIN_RETIRED);
                store.record(id, &members, STAGE_ROWS_RETIRED)?;
                fault::reached(fault::PLAIN_ROWS);
            }
        }
        Ok(count)
    }

    /// Move Roll Back: rows of retired photos go back to the source; every merged row
    /// leaves the destination. A photo whose retirement started counts as retired: the
    /// import skips a row the source still has. Repeating it is harmless.
    pub(super) fn take_back(
        &mut self,
        store: &PlainJournal,
        id: &str,
        plan: &TransferPlan,
    ) -> Result<(), PlainError> {
        let mut retired = store.members(id, STAGE_ROWS_RETIRED)?;
        retired.extend(store.members(id, STAGE_ROWS_RETIRING)?);
        let merged = store.members(id, STAGE_ROWS_MERGED)?;
        let photos = photos(plan);
        let pick = |set: &HashSet<u32>| -> Vec<&PlannedBundle> {
            photos
                .iter()
                .zip(&plan.bundles)
                .filter(|((primary, _), _)| set.contains(primary))
                .map(|(_, bundle)| bundle)
                .collect()
        };
        let (retired, merged) = (pick(&retired), pick(&merged));
        if !retired.is_empty() {
            let at_target = self
                .destination
                .db()?
                .plain_rows(&destination_names(&retired))?;
            let mut back = returned(at_target, &retired)?;
            for row in &mut back.photos {
                row.photo.file_version.clear();
            }
            self.writable_source()?.db_mut()?.import_plain_rows(&back)?;
        }
        if !merged.is_empty() {
            let rows = self
                .destination
                .db()?
                .plain_rows(&destination_names(&merged))?;
            self.destination.db_mut()?.remove_plain_rows(&rows, None)?;
        }
        Ok(())
    }

    /// Closes both databases. A destination database the job created and left empty is
    /// removed, as is a source database a move emptied.
    pub(super) fn close(self) -> Result<(), PlainError> {
        let source = close_source(self.source);
        self.destination.close_and_clean_up(DURABILITY)?;
        source
    }
}

fn close_source(source: Source) -> Result<(), PlainError> {
    match source {
        Source::Session(session) => {
            session.close_and_clean_up(DURABILITY)?;
        }
        Source::ReadOnly(database) => database.close()?,
    }
    Ok(())
}

impl preflight::JobRows for Databases {
    fn source_rows(&self, names: &[String]) -> Result<PlainRows, PlainError> {
        Databases::source_rows(self, names)
    }

    fn target_rows(&self, names: &[String]) -> Result<PlainRows, PlainError> {
        Ok(self.destination.db()?.plain_rows(names)?)
    }

    fn target_names(&self) -> Result<HashSet<String>, PlainError> {
        Ok(self.destination.db()?.plain_record_names()?)
    }
}

/// Runs `work` with `databases`, then closes them; the first error wins.
pub(super) fn with_databases<T>(
    mut databases: Option<Databases>,
    work: impl FnOnce(Option<&mut Databases>) -> Result<T, PlainError>,
) -> Result<T, PlainError> {
    let result = work(databases.as_mut());
    let closed = databases.map_or(Ok(()), Databases::close);
    let value = result?;
    closed?;
    Ok(value)
}

/// Opens the `.turbocull.db` of `lock`'s folder in direct mode (`destination`: created when
/// missing). Refused, with nothing changed, when the folder cannot hold it or this computer
/// has decisions of the folder that its database does not have yet.
pub(super) fn open_session(
    folders: &PlainFolders,
    lock: &Arc<FolderLock>,
    destination: bool,
) -> Result<FolderSession, PlainError> {
    let folder = lock.folder().to_owned();
    let mut session = FolderSession::with_lock(Arc::clone(lock), &folders.local_directory)?;
    let opened = if destination {
        session.open_transfer_destination(DURABILITY, LocalStateAccess::Open)
    } else {
        session.open_database(DURABILITY, LocalStateAccess::Open, false)
    };
    match opened {
        Ok(()) if session.is_direct() => Ok(session),
        Ok(()) => {
            let _ = session.close_and_clean_up(DURABILITY);
            Err(PlainError::FolderNotWritable(folder))
        }
        Err(
            FolderSessionError::UnpublishedLocalCopy(_)
            | FolderSessionError::DestinationUnpublishedLocalCopy(_),
        ) => Err(PlainError::UnpublishedLocalEdits(folder)),
        Err(error) => Err(error.into()),
    }
}

/// Sets each row's version to its file's live version at `target` when the recorded version
/// is the version the job checked before it changed the file; otherwise clears it, so the
/// next open reads that header. `files` maps each row's name to its planned file.
pub(super) fn refresh_versions(
    rows: &mut PlainRows,
    files: &HashMap<&str, &PlannedFile>,
    target: &FolderLock,
    cancellation: &CancellationToken,
) -> Result<(), PlainError> {
    let provider = NativeProvider::new(target);
    let live: HashMap<String, FileRef> = list_root(&provider, cancellation)?.into_iter().collect();
    for row in &mut rows.photos {
        let trusted = files.get(row.photo.relative_path.as_str()).filter(|file| {
            !row.photo.file_version.is_empty() && row.photo.file_version == file.source_version
        });
        row.photo.file_version = match trusted.and_then(|file| live.get(&file.destination_name)) {
            Some(reference) => provider
                .metadata(reference, cancellation)
                .map_err(FolderSessionError::Provider)?
                .version
                .unwrap_or_default(),
            None => Vec::new(),
        };
    }
    Ok(())
}

fn unzip<'a>(
    photos: impl Iterator<Item = &'a (u32, &'a PlannedBundle)>,
) -> (Vec<u32>, Vec<&'a PlannedBundle>) {
    photos.map(|(primary, bundle)| (*primary, *bundle)).unzip()
}

fn source_names(bundles: &[&PlannedBundle]) -> Vec<String> {
    let files = bundles.iter().flat_map(|bundle| &bundle.files);
    files.map(|file| file.source_name.clone()).collect()
}

fn destination_names(bundles: &[&PlannedBundle]) -> Vec<String> {
    let files = bundles.iter().flat_map(|bundle| &bundle.files);
    files.map(|file| file.destination_name.clone()).collect()
}

/// `rows` read at the source names of `bundles`, under their destination names.
fn carried(rows: PlainRows, bundles: &[&PlannedBundle]) -> Result<PlainRows, PlainError> {
    let names: HashMap<&str, &str> = bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .map(|file| (file.source_name.as_str(), file.destination_name.as_str()))
        .collect();
    renamed(rows, &names)
}

/// `rows` read at the destination names of `bundles`, under their source names.
fn returned(rows: PlainRows, bundles: &[&PlannedBundle]) -> Result<PlainRows, PlainError> {
    let names: HashMap<&str, &str> = bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .map(|file| (file.destination_name.as_str(), file.source_name.as_str()))
        .collect();
    renamed(rows, &names)
}

/// `rows` under the names `names` gives them; a new name takes its matching key (PLF-08).
pub(super) fn renamed(
    mut rows: PlainRows,
    names: &HashMap<&str, &str>,
) -> Result<PlainRows, PlainError> {
    let name = |name: &str| {
        names
            .get(name)
            .map_or_else(|| name.to_owned(), |new| (*new).to_owned())
    };
    rows.photos = rows
        .photos
        .into_iter()
        .map(|row| {
            let new = name(&row.photo.relative_path);
            row.renamed(&new)
        })
        .collect::<Result<_, _>>()?;
    for sidecar in &mut rows.sidecars {
        sidecar.relative_path = name(&sidecar.relative_path);
    }
    Ok(rows)
}
