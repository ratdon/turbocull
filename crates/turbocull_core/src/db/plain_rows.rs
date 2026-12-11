//! Rows of a plain file job (design 10.5, PLF-07, PLF-09, OWN-2026-12-01-b). The photo rows
//! of the job's files travel by relative path with their group, their open records
//! (unresolved conflicts, identity alternatives) and the XMP sidecar records. Displaced,
//! unidentified and retired records stay. A row keeps a file version only when the caller
//! proved it still describes its file; otherwise the next scan re-reads that header.

use std::collections::{BTreeSet, HashSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::sidecars::revoke_moved_sidecars;
use super::stacks::{dissolve_small_groups, next_edit_time};
use super::transfer::placement::{map_stack, retire, upsert_stack};
use super::{DatabaseError, LocalDatabase, advance_observation_generation, utc_now_micros};
use crate::review::PhotoRecordKey;
use crate::transfer::{TransferPhoto, TransferStack, metadata_hash_for_name};

/// One photo row as a plain job carries it. `photo.relative_path` is the row's name in the
/// database it was read from or goes to; `photo.file_version` is its recorded version, empty
/// for none.
#[derive(Clone, Debug, PartialEq)]
pub struct PlainRow {
    pub photo: TransferPhoto,
    pub identity_status: String,
    pub conflict: Option<PlainConflict>,
    pub alternatives: Vec<PlainAlternative>,
}

impl PlainRow {
    /// This row under `name` (PLF-08). A new name takes its matching key for that name, since
    /// the filename is part of the key, and keeps the first name the photo had. Identity
    /// review candidates were read under the old name, so they go with the recorded version;
    /// the next open reads the header again and finds them again.
    pub fn renamed(mut self, name: &str) -> Result<Self, DatabaseError> {
        if self.photo.relative_path == name {
            return Ok(self);
        }
        let key = metadata_hash_for_name(&self.photo, name)
            .ok_or(DatabaseError::InvalidOperationJournal)?;
        let old = std::mem::replace(&mut self.photo.relative_path, name.to_owned());
        let first = self.photo.original_filename.take().unwrap_or(old);
        self.photo.original_filename = (first != name).then_some(first);
        if let Some(conflict) = &mut self.conflict {
            conflict.metadata_hash.clone_from(&key);
        }
        self.photo.metadata_hash = key;
        if !self.alternatives.is_empty() {
            self.alternatives.clear();
            self.photo.file_version.clear();
        }
        Ok(self)
    }
}

/// The unresolved other decision of a photo (design 9.2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainConflict {
    pub metadata_hash: String,
    pub rating: u8,
    pub tagged: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A pending identity review candidate of a photo.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainAlternative {
    pub candidate_hash: String,
    pub file_size: Option<i64>,
    pub file_version: Option<Vec<u8>>,
}

/// An XMP sidecar record; `relative_path` as in [`PlainRow`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainSidecar {
    pub relative_path: String,
    pub created_by_turbocull: bool,
    pub purge_eligible: bool,
    pub last_written_digest: Option<String>,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlainRows {
    pub photos: Vec<PlainRow>,
    pub sidecars: Vec<PlainSidecar>,
}

impl PlainRows {
    pub fn is_empty(&self) -> bool {
        self.photos.is_empty() && self.sidecars.is_empty()
    }
}

impl LocalDatabase {
    /// Opens a closed folder `.turbocull.db` (portable v1 or v2) read-only, so a plain job
    /// reads its rows while **Read-only source folder** is on (PLF-10). Nothing in the folder
    /// is written, so a v1 file is not migrated: its rows carry the common fields and no
    /// version, and the next open reads those headers (OWN-2026-12-01-c). A file with a
    /// write-ahead log, a newer version or another layout is refused.
    pub fn open_folder_read_only(path: &std::path::Path) -> Result<Self, DatabaseError> {
        let connection = super::sqlite_path::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        super::portable::validate_closed_portable(&connection)?;
        Ok(Self {
            connection,
            bound: true,
            last_edit_at: 0,
            direct: false,
        })
    }

    /// The rows at `names` (root file names of a plain job). A name with no row is skipped.
    pub fn plain_rows(&self, names: &[String]) -> Result<PlainRows, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        // A portable v1 file (read-only, not migrated) has no folder records.
        let folder_records: bool = self.connection.query_row(
            "SELECT count(*) > 0 FROM sqlite_master
             WHERE type = 'table' AND name = 'local_photo_versions'",
            [],
            |row| row.get(0),
        )?;
        let (version, versions) = if folder_records {
            (
                "versions.version",
                "LEFT JOIN local_photo_versions AS versions USING (relative_path)",
            )
        } else {
            ("NULL", "")
        };
        let mut photo = self.connection.prepare(&format!(
            "SELECT photos.metadata_hash, photos.relative_path, original_filename, capture_time,
                    capture_subsec, capture_offset, camera_model, camera_serial, file_size, iso,
                    aperture, exposure_seconds, focal_length_mm, rating, tagged,
                    photos.created_at, photos.updated_at, {version}, stacks.id,
                    photos.stack_order, stacks.collapsed, stacks.user_modified,
                    stacks.created_at, stacks.updated_at, identity_status
             FROM photos {versions}
                  LEFT JOIN stacks ON stacks.id = photos.stack_id
             WHERE photos.relative_path = ?1"
        ))?;
        let mut conflict = folder_records
            .then(|| {
                self.connection.prepare(
                    "SELECT metadata_hash, rating, tagged, created_at, updated_at
                     FROM local_portable_conflicts WHERE relative_path = ?1",
                )
            })
            .transpose()?;
        let mut alternatives = folder_records
            .then(|| {
                self.connection.prepare(
                    "SELECT candidate_hash, file_size, file_version
                     FROM local_photo_alternatives
                     WHERE relative_path = ?1 ORDER BY candidate_hash",
                )
            })
            .transpose()?;
        let mut sidecar = self.connection.prepare(
            "SELECT created_by_turbocull, purge_eligible, last_written_digest, updated_at
             FROM xmp_sidecars WHERE relative_path = ?1",
        )?;
        let mut rows = PlainRows::default();
        for name in names {
            let found = photo
                .query_row([name], |row| {
                    let stack = match row.get::<_, Option<String>>(18)? {
                        Some(id) => Some(TransferStack {
                            id,
                            order: row.get(19)?,
                            collapsed: row.get(20)?,
                            user_modified: row.get(21)?,
                            created_at: row.get(22)?,
                            updated_at: row.get(23)?,
                        }),
                        None => None,
                    };
                    let photo = TransferPhoto {
                        metadata_hash: row.get(0)?,
                        relative_path: row.get(1)?,
                        original_filename: row.get(2)?,
                        capture_time: row.get(3)?,
                        capture_subsec: row.get(4)?,
                        capture_offset: row.get(5)?,
                        camera_model: row.get(6)?,
                        camera_serial: row.get(7)?,
                        file_size: row.get(8)?,
                        iso: row.get(9)?,
                        aperture: row.get(10)?,
                        exposure_seconds: row.get(11)?,
                        focal_length_mm: row.get(12)?,
                        rating: row.get(13)?,
                        tagged: row.get(14)?,
                        created_at: row.get(15)?,
                        updated_at: row.get(16)?,
                        file_version: row.get::<_, Option<Vec<u8>>>(17)?.unwrap_or_default(),
                        stack,
                    };
                    Ok((photo, row.get::<_, String>(24)?))
                })
                .optional()?;
            if let Some((photo, identity_status)) = found {
                let conflict = match &mut conflict {
                    Some(statement) => statement
                        .query_row([name], |row| {
                            Ok(PlainConflict {
                                metadata_hash: row.get(0)?,
                                rating: row.get(1)?,
                                tagged: row.get(2)?,
                                created_at: row.get(3)?,
                                updated_at: row.get(4)?,
                            })
                        })
                        .optional()?,
                    None => None,
                };
                let alternatives = match &mut alternatives {
                    Some(statement) => statement
                        .query_map([name], |row| {
                            Ok(PlainAlternative {
                                candidate_hash: row.get(0)?,
                                file_size: row.get(1)?,
                                file_version: row.get(2)?,
                            })
                        })?
                        .collect::<Result<_, _>>()?,
                    None => Vec::new(),
                };
                rows.photos.push(PlainRow {
                    photo,
                    identity_status,
                    conflict,
                    alternatives,
                });
            }
            let found = sidecar
                .query_row([name], |row| {
                    Ok(PlainSidecar {
                        relative_path: name.clone(),
                        created_by_turbocull: row.get(0)?,
                        purge_eligible: row.get(1)?,
                        last_written_digest: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                })
                .optional()?;
            rows.sidecars.extend(found);
        }
        Ok(rows)
    }

    /// Names of `rows` that this database already has: any record at the same name (letter
    /// case ignored) or a photo with the same matching key. Records of `leaving` (the job's
    /// own rows at their old names) do not count. Read only.
    pub fn plain_overlap(
        &self,
        rows: &PlainRows,
        leaving: &PlainRows,
    ) -> Result<Vec<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let (mut names, mut keys) = taken(&self.connection)?;
        for row in &leaving.photos {
            names.remove(&row.photo.relative_path.to_ascii_lowercase());
            keys.remove(&row.photo.metadata_hash);
        }
        for sidecar in &leaving.sidecars {
            names.remove(&sidecar.relative_path.to_ascii_lowercase());
        }
        let mut overlap: BTreeSet<String> = rows
            .photos
            .iter()
            .filter(|row| {
                names.contains(&row.photo.relative_path.to_ascii_lowercase())
                    || keys.contains(&row.photo.metadata_hash)
            })
            .map(|row| row.photo.relative_path.clone())
            .collect();
        overlap.extend(
            rows.sidecars
                .iter()
                .filter(|sidecar| names.contains(&sidecar.relative_path.to_ascii_lowercase()))
                .map(|sidecar| sidecar.relative_path.clone()),
        );
        Ok(overlap.into_iter().collect())
    }

    /// Every name that holds a record here (photos, unidentified files, XMP sidecars), in
    /// ASCII lower case. A plain job treats them as taken (PLF-12). Read only.
    pub fn plain_record_names(&self) -> Result<HashSet<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        Ok(taken(&self.connection)?.0)
    }

    /// Inserts `rows` in one transaction and returns how many photo rows it inserted. A
    /// photo row already at its name with its key is skipped, so a replay after a crash is
    /// harmless; any other record at a name or a photo with the same key refuses it with
    /// nothing changed. A retired tombstone of an inserted key is removed. Groups keep
    /// their ID unless a different group uses it here; one left with one photo dissolves.
    pub fn import_plain_rows(&mut self, rows: &PlainRows) -> Result<usize, DatabaseError> {
        Ok(self.change_plain_rows(&PlainRows::default(), rows, None)?.1)
    }

    /// Removes the photo rows of `rows` (each at its name with its key, with its open records)
    /// and their sidecar records, in one transaction, and returns how many photo rows it
    /// removed. Rows already gone are skipped. `retired_by` (a move's source) leaves a
    /// tombstone so a stale folder database cannot bring the row back. A group left with one
    /// photo dissolves.
    pub fn remove_plain_rows(
        &mut self,
        rows: &PlainRows,
        retired_by: Option<&str>,
    ) -> Result<usize, DatabaseError> {
        Ok(self
            .change_plain_rows(rows, &PlainRows::default(), retired_by)?
            .0)
    }

    /// A plain rename step (PLF-08): removes `remove` as [`Self::remove_plain_rows`] does, then
    /// inserts `insert` as [`Self::import_plain_rows`] does, in one transaction. Returns how
    /// many photo rows it inserted.
    pub fn replace_plain_rows(
        &mut self,
        remove: &PlainRows,
        insert: &PlainRows,
        retired_by: Option<&str>,
    ) -> Result<usize, DatabaseError> {
        Ok(self.change_plain_rows(remove, insert, retired_by)?.1)
    }

    fn change_plain_rows(
        &mut self,
        remove: &PlainRows,
        insert: &PlainRows,
        retired_by: Option<&str>,
    ) -> Result<(usize, usize), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let now = utc_now_micros()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut groups = BTreeSet::new();
        let removed = remove_rows(&transaction, remove, retired_by, now, &mut groups)?;
        let mut latest = self.last_edit_at;
        let inserted = insert_rows(&transaction, insert, &mut groups, &mut latest)?;
        if !groups.is_empty() {
            let at = next_edit_time(latest)?;
            if dissolve_small_groups(&transaction, &groups, at)? != 0 {
                latest = latest.max(at);
            }
        }
        if removed != 0 || inserted != 0 || !remove.sidecars.is_empty() {
            advance_observation_generation(&transaction)?;
        }
        transaction.commit()?;
        self.last_edit_at = latest;
        Ok((removed, inserted))
    }
}

