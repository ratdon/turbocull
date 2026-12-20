use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};

use crate::discovery::{CameraMetadata, Exposure, PhotoFormat, metadata_hash};
use crate::filesystem::{ProviderError, RelativeLocator};
use crate::jobs::CancellationToken;
use crate::settings::SqliteDurability;

/// SQL: `photos` is listed by a scan that has not finished on this connection, or no such scan
/// limits the listing (`scan_listing.rs`).
macro_rules! scan_listed_sql {
    () => {
        "(NOT EXISTS (SELECT 1 FROM temp.scan_listing AS scan_marker
                      WHERE scan_marker.relative_path = '')
          OR EXISTS (SELECT 1 FROM temp.scan_listing AS scanned
                     WHERE scanned.relative_path = photos.relative_path))"
    };
}

mod decisions;
mod direct;
mod journal;
mod listing;
mod missing;
mod observation;
pub mod plain_journal;
mod plain_rows;
mod portable;
mod recovery;
mod review;
mod scan_listing;
mod schema;
mod sessions;
mod sidecars;
mod sqlite_path;
mod stacks;
mod transfer;

use schema::*;

pub use direct::DirectOpenError;
pub use observation::PhotoObservation;
pub use plain_rows::{PlainAlternative, PlainConflict, PlainRow, PlainRows, PlainSidecar};
pub use portable::{ConflictChoice, PORTABLE_CONFLICT_PAGE_LIMIT, PortableConflict};
pub use sessions::{CleanupBlock, StoredSession};
pub use sidecars::{SidecarRecord, SidecarWrite};
pub use stacks::{GapGrouping, GroupOutcome, MAX_STACK_REQUEST, StackSummary, UngroupOutcome};
pub use transfer::{DecisionTie, RenamedPhoto, RestoredPhotoVersion, TransferredPhoto};

pub use review::{
    BulkEdit, BulkEditOutcome, GridIndexEntry, KEY_LOOKUP_BATCH, PageRequest, PageWindow,
    PhotoCursor, PhotoPage, REVIEW_PAGE_LIMIT, SelectedPhotoState,
};

#[derive(Debug)]
pub enum DatabaseError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    UnrecognizedDatabase,
    InvalidPortableDatabase,
    PortableChanged,
    PortableIdentityUncertain,
    PortableMergeConflict(String),
    PortableMergeBlocked,
    /// Equal-time portable decisions still await an explicit choice.
    PortableConflictsUnresolved(i64),
    InvalidPublishedGeneration,
    UnsupportedVersion(i64),
    JournalMode(String),
    InvalidFolderIdentity,
    FolderIdentityMismatch,
    UnboundStateWithDecisions,
    UnboundFolder,
    InvalidRating(u8),
    PhotoNotFound,
    FileVersionUnavailable,
    FileVersionMismatch,
    InvalidManualStack,
    PhotoAlreadyStacked,
    ManualStackAlreadyExists,
    /// The photos to group already belong to two or more different groups.
    PhotosInDifferentGroups,
    StackNotFound,
    InvalidStackGap(u32),
    InvalidFileSize,
    InvalidFileVersion,
    InsufficientPhotoEvidence,
    PhotoEvidenceMismatch,
    PhotoNotInConflict,
    Provider(ProviderError),
    ClockUnavailable,
    EditSequenceExhausted,
    GenerationExhausted,
    InvalidOperationJournal,
    OperationNotFound,
    OperationSequenceExhausted,
    InvalidBulkEdit,
    SelectionTooLarge,
    OperationComplete,
    TransferUnsupported(&'static str),
    TransferDestinationOccupied(String),
    TransferDecisionConflict(String),
    /// Another connection still reads the folder database, so the close checkpoint did not
    /// finish. The WAL stays beside the database and SQLite replays it at the next open.
    CheckpointIncomplete,
    /// The folder database file opened read-only although write access was requested.
    FolderDatabaseReadOnly,
}

