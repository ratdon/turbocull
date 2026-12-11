//! Schema text, migrations and the checks that a file is a TurboCull database.

use super::*;

pub(super) const SCHEMA_VERSION: i64 = 8;
pub(super) const APPLICATION_ID: i64 = 0x5443_554c;
pub(super) const PORTABLE_APPLICATION_ID: i64 = 0x5443_5044;
/// Portable v1: decision tables only. Portable v2 (owner decision 2026-10-20 (g), design 9.3):
/// also the folder records, so a direct-mode folder database keeps them. The `local_` prefix
/// of the folder tables is historical; their layout is the same as in the local schema.
pub(super) const PORTABLE_SCHEMA_VERSION: i64 = 2;
pub(super) const PORTABLE_DECISION_TABLES: [&str; 3] = ["stacks", "photos", "xmp_sidecars"];
/// Folder records of portable v2, children before parents (the delete order).
pub(super) const PORTABLE_FOLDER_TABLES: [&str; 6] = [
    "local_portable_conflicts",
    "local_photo_alternatives",
    "local_photo_versions",
    "local_retired_photos",
    "local_unidentified_files",
    "local_displaced_photos",
];
/// Local tables that never enter a folder database: this computer's binding, sync state and
/// operation journals. In direct mode they live in the local control store.
pub(super) const CONTROL_TABLES: [&str; 3] = [
    "local_operation_progress",
    "local_operation_journals",
    "local_state",
];
pub(super) const DECISION_SCHEMA_V1: &str = "
CREATE TABLE stacks (
    id TEXT PRIMARY KEY NOT NULL,
    collapsed INTEGER NOT NULL DEFAULT 1 CHECK(collapsed IN (0, 1)),
    user_modified INTEGER NOT NULL DEFAULT 0 CHECK(user_modified IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE photos (
    metadata_hash TEXT NOT NULL,
    relative_path TEXT NOT NULL UNIQUE,
    original_filename TEXT,
    capture_time TEXT,
    capture_subsec TEXT,
    capture_offset TEXT,
    camera_model TEXT,
    camera_serial TEXT,
    file_size INTEGER,
    iso INTEGER,
    aperture REAL,
    exposure_seconds REAL,
    focal_length_mm REAL,
    identity_status TEXT NOT NULL DEFAULT 'unambiguous'
        CHECK(identity_status IN ('unambiguous', 'ambiguous', 'insufficient')),
    presence_state TEXT NOT NULL DEFAULT 'present'
        CHECK(presence_state IN ('present', 'missing', 'moved')),
    rating INTEGER NOT NULL DEFAULT 0 CHECK(rating BETWEEN 0 AND 5),
    tagged INTEGER NOT NULL DEFAULT 0 CHECK(tagged IN (0, 1)),
    stack_id TEXT,
    stack_order INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(metadata_hash, relative_path),
    FOREIGN KEY(stack_id) REFERENCES stacks(id) ON DELETE SET NULL
);
CREATE TABLE xmp_sidecars (
    relative_path TEXT PRIMARY KEY NOT NULL,
    created_by_turbocull INTEGER NOT NULL CHECK(created_by_turbocull IN (0, 1)),
    purge_eligible INTEGER NOT NULL DEFAULT 0 CHECK(purge_eligible IN (0, 1)),
    last_written_digest TEXT,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_photos_rating ON photos(rating);
CREATE INDEX idx_photos_tagged ON photos(tagged);
CREATE INDEX idx_photos_stack ON photos(stack_id);
CREATE INDEX idx_photos_capture ON photos(capture_time, capture_subsec);
";

/// Local schema v1 is `DECISION_SCHEMA_V1` followed by this table.
pub(super) const LOCAL_STATE_V1: &str = "
CREATE TABLE local_state (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    folder_identity BLOB NOT NULL,
    portable_generation INTEGER NOT NULL DEFAULT 0 CHECK(portable_generation >= 0),
    last_published_generation INTEGER NOT NULL DEFAULT 0 CHECK(last_published_generation >= 0),
    pending_sync INTEGER NOT NULL DEFAULT 0 CHECK(pending_sync IN (0, 1))
);
";

pub(super) const MIGRATION_V2: &str = "
CREATE TABLE local_photo_versions (
    relative_path TEXT PRIMARY KEY NOT NULL,
    version BLOB NOT NULL CHECK(typeof(version) = 'blob' AND length(version) > 0),
    FOREIGN KEY(relative_path) REFERENCES photos(relative_path) ON DELETE CASCADE
);
";

pub(super) const MIGRATION_V3: &str = "
CREATE TABLE local_displaced_photos (
    id INTEGER PRIMARY KEY,
    metadata_hash TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    original_filename TEXT,
    capture_time TEXT,
    capture_subsec TEXT,
    capture_offset TEXT,
    camera_model TEXT,
    camera_serial TEXT,
    file_size INTEGER,
    iso INTEGER,
    aperture REAL,
    exposure_seconds REAL,
    focal_length_mm REAL,
    identity_status TEXT NOT NULL,
    presence_state TEXT NOT NULL,
    rating INTEGER NOT NULL CHECK(rating BETWEEN 0 AND 5),
    tagged INTEGER NOT NULL CHECK(tagged IN (0, 1)),
    stack_id TEXT,
    stack_order INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    file_version BLOB,
    displaced_at INTEGER NOT NULL,
    replacement_hash TEXT NOT NULL,
    replacement_version BLOB NOT NULL CHECK(typeof(replacement_version) = 'blob' AND length(replacement_version) > 0),
    resolution_kind TEXT NOT NULL CHECK(resolution_kind IN ('same_photo', 'new_occupant'))
);
CREATE INDEX idx_local_displaced_photos_path ON local_displaced_photos(relative_path);
";

pub(super) const MIGRATION_V4: &str = "
CREATE TABLE local_unidentified_files (
    relative_path TEXT PRIMARY KEY NOT NULL,
    reason TEXT NOT NULL CHECK(reason IN ('unknown', 'invalid')),
    file_size INTEGER CHECK(file_size IS NULL OR file_size >= 0),
    file_version BLOB CHECK(file_version IS NULL OR (typeof(file_version) = 'blob' AND length(file_version) > 0)),
    presence_state TEXT NOT NULL DEFAULT 'present' CHECK(presence_state IN ('present', 'missing'))
);
";

pub(super) const MIGRATION_V5: &str = "
CREATE TABLE local_operation_journals (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id) > 0),
    kind TEXT NOT NULL CHECK(kind IN ('copy', 'move', 'rename')),
    plan_version INTEGER NOT NULL CHECK(plan_version > 0),
    plan BLOB NOT NULL CHECK(typeof(plan) = 'blob' AND length(plan) > 0)
);
CREATE TABLE local_operation_progress (
    journal_id TEXT NOT NULL,
    sequence INTEGER NOT NULL CHECK(sequence > 0),
    member_index INTEGER CHECK(member_index IS NULL OR member_index >= 0),
    stage TEXT NOT NULL CHECK(length(stage) > 0),
    evidence BLOB,
    PRIMARY KEY(journal_id, sequence),
    FOREIGN KEY(journal_id) REFERENCES local_operation_journals(id) ON DELETE RESTRICT
);
";

pub(super) const MIGRATION_V6: &str = "
CREATE TABLE local_photo_alternatives (
    relative_path TEXT NOT NULL,
    candidate_hash TEXT NOT NULL,
    file_size INTEGER CHECK(file_size IS NULL OR file_size >= 0),
    file_version BLOB CHECK(file_version IS NULL OR (typeof(file_version) = 'blob' AND length(file_version) > 0)),
    PRIMARY KEY(relative_path, candidate_hash),
    FOREIGN KEY(relative_path) REFERENCES photos(relative_path) ON DELETE CASCADE
);
";

/// Locations retired by a managed move or rename, so a stale portable copy cannot recreate them.
pub(super) const MIGRATION_V7: &str = "
CREATE TABLE local_retired_photos (
    metadata_hash TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    retired_at INTEGER NOT NULL,
    PRIMARY KEY(metadata_hash, relative_path)
);
";

/// The portable candidate of an equal-time, differently decided photo, kept until the user
/// explicitly chooses a decision (design Section 9.2).
pub(super) const MIGRATION_V8: &str = "
CREATE TABLE local_portable_conflicts (
    relative_path TEXT PRIMARY KEY NOT NULL,
    metadata_hash TEXT NOT NULL,
    rating INTEGER NOT NULL CHECK(rating BETWEEN 0 AND 5),
    tagged INTEGER NOT NULL CHECK(tagged IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY(metadata_hash, relative_path) REFERENCES photos(metadata_hash, relative_path)
        ON DELETE RESTRICT ON UPDATE RESTRICT
);
";

pub(super) fn validate_existing_database(
    connection: &Connection,
    version: i64,
) -> Result<(), DatabaseError> {
    if !(1..=SCHEMA_VERSION).contains(&version) {
        return Err(DatabaseError::UnsupportedVersion(version));
    }
    let application_id: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let table_count: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN (
            'stacks', 'photos', 'xmp_sidecars', 'local_state', 'local_photo_versions',
            'local_displaced_photos', 'local_unidentified_files',
            'local_operation_journals', 'local_operation_progress',
            'local_photo_alternatives', 'local_retired_photos', 'local_portable_conflicts')",
        [],
        |row| row.get(0),
    )?;
    let expected_tables = match version {
        1 => 4,
        2 => 5,
        3 => 6,
        4 => 7,
        5 => 9,
        6 => 10,
        7 => 11,
        _ => 12,
    };
    if application_id != APPLICATION_ID || table_count != expected_tables {
        return Err(DatabaseError::UnrecognizedDatabase);
    }
    Ok(())
}

pub(super) fn validate_portable_database(connection: &Connection) -> Result<(), DatabaseError> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let expected: Vec<&str> = match version {
        1 => PORTABLE_DECISION_TABLES.to_vec(),
        PORTABLE_SCHEMA_VERSION => PORTABLE_DECISION_TABLES
            .iter()
            .chain(PORTABLE_FOLDER_TABLES.iter())
            .copied()
            .collect(),
        _ => return Err(DatabaseError::UnsupportedVersion(version)),
    };
    let application_id: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let mut tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    tables.sort_unstable();
    let mut expected = expected;
    expected.sort_unstable();
    let integrity: String =
        connection.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    let foreign_key_errors = connection.prepare("PRAGMA foreign_key_check")?.exists([])?;
    if application_id != PORTABLE_APPLICATION_ID
        || tables != expected
        || integrity != "ok"
        || foreign_key_errors
    {
        return Err(DatabaseError::InvalidPortableDatabase);
    }
    Ok(())
}

/// Brings a portable database validated at version `from` up to `PORTABLE_SCHEMA_VERSION`
/// inside the caller's transaction, one step per version. Every writable folder-database
/// open (culling scan, plain job, copy/move destination) goes through it, so a newer version
/// adds its step here only (OWN-2026-12-01-d). A read-only reader never migrates.
pub(super) fn migrate_portable(
    transaction: &Transaction<'_>,
    from: i64,
) -> Result<(), DatabaseError> {
    if !(1..=PORTABLE_SCHEMA_VERSION).contains(&from) {
        return Err(DatabaseError::UnsupportedVersion(from));
    }
    if from < 2 {
        // v1 → v2: the folder-record tables.
        for migration in [
            MIGRATION_V2,
            MIGRATION_V3,
            MIGRATION_V4,
            MIGRATION_V6,
            MIGRATION_V7,
            MIGRATION_V8,
        ] {
            transaction.execute_batch(migration)?;
        }
    }
    // Also the write check of a current file: a commit of the header reaches the medium.
    transaction.pragma_update(None, "user_version", PORTABLE_SCHEMA_VERSION)?;
    Ok(())
}
