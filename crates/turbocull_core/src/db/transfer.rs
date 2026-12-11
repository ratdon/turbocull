use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::portable::{local_stack_created, stack_settings_conflict};
use super::review::REVIEWABLE_ROOT;
use super::sidecars::revoke_moved_sidecars;
use super::stacks::{dissolve_small_groups, next_edit_time};
use super::{
    DatabaseError, LocalDatabase, advance_observation_generation, require_no_portable_conflict,
    utc_now_micros,
};
use crate::filesystem::RelativeLocator;
use crate::review::PhotoRecordKey;
use crate::transfer::{
    DecisionChoice, STAGE_COMPLETE, STAGE_DECISIONS_MERGED, STAGE_RENAMES_COMMITTED,
    STAGE_SOURCES_RETIRED, TransferPhoto, TransferStack, fold_name,
};

pub(super) mod placement;
mod retire;
pub(super) mod settle;

use placement::*;
pub use settle::DecisionTie;
use settle::{Settle, destination_row, settle};

/// A photo renamed in place: its old record key and verified evidence at the new name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenamedPhoto {
    pub old: PhotoRecordKey,
    pub new: PhotoRecordKey,
    pub file_size: u64,
    pub file_version: Vec<u8>,
}

/// Versions of a verified photo restored to its original name after a rename.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoredPhotoVersion {
    pub key: PhotoRecordKey,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

/// A copied photo whose destination file was verified; `photo.relative_path` and
/// `photo.metadata_hash` are destination values, `file_size`/`file_version` are live evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferredPhoto {
    pub photo: TransferPhoto,
    pub file_size: u64,
    pub file_version: Vec<u8>,
    /// The copy explicitly replaced the destination file: a different photo's record at
    /// this name, or a record whose identity is not confident (owner decision 2026-10-21
    /// (g): treated as a different file), is retired instead of refusing.
    pub replaces_prior: bool,
}

pub(super) fn insert_operation_progress(
    transaction: &Transaction<'_>,
    id: &str,
    member_index: Option<u32>,
    stage: &str,
    evidence: Option<&[u8]>,
) -> Result<i64, DatabaseError> {
    let exists: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM local_operation_journals WHERE id = ?1)",
        [id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(DatabaseError::OperationNotFound);
    }
    let complete: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM local_operation_progress
                       WHERE journal_id = ?1 AND stage = ?2)",
        params![id, STAGE_COMPLETE],
        |row| row.get(0),
    )?;
    if complete {
        return Err(DatabaseError::OperationComplete);
    }
    let last_sequence: Option<i64> = transaction.query_row(
        "SELECT MAX(sequence) FROM local_operation_progress WHERE journal_id = ?1",
        [id],
        |row| row.get(0),
    )?;
    let sequence = last_sequence
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(DatabaseError::OperationSequenceExhausted)?;
    transaction.execute(
        "INSERT INTO local_operation_progress (journal_id, sequence, member_index, stage, evidence)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, sequence, member_index.map(i64::from), stage, evidence],
    )?;
    Ok(sequence)
}

impl LocalDatabase {
    /// Full decision subset for each still-reviewable root record, in input order, with its
    /// group placement and the group's settings.
    pub fn transfer_photos(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<TransferPhoto>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(&format!(
            "SELECT photos.metadata_hash, photos.relative_path, original_filename, capture_time,
                    capture_subsec, capture_offset, camera_model, camera_serial, file_size, iso,
                    aperture, exposure_seconds, focal_length_mm, rating, tagged,
                    photos.created_at, photos.updated_at, versions.version, stacks.id,
                    photos.stack_order, stacks.collapsed, stacks.user_modified,
                    stacks.created_at, stacks.updated_at
             FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                  LEFT JOIN stacks ON stacks.id = photos.stack_id
             WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1 AND photos.relative_path = ?2"
        ))?;
        let mut photos = Vec::with_capacity(keys.len());
        for key in keys {
            let photo = statement
                .query_row(params![key.metadata_hash, key.relative_path], |row| {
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
                    Ok(TransferPhoto {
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
                        file_version: row.get(17)?,
                        stack,
                    })
                })
                .optional()?
                .ok_or(DatabaseError::PhotoNotFound)?;
            require_no_portable_conflict(&self.connection, &photo.relative_path)?;
            photos.push(photo);
        }
        Ok(photos)
    }