impl From<rusqlite::Error> for DatabaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<std::io::Error> for DatabaseError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub struct LocalDatabase {
    connection: Connection,
    bound: bool,
    last_edit_at: i64,
    /// Direct mode: `main` is the folder's portable v2 database and `control` the attached
    /// local control store (design Section 14.0).
    direct: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhotoDecision {
    Rating(u8),
    Tagged(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnidentifiedReason {
    Unknown,
    Invalid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    Copy,
    Move,
    Rename,
}

impl OperationKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Rename => "rename",
        }
    }

    fn from_str(value: &str) -> Result<Self, DatabaseError> {
        match value {
            "copy" => Ok(Self::Copy),
            "move" => Ok(Self::Move),
            "rename" => Ok(Self::Rename),
            _ => Err(DatabaseError::InvalidOperationJournal),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct OperationJournalPlan {
    pub kind: OperationKind,
    pub version: i64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct OperationJournalProgress {
    pub sequence: i64,
    pub member_index: Option<i64>,
    pub stage: String,
    pub evidence: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnresolvedPhotoAlternative {
    pub relative_path: String,
    pub previous_hash: String,
    pub candidate_hash: String,
    pub file_size: Option<i64>,
    pub file_version: Option<Vec<u8>>,
    pub previous_rating: u8,
    pub previous_tagged: bool,
    pub previous_capture_time: Option<String>,
    pub previous_model: Option<String>,
    pub previous_file_size: Option<i64>,
    pub previous_updated_at: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewablePhoto {
    pub metadata_hash: String,
    pub relative_path: String,
    pub rating: u8,
    pub tagged: bool,
    pub file_version: Vec<u8>,
    pub capture_time: Option<String>,
    pub capture_subsec: Option<String>,
    /// The photo's own EXIF `OffsetTimeOriginal`, read-only evidence and never a part of
    /// matching identity. The naming path offers it to prefill **Convert timezone**'s source
    /// zone, and nothing else derives a zone from it.
    pub capture_offset: Option<String>,
    pub camera_model: Option<String>,
    pub exposure: Exposure,
    pub stack_id: Option<String>,
    /// Name before a TurboCull rename; `None` when none was recorded.
    pub original_filename: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncStatus {
    pub generation: i64,
    pub last_published_generation: i64,
    pub pending: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditOutcome {
    Unchanged,
    Changed { updated_at: i64, generation: i64 },
}

#[derive(Debug, Eq, PartialEq)]
pub enum ObservationOutcome {
    Inserted {
        metadata_hash: String,
        ambiguous: bool,
    },
    Existing {
        metadata_hash: String,
        ambiguous: bool,
    },
    ConflictingPath,
    InsufficientMetadata,
}

pub struct PhotoKey<'a> {
    pub metadata_hash: &'a str,
    pub locator: &'a RelativeLocator,
}

impl LocalDatabase {
    pub fn open(path: &Path, durability: SqliteDurability) -> Result<Self, DatabaseError> {
        let mut connection = sqlite_path::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            let object_count: i64 = connection.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )?;
            if object_count != 0 {
                return Err(DatabaseError::UnrecognizedDatabase);
            }
        } else {
            validate_existing_database(&connection, version)?;
        }

        connection.pragma_update(None, "journal_mode", "WAL")?;
        let journal: String =
            connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(DatabaseError::JournalMode(journal));
        }
        connection.pragma_update(None, "foreign_keys", "ON")?;
        let synchronous = match durability {
            SqliteDurability::Full => "FULL",
            SqliteDurability::Normal => "NORMAL",
        };
        connection.pragma_update(None, "synchronous", synchronous)?;

        if version < SCHEMA_VERSION {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if version == 0 {
                transaction.execute_batch(DECISION_SCHEMA_V1)?;
                transaction.execute_batch(LOCAL_STATE_V1)?;
                transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
            }
            if version < 2 {
                transaction.execute_batch(MIGRATION_V2)?;
            }
            if version < 3 {
                transaction.execute_batch(MIGRATION_V3)?;
            }
            if version < 4 {
                transaction.execute_batch(MIGRATION_V4)?;
            }
            if version < 5 {
                transaction.execute_batch(MIGRATION_V5)?;
            }
            if version < 6 {
                transaction.execute_batch(MIGRATION_V6)?;
            }
            if version < 7 {
                transaction.execute_batch(MIGRATION_V7)?;
            }
            transaction.execute_batch(MIGRATION_V8)?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            transaction.commit()?;
        }
        connection.execute(scan_listing::SCAN_LISTING_TABLE, [])?;
        Ok(Self {
            connection,
            bound: false,
            last_edit_at: 0,
            direct: false,
        })
    }

    pub fn stored_folder_identity(path: &Path) -> Result<Option<Vec<u8>>, DatabaseError> {
        let connection = sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            return Err(DatabaseError::UnrecognizedDatabase);
        }
        validate_existing_database(&connection, version)?;
        connection
            .query_row(
                "SELECT folder_identity FROM local_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
    }

    pub fn schema_version(&self) -> Result<i64, DatabaseError> {
        self.connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(DatabaseError::Sqlite)
    }

    /// Writes a portable copy of the decisions to the new file `path` and returns the
    /// generation it carries. Local-copy mode: the OS-local tables are dropped and the
    /// folder-record tables are written empty. Direct mode: the working database already is
    /// the folder's portable file, so the copy keeps its folder records unchanged.
    pub fn create_portable_snapshot(&mut self, path: &Path) -> Result<i64, DatabaseError> {
        self.create_portable_snapshot_carrying(path, None)
    }

    /// [`Self::create_portable_snapshot`] for a publication that replaces the folder database
    /// `previous`. Local-copy mode carries its displaced decisions, retired locations and
    /// still-equal conflicts into the copy (owner decision 2026-10-21 (g)), so records that
    /// a direct-mode session wrote there are not dropped.
    pub fn create_portable_snapshot_carrying(
        &mut self,
        path: &Path,
        previous: Option<&Path>,
    ) -> Result<i64, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.ensure_portable_sync_ready()?;
        let conflicts = self.portable_conflict_count()?;
        if conflicts != 0 {
            return Err(DatabaseError::PortableConflictsUnresolved(conflicts));
        }
        let direct = self.direct;
        // In direct mode `local_state` is in the attached control store, which the backup of
        // `main` does not copy.
        let direct_generation: Option<i64> = if direct {
            Some(self.connection.query_row(
                "SELECT portable_generation FROM local_state WHERE id = 1",
                [],
                |row| row.get(0),
            )?)
        } else {
            None
        };
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        drop(file);
        let result = (|| {
            let mut snapshot = sqlite_path::open(path)?;
            {
                let backup = rusqlite::backup::Backup::new(&self.connection, &mut snapshot)?;
                // One step reads a single consistent WAL snapshot; smaller steps would restart
                // whenever another connection (the viewer) commits an edit meanwhile.
                backup.run_to_completion(i32::MAX, Duration::from_millis(1), None)?;
            }
            let generation: i64 = match direct_generation {
                Some(generation) => generation,
                None => snapshot.query_row(
                    "SELECT portable_generation FROM local_state WHERE id = 1",
                    [],
                    |row| row.get(0),
                )?,
            };
            snapshot.pragma_update(None, "journal_mode", "DELETE")?;
            snapshot.pragma_update(None, "foreign_keys", "ON")?;
            snapshot.pragma_update(None, "secure_delete", "ON")?;
            let transaction = snapshot.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !direct {
                // Folder records stay local in local-copy mode; v2 carries their tables empty.
                for table in PORTABLE_FOLDER_TABLES {
                    transaction.execute_batch(&format!("DELETE FROM {table};"))?;
                }
                for table in CONTROL_TABLES {
                    transaction.execute_batch(&format!("DROP TABLE {table};"))?;
                }
                if let Some(previous) = previous {
                    portable::carry_folder_records(previous, &transaction)?;
                }
            }
            transaction.pragma_update(None, "application_id", PORTABLE_APPLICATION_ID)?;
            transaction.pragma_update(None, "user_version", PORTABLE_SCHEMA_VERSION)?;
            transaction.commit()?;
            snapshot.execute_batch("VACUUM")?;
            validate_portable_database(&snapshot)?;
            snapshot.close().map_err(|(_, error)| error)?;
            // Flushing needs write access on Windows, and this snapshot file is ours.
            OpenOptions::new().write(true).open(path)?.sync_all()?;
            Ok(generation)
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sidecar = path.as_os_str().to_os_string();
                sidecar.push(suffix);
                let _ = fs::remove_file(std::path::PathBuf::from(sidecar));
            }
        }
        result
    }

    /// Copies this whole database, local tables included, into a new file through the
    /// SQLite backup API, so a WAL-active database can be preserved before a destructive
    /// command. The copy keeps the local application id and schema version, so it can be
    /// opened as a local database. The path must not exist yet.
    pub fn backup_to(&self, path: &Path) -> Result<(), DatabaseError> {
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        drop(file);
        let result = (|| {
            let mut copy = sqlite_path::open(path)?;
            {
                let backup = rusqlite::backup::Backup::new(&self.connection, &mut copy)?;
                backup.run_to_completion(i32::MAX, Duration::from_millis(1), None)?;
            }
            copy.pragma_update(None, "journal_mode", "DELETE")?;
            copy.close().map_err(|(_, error)| error)?;
            // Flushing needs write access on Windows, and this copy is ours.
            OpenOptions::new().write(true).open(path)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sidecar = path.as_os_str().to_os_string();
                sidecar.push(suffix);
                let _ = fs::remove_file(std::path::PathBuf::from(sidecar));
            }
        }
        result
    }

    pub fn bind_folder(&mut self, identity: &[u8]) -> Result<(), DatabaseError> {
        if identity.is_empty() {
            return Err(DatabaseError::InvalidFolderIdentity);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT folder_identity FROM local_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(existing) if existing != identity => {
                return Err(DatabaseError::FolderIdentityMismatch);
            }
            Some(_) => {}
            None => {
                let rows: i64 = transaction.query_row(
                    "SELECT (SELECT count(*) FROM photos) + (SELECT count(*) FROM stacks)
                        + (SELECT count(*) FROM xmp_sidecars)
                        + (SELECT count(*) FROM local_displaced_photos)
                        + (SELECT count(*) FROM local_unidentified_files)
                        + (SELECT count(*) FROM local_operation_journals)
                        + (SELECT count(*) FROM local_photo_alternatives)
                        + (SELECT count(*) FROM local_retired_photos)
                        + (SELECT count(*) FROM local_portable_conflicts)",
                    [],
                    |row| row.get(0),
                )?;
                if rows != 0 {
                    return Err(DatabaseError::UnboundStateWithDecisions);
                }
                transaction.execute(
                    "INSERT INTO local_state (id, folder_identity) VALUES (1, ?1)",
                    [identity],
                )?;
            }
        }
        let last_edit_at: Option<i64> = transaction.query_row(
            "SELECT MAX(updated_at) FROM (
                SELECT updated_at FROM photos UNION ALL
                SELECT updated_at FROM stacks UNION ALL
                SELECT updated_at FROM local_displaced_photos
            )",
            [],
            |row| row.get(0),
        )?;
        transaction.commit()?;
        self.last_edit_at = self.last_edit_at.max(last_edit_at.unwrap_or(0));
        self.bound = true;
        Ok(())
    }
}

fn require_conflicted_photo(
    transaction: &Transaction<'_>,
    relative_path: &str,
    previous_hash: &str,
) -> Result<(), DatabaseError> {
    let previous: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT metadata_hash, identity_status, presence_state FROM photos
             WHERE relative_path = ?1",
            [relative_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let (stored_hash, status, presence) = previous.ok_or(DatabaseError::PhotoNotFound)?;
    if stored_hash != previous_hash {
        return Err(DatabaseError::PhotoNotFound);
    }
    if status != "insufficient" && !(status == "ambiguous" && presence == "missing") {
        return Err(DatabaseError::PhotoNotInConflict);
    }
    require_no_portable_conflict(transaction, relative_path)
}

fn require_no_portable_conflict(
    connection: &Connection,
    relative_path: &str,
) -> Result<(), DatabaseError> {
    let conflicted: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM local_portable_conflicts WHERE relative_path = ?1)",
        [relative_path],
        |row| row.get(0),
    )?;
    if conflicted {
        return Err(DatabaseError::PortableConflictsUnresolved(1));
    }
    Ok(())
}

fn archive_conflicted_photo(
    transaction: &Transaction<'_>,
    relative_path: &str,
    previous_hash: &str,
    replacement_hash: &str,
    replacement_version: &[u8],
    resolution_kind: &str,
) -> Result<(), DatabaseError> {
    let displaced_at = utc_now_micros()?;
    let archived = transaction.execute(
        "INSERT INTO local_displaced_photos (
            metadata_hash, relative_path, original_filename, capture_time, capture_subsec,
            capture_offset, camera_model, camera_serial, file_size, iso, aperture,
            exposure_seconds, focal_length_mm, identity_status, presence_state, rating,
            tagged, stack_id, stack_order, created_at, updated_at, file_version,
            displaced_at, replacement_hash, replacement_version, resolution_kind
         ) SELECT photos.metadata_hash, photos.relative_path, original_filename, capture_time,
            capture_subsec, capture_offset, camera_model, camera_serial, file_size, iso,
            aperture, exposure_seconds, focal_length_mm, identity_status, presence_state,
            rating, tagged, stack_id, stack_order, created_at, updated_at,
            local_photo_versions.version, ?3, ?4, ?5, ?6
           FROM photos LEFT JOIN local_photo_versions USING (relative_path)
           WHERE photos.relative_path = ?1 AND photos.metadata_hash = ?2",
        params![
            relative_path,
            previous_hash,
            displaced_at,
            replacement_hash,
            replacement_version,
            resolution_kind,
        ],
    )?;
    if archived != 1 {
        return Err(DatabaseError::PhotoNotFound);
    }
    Ok(())
}

