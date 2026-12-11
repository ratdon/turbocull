//! Local-session lifecycle: when a closed session's local copy may be removed (design
//! Section 14.3) and read-only summaries of retained sessions for the size prompt (14.4).

use std::path::Path;

use rusqlite::OpenFlags;

use super::portable::validate_closed_portable;
use super::sqlite_path;
use super::{DatabaseError, LocalDatabase, validate_existing_database};

/// A photo row that carries a decision; an unedited scan observation is recreated by a rescan.
const DECIDED: &str = "(rating <> 0 OR tagged <> 0 OR stack_id IS NOT NULL OR stack_order <> 0
    OR created_at <> updated_at)";
const PHOTO_COLUMNS: &str =
    "metadata_hash, relative_path, rating, tagged, stack_id, stack_order, updated_at";
const STACK_COLUMNS: &str = "id, collapsed, user_modified, created_at, updated_at";
const SIDECAR_COLUMNS: &str =
    "relative_path, created_by_turbocull, purge_eligible, last_written_digest, updated_at";

/// Why a closed session's local copy must be kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupBlock {
    /// An unfinished operation journal, changed-key candidate or displaced decision.
    UnfinishedWork,
    /// Equal-time decisions still await a choice.
    Conflicts,
    /// Decisions exist but the folder has no database holding them.
    NotPublished,
    /// The folder database differs from this copy (older, newer or changed elsewhere).
    PortableDiffers,
    /// No present, verified photo would let a fresh session re-associate the folder database.
    NoVerifiedPhoto,
    /// Another connection to this local copy is still open.
    StillOpen,
}

/// Read-only summary of a retained local session file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredSession {
    pub folder_identity: Vec<u8>,
    pub pending_sync: bool,
    pub photos: i64,
    pub decided_photos: i64,
}

