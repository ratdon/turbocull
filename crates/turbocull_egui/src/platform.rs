use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::db::{
    BulkEdit, BulkEditOutcome, CleanupBlock, ConflictChoice, DatabaseError, EditOutcome,
    GapGrouping, GroupOutcome, LocalDatabase, ObservationOutcome, PageRequest, PageWindow,
    PhotoCursor, PhotoDecision, PhotoKey, PhotoPage, PortableConflict, REVIEW_PAGE_LIMIT,
    ReviewablePhoto, SelectedPhotoState, StackSummary, SyncStatus, UngroupOutcome,
    UnresolvedPhotoAlternative,
};
use turbocull_core::discovery::{
    CameraMetadata, DiscoveryError, PhotoFormat, metadata_hash, read_photo_metadata,
};
use turbocull_core::filesystem::{FileSystemProvider, ProviderError, RelativeLocator};
use turbocull_core::jobs::{CancellationToken, ReadClass, ReadThrottle};
use turbocull_core::last_view::{LastView, MAX_LAST_VIEW_BYTES};
use turbocull_core::preview::{
    EmbeddedPreview, PreviewError, PreviewPurpose, extract_embedded_jpeg_for, read_source_jpeg,
};
use turbocull_core::recent_paths::{MAX_RECENT_DOCUMENT_BYTES, RecentPaths};
use turbocull_core::recent_templates::{MAX_RECENT_TEMPLATES_BYTES, RecentTemplates};
use turbocull_core::review::{PhotoFilter, PhotoOrder, PhotoRecordKey, PhotoView};
use turbocull_core::settings::{MAX_DOCUMENT_BYTES, Settings, SettingsError, SqliteDurability};

pub mod cpu;
pub mod export;
#[doc(hidden)]
pub mod fault;
pub mod folder_lock;
pub mod locations;
pub mod memory;
pub mod native_provider;
pub mod open;
mod page_answer;
pub mod page_worker;
pub mod plain;
pub mod priority;
pub mod rotate;
pub mod scan;
pub mod scan_copies;
pub mod sessions;
pub mod transfer;
pub mod xmp;

mod direct;
mod earlier_state;
mod groups;
pub mod identity_recovery;
mod idle;
mod queries;
mod state;
mod store;
pub mod worker_edits;
pub mod worker_frame;
pub mod worker_grid;
pub mod worker_reads;
pub mod worker_start;