/// Case-folded names with any record, and every photo matching key.
fn taken(connection: &Connection) -> Result<(HashSet<String>, HashSet<String>), DatabaseError> {
    let mut names = HashSet::new();
    let mut statement = connection.prepare(
        "SELECT relative_path FROM photos UNION ALL
         SELECT relative_path FROM local_unidentified_files UNION ALL
         SELECT relative_path FROM xmp_sidecars",
    )?;
    for path in statement.query_map([], |row| row.get::<_, String>(0))? {
        names.insert(path?.to_ascii_lowercase());
    }
    let mut statement = connection.prepare("SELECT metadata_hash FROM photos")?;
    let keys = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    Ok((names, keys))
}

fn remove_rows(
    transaction: &Transaction<'_>,
    rows: &PlainRows,
    retired_by: Option<&str>,
    now: i64,
    groups: &mut BTreeSet<String>,
) -> Result<usize, DatabaseError> {
    let mut removed = 0;
    for row in &rows.photos {
        let key = PhotoRecordKey {
            metadata_hash: row.photo.metadata_hash.clone(),
            relative_path: row.photo.relative_path.clone(),
        };
        let group: Option<Option<String>> = transaction
            .query_row(
                "SELECT stack_id FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![key.metadata_hash, key.relative_path],
                |row| row.get(0),
            )
            .optional()?;
        let Some(group) = group else { continue };
        groups.extend(group);
        for table in ["local_portable_conflicts", "local_photo_versions"] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE relative_path = ?1"),
                [&key.relative_path],
            )?;
        }
        transaction.execute(
            "DELETE FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2",
            params![key.metadata_hash, key.relative_path],
        )?;
        if let Some(operation) = retired_by {
            retire(transaction, &key, operation, now)?;
            revoke_moved_sidecars(transaction, &key.relative_path, now)?;
        }
        removed += 1;
    }
    for sidecar in &rows.sidecars {
        transaction.execute(
            "DELETE FROM xmp_sidecars WHERE relative_path = ?1",
            [&sidecar.relative_path],
        )?;
    }
    Ok(removed)
}