impl LocalDatabase {
    /// Checks whether every decision in this copy is already in the folder database at
    /// `portable` (a closed portable file, or `None` when the folder has none), so that
    /// removing this copy after the session ends cannot lose anything. Portable content
    /// must match exactly; only undecided scan observations may be absent from it.
    pub fn cleanup_block(
        &self,
        portable: Option<&Path>,
    ) -> Result<Option<CleanupBlock>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        match self.ensure_portable_sync_ready() {
            Ok(()) => {}
            Err(DatabaseError::PortableMergeBlocked) => {
                return Ok(Some(CleanupBlock::UnfinishedWork));
            }
            Err(error) => return Err(error),
        }
        // Earlier identity choices exist only in this copy; keep it for their history.
        let displaced: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_displaced_photos)",
            [],
            |row| row.get(0),
        )?;
        if displaced {
            return Ok(Some(CleanupBlock::UnfinishedWork));
        }
        if self.portable_conflict_count()? != 0 {
            return Ok(Some(CleanupBlock::Conflicts));
        }
        let Some(portable) = portable else {
            let decided: bool = self.connection.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM photos WHERE {DECIDED})
                        OR EXISTS(SELECT 1 FROM stacks) OR EXISTS(SELECT 1 FROM xmp_sidecars)"
                ),
                [],
                |row| row.get(0),
            )?;
            return Ok(decided.then_some(CleanupBlock::NotPublished));
        };
        let checked = sqlite_path::open_with_flags(portable, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&checked)?;
        checked.close().map_err(|(_, error)| error)?;
        // ATTACH takes a plain filename; a path SQLite cannot name is not checked, so kept.
        let Some(name) = sqlite_path::attach_name(portable) else {
            return Ok(Some(CleanupBlock::PortableDiffers));
        };
        self.connection
            .execute("ATTACH DATABASE ?1 AS folder_copy", [name])?;
        let result = self.compare_attached();
        self.connection
            .execute_batch("DETACH DATABASE folder_copy")?;
        result
    }

    fn compare_attached(&self) -> Result<Option<CleanupBlock>, DatabaseError> {
        let differs: bool = self.connection.query_row(
            &format!(
                "SELECT EXISTS(SELECT {PHOTO_COLUMNS} FROM main.photos WHERE {DECIDED}
                               EXCEPT SELECT {PHOTO_COLUMNS} FROM folder_copy.photos)
                    OR EXISTS(SELECT {PHOTO_COLUMNS} FROM folder_copy.photos
                              EXCEPT SELECT {PHOTO_COLUMNS} FROM main.photos)
                    OR EXISTS(SELECT {STACK_COLUMNS} FROM main.stacks
                              EXCEPT SELECT {STACK_COLUMNS} FROM folder_copy.stacks)
                    OR EXISTS(SELECT {STACK_COLUMNS} FROM folder_copy.stacks
                              EXCEPT SELECT {STACK_COLUMNS} FROM main.stacks)
                    OR EXISTS(SELECT {SIDECAR_COLUMNS} FROM main.xmp_sidecars
                              EXCEPT SELECT {SIDECAR_COLUMNS} FROM folder_copy.xmp_sidecars)
                    OR EXISTS(SELECT {SIDECAR_COLUMNS} FROM folder_copy.xmp_sidecars
                              EXCEPT SELECT {SIDECAR_COLUMNS} FROM main.xmp_sidecars)"
            ),
            [],
            |row| row.get(0),
        )?;
        if differs {
            return Ok(Some(CleanupBlock::PortableDiffers));
        }
        // Mirrors the verified match a fresh session needs before importing the folder database.
        let associable: bool = self.connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM folder_copy.photos) OR EXISTS(
                 SELECT 1 FROM main.photos AS local
                 JOIN main.local_photo_versions USING (relative_path)
                 JOIN folder_copy.photos AS copy
                   ON copy.metadata_hash = local.metadata_hash
                  AND copy.relative_path = local.relative_path
                 WHERE local.presence_state = 'present'
                   AND local.identity_status = 'unambiguous'
                   AND copy.identity_status = 'unambiguous'
                   AND (copy.file_size IS NULL OR copy.file_size = local.file_size))",
            [],
            |row| row.get(0),
        )?;
        Ok((!associable).then_some(CleanupBlock::NoVerifiedPhoto))
    }

    /// Closes this connection, reporting a failed close (for example a failed checkpoint).
    /// In direct mode the folder database is checkpointed into one standalone file first.
    pub fn close(self) -> Result<(), DatabaseError> {
        if self.direct {
            return self.close_direct();
        }
        self.connection.close().map_err(|(_, error)| error.into())
    }

    /// Reads a closed folder database (rollback-journal mode, no other connection) and
    /// reports whether anything in it would be lost by removing the file: a decided photo
    /// row, a stack, a sidecar record, or (portable v2) a displaced decision, a changed-key
    /// candidate or an equal-time conflict. Undecided scan observations and retired-location
    /// records do not count. Design Section 10.3, direct-mode move source.
    pub fn closed_folder_database_holds_decisions(path: &Path) -> Result<bool, DatabaseError> {
        let connection = sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&connection)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let mut query = format!(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE {DECIDED})
                OR EXISTS(SELECT 1 FROM stacks) OR EXISTS(SELECT 1 FROM xmp_sidecars)"
        );
        if version >= 2 {
            query.push_str(
                " OR EXISTS(SELECT 1 FROM local_displaced_photos)
                  OR EXISTS(SELECT 1 FROM local_photo_alternatives)
                  OR EXISTS(SELECT 1 FROM local_portable_conflicts)",
            );
        }
        let holds: bool = connection.query_row(&query, [], |row| row.get(0))?;
        connection.close().map_err(|(_, error)| error)?;
        Ok(holds)
    }

    /// Reads a closed folder database (rollback-journal mode, no other connection) and
    /// reports whether it holds no record at all: no photo row (undecided ones included), no
    /// stack, sidecar or folder record. Only such a file is removed after a copy or move job
    /// created it and then wrote nothing to it (design Section 10.3).
    pub fn closed_folder_database_is_empty(path: &Path) -> Result<bool, DatabaseError> {
        let connection = sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&connection)?;
        let tables: Vec<String> = {
            let mut statement = connection.prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut empty = true;
        for table in &tables {
            let quoted = table.replace('"', "\"\"");
            let any: bool = connection.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM \"{quoted}\")"),
                [],
                |row| row.get(0),
            )?;
            empty &= !any;
        }
        connection.close().map_err(|(_, error)| error)?;
        Ok(empty)
    }

    /// Reads a retained session file without migrating or binding it.
    pub fn stored_session(path: &Path) -> Result<StoredSession, DatabaseError> {
        let connection = sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            return Err(DatabaseError::UnrecognizedDatabase);
        }
        validate_existing_database(&connection, version)?;
        let (folder_identity, pending_sync): (Vec<u8>, bool) = connection.query_row(
            "SELECT folder_identity, pending_sync FROM local_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let (photos, decided_photos): (i64, i64) = connection.query_row(
            &format!("SELECT count(*), count(*) FILTER (WHERE {DECIDED}) FROM photos"),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        connection.close().map_err(|(_, error)| error)?;
        Ok(StoredSession {
            folder_identity,
            pending_sync,
            photos,
            decided_photos,
        })
    }

    /// Reads a retained session file, without migrating or binding it, and reports whether
    /// it holds anything the folder database at `portable` lacks: a decided photo row, a
    /// stack or a sidecar record not in it, or unfinished work and choices that live only in
    /// this copy (design Section 14.0 item 4). Rows the folder database holds that this copy
    /// lacks do not count; a merge keeps them. `None` means the folder has no database.
    pub fn stored_holds_unpublished(
        path: &Path,
        portable: Option<&Path>,
    ) -> Result<bool, DatabaseError> {
        let connection = sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            return Err(DatabaseError::UnrecognizedDatabase);
        }
        validate_existing_database(&connection, version)?;
        let only_here: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_operation_journals AS journals
                           WHERE NOT EXISTS (SELECT 1 FROM local_operation_progress AS progress
                                             WHERE progress.journal_id = journals.id
                                               AND progress.stage = 'complete'))
                 OR EXISTS(SELECT 1 FROM local_photo_alternatives)
                 OR EXISTS(SELECT 1 FROM local_displaced_photos)
                 OR EXISTS(SELECT 1 FROM local_portable_conflicts)",
            [],
            |row| row.get(0),
        )?;
        if only_here {
            return Ok(true);
        }
        let Some(portable) = portable else {
            let decided: bool = connection.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM photos WHERE {DECIDED})
                        OR EXISTS(SELECT 1 FROM stacks) OR EXISTS(SELECT 1 FROM xmp_sidecars)"
                ),
                [],
                |row| row.get(0),
            )?;
            return Ok(decided);
        };
        let checked = sqlite_path::open_with_flags(portable, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&checked)?;
        checked.close().map_err(|(_, error)| error)?;
        // ATTACH takes a plain filename; a path SQLite cannot name cannot be compared.
        let Some(name) = sqlite_path::attach_name(portable) else {
            return Ok(true);
        };
        connection.execute("ATTACH DATABASE ?1 AS folder_copy", [name])?;
        let missing: bool = connection.query_row(
            &format!(
                "SELECT EXISTS(SELECT {PHOTO_COLUMNS} FROM main.photos WHERE {DECIDED}
                               EXCEPT SELECT {PHOTO_COLUMNS} FROM folder_copy.photos)
                    OR EXISTS(SELECT {STACK_COLUMNS} FROM main.stacks
                              EXCEPT SELECT {STACK_COLUMNS} FROM folder_copy.stacks)
                    OR EXISTS(SELECT {SIDECAR_COLUMNS} FROM main.xmp_sidecars
                              EXCEPT SELECT {SIDECAR_COLUMNS} FROM folder_copy.xmp_sidecars)"
            ),
            [],
            |row| row.get(0),
        )?;
        connection.execute_batch("DETACH DATABASE folder_copy")?;
        connection.close().map_err(|(_, error)| error)?;
        Ok(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SqliteDurability;
    use rusqlite::Connection;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "turbocull-sessions-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn local(directory: &TestDirectory, sql: &str) -> LocalDatabase {
        let mut database =
            LocalDatabase::open(&directory.0.join("local.db"), SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        database.connection.execute_batch(sql).unwrap();
        database
    }

    const PRESENT: &str = "INSERT INTO photos (metadata_hash, relative_path, file_size, rating,
            created_at, updated_at)
         VALUES ('a', 'a.ARW', 10, 3, 1, 5), ('b', 'b.ARW', 10, 0, 2, 2);
         INSERT INTO local_photo_versions (relative_path, version)
         VALUES ('a.ARW', x'01'), ('b.ARW', x'02');";

    #[test]
    fn a_published_copy_may_go_but_anything_only_here_keeps_it() {
        let directory = TestDirectory::new();
        let mut database = local(&directory, PRESENT);
        assert_eq!(
            database.cleanup_block(None).unwrap(),
            Some(CleanupBlock::NotPublished)
        );
        let published = directory.0.join("published.db");
        database.create_portable_snapshot(&published).unwrap();
        assert_eq!(database.cleanup_block(Some(&published)).unwrap(), None);

        database
            .connection
            .execute(
                "UPDATE photos SET rating = 4, updated_at = 6 WHERE relative_path = 'a.ARW'",
                [],
            )
            .unwrap();
        assert_eq!(
            database.cleanup_block(Some(&published)).unwrap(),
            Some(CleanupBlock::PortableDiffers)
        );
        let newer = directory.0.join("newer.db");
        database.create_portable_snapshot(&newer).unwrap();
        database
            .connection
            .execute(
                "UPDATE photos SET rating = 3, updated_at = 5 WHERE relative_path = 'a.ARW'",
                [],
            )
            .unwrap();
        assert_eq!(
            database.cleanup_block(Some(&newer)).unwrap(),
            Some(CleanupBlock::PortableDiffers),
            "a folder database with edits this copy lacks has not been merged"
        );

        database
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('c', 'c.ARW', 3, 3)",
                [],
            )
            .unwrap();
        assert_eq!(
            database.cleanup_block(Some(&published)).unwrap(),
            None,
            "an undecided observation is rebuilt by a rescan"
        );

        database
            .prepare_operation("copy-1", super::super::OperationKind::Copy, 1, b"plan")
            .unwrap();
        assert_eq!(
            database.cleanup_block(Some(&published)).unwrap(),
            Some(CleanupBlock::UnfinishedWork)
        );
        let attached: i64 = database
            .connection
            .query_row(
                "SELECT count(*) FROM pragma_database_list WHERE name != 'temp'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            attached, 1,
            "the folder database is detached after each check"
        );
    }

    #[test]
    fn a_copy_without_decisions_or_a_verified_photo_is_judged_conservatively() {
        let directory = TestDirectory::new();
        let undecided = local(
            &directory,
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('b', 'b.ARW', 2, 2);",
        );
        assert_eq!(undecided.cleanup_block(None).unwrap(), None);
        drop(undecided);
        fs::remove_file(directory.0.join("local.db")).unwrap();

        let mut missing = local(
            &directory,
            "INSERT INTO photos (metadata_hash, relative_path, presence_state, rating,
                created_at, updated_at)
             VALUES ('a', 'a.ARW', 'missing', 3, 1, 5);",
        );
        let published = directory.0.join("published.db");
        missing.create_portable_snapshot(&published).unwrap();
        assert_eq!(
            missing.cleanup_block(Some(&published)).unwrap(),
            Some(CleanupBlock::NoVerifiedPhoto),
            "reopening from the folder database alone would be refused"
        );
        assert!(matches!(
            missing.cleanup_block(Some(&directory.0.join("local.db"))),
            Err(DatabaseError::UnsupportedVersion(_))
        ));
    }

    #[test]
    fn stored_sessions_are_summarised_read_only() {
        let directory = TestDirectory::new();
        let database = local(&directory, PRESENT);
        database.close().unwrap();
        let path = directory.0.join("local.db");
        let before = fs::read(&path).unwrap();
        assert_eq!(
            LocalDatabase::stored_session(&path).unwrap(),
            StoredSession {
                folder_identity: b"folder".to_vec(),
                pending_sync: false,
                photos: 2,
                decided_photos: 1,
            }
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let other = directory.0.join("other.db");
        fs::write(&other, b"not a database").unwrap();
        assert!(LocalDatabase::stored_session(&other).is_err());
    }

    #[test]
    fn a_stored_copy_holds_unpublished_work_only_when_the_folder_database_lacks_it() {
        let directory = TestDirectory::new();
        let mut database = local(&directory, PRESENT);
        let path = directory.0.join("local.db");
        let published = directory.0.join("published.db");
        database.create_portable_snapshot(&published).unwrap();
        let older = directory.0.join("older.db");
        database
            .connection
            .execute(
                "UPDATE photos SET rating = 1, updated_at = 9 WHERE relative_path = 'a.ARW'",
                [],
            )
            .unwrap();
        database.create_portable_snapshot(&older).unwrap();
        database
            .connection
            .execute(
                "UPDATE photos SET rating = 3, updated_at = 5 WHERE relative_path = 'a.ARW'",
                [],
            )
            .unwrap();
        database.close().unwrap();
        let before = fs::read(&path).unwrap();

        assert!(LocalDatabase::stored_holds_unpublished(&path, None).unwrap());
        assert!(!LocalDatabase::stored_holds_unpublished(&path, Some(&published)).unwrap());
        assert!(
            LocalDatabase::stored_holds_unpublished(&path, Some(&older)).unwrap(),
            "a different edit of the same photo is asked about, not dropped"
        );
        assert_eq!(fs::read(&path).unwrap(), before, "read only");

        let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        database
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('c', 'c.ARW', 3, 3)",
                [],
            )
            .unwrap();
        database.close().unwrap();
        assert!(
            !LocalDatabase::stored_holds_unpublished(&path, Some(&published)).unwrap(),
            "an undecided observation is not a decision"
        );
        let other = directory.0.join("other.db");
        fs::write(&other, b"not a database").unwrap();
        assert!(LocalDatabase::stored_holds_unpublished(&other, None).is_err());
        assert!(LocalDatabase::stored_holds_unpublished(&path, Some(&other)).is_err());

        let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        database
            .prepare_operation("copy-1", super::super::OperationKind::Copy, 1, b"plan")
            .unwrap();
        database.close().unwrap();
        assert!(LocalDatabase::stored_holds_unpublished(&path, Some(&published)).unwrap());
    }

    #[test]
    fn a_closed_folder_database_is_empty_only_without_any_decision() {
        let directory = TestDirectory::new();
        let mut database = local(&directory, PRESENT);
        let folder = directory.0.join("folder.db");
        database.create_portable_snapshot(&folder).unwrap();
        database.close().unwrap();
        assert!(LocalDatabase::closed_folder_database_holds_decisions(&folder).unwrap());

        let edit = |sql: &str| {
            let connection = Connection::open(&folder).unwrap();
            connection.execute_batch(sql).unwrap();
            connection.close().unwrap();
        };
        edit("UPDATE photos SET rating = 0, updated_at = created_at");
        let before = fs::read(&folder).unwrap();
        assert!(
            !LocalDatabase::closed_folder_database_holds_decisions(&folder).unwrap(),
            "undecided scan observations do not count"
        );
        assert!(
            !LocalDatabase::closed_folder_database_is_empty(&folder).unwrap(),
            "a created destination file with any row is kept"
        );
        let saved = fs::read(&folder).unwrap();
        edit("DELETE FROM photos");
        assert!(LocalDatabase::closed_folder_database_is_empty(&folder).unwrap());
        fs::write(&folder, &saved).unwrap();
        assert_eq!(fs::read(&folder).unwrap(), before, "read only");
        edit(
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
             VALUES ('s', 0, 1, 1, 1)",
        );
        assert!(LocalDatabase::closed_folder_database_holds_decisions(&folder).unwrap());
        edit("DELETE FROM stacks");
        assert!(!LocalDatabase::closed_folder_database_holds_decisions(&folder).unwrap());

        // A file still in WAL mode may have another connection: refused, never judged empty.
        edit("PRAGMA journal_mode = WAL");
        assert!(LocalDatabase::closed_folder_database_holds_decisions(&folder).is_err());
        assert!(LocalDatabase::closed_folder_database_is_empty(&folder).is_err());
    }
}
