//! Direct mode (design Section 14.0): the folder's `.turbocull.db` (portable v2) is the
//! working database. This computer's binding, sync state and operation journals live in a
//! small OS-local control store, attached as `control`. SQLite resolves an unqualified table
//! name in `main` first and then in attached databases, so every query of the local schema
//! works unchanged on the pair.

use std::path::PathBuf;

use rusqlite::{ErrorCode, MAIN_DB};

use super::*;

pub(super) const CONTROL_APPLICATION_ID: i64 = 0x5443_4353;
pub(super) const CONTROL_SCHEMA_VERSION: i64 = 1;

/// Why a folder database did not open in direct mode.
#[derive(Debug)]
pub enum DirectOpenError {
    /// The folder refused the database file, a write or the WAL setup. Open the folder in
    /// local-copy mode instead; no new file is left behind.
    NotWritable(DatabaseError),
    /// The folder database exists but this version cannot open it. It is left unchanged.
    Unrecognized(DatabaseError),
    /// Any other failure: an unreadable control store, a control store bound to another
    /// folder, a busy database or an invalid identity.
    Failed(DatabaseError),
}

impl DirectOpenError {
    pub fn database_error(&self) -> &DatabaseError {
        match self {
            Self::NotWritable(error) | Self::Unrecognized(error) | Self::Failed(error) => error,
        }
    }

    pub fn into_database_error(self) -> DatabaseError {
        match self {
            Self::NotWritable(error) | Self::Unrecognized(error) | Self::Failed(error) => error,
        }
    }
}

impl LocalDatabase {
    /// Opens or creates the folder database at `folder_database` in WAL mode, migrates a
    /// portable v1 file, and binds it to `identity` through the control store at
    /// `control_store`. The caller holds the folder lock. A new file that fails any step is
    /// removed with its `-wal`, `-shm` and `-journal` files.
    pub fn open_direct(
        folder_database: &Path,
        control_store: &Path,
        identity: &[u8],
        durability: SqliteDurability,
    ) -> Result<Self, DirectOpenError> {
        if identity.is_empty() {
            return Err(DirectOpenError::Failed(
                DatabaseError::InvalidFolderIdentity,
            ));
        }
        let control_name = super::sqlite_path::attach_name(control_store)
            .ok_or(DirectOpenError::Failed(DatabaseError::UnrecognizedDatabase))?;
        prepare_control_store(control_store, durability).map_err(DirectOpenError::Failed)?;
        let created = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(folder_database)
        {
            Ok(file) => {
                drop(file);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(DirectOpenError::NotWritable(error.into())),
        };
        let result = open_folder_database(folder_database, durability).and_then(|connection| {
            connection
                .execute(super::scan_listing::SCAN_LISTING_TABLE, [])
                .map_err(|error| DirectOpenError::Failed(error.into()))?;
            let mut database = Self {
                connection,
                bound: false,
                last_edit_at: 0,
                direct: true,
            };
            database
                .attach_control(&control_name, identity, durability)
                .map_err(DirectOpenError::Failed)?;
            Ok(database)
        });
        if result.is_err() && created {
            remove_database_files(folder_database);
        }
        result
    }

    pub fn is_direct(&self) -> bool {
        self.direct
    }

    fn attach_control(
        &mut self,
        control_name: &str,
        identity: &[u8],
        durability: SqliteDurability,
    ) -> Result<(), DatabaseError> {
        self.connection
            .execute("ATTACH DATABASE ?1 AS control", [control_name])?;
        self.connection
            .pragma_update(Some("control"), "synchronous", synchronous(durability))?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT folder_identity FROM control.local_state WHERE id = 1",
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
                transaction.execute(
                    "INSERT INTO control.local_state (id, folder_identity) VALUES (1, ?1)",
                    [identity],
                )?;
            }
        }
        let last_edit_at: Option<i64> = transaction.query_row(
            "SELECT MAX(updated_at) FROM (
                SELECT updated_at FROM main.photos UNION ALL
                SELECT updated_at FROM main.stacks UNION ALL
                SELECT updated_at FROM main.local_displaced_photos
            )",
            [],
            |row| row.get(0),
        )?;
        transaction.commit()?;
        self.last_edit_at = last_edit_at.unwrap_or(0);
        self.bound = true;
        Ok(())
    }

    /// Direct-mode close (design Section 14.0 item 6): checkpoints the WAL into the folder
    /// database and returns it to rollback-journal mode, so the folder holds one standalone
    /// file that a read-only reader can open. A failure leaves the WAL for the next open.
    pub(super) fn close_direct(self) -> Result<(), DatabaseError> {
        self.connection.execute_batch("DETACH DATABASE control")?;
        let busy: i64 =
            self.connection
                .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy != 0 {
            return Err(DatabaseError::CheckpointIncomplete);
        }
        let mode: String =
            self.connection
                .query_row("PRAGMA main.journal_mode = DELETE", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("delete") {
            return Err(DatabaseError::JournalMode(mode));
        }
        self.connection.close().map_err(|(_, error)| error.into())
    }
}