fn insert_rows(
    transaction: &Transaction<'_>,
    rows: &PlainRows,
    groups: &mut BTreeSet<String>,
    latest: &mut i64,
) -> Result<usize, DatabaseError> {
    let (names, keys) = taken(transaction)?;
    let exists = |key: &TransferPhoto| -> Result<bool, DatabaseError> {
        Ok(transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2)",
            params![key.metadata_hash, key.relative_path],
            |row| row.get(0),
        )?)
    };
    let mut pending = Vec::new();
    for row in &rows.photos {
        let photo = &row.photo;
        if photo.relative_path.contains('/') || photo.metadata_hash.is_empty() {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        if exists(photo)? {
            continue;
        }
        if names.contains(&photo.relative_path.to_ascii_lowercase())
            || keys.contains(&photo.metadata_hash)
        {
            return Err(DatabaseError::TransferDestinationOccupied(
                photo.relative_path.clone(),
            ));
        }
        pending.push(row);
    }
    for row in &pending {
        insert_row(transaction, row, groups)?;
        *latest = (*latest).max(row.photo.updated_at);
        if let Some(stack) = &row.photo.stack {
            *latest = (*latest).max(stack.updated_at);
        }
    }
    for sidecar in &rows.sidecars {
        transaction.execute(
            "INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
             last_written_digest, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(relative_path) DO NOTHING",
            params![
                sidecar.relative_path,
                sidecar.created_by_turbocull,
                sidecar.purge_eligible,
                sidecar.last_written_digest,
                sidecar.updated_at
            ],
        )?;
    }
    Ok(pending.len())
}

