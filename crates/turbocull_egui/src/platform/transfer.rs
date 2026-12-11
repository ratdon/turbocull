//! Native execution of core transfer plans. Copy and move publish staged, flushed files into
//! a separately locked destination and merge decisions there; move then removes each source
//! only after the destination files and portable state are durable. Rename works in place
//! through job-owned temporary names. Publication never overwrites: it claims the final name
//! with an exclusive create, then atomically renames the finished file over that placeholder,
//! which works on filesystems without hard links (FAT/exFAT cards). An explicit Replace first
//! renames the existing destination file to a job-owned name, and discards it only after the
//! replacement and its decisions are committed; otherwise the prior file is restored.

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use turbocull_core::db::{
    DatabaseError, DecisionTie, LocalDatabase, OperationKind, RenamedPhoto, RestoredPhotoVersion,
    SyncStatus, TransferredPhoto,
};
use turbocull_core::discovery::{
    DiscoveryError, FolderScan, PhotoFormat, metadata_hash, read_photo_metadata,
};
use turbocull_core::filesystem::{
    EntryRef, FileRef, FileSystemProvider, FolderRef, ProviderError, RelativeLocator,
};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::NameTemplate;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::settings::SqliteDurability;
use turbocull_core::transfer::{
    BundleCollision, CollisionPolicy, DecisionChoice, ExtensionChange, PlanRequest, PlannedBundle,
    PlannedFile, STAGE_DESTINATION_COMMITTED, STAGE_FILE_MOVED, STAGE_FILE_PUBLISHED,
    STAGE_FILE_TO_TEMPORARY, SourceEntry, TRANSFER_PLAN_VERSION, TransferError, TransferKind,
    TransferPlan, fold_name, metadata_hash_for_name, plan_transfer, route_leaves, sequence_numbers,
    source_journal_id,
};

use super::native_provider::{NativeProvider, same_renamed_contents};
use super::{FolderSession, FolderSessionError, LocalStateAccess, NEXT_TEMP, fault};

mod copy;
mod files;
mod finish;

use files::*;
pub(super) use files::{list_root, publish_no_replace, regular_file, remove_staged, sync_folder};

/// Staged rename files recorded per journal transaction. One durable commit per file made
/// staging a 19,000-photo rename take minutes.
const RENAME_JOURNAL_BATCH: usize = 512;
const STAGE_RENAME_ROLLBACK_PHOTO: &str = "rename_rollback_photo";

/// Retry interval after **Continue waiting** for an unavailable destination (design 10.3:
/// "initially 5 s"; long enough that a remounting card is not probed in a tight loop).
pub const DESTINATION_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// Checks if the destination folder is accessible by attempting to read its metadata.
fn check_destination_accessible(folder: &Path) -> Result<(), FolderSessionError> {
    fs::metadata(folder)
        .map(|_| ())
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::NotConnected
            | io::ErrorKind::Other => FolderSessionError::DestinationUnavailable(folder.to_owned()),
            _ => FolderSessionError::StateIo(error),
        })
}

/// Size, native version and (for ARWs) the re-read matching key of a verified file.
type FileEvidence = (u64, Vec<u8>, Option<String>);
/// `(old, new)` file names.
type RenamedPair = (String, String);
/// Verified bundle indices, verified member indices, destination names that were not
/// completed, and destination names whose previous file was replaced.
type Finalized = (Vec<usize>, HashSet<usize>, Vec<String>, Vec<String>);