fn synchronous(durability: SqliteDurability) -> &'static str {
    match durability {
        SqliteDurability::Full => "FULL",
        SqliteDurability::Normal => "NORMAL",
    }
}

/// Opens the folder database read-write, validates or creates portable v2 and proves that a
/// write commits. Every refusal by the medium maps to `NotWritable`.
fn open_folder_database(
    path: &Path,
    durability: SqliteDurability,
) -> Result<Connection, DirectOpenError> {
    let mut connection = super::sqlite_path::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(classify)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(classify)?;
    // A file the OS refuses to write opens read-only without an error.
    if connection.is_readonly(MAIN_DB).map_err(classify)? {
        return Err(DirectOpenError::NotWritable(
            DatabaseError::FolderDatabaseReadOnly,
        ));
    }
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(classify)?;
    if version == 0 {
        let objects: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(classify)?;
        let application_id: i64 = connection
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(classify)?;
        if objects != 0 || application_id != 0 {
            return Err(DirectOpenError::Unrecognized(
                DatabaseError::UnrecognizedDatabase,
            ));
        }
    } else {
        validate_portable_database(&connection).map_err(|error| match error {
            DatabaseError::Sqlite(error) => classify(error),
            other => DirectOpenError::Unrecognized(other),
        })?;
    }

    let journal: String = connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(classify)?;
    if !journal.eq_ignore_ascii_case("wal") {
        return Err(DirectOpenError::NotWritable(DatabaseError::JournalMode(
            journal,
        )));
    }
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(classify)?;
    connection
        .pragma_update(None, "synchronous", synchronous(durability))
        .map_err(classify)?;

    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(classify)?;
    let setup = (|| -> Result<(), DatabaseError> {
        if version == 0 {
            transaction.execute_batch(DECISION_SCHEMA_V1)?;
            transaction.pragma_update(None, "application_id", PORTABLE_APPLICATION_ID)?;
            migrate_portable(&transaction, 1)
        } else {
            migrate_portable(&transaction, version)
        }
    })();
    match setup {
        Ok(()) => {}
        Err(DatabaseError::Sqlite(error)) => return Err(classify(error)),
        Err(error) => return Err(DirectOpenError::Failed(error)),
    }
    transaction.commit().map_err(classify)?;
    Ok(connection)
}

fn classify(error: rusqlite::Error) -> DirectOpenError {
    let refused = matches!(
        error.sqlite_error_code(),
        Some(
            ErrorCode::ReadOnly
                | ErrorCode::CannotOpen
                | ErrorCode::PermissionDenied
                | ErrorCode::SystemIoFailure
                | ErrorCode::DiskFull
        )
    );
    if refused {
        DirectOpenError::NotWritable(error.into())
    } else if error.sqlite_error_code() == Some(ErrorCode::NotADatabase) {
        DirectOpenError::Unrecognized(error.into())
    } else {
        DirectOpenError::Failed(error.into())
    }
}

/// Creates or validates the control store in its own connection, so its tables are created
/// in the right file, and leaves it closed for `ATTACH`.
fn prepare_control_store(path: &Path, durability: SqliteDurability) -> Result<(), DatabaseError> {
    let mut connection = super::sqlite_path::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application_id: i64 =
        connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
         ORDER BY name",
    )?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let mut expected = CONTROL_TABLES.to_vec();
    expected.sort_unstable();
    let fresh = version == 0 && application_id == 0 && tables.is_empty();
    if !fresh
        && (version != CONTROL_SCHEMA_VERSION
            || application_id != CONTROL_APPLICATION_ID
            || tables != expected)
    {
        return Err(if version > CONTROL_SCHEMA_VERSION {
            DatabaseError::UnsupportedVersion(version)
        } else {
            DatabaseError::UnrecognizedDatabase
        });
    }
    let journal: String =
        connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !journal.eq_ignore_ascii_case("wal") {
        return Err(DatabaseError::JournalMode(journal));
    }
    connection.pragma_update(None, "synchronous", synchronous(durability))?;
    if fresh {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute_batch(LOCAL_STATE_V1)?;
        transaction.execute_batch(MIGRATION_V5)?;
        transaction.pragma_update(None, "application_id", CONTROL_APPLICATION_ID)?;
        transaction.pragma_update(None, "user_version", CONTROL_SCHEMA_VERSION)?;
        transaction.commit()?;
    }
    connection.close().map_err(|(_, error)| error.into())
}

fn remove_database_files(path: &Path) {
    let _ = fs::remove_file(path);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let _ = fs::remove_file(PathBuf::from(sidecar));
    }
}