fn insert_row(
    transaction: &Transaction<'_>,
    row: &PlainRow,
    groups: &mut BTreeSet<String>,
) -> Result<(), DatabaseError> {
    let photo = &row.photo;
    let placement = match &photo.stack {
        Some(stack) => {
            let id = map_stack(transaction, stack)?;
            upsert_stack(transaction, &id, stack)?;
            groups.insert(id.clone());
            (Some(id), stack.order)
        }
        None => (None, 0),
    };
    transaction.execute(
        "INSERT INTO photos (metadata_hash, relative_path, original_filename,
         capture_time, capture_subsec, capture_offset, camera_model, camera_serial,
         file_size, iso, aperture, exposure_seconds, focal_length_mm, identity_status,
         rating, tagged, created_at, updated_at, stack_id, stack_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19, ?20)",
        params![
            photo.metadata_hash,
            photo.relative_path,
            photo.original_filename,
            photo.capture_time,
            photo.capture_subsec,
            photo.capture_offset,
            photo.camera_model,
            photo.camera_serial,
            photo.file_size,
            photo.iso,
            photo.aperture,
            photo.exposure_seconds,
            photo.focal_length_mm,
            row.identity_status,
            photo.rating,
            photo.tagged,
            photo.created_at,
            photo.updated_at,
            placement.0,
            placement.1,
        ],
    )?;
    if !photo.file_version.is_empty() {
        transaction.execute(
            "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)",
            params![photo.relative_path, photo.file_version],
        )?;
    }
    if let Some(conflict) = &row.conflict {
        transaction.execute(
            "INSERT INTO local_portable_conflicts (relative_path, metadata_hash, rating,
             tagged, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                photo.relative_path,
                conflict.metadata_hash,
                conflict.rating,
                conflict.tagged,
                conflict.created_at,
                conflict.updated_at
            ],
        )?;
    }
    for alternative in &row.alternatives {
        transaction.execute(
            "INSERT INTO local_photo_alternatives (relative_path, candidate_hash,
             file_size, file_version) VALUES (?1, ?2, ?3, ?4)",
            params![
                photo.relative_path,
                alternative.candidate_hash,
                alternative.file_size,
                alternative.file_version
            ],
        )?;
    }
    transaction.execute(
        "DELETE FROM local_retired_photos WHERE metadata_hash = ?1 AND relative_path = ?2",
        params![photo.metadata_hash, photo.relative_path],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;

mod same_photo;