    /// Case-folded locators that already have photo, unidentified-file or purge-eligible
    /// sidecar state; an incoming file must not inherit a TurboCull-owned sidecar record.
    pub fn folded_locators(&self) -> Result<HashSet<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT relative_path FROM photos UNION SELECT relative_path FROM local_unidentified_files
             UNION SELECT relative_path FROM xmp_sidecars WHERE purge_eligible = 1",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|path| Ok(fold_name(&path?))).collect()
    }

    /// Whether an explicit Replace may take over `path`: no unidentified, sidecar,
    /// alternative or unresolved conflict state, no record under another letter case, and
    /// any photo there is unstacked.
    pub fn replaceable_locator(&self, path: &str) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let blocked: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_unidentified_files
                           WHERE lower(relative_path) = lower(?1))
                 OR EXISTS(SELECT 1 FROM xmp_sidecars WHERE lower(relative_path) = lower(?1))
                 OR EXISTS(SELECT 1 FROM local_photo_alternatives
                           WHERE lower(relative_path) = lower(?1))
                 OR EXISTS(SELECT 1 FROM local_portable_conflicts
                           WHERE lower(relative_path) = lower(?1))
                 OR EXISTS(SELECT 1 FROM photos WHERE lower(relative_path) = lower(?1)
                           AND (relative_path != ?1 OR stack_id IS NOT NULL))",
            [path],
            |row| row.get(0),
        )?;
        Ok(!blocked)
    }

    /// Operations without a completion record, oldest identifier first (bounded page).
    pub fn incomplete_operation_ids(&self) -> Result<Vec<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT id FROM local_operation_journals AS journals
             WHERE NOT EXISTS (SELECT 1 FROM local_operation_progress AS progress
                               WHERE progress.journal_id = journals.id AND progress.stage = ?1)
             ORDER BY id LIMIT 128",
        )?;
        let rows = statement.query_map([STAGE_COMPLETE], |row| row.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn complete_operation(&mut self, id: &str, evidence: &[u8]) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_operation_progress(&transaction, id, None, STAGE_COMPLETE, Some(evidence))?;
        transaction.commit()?;
        Ok(())
    }

    /// Merges verified copied photos into this destination state in one transaction and
    /// records the journal stage with it. A matching row settles by [`settle`]: a newer edit
    /// wins, an unedited scan of the copied file takes the source decision, and an
    /// equal-time difference follows `choice`. A row whose identity is not confident is a
    /// different file: only an explicit replace retires it. A different photo or unidentified
    /// record, or a pending alternative, refuses. Source decision timestamps are kept, not
    /// renewed, unless
    /// `choice` writes a new decision. Group placement travels with a winning source
    /// decision (see [`plan_placements`]).
    pub fn import_transferred_photos(
        &mut self,
        operation_id: &str,
        photos: &[TransferredPhoto],
        choice: DecisionChoice,
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = utc_now_micros()?;
        let (placements, mut touched) = plan_placements(&transaction, photos, choice)?;
        let mut changed = 0;
        let mut latest = self.last_edit_at;
        // Rows under each ASCII-folded name (SQLite's built-in `lower()`), read once: a
        // per-photo scan for a case variant is quadratic at folder scale.
        let mut by_folded: HashMap<String, BTreeSet<String>> = HashMap::new();
        if !photos.is_empty() {
            let mut statement = transaction.prepare("SELECT relative_path FROM photos")?;
            for path in statement.query_map([], |row| row.get::<_, String>(0))? {
                let path = path?;
                by_folded
                    .entry(path.to_ascii_lowercase())
                    .or_default()
                    .insert(path);
            }
        }
        for (entry, placement) in photos.iter().zip(&placements) {
            let photo = &entry.photo;
            let path = photo.relative_path.as_str();
            let locator = RelativeLocator::new(vec![path.to_owned()])
                .map_err(|_| DatabaseError::InvalidOperationJournal)?;
            if locator.segments().len() != 1
                || photo.rating > 5
                || entry.file_version.is_empty()
                || photo.metadata_hash.is_empty()
            {
                return Err(DatabaseError::InvalidOperationJournal);
            }
            let size =
                i64::try_from(entry.file_size).map_err(|_| DatabaseError::InvalidFileSize)?;
            let folded = path.to_ascii_lowercase();
            let case_variant = by_folded
                .get(&folded)
                .is_some_and(|paths| paths.iter().any(|other| other != path));
            let blocked: bool = case_variant
                || transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM local_unidentified_files WHERE relative_path = ?1)
                         OR EXISTS(SELECT 1 FROM local_photo_alternatives WHERE relative_path = ?1)",
                    [path],
                    |row| row.get(0),
                )?;
            if blocked {
                return Err(DatabaseError::TransferDestinationOccupied(path.to_owned()));
            }
            let existing = destination_row(&transaction, path)?;
            let existing = match existing {
                Some(row)
                    if (row.hash != photo.metadata_hash || !row.confident)
                        && entry.replaces_prior =>
                {
                    if row.stack_id.is_some() {
                        return Err(DatabaseError::TransferUnsupported("stacked photo"));
                    }
                    require_no_portable_conflict(&transaction, path)?;
                    transaction.execute(
                        "DELETE FROM local_photo_versions WHERE relative_path = ?1",
                        [path],
                    )?;
                    transaction.execute(
                        "DELETE FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2",
                        params![row.hash, path],
                    )?;
                    retire(
                        &transaction,
                        &PhotoRecordKey {
                            metadata_hash: row.hash,
                            relative_path: path.to_owned(),
                        },
                        operation_id,
                        now,
                    )?;
                    None
                }
                existing => existing,
            };
            let (placed_id, placed_order) = match placement {
                Some((id, order)) => (Some(id.clone()), *order),
                None => (None, 0),
            };
            match existing {
                Some(row) if row.hash != photo.metadata_hash || !row.confident => {
                    return Err(DatabaseError::TransferDestinationOccupied(path.to_owned()));
                }
                Some(row) => {
                    let outcome = settle(&row, photo, choice);
                    let same = (row.rating, row.tagged) == (photo.rating, photo.tagged)
                        && (&row.stack_id, row.stack_order) == (&placed_id, placed_order);
                    if outcome.takes_source() && !same {
                        if let (Some(id), Some(stack)) = (&placed_id, &photo.stack) {
                            upsert_stack(&transaction, id, stack)?;
                            latest = latest.max(stack.updated_at);
                        }
                        let updated_at = match outcome {
                            Settle::SourceAsEdit => next_edit_time(latest.max(row.updated_at))?,
                            _ => photo.updated_at,
                        };
                        touched.extend(row.stack_id);
                        transaction.execute(
                            "UPDATE photos SET rating = ?2, tagged = ?3, updated_at = ?4,
                             created_at = MIN(created_at, ?5), stack_id = ?6, stack_order = ?7
                             WHERE relative_path = ?1",
                            params![
                                path,
                                photo.rating,
                                photo.tagged,
                                updated_at,
                                photo.created_at,
                                placed_id,
                                placed_order
                            ],
                        )?;
                        latest = latest.max(updated_at);
                    } else if outcome == Settle::Combined {
                        let updated_at = next_edit_time(latest.max(row.updated_at))?;
                        transaction.execute(
                            "UPDATE photos SET rating = ?2, tagged = ?3, updated_at = ?4,
                             created_at = MIN(created_at, ?5) WHERE relative_path = ?1",
                            params![
                                path,
                                row.rating.max(photo.rating),
                                row.tagged || photo.tagged,
                                updated_at,
                                photo.created_at
                            ],
                        )?;
                        latest = latest.max(updated_at);
                    }
                    transaction.execute(
                        "UPDATE photos SET presence_state = 'present', file_size = ?2
                         WHERE relative_path = ?1",
                        params![path, size],
                    )?;
                }
                None => {
                    let duplicate: bool = transaction.query_row(
                        "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1)",
                        [&photo.metadata_hash],
                        |row| row.get(0),
                    )?;
                    if let (Some(id), Some(stack)) = (&placed_id, &photo.stack) {
                        upsert_stack(&transaction, id, stack)?;
                        latest = latest.max(stack.updated_at);
                    }
                    transaction.execute(
                        "INSERT INTO photos (metadata_hash, relative_path, original_filename,
                         capture_time, capture_subsec, capture_offset, camera_model,
                         camera_serial, file_size, iso, aperture, exposure_seconds,
                         focal_length_mm, identity_status, rating, tagged, created_at,
                         updated_at, stack_id, stack_order)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                                 ?15, ?16, ?17, ?18, ?19, ?20)",
                        params![
                            photo.metadata_hash,
                            path,
                            photo.original_filename,
                            photo.capture_time,
                            photo.capture_subsec,
                            photo.capture_offset,
                            photo.camera_model,
                            photo.camera_serial,
                            size,
                            photo.iso,
                            photo.aperture,
                            photo.exposure_seconds,
                            photo.focal_length_mm,
                            if duplicate {
                                "ambiguous"
                            } else {
                                "unambiguous"
                            },
                            photo.rating,
                            photo.tagged,
                            photo.created_at,
                            photo.updated_at,
                            placed_id,
                            placed_order,
                        ],
                    )?;
                    if duplicate {
                        transaction.execute(
                            "UPDATE photos SET identity_status = 'ambiguous'
                             WHERE metadata_hash = ?1 AND identity_status = 'unambiguous'",
                            [&photo.metadata_hash],
                        )?;
                    }
                    latest = latest.max(photo.updated_at);
                }
            }
            transaction.execute(
                "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)
                 ON CONFLICT(relative_path) DO UPDATE SET version = excluded.version",
                params![path, entry.file_version],
            )?;
            by_folded.entry(folded).or_default().insert(path.to_owned());
            changed += 1;
        }
        // A group this import left with one photo (for example one whose member was
        // overwritten into another group) is dissolved as a new edit.
        let dissolve_at = next_edit_time(latest)?;
        if dissolve_small_groups(&transaction, &touched, dissolve_at)? != 0 {
            latest = latest.max(dissolve_at);
        }
        if changed != 0 {
            advance_observation_generation(&transaction)?;
        }
        let count = changed.to_string();
        insert_operation_progress(
            &transaction,
            operation_id,
            None,
            STAGE_DECISIONS_MERGED,
            Some(count.as_bytes()),
        )?;
        transaction.commit()?;
        self.last_edit_at = latest;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests;
