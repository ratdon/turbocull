use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::{
    DatabaseError, LocalDatabase, RelativeLocator, SyncStatus, advance_observation_generation,
    utc_now_micros, validate_portable_database,
};

mod carry;
mod merge;
mod rows;

pub(super) use carry::carry_folder_records;
use rows::*;
pub(super) use rows::{local_stack_created, stack_settings_conflict};

pub const PORTABLE_CONFLICT_PAGE_LIMIT: usize = 128;

/// A photo whose local and portable decisions differ at the same edit time. The local row
/// keeps its decision; the portable candidate is kept locally until an explicit choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PortableConflict {
    pub metadata_hash: String,
    pub relative_path: String,
    pub local_rating: u8,
    pub local_tagged: bool,
    pub local_updated_at: i64,
    pub portable_rating: u8,
    pub portable_tagged: bool,
    pub portable_updated_at: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictChoice {
    KeepLocal,
    UsePortable,
}

pub struct PortablePublicationGuard {
    connection: Option<Connection>,
}

impl PortablePublicationGuard {
    /// Commits and closes the guarding connection before the caller replaces the published
    /// file. Windows cannot rename over a file another handle has open, so the exclusive
    /// transaction has to end first; the fingerprint check that opened this guard has already
    /// run. `release` stays valid afterwards and does nothing more.
    pub fn close_for_publish(&mut self) -> Result<(), DatabaseError> {
        if let Some(connection) = self.connection.take() {
            connection.execute_batch("COMMIT")?;
            connection.close().map_err(|(_, error)| error)?;
        }
        Ok(())
    }

    pub fn release(mut self) -> Result<(), DatabaseError> {
        self.close_for_publish()
    }
}

fn fingerprint_bytes(path: &std::path::Path) -> Result<[u8; 32], DatabaseError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().into())
}

pub(super) fn validate_closed_portable(connection: &Connection) -> Result<(), DatabaseError> {
    validate_portable_database(connection)?;
    let journal_mode: String =
        connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    if !journal_mode.eq_ignore_ascii_case("delete") {
        return Err(DatabaseError::InvalidPortableDatabase);
    }
    Ok(())
}

