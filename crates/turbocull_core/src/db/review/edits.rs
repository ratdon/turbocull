//! Cursors, key lists, selected-photo states, bulk edits and XMP import.

use super::*;
use crate::xmp::SidecarDecision;

impl LocalDatabase {
    /// The record's position in `order`, independent of any filter, so navigation can
    /// continue from a displayed photo that no longer matches the active filter.
    pub fn photo_cursor(
        &self,
        order: &PhotoOrder,
        key: &PhotoRecordKey,
    ) -> Result<Option<PhotoCursor>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let sql = format!(
            "SELECT {key_sql} FROM photos JOIN local_photo_versions AS versions USING (relative_path)
             WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1 AND photos.relative_path = ?2",
            key_sql = sort_key_sql(order.field),
        );
        let sort_key: Option<Option<String>> = self
            .connection
            .query_row(&sql, params![key.metadata_hash, key.relative_path], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(sort_key.map(|sort_key| PhotoCursor {
            sort_key,
            relative_path: key.relative_path.clone(),
        }))
    }

    /// All reviewable root records matching `filter`, in locator order.
    pub fn reviewable_root_photo_keys(
        &self,
        filter: &PhotoFilter,
    ) -> Result<Vec<PhotoRecordKey>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let sql = format!(
            "SELECT photos.metadata_hash, photos.relative_path
             FROM photos JOIN local_photo_versions AS versions USING (relative_path)
             WHERE {REVIEWABLE_ROOT} AND {FILTER}
             ORDER BY photos.relative_path"
        );
        let (tag, rating_on, min, max, combine) = filter_params(filter);
        let mut statement = self.connection.prepare(&sql)?;
        let keys = statement
            .query_map(
                named_params! {
                    ":tag": tag,
                    ":rating_on": rating_on,
                    ":min": min,
                    ":max": max,
                    ":combine": combine,
                },
                |row| {
                    Ok(PhotoRecordKey {
                        metadata_hash: row.get(0)?,
                        relative_path: row.get(1)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(keys)
    }

    /// Current decisions for the still-reviewable subset of `keys`, in input order.
    pub fn selected_photo_states(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<SelectedPhotoState>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let sql = format!(
            "SELECT photos.rating, photos.tagged, photos.created_at, photos.updated_at
             FROM photos JOIN local_photo_versions AS versions USING (relative_path)
             WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1 AND photos.relative_path = ?2"
        );
        let mut statement = self.connection.prepare(&sql)?;
        let mut states = Vec::with_capacity(keys.len());
        for key in keys {
            let state: Option<(u8, bool, i64, i64)> = statement
                .query_row(params![key.metadata_hash, key.relative_path], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?;
            if let Some((rating, tagged, created_at, updated_at)) = state {
                states.push(SelectedPhotoState {
                    key: key.clone(),
                    rating,
                    tagged,
                    created_at,
                    updated_at,
                });
            }
        }
        Ok(states)
    }

    /// Applies one bulk decision to every target in a single transaction. Any target that
    /// is no longer a reviewable root photo aborts the whole edit.
    pub fn edit_photos(
        &mut self,
        targets: &[PhotoRecordKey],
        edit: BulkEdit,
    ) -> Result<BulkEditOutcome, DatabaseError> {
        self.edit_photos_at(targets, edit, utc_now_micros()?)
    }

    pub(crate) fn edit_photos_at(
        &mut self,
        targets: &[PhotoRecordKey],
        edit: BulkEdit,
        now: i64,
    ) -> Result<BulkEditOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if let BulkEdit::Rating(rating) = edit
            && rating > 5
        {
            return Err(DatabaseError::InvalidRating(rating));
        }
        if targets.is_empty() {
            return Err(DatabaseError::InvalidBulkEdit);
        }
        let mut unique = HashSet::with_capacity(targets.len());
        if !targets.iter().all(|key| unique.insert(&key.relative_path)) {
            return Err(DatabaseError::InvalidBulkEdit);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut current = Vec::with_capacity(targets.len());
        {
            let mut statement = transaction.prepare(&format!(
                "SELECT photos.rating, photos.tagged
                 FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                 WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1
                   AND photos.relative_path = ?2"
            ))?;
            for key in targets {
                let state: (u8, bool) = statement
                    .query_row(params![key.metadata_hash, key.relative_path], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .ok_or(DatabaseError::PhotoNotFound)?;
                current.push(state);
            }
        }
        let (rating, keep) = match edit {
            BulkEdit::Rating(rating) => (Some(rating), None),
            BulkEdit::ToggleKeep => (None, Some(bulk_keep_value(current.iter().map(|s| s.1)))),
        };
        let changed: Vec<_> = targets
            .iter()
            .zip(&current)
            .filter(|(_, (old_rating, old_keep))| {
                rating.is_some_and(|value| value != *old_rating)
                    || keep.is_some_and(|value| value != *old_keep)
            })
            .map(|(key, _)| key)
            .collect();
        if changed.is_empty() {
            return Ok(BulkEditOutcome::Unchanged);
        }
        let updated_at = now.max(
            self.last_edit_at
                .checked_add(1)
                .ok_or(DatabaseError::EditSequenceExhausted)?,
        );
        let generation: i64 = transaction.query_row(
            "SELECT portable_generation FROM local_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let generation = generation
            .checked_add(1)
            .ok_or(DatabaseError::GenerationExhausted)?;
        {
            let mut statement = transaction.prepare(
                "UPDATE photos SET rating = COALESCE(?3, rating), tagged = COALESCE(?4, tagged),
                 updated_at = ?5 WHERE metadata_hash = ?1 AND relative_path = ?2",
            )?;
            for key in &changed {
                statement.execute(params![
                    key.metadata_hash,
                    key.relative_path,
                    rating,
                    keep,
                    updated_at
                ])?;
            }
        }
        transaction.execute(
            "UPDATE local_state SET portable_generation = ?1, pending_sync = 1 WHERE id = 1",
            [generation],
        )?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(BulkEditOutcome::Changed {
            photos: changed.len(),
            updated_at,
            generation,
        })
    }

    /// Applies confirmed XMP decisions in one transaction, leaving absent fields and groups
    /// unchanged. Any target that is no longer reviewable aborts the whole import.
    pub fn import_xmp_decisions(
        &mut self,
        decisions: &[(PhotoRecordKey, SidecarDecision)],
    ) -> Result<BulkEditOutcome, DatabaseError> {
        self.import_xmp_decisions_at(decisions, utc_now_micros()?)
    }

    pub(crate) fn import_xmp_decisions_at(
        &mut self,
        decisions: &[(PhotoRecordKey, SidecarDecision)],
        now: i64,
    ) -> Result<BulkEditOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if let Some(rating) = decisions
            .iter()
            .filter_map(|(_, decision)| decision.rating)
            .find(|&rating| rating > 5)
        {
            return Err(DatabaseError::InvalidRating(rating));
        }
        if decisions.is_empty() {
            return Err(DatabaseError::InvalidBulkEdit);
        }
        let mut unique = HashSet::with_capacity(decisions.len());
        if !decisions
            .iter()
            .all(|(key, _)| unique.insert(&key.relative_path))
        {
            return Err(DatabaseError::InvalidBulkEdit);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = Vec::new();
        let mut newest = self.last_edit_at;
        {
            let mut statement = transaction.prepare(&format!(
                "SELECT photos.rating, photos.tagged, photos.updated_at
                 FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                 WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1
                   AND photos.relative_path = ?2"
            ))?;
            for (key, decision) in decisions {
                let (rating, keep, updated_at): (u8, bool, i64) = statement
                    .query_row(params![key.metadata_hash, key.relative_path], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })
                    .optional()?
                    .ok_or(DatabaseError::PhotoNotFound)?;
                if decision.rating.is_some_and(|value| value != rating)
                    || decision.keep.is_some_and(|value| value != keep)
                {
                    newest = newest.max(updated_at);
                    changed.push((key, decision));
                }
            }
        }
        if changed.is_empty() {
            return Ok(BulkEditOutcome::Unchanged);
        }
        let updated_at = now.max(
            newest
                .checked_add(1)
                .ok_or(DatabaseError::EditSequenceExhausted)?,
        );
        let generation: i64 = transaction.query_row(
            "SELECT portable_generation FROM local_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let generation = generation
            .checked_add(1)
            .ok_or(DatabaseError::GenerationExhausted)?;
        {
            let mut statement = transaction.prepare(
                "UPDATE photos SET rating = COALESCE(?3, rating), tagged = COALESCE(?4, tagged),
                 updated_at = ?5
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
            )?;
            for (key, decision) in &changed {
                statement.execute(params![
                    key.metadata_hash,
                    key.relative_path,
                    decision.rating,
                    decision.keep,
                    updated_at
                ])?;
            }
        }
        transaction.execute(
            "UPDATE local_state SET portable_generation = ?1, pending_sync = 1 WHERE id = 1",
            [generation],
        )?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(BulkEditOutcome::Changed {
            photos: changed.len(),
            updated_at,
            generation,
        })
    }
}