pub use idle::ReopenEnd;
pub use store::*;
pub use worker_start::JobSeed;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// `.turbocull.db-<pid>-<nanos>-<n>.tmp`, the staged snapshot name used by Sync Now.
fn is_staged_snapshot(name: &str) -> bool {
    name.strip_prefix(".turbocull.db-")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|middle| {
            let parts: Vec<_> = middle.split('-').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

/// Deletes snapshots an interrupted Sync Now left behind. Only the folder lock holder
/// stages them here, so under the lock none can belong to a running sync.
fn remove_stale_snapshots(folder: &Path) -> Result<(), FolderSessionError> {
    for entry in fs::read_dir(folder).map_err(FolderSessionError::StateIo)? {
        let entry = entry.map_err(FolderSessionError::StateIo)?;
        if entry.file_name().to_str().is_some_and(is_staged_snapshot)
            && entry
                .file_type()
                .map_err(FolderSessionError::StateIo)?
                .is_file()
        {
            fs::remove_file(entry.path()).map_err(FolderSessionError::StateIo)?;
        }
    }
    Ok(())
}

#[derive(Debug)]
pub enum SettingsStoreError {
    Io(io::Error),
    Settings(SettingsError),
    InvalidPath,
}

#[derive(Debug)]
pub enum FolderSessionError {
    LocalStorageUnavailable,
    Lock(folder_lock::FolderLockError),
    StateIo(io::Error),
    InvalidLocalStatePath,
    DatabaseAlreadyOpen,
    DatabaseNotOpen,
    /// The saved state at this folder's path belongs to an earlier folder that used the same
    /// path (deleted or replaced since). Nothing was changed; open again with
    /// [`LocalStateAccess::SetAsideEarlier`] or [`LocalStateAccess::DeleteEarlier`].
    EarlierFolderState(EarlierState),
    /// The name that would keep an earlier folder's state aside is already used.
    EarlierStateNameTaken,
    /// The earlier folder's saved state is open in another window or instance.
    EarlierStateInUse,
    /// Another connection still uses this folder's saved state; nothing was deleted.
    LocalStateInUse,
    /// Direct mode was refused because this computer holds decisions for this same folder
    /// that are not in its `.turbocull.db` yet (design Section 14.0 item 4). Nothing changed.
    UnpublishedLocalCopy(EarlierState),
    /// A copy or move destination was refused for the same reason as
    /// [`Self::UnpublishedLocalCopy`]; no file changed. The user opens that folder and merges
    /// first.
    DestinationUnpublishedLocalCopy(EarlierState),
    /// The folder's `.turbocull.db` has a version or layout this build cannot open in direct
    /// mode. It was left unchanged.
    FolderDatabaseUnrecognized(DatabaseError),
    /// The folder's `.turbocull.db` is the working database; there is nothing to sync.
    DirectMode,
    InvalidPortableStatePath,
    PortableDatabaseBusy,
    PortableStateChanged,
    PortableIdentityUncertain,
    ReadOnlySource,
    DestinationReadOnly,
    SameFolder,
    /// A chosen path that is not an existing plain folder (or file, for a merge).
    NotAFolder(PathBuf),
    /// No photo in a chosen database matches a present photo of this folder.
    NoMatchingPhotos,
    /// Several retained identity candidates at one path require individual review.
    MultiplePhotoCandidates(String),
    /// A retained session changed after it was listed; nothing was deleted.
    RetainedSessionChanged,
    /// Interrupted copy, move or rename journals must be finished before a scan, which
    /// could otherwise record half-renamed files as new or changed photos.
    InterruptedOperations(usize),
    /// The destination folder became unavailable during an active transfer (offline,
    /// permission revoked, drive removed). The job is paused and awaits user action.
    DestinationUnavailable(PathBuf),
    /// The sync operation was cancelled by the user during the publish phase.
    SyncCancelled,
    /// These destination folders have retained local state from another physical folder at
    /// the same path; nothing was changed. Run again with consent to start separate state.
    DestinationStateFromOtherFolder(Vec<PathBuf>),
    Transfer(turbocull_core::transfer::TransferError),
    /// Photos whose destination names are taken while the collision policy is Ask; nothing
    /// was changed. Answer with per-photo choices and run the job again.
    CollisionChoices(Vec<transfer::FolderCollision>),
    /// Photos whose matched destination row holds a different decision with the same edit
    /// time while no [`turbocull_core::transfer::DecisionChoice`] was given; nothing was
    /// changed. Answer once for the job and run it again (design Section 10.3).
    DecisionChoices(Vec<transfer::FolderDecisionTie>),
    Export(turbocull_core::export::ExportError),
    /// A conversion target root or leaf that is not a plain existing folder.
    ExportTarget(PathBuf),
    Provider(ProviderError),
    Database(DatabaseError),
    Preview(PreviewError),
    /// Direct mode: the folder database, closed for idleness, could not be reopened (the
    /// drive is asleep, removed or the folder changed). Nothing was written. Every database
    /// use fails with this, without touching the drive, until
    /// [`FolderSession::retry_database`] succeeds (design Section 14.0 item 9). Holds the
    /// reason as text.
    FolderDriveUnavailable(String),
    /// The database worker did not answer a state read within the wait (plan B5b); the
    /// drive may be asleep or stalled. Nothing was changed; the caller keeps its state.
    DatabaseNotResponding(std::time::Duration),
    /// The database worker could not open its connection (plan B5f-4); holds the reason as
    /// text. Nothing was changed; the next request starts the worker again.
    DatabaseWorkerOpen(String),
}

impl FolderSessionError {
    /// The folder database did not answer or could not be reached; nothing was changed and
    /// the photos are not in question, so the caller keeps what it shows.
    pub fn database_unreachable(&self) -> bool {
        matches!(
            self,
            Self::FolderDriveUnavailable(_)
                | Self::DatabaseNotResponding(_)
                | Self::DatabaseWorkerOpen(_)
        )
    }
}

/// How a folder's local state is opened (design Section 14.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalStateAccess {
    /// Creates this folder's local state, or resumes saved state bound to this same physical
    /// folder. Saved state of an earlier folder at the same path is refused with
    /// [`FolderSessionError::EarlierFolderState`].
    Open,
    /// After the user agreed: renames an earlier folder's saved state, unchanged, to that
    /// folder's own key, then opens this folder with fresh state.
    SetAsideEarlier,
    /// After the user agreed: deletes an earlier folder's saved state, then opens this folder
    /// with fresh state.
    DeleteEarlier,
}

/// Saved state on this computer that belongs to an earlier folder at the same path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EarlierState {
    /// The folder path recorded when that state was bound.
    pub folder: String,
    pub photos: i64,
    pub decided_photos: i64,
    pub pending_sync: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionCleanup {
    Removed,
    Retained(CleanupBlock),
    /// Direct mode: the folder database was checkpointed and closed; this computer kept no
    /// decision copy.
    ClosedInFolder,
    /// Direct mode: the folder database was removed after its last connection closed, because
    /// a move removed sources and left no decision in it, or because a copy/move job created
    /// it and wrote no record to it (design Section 10.3).
    RemovedFromFolder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhotoRecoveryChoice {
    SamePhoto,
    NewOccupant,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiscoveryProgress {
    pub entries: usize,
    pub inserted: usize,
    pub existing: usize,
    /// Of `existing`: confirmed by an unchanged stored file version, with no metadata read
    /// (owner decision 2026-11-24 (b)).
    pub unchanged: usize,
    pub conflicts: usize,
    pub unknown: usize,
    pub invalid: usize,
    /// Photos listed under a name key: no capture time or camera model (design 8.1).
    pub name_keyed: usize,
    pub skipped: usize,
    pub missing: usize,
    /// Interrupted file operations finished before this scan.
    pub recovered: usize,
    /// Photo files the scan's first listing found, companions excluded.
    pub photos: usize,
    /// Of `photos`: files this scan confirmed or read so far.
    pub checked: usize,
    pub complete: bool,
}

pub struct FolderSession {
    /// Reach it through [`Self::db`] and [`Self::db_mut`], which reopen a database closed
    /// for idleness (design Section 14.0 item 9).
    database: std::cell::RefCell<Option<LocalDatabase>>,
    /// Direct mode: the folder database was closed for idleness; the next database use
    /// reopens it with this durability.
    idle: std::cell::Cell<Option<SqliteDurability>>,
    /// When [`Self::db`] or [`Self::db_mut`] last ran.
    last_use: std::cell::Cell<std::time::Instant>,
    /// The reopen after an idle close, which runs on its own thread (plan B5f-5a), and why
    /// it failed (plan B4b).
    reopen: Box<idle::ReopenSlot>,
    lock: Arc<folder_lock::FolderLock>,
    local_directory: PathBuf,
    state_path: PathBuf,
    portable_present: bool,
    /// The folder database was not merged at open because unfinished local work (an
    /// interrupted file operation or an unresolved photo review) blocks merging.
    portable_deferred: bool,
    /// Saved state of this same folder from an earlier session was resumed at open.
    resumed: bool,
    /// The folder's `.turbocull.db` is the working database (design Section 14.0).
    direct: bool,
    /// Direct mode was wanted, but the folder refused the database at open.
    not_writable: bool,
    /// Direct mode: a move removed sources from this folder during this session, so the
    /// close removes a folder database with no decision left (design Section 10.3). Shared
    /// with job sessions, which run the moves.
    moved_sources: Arc<std::sync::atomic::AtomicBool>,
    /// Direct mode, copy/move destination: this job created the folder database, so the close
    /// removes it again when no record was written to it.
    remove_if_unused: bool,
    /// How many times the view itself was queried for a page: a page move inside a listed
    /// view resolves by key instead, and a test proves it through
    /// [`Self::page_queries`] (design Section 5.2). Shared with job sessions, so the
    /// database worker's queries count too.
    page_queries: Arc<std::sync::atomic::AtomicUsize>,
    /// The window's database worker, which answers page loads and state reads on its own
    /// connection ([`page_worker`]). Started at the first use; boxed so [`FolderSession`]
    /// stays small inside `ScanEvent`.
    pages: Box<worker_start::WorkerSlot>,
}

#[derive(Clone)]
pub struct PreviewReader {
    lock: Arc<folder_lock::FolderLock>,
    /// Which lane this reader's reads belong to (design Section 2.1). The visible photo, its
    /// changed-key review candidate and its inspection image are foreground; neighbours, grid
    /// thumbnails, whole-folder warming and conversion are background work.
    class: ReadClass,
}

/// The supported format of a root photo record's name.
fn root_photo_format(relative_path: &str) -> Option<PhotoFormat> {
    (!relative_path.contains('/'))
        .then(|| PhotoFormat::of(relative_path))
        .flatten()
        .map(|(format, _)| format)
}

fn metadata_error(error: DiscoveryError) -> FolderSessionError {
    match error {
        DiscoveryError::Provider(error) => FolderSessionError::Provider(error),
        DiscoveryError::Metadata(_) => {
            FolderSessionError::Database(DatabaseError::InsufficientPhotoEvidence)
        }
    }
}

impl FolderSession {
    pub fn open(folder: &Path) -> Result<Self, FolderSessionError> {
        let local_directory =
            default_lock_directory().ok_or(FolderSessionError::LocalStorageUnavailable)?;
        Self::open_in(folder, &local_directory)
    }

    pub fn open_in(folder: &Path, local_directory: &Path) -> Result<Self, FolderSessionError> {
        let lock = Arc::new(
            folder_lock::try_lock_folder(folder, local_directory)
                .map_err(FolderSessionError::Lock)?,
        );
        Self::with_lock(lock, local_directory)
    }

    /// A session over a lock the caller already holds (a plain file job).
    pub(super) fn with_lock(
        lock: Arc<folder_lock::FolderLock>,
        local_directory: &Path,
    ) -> Result<Self, FolderSessionError> {
        let media_path = local_directory
            .join("sessions")
            .join(format!("{}.sqlite", lock.media_state_locator()));
        let state_path = match fs::symlink_metadata(&media_path) {
            Ok(_) => media_path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => local_directory
                .join("sessions")
                .join(format!("{}.sqlite", lock.state_locator())),
            Err(error) => return Err(FolderSessionError::StateIo(error)),
        };
        Ok(Self {
            database: Default::default(),
            idle: Default::default(),
            last_use: std::cell::Cell::new(std::time::Instant::now()),
            reopen: Box::default(),
            lock,
            local_directory: local_directory.to_owned(),
            state_path,
            portable_present: false,
            portable_deferred: false,
            resumed: false,
            direct: false,
            not_writable: false,
            moved_sources: Arc::default(),
            remove_if_unused: false,
            page_queries: Arc::default(),
            pages: Box::default(),
        })
    }

    pub fn folder(&self) -> &Path {
        self.lock.folder()
    }

    pub fn verify_identity(&self) -> Result<(), FolderSessionError> {
        // Closed for idleness: the check is the reopen, so a gone drive is reported as such.
        if self.idle.get().is_some() {
            return self.ensure_open();
        }
        self.verify_lock_identity()
    }

    fn verify_lock_identity(&self) -> Result<(), FolderSessionError> {
        self.lock
            .verify_identity()
            .map_err(FolderSessionError::Lock)
    }

    pub fn read_only_provider(
        &self,
    ) -> Result<native_provider::NativeProvider<'_>, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        Ok(native_provider::NativeProvider::new(&self.lock))
    }

    pub fn local_state_path(&self) -> PathBuf {
        self.state_path.clone()
    }

    /// A second session over the same held folder lock with its own SQLite connection, so a
    /// background file job never takes the viewer's session (design Section 2.1). The window
    /// must keep job targets busy and hold Sync Now until the job returns.
    pub fn job_session(&self, durability: SqliteDurability) -> Result<Self, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        self.session_seed().open(durability)
    }

    fn portable_path(&self) -> PathBuf {
        self.folder().join(".turbocull.db")
    }

    pub fn portable_present(&self) -> bool {
        self.portable_present
    }

    fn inspect_portable(&self) -> Result<Option<[u8; 32]>, FolderSessionError> {
        self.verify_identity()?;
        for name in [
            ".turbocull.db-wal",
            ".turbocull.db-shm",
            ".turbocull.db-journal",
        ] {
            match fs::symlink_metadata(self.folder().join(name)) {
                Ok(_) => return Err(FolderSessionError::PortableDatabaseBusy),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(FolderSessionError::StateIo(error)),
            }
        }
        let path = self.portable_path();
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                let fingerprint = LocalDatabase::portable_fingerprint(&path)
                    .map_err(FolderSessionError::Database)?;
                self.verify_identity()?;
                if !fs::symlink_metadata(&path)
                    .map_err(FolderSessionError::StateIo)?
                    .file_type()
                    .is_file()
                {
                    return Err(FolderSessionError::InvalidPortableStatePath);
                }
                Ok(Some(fingerprint))
            }
            Ok(_) => Err(FolderSessionError::InvalidPortableStatePath),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(FolderSessionError::StateIo(error)),
        }
    }
}

#[cfg(test)]
mod tests;