#[derive(Clone, Debug)]
pub struct TransferOptions {
    /// `Copy` or `Move`; in-folder renames use [`FolderSession::rename_selection`].
    pub kind: TransferKind,
    pub policy: CollisionPolicy,
    /// Per-photo collision choices by source ARW name, answering an earlier
    /// [`FolderSessionError::CollisionChoices`]; other photos use `policy`.
    pub choices: HashMap<String, CollisionPolicy>,
    /// Destination names; `None` keeps source names.
    pub naming: Option<NameTemplate>,
    pub sequence_start: u64,
    /// Required for a move, which removes source files.
    pub source_writes_allowed: bool,
    pub destination_writes_allowed: bool,
    pub buffer_bytes: usize,
    /// Job-wide sequence numbers by source name when one job fans out to several folders.
    pub sequence_numbers: Option<HashMap<String, u64>>,
    /// When true, include sidecars (`.xmp`) and JPEG companions (same-stem `.jpg`/`.jpeg`)
    /// with RAW primaries, and sync the local database. When false, only the primary
    /// RAW/JPEG files and their decisions are transferred.
    pub sync_decisions_sidecars_companions: bool,
    /// The primary file's extension spelling; companions keep theirs.
    pub extension: ExtensionChange,
    /// How equal-time decision differences at the destination settle; `None` asks first with
    /// [`FolderSessionError::DecisionChoices`] when there are any.
    pub decisions: Option<DecisionChoice>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[derive(Debug, Default)]
pub struct TransferReport {
    pub operation_id: Option<String>,
    /// Destination ARW names whose verified copy now carries the source decision.
    pub transferred: Vec<String>,
    /// Photos left out by the Skip collision policy.
    pub skipped: Vec<String>,
    /// Planned files that were not published and verified at the destination.
    pub incomplete: Vec<String>,
    /// Destination names whose previous file was replaced by an explicit Replace.
    pub replaced: Vec<String>,
    /// Move only: source ARWs removed after the destination became durable.
    pub sources_removed: Vec<String>,
    /// Move only: source ARWs kept (changed, not verified, or destination not published).
    pub sources_kept: Vec<String>,
    /// Move only: files moved by a same-volume rename instead of a byte copy.
    pub moved_natively: usize,
    pub destination_sync: Option<Result<SyncStatus, FolderSessionError>>,
    /// Direct mode: the decisions were committed to the destination folder's `.turbocull.db`,
    /// so there was no publication step (`destination_sync` is `None`).
    pub decisions_in_folder: bool,
    /// The error or cancellation that stopped publishing before every file was done.
    pub stopped: Option<FolderSessionError>,
}

#[derive(Debug, Default)]
pub struct RenameReport {
    pub operation_id: Option<String>,
    /// `(old, new)` ARW names whose records moved with them.
    pub renamed: Vec<(String, String)>,
    pub skipped: Vec<String>,
    /// Files that could not be completed or restored; they keep their current names.
    pub problems: Vec<String>,
    /// Cancelled before every file had its temporary name: all files kept their names.
    pub cancelled: bool,
}

/// Where a copy or move goes: a target root plus an optional leaf-folder template that may
/// route photos to several sibling folders under it (design Section 10.4).
#[derive(Clone, Debug)]
pub struct TransferTarget {
    pub root: PathBuf,
    /// `None` puts every photo directly in `root`.
    pub leaf: Option<NameTemplate>,
    pub lock_directory: PathBuf,
    pub durability: SqliteDurability,
    /// How each destination folder's local state opens when the folder refuses its
    /// `.turbocull.db` (local-copy path; a writable folder opens in direct mode and leaves an
    /// earlier folder's state unchanged and unused): [`LocalStateAccess::Open`] refuses
    /// the state of an earlier folder at the same path with
    /// [`FolderSessionError::DestinationStateFromOtherFolder`]; the other values set it aside
    /// or delete it after the user agreed.
    pub earlier_state: LocalStateAccess,
}

#[derive(Debug)]
pub struct FolderTransfer {
    pub folder: PathBuf,
    pub report: TransferReport,
}

/// A photo whose destination names are taken in `folder`, waiting for the user's choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FolderCollision {
    pub folder: PathBuf,
    pub collision: BundleCollision,
    /// A taken name is held by a photo TurboCull cannot confidently match: a different file
    /// with the same name. Always asked, whatever policy is preset (owner decision
    /// 2026-10-21 (g)).
    pub different_file: bool,
}

/// A photo whose matched row in `folder` holds a different decision with the same edit time,
/// waiting for the user's job-wide [`DecisionChoice`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FolderDecisionTie {
    pub folder: PathBuf,
    /// Source photo name.
    pub source: String,
    pub tie: DecisionTie,
}

fn needs_choice(
    folder: &Path,
    error: TransferError,
    uncertain: &HashSet<String>,
) -> FolderSessionError {
    match error {
        TransferError::NeedsChoice(list) => collision_choices(folder, list, uncertain),
        error => FolderSessionError::Transfer(error),
    }
}

fn collision_choices(
    folder: &Path,
    list: Vec<BundleCollision>,
    uncertain: &HashSet<String>,
) -> FolderSessionError {
    FolderSessionError::CollisionChoices(
        list.into_iter()
            .map(|collision| FolderCollision {
                folder: folder.to_owned(),
                different_file: collision.names.iter().any(|name| uncertain.contains(name)),
                collision,
            })
            .collect(),
    )
}