impl LocalDatabase {
    pub fn portable_fingerprint(path: &std::path::Path) -> Result<[u8; 32], DatabaseError> {
        let portable = super::sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&portable)?;
        portable.close().map_err(|(_, error)| error)?;
        fingerprint_bytes(path)
    }

    pub fn guard_portable_publication(
        path: &std::path::Path,
        expected: [u8; 32],
    ) -> Result<PortablePublicationGuard, DatabaseError> {
        let connection =
            super::sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.busy_timeout(Duration::from_millis(100))?;
        connection.execute_batch("BEGIN EXCLUSIVE")?;
        validate_closed_portable(&connection)?;
        if fingerprint_bytes(path)? != expected {
            return Err(DatabaseError::PortableChanged);
        }
        Ok(PortablePublicationGuard {
            connection: Some(connection),
        })
    }

    pub fn sync_status(&self) -> Result<SyncStatus, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .query_row(
                "SELECT portable_generation, last_published_generation, pending_sync
             FROM local_state WHERE id = 1",
                [],
                |row| {
                    Ok(SyncStatus {
                        generation: row.get(0)?,
                        last_published_generation: row.get(1)?,
                        pending: row.get(2)?,
                    })
                },
            )
            .map_err(Into::into)
    }

    pub fn mark_published_generation(&mut self, published: i64) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (current, previous): (i64, i64) = transaction.query_row(
            "SELECT portable_generation, last_published_generation FROM local_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if published < previous || published > current {
            return Err(DatabaseError::InvalidPublishedGeneration);
        }
        transaction.execute(
            "UPDATE local_state SET last_published_generation = ?1,
                pending_sync = portable_generation > ?1 WHERE id = 1",
            [published],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn mark_sync_pending(&mut self) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .execute("UPDATE local_state SET pending_sync = 1 WHERE id = 1", [])?;
        Ok(())
    }

    pub(super) fn ensure_portable_sync_ready(&self) -> Result<(), DatabaseError> {
        let blocked: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_operation_journals AS journals
                           WHERE NOT EXISTS (SELECT 1 FROM local_operation_progress AS progress
                                             WHERE progress.journal_id = journals.id
                                               AND progress.stage = 'complete'))
                 OR EXISTS(SELECT 1 FROM local_photo_alternatives)",
            [],
            |row| row.get(0),
        )?;
        if blocked {
            Err(DatabaseError::PortableMergeBlocked)
        } else {
            Ok(())
        }
    }

    pub fn merge_portable(&mut self, path: &std::path::Path) -> Result<usize, DatabaseError> {
        self.merge_portable_checked(path, MergeSource::Folder)
    }

    pub fn check_renamed_portable_cleanup(&self) -> Result<(), DatabaseError> {
        self.ensure_portable_sync_ready()?;
        let conflicts = self.portable_conflict_count()?;
        if conflicts != 0 {
            return Err(DatabaseError::PortableConflictsUnresolved(conflicts));
        }
        Ok(())
    }

    /// The caller uses a full-durability connection before discarding the source copies.
    pub fn flush_renamed_portable_merge(&self) -> Result<(), DatabaseError> {
        let (busy, frames, written): (i64, i64, i64) =
            self.connection
                .query_row("PRAGMA main.wal_checkpoint(FULL)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
        if busy != 0 || frames != written {
            return Err(DatabaseError::CheckpointIncomplete);
        }
        Ok(())
    }

    pub fn merge_portable_after_scan(
        &mut self,
        path: &std::path::Path,
    ) -> Result<usize, DatabaseError> {
        self.merge_portable_checked(path, MergeSource::FolderAfterScan)
    }

    /// Merges decisions from a database file the user chose (for example a copy saved
    /// elsewhere while this folder was read-only). Only rows whose composite key matches a
    /// present, versioned local photo merge; other rows and sidecar records are ignored,
    /// and a file with no such match is refused.
    pub fn merge_external_portable(
        &mut self,
        path: &std::path::Path,
    ) -> Result<usize, DatabaseError> {
        self.merge_portable_checked(path, MergeSource::External)
    }

    pub fn portable_conflict_count(&self) -> Result<i64, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .query_row("SELECT count(*) FROM local_portable_conflicts", [], |row| {
                row.get(0)
            })
            .map_err(Into::into)
    }

    /// One page of unresolved equal-time conflicts after `after` (a relative path).
    pub fn portable_conflicts(
        &self,
        after: Option<&str>,
    ) -> Result<Vec<PortableConflict>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT conflicts.metadata_hash, conflicts.relative_path, photos.rating,
                    photos.tagged, photos.updated_at, conflicts.rating, conflicts.tagged,
                    conflicts.updated_at
             FROM local_portable_conflicts AS conflicts
             JOIN photos USING (metadata_hash, relative_path)
             WHERE conflicts.relative_path > ?1
             ORDER BY conflicts.relative_path LIMIT ?2",
        )?;
        let limit = i64::try_from(PORTABLE_CONFLICT_PAGE_LIMIT).unwrap_or(i64::MAX);
        let rows = statement.query_map(params![after.unwrap_or(""), limit], |row| {
            Ok(PortableConflict {
                metadata_hash: row.get(0)?,
                relative_path: row.get(1)?,
                local_rating: row.get(2)?,
                local_tagged: row.get(3)?,
                local_updated_at: row.get(4)?,
                portable_rating: row.get(5)?,
                portable_tagged: row.get(6)?,
                portable_updated_at: row.get(7)?,
            })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Commits the chosen decision as a new edit, newer than both candidates, and drops the
    /// conflict. Refuses when either shown value has changed since `conflict` was listed.
    pub fn resolve_portable_conflict(
        &mut self,
        conflict: &PortableConflict,
        choice: ConflictChoice,
    ) -> Result<i64, DatabaseError> {
        self.resolve_portable_conflict_at(conflict, choice, utc_now_micros()?)
    }

    pub(super) fn resolve_portable_conflict_at(
        &mut self,
        conflict: &PortableConflict,
        choice: ConflictChoice,
        now: i64,
    ) -> Result<i64, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = transaction
            .query_row(
                "SELECT photos.rating, photos.tagged, photos.updated_at, conflicts.rating,
                        conflicts.tagged, conflicts.updated_at
                 FROM local_portable_conflicts AS conflicts
                 JOIN photos USING (metadata_hash, relative_path)
                 WHERE conflicts.metadata_hash = ?1 AND conflicts.relative_path = ?2",
                params![conflict.metadata_hash, conflict.relative_path],
                |row| {
                    Ok((
                        row.get::<_, u8>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, u8>(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let shown = (
            conflict.local_rating,
            conflict.local_tagged,
            conflict.local_updated_at,
            conflict.portable_rating,
            conflict.portable_tagged,
            conflict.portable_updated_at,
        );
        if current != Some(shown) {
            return Err(DatabaseError::PhotoNotInConflict);
        }
        let (rating, tagged) = match choice {
            ConflictChoice::KeepLocal => (conflict.local_rating, conflict.local_tagged),
            ConflictChoice::UsePortable => (conflict.portable_rating, conflict.portable_tagged),
        };
        let newest = self
            .last_edit_at
            .max(conflict.local_updated_at)
            .max(conflict.portable_updated_at)
            .checked_add(1)
            .ok_or(DatabaseError::EditSequenceExhausted)?;
        let updated_at = now.max(newest);
        transaction.execute(
            "UPDATE photos SET rating = ?3, tagged = ?4, updated_at = ?5
             WHERE metadata_hash = ?1 AND relative_path = ?2",
            params![
                conflict.metadata_hash,
                conflict.relative_path,
                rating,
                tagged,
                updated_at
            ],
        )?;
        transaction.execute(
            "DELETE FROM local_portable_conflicts WHERE relative_path = ?1",
            [&conflict.relative_path],
        )?;
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(updated_at)
    }
}