fn record_photo_alternative(
    transaction: &Transaction<'_>,
    relative_path: &str,
    candidate_hash: &str,
    file_size: Option<i64>,
    file_version: Option<&[u8]>,
) -> Result<bool, DatabaseError> {
    Ok(transaction.execute(
        "INSERT INTO local_photo_alternatives (relative_path, candidate_hash, file_size, file_version)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(relative_path, candidate_hash) DO UPDATE SET
         file_size = excluded.file_size, file_version = excluded.file_version
         WHERE file_size IS NOT excluded.file_size OR file_version IS NOT excluded.file_version",
        params![relative_path, candidate_hash, file_size, file_version],
    )? != 0)
}

/// Rewrites a matching record's exposure columns from the current file. They are derived,
/// informational evidence (re-read by every scan), so they do not mark the folder pending.
fn refresh_exposure(
    transaction: &Transaction<'_>,
    relative_path: &str,
    metadata: &CameraMetadata,
) -> Result<bool, DatabaseError> {
    let exposure = &metadata.exposure;
    Ok(transaction.execute(
        "UPDATE photos SET iso = ?2, aperture = ?3, exposure_seconds = ?4, focal_length_mm = ?5
         WHERE relative_path = ?1 AND (iso IS NOT ?2 OR aperture IS NOT ?3
             OR exposure_seconds IS NOT ?4 OR focal_length_mm IS NOT ?5)",
        params![
            relative_path,
            exposure.iso_column(),
            exposure.aperture_column(),
            exposure.exposure_seconds_column(),
            exposure.focal_length_column(),
        ],
    )? != 0)
}

fn advance_observation_generation(transaction: &Transaction<'_>) -> Result<(), DatabaseError> {
    let generation: i64 = transaction.query_row(
        "SELECT portable_generation FROM local_state WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let generation = generation
        .checked_add(1)
        .ok_or(DatabaseError::GenerationExhausted)?;
    transaction.execute(
        "UPDATE local_state SET portable_generation = ?1, pending_sync = 1 WHERE id = 1",
        [generation],
    )?;
    Ok(())
}

fn utc_now_micros() -> Result<i64, DatabaseError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| DatabaseError::ClockUnavailable)?
        .as_micros();
    i64::try_from(now).map_err(|_| DatabaseError::ClockUnavailable)
}

#[cfg(test)]
mod tests;