#[derive(Debug, Default)]
pub struct RoutedTransferReport {
    /// Destination folders that ran, in their (sorted) lock order.
    pub folders: Vec<FolderTransfer>,
    /// Folders not started because an earlier one stopped, failed or was cancelled.
    pub not_started: Vec<PathBuf>,
    /// The error that stopped a folder after an earlier one had finished.
    pub failed: Option<(PathBuf, FolderSessionError)>,
    /// Move only, when a source was removed: what happened to the source folder database.
    pub source_database: Option<Result<SourceDatabase, FolderSessionError>>,
}

/// The source folder database after a move removed sources.
#[derive(Debug)]
pub enum SourceDatabase {
    /// The source folder has no database file; nothing was written there.
    Absent,
    /// Republished without the moved photos; other decisions stay in it.
    Published(SyncStatus),
    /// No decision remained, so the database file was removed from the source folder.
    Removed,
    /// Direct mode: the source folder database is the working database, so the move already
    /// removed the moved photos from it. `removed_at_close`: no decision is left in it, so
    /// the folder close removes the file (design Section 10.3).
    InFolder { removed_at_close: bool },
}

impl FolderSession {
    /// Selected records re-verified against live files, plus a planning listing.
    fn plan_from_selection(
        &self,
        targets: &[PhotoRecordKey],
        cancellation: &CancellationToken,
    ) -> Result<
        (
            Vec<turbocull_core::transfer::TransferPhoto>,
            Vec<SourceEntry>,
        ),
        FolderSessionError,
    > {
        if targets.is_empty() {
            return Err(FolderSessionError::Transfer(TransferError::EmptySelection));
        }
        let photos = self
            .db()?
            .transfer_photos(targets)
            .map_err(FolderSessionError::Database)?;
        for photo in &photos {
            let locator = RelativeLocator::new(vec![photo.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            self.verify_photo_target(&photo.metadata_hash, &locator)?;
        }
        let provider = self.read_only_provider()?;
        let listed = list_root(&provider, cancellation)?;
        let names: Vec<String> = photos
            .iter()
            .map(|photo| photo.relative_path.clone())
            .collect();
        let entries = source_entries(&provider, listed, &names, cancellation)?;
        Ok((photos, entries))
    }

    fn occupied_names(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<HashSet<String>, FolderSessionError> {
        let mut occupied = self
            .db()?
            .folded_locators()
            .map_err(FolderSessionError::Database)?;
        let provider = self.read_only_provider()?;
        occupied.extend(
            list_root(&provider, cancellation)?
                .into_iter()
                .map(|(name, _)| fold_name(&name)),
        );
        Ok(occupied)
    }

    /// The subset of `names` held by a photo whose identity here is not confident.
    fn uncertain_names(&self, names: &[String]) -> Result<HashSet<String>, FolderSessionError> {
        self.db()?
            .uncertain_destination_names(names)
            .map_err(FolderSessionError::Database)
    }

    /// The subset of `names` that an explicit Replace may take over: a regular file with
    /// exactly that name, no other entry under another letter case, and replaceable state.
    fn replaceable_names(
        &self,
        names: &[String],
        cancellation: &CancellationToken,
    ) -> Result<HashMap<String, (u64, Vec<u8>)>, FolderSessionError> {
        let provider = self.read_only_provider()?;
        let mut listed: HashMap<String, Vec<(String, FileRef)>> = HashMap::new();
        for (name, file) in list_root(&provider, cancellation)? {
            listed
                .entry(fold_name(&name))
                .or_default()
                .push((name, file));
        }
        let database = self.db()?;
        let mut replaceable = HashMap::new();
        for name in names {
            let Some([(found, file)]) = listed.get(&fold_name(name)).map(Vec::as_slice) else {
                continue;
            };
            if found != name
                || regular_file(self.folder(), name)?.is_none()
                || !database
                    .replaceable_locator(name)
                    .map_err(FolderSessionError::Database)?
            {
                continue;
            }
            let metadata = provider
                .metadata(file, cancellation)
                .map_err(FolderSessionError::Provider)?;
            if let (Some(size), Some(version)) = (metadata.size_bytes, metadata.version)
                && !version.is_empty()
            {
                replaceable.insert(name.clone(), (size, version));
            }
        }
        Ok(replaceable)
    }

    /// The plan `transfer_selection_to` would execute now; changes nothing.
    fn plan_transfer_to(
        &self,
        destination: &FolderSession,
        targets: &[PhotoRecordKey],
        options: &TransferOptions,
        id: &str,
        cancellation: &CancellationToken,
    ) -> Result<TransferPlan, FolderSessionError> {
        let (photos, source) = self.plan_from_selection(targets, cancellation)?;
        let occupied = destination.occupied_names(cancellation)?;
        let request = |policy, choices, replaceable| PlanRequest {
            operation_id: id,
            kind: options.kind,
            photos: photos.clone(),
            source: &source,
            occupied: &occupied,
            policy,
            choices,
            naming: options.naming.as_ref(),
            sequence_start: options.sequence_start,
            sequence_numbers: options.sequence_numbers.as_ref(),
            replaceable,
            sync_decisions_sidecars_companions: options.sync_decisions_sidecars_companions,
            extension: &options.extension,
        };
        let none = HashMap::new();
        let no_choices = HashMap::new();
        // Every taken name, as the Ask policy lists them.
        let asked = match plan_transfer(request(CollisionPolicy::Ask, &no_choices, &none)) {
            Err(TransferError::NeedsChoice(list)) => list,
            _ => Vec::new(),
        };
        let names: Vec<String> = asked
            .iter()
            .flat_map(|collision| collision.names.iter().cloned())
            .collect();
        let uncertain = if names.is_empty() {
            HashSet::new()
        } else {
            destination.uncertain_names(&names)?
        };
        if matches!(
            options.policy,
            CollisionPolicy::Skip | CollisionPolicy::Replace | CollisionPolicy::KeepBoth
        ) {
            let forced: Vec<BundleCollision> = asked
                .iter()
                .filter(|collision| {
                    !options.choices.contains_key(&collision.source)
                        && collision.names.iter().any(|name| uncertain.contains(name))
                })
                .cloned()
                .collect();
            if !forced.is_empty() {
                return Err(collision_choices(destination.folder(), forced, &uncertain));
            }
        }
        let first = plan_transfer(request(options.policy, &options.choices, &none));
        let may_replace = std::iter::once(&options.policy)
            .chain(options.choices.values())
            .any(|policy| *policy == CollisionPolicy::Replace);
        let planned = match first {
            // Which colliding names Replace may take over is looked up only when needed.
            Err(TransferError::Collision(_)) if may_replace => None,
            Err(TransferError::NeedsChoice(_)) => None,
            planned => Some(planned),
        };
        let planned = match planned {
            Some(planned) => planned,
            None => {
                let replaceable = destination.replaceable_names(&names, cancellation)?;
                plan_transfer(request(options.policy, &options.choices, &replaceable))
            }
        };
        let mut plan =
            planned.map_err(|error| needs_choice(destination.folder(), error, &uncertain))?;
        match options.decisions {
            Some(choice) => plan.decisions = choice,
            None => {
                let ties = destination.decision_ties(&plan)?;
                if !ties.is_empty() {
                    return Err(FolderSessionError::DecisionChoices(ties));
                }
            }
        }
        Ok(plan)
    }

    /// Read only: the planned photos whose matched row here differs at the same edit time.
    fn decision_ties(
        &self,
        plan: &TransferPlan,
    ) -> Result<Vec<FolderDecisionTie>, FolderSessionError> {
        let mut sources = HashMap::new();
        let incoming: Vec<_> = plan
            .bundles
            .iter()
            .filter_map(|bundle| {
                let name = &bundle.files[0].destination_name;
                let mut photo = bundle.photo.clone();
                photo.metadata_hash = metadata_hash_for_name(&photo, name)?;
                sources.insert(name.clone(), photo.relative_path.clone());
                photo.relative_path = name.clone();
                Some(photo)
            })
            .collect();
        let ties = self
            .db()?
            .transfer_decision_ties(&incoming)
            .map_err(FolderSessionError::Database)?;
        Ok(ties
            .into_iter()
            .map(|tie| FolderDecisionTie {
                folder: self.folder().to_owned(),
                source: sources.get(&tie.relative_path).cloned().unwrap_or_default(),
                tie,
            })
            .collect())
    }

    fn check_transfer(
        &self,
        destination: &FolderSession,
        options: &TransferOptions,
    ) -> Result<(), FolderSessionError> {
        self.verify_identity()?;
        destination.verify_identity()?;
        if self.lock.identity() == destination.lock.identity() {
            return Err(FolderSessionError::SameFolder);
        }
        if options.kind == TransferKind::Rename {
            return Err(FolderSessionError::Transfer(TransferError::InvalidPlan));
        }
        if !options.destination_writes_allowed {
            return Err(FolderSessionError::DestinationReadOnly);
        }
        if options.kind == TransferKind::Move && !options.source_writes_allowed {
            return Err(FolderSessionError::ReadOnlySource);
        }
        Ok(())
    }
}
