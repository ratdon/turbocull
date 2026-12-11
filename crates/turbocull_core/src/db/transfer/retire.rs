//! Retiring moved sources and applying renames.

use super::*;

impl LocalDatabase {
    /// Refreshes only the native versions of verified rollback photos. A replay may see
    /// either the planned version or the version already recorded by an earlier attempt.
    pub fn refresh_restored_photo_versions(
        &mut self,
        versions: &[RestoredPhotoVersion],
    ) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for photo in versions {
            if photo.before.is_empty() || photo.after.is_empty() {
                return Err(DatabaseError::InvalidFileVersion);
            }
            let changed = transaction.execute(
                "UPDATE local_photo_versions SET version = ?3
                 WHERE relative_path = ?1 AND (version = ?2 OR version = ?3)
                 AND EXISTS (SELECT 1 FROM photos p
                     WHERE p.relative_path = ?1 AND p.metadata_hash = ?4
                     AND p.presence_state = 'present' AND p.identity_status != 'insufficient')",
                params![
                    photo.key.relative_path,
                    photo.before,
                    photo.after,
                    photo.key.metadata_hash
                ],
            )?;
            if changed != 1 {
                return Err(DatabaseError::FileVersionMismatch);
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Retires moved-away source records in one transaction with their journal stage:
    /// the row and native version are removed and a tombstone keeps a stale portable copy
    /// from recreating them. Already retired keys are skipped.
    pub fn retire_moved_photos(
        &mut self,
        journal_id: &str,
        keys: &[PhotoRecordKey],
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let now = utc_now_micros()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut retired = 0;
        let mut groups = BTreeSet::new();
        for key in keys {
            let stacked: Option<Option<String>> = transaction
                .query_row(
                    "SELECT stack_id FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2",
                    params![key.metadata_hash, key.relative_path],
                    |row| row.get(0),
                )
                .optional()?;
            match stacked {
                None => continue,
                Some(group) => groups.extend(group),
            }
            transaction.execute(
                "DELETE FROM local_photo_versions WHERE relative_path = ?1",
                [&key.relative_path],
            )?;
            transaction.execute(
                "DELETE FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![key.metadata_hash, key.relative_path],
            )?;
            retire(&transaction, key, journal_id, now)?;
            revoke_moved_sidecars(&transaction, &key.relative_path, now)?;
            retired += 1;
        }
        // Members left behind keep their group unless only one remains (as in Ungroup).
        let mut dissolved_at = None;
        if !groups.is_empty() {
            let at = next_edit_time(self.last_edit_at)?;
            if dissolve_small_groups(&transaction, &groups, at)? != 0 {
                dissolved_at = Some(at);
            }
        }
        if retired != 0 {
            advance_observation_generation(&transaction)?;
        }
        let count = retired.to_string();
        insert_operation_progress(
            &transaction,
            journal_id,
            None,
            STAGE_SOURCES_RETIRED,
            Some(count.as_bytes()),
        )?;
        transaction.commit()?;
        if let Some(at) = dissolved_at {
            self.last_edit_at = self.last_edit_at.max(at);
        }
        Ok(retired)
    }

    /// Moves renamed records to their new keys in one transaction with the journal stage,
    /// keeping decisions and edit times. Swaps pass through temporary locators. Rows already
    /// at their new key are skipped, so a replayed journal is idempotent.
    pub fn apply_renames(
        &mut self,
        operation_id: &str,
        renames: &[RenamedPhoto],
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let now = utc_now_micros()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists = |key: &PhotoRecordKey| -> Result<bool, DatabaseError> {
            Ok(transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2)",
                params![key.metadata_hash, key.relative_path],
                |row| row.get(0),
            )?)
        };
        let mut pending = Vec::new();
        for rename in renames {
            if rename.file_version.is_empty()
                || RelativeLocator::new(vec![rename.new.relative_path.clone()]).is_err()
            {
                return Err(DatabaseError::InvalidOperationJournal);
            }
            if exists(&rename.old)? {
                pending.push(rename);
            } else if !exists(&rename.new)? {
                return Err(DatabaseError::PhotoNotFound);
            }
        }
        for (index, rename) in pending.iter().enumerate() {
            transaction.execute(
                "DELETE FROM local_photo_versions WHERE relative_path = ?1",
                [&rename.old.relative_path],
            )?;
            transaction.execute(
                "UPDATE photos SET relative_path = ?3
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![
                    rename.old.metadata_hash,
                    rename.old.relative_path,
                    format!("\u{1}rename-{index}")
                ],
            )?;
        }
        // One read instead of a table scan per rename (quadratic at folder scale). ASCII
        // folding matches SQLite's built-in `lower()`.
        let mut occupied: HashSet<String> = HashSet::new();
        if !pending.is_empty() {
            let mut statement = transaction.prepare(
                "SELECT relative_path FROM photos
                 UNION ALL SELECT relative_path FROM local_unidentified_files",
            )?;
            for path in statement.query_map([], |row| row.get::<_, String>(0))? {
                occupied.insert(path?.to_ascii_lowercase());
            }
        }
        for (index, rename) in pending.iter().enumerate() {
            let size =
                i64::try_from(rename.file_size).map_err(|_| DatabaseError::InvalidFileSize)?;
            if !occupied.insert(rename.new.relative_path.to_ascii_lowercase()) {
                return Err(DatabaseError::TransferDestinationOccupied(
                    rename.new.relative_path.clone(),
                ));
            }
            let duplicate: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1)",
                [&rename.new.metadata_hash],
                |row| row.get(0),
            )?;
            transaction.execute(
                "UPDATE photos SET metadata_hash = ?2, relative_path = ?3, file_size = ?4,
                    original_filename = COALESCE(original_filename, ?5), identity_status = ?6,
                    presence_state = 'present'
                 WHERE relative_path = ?1",
                params![
                    format!("\u{1}rename-{index}"),
                    rename.new.metadata_hash,
                    rename.new.relative_path,
                    size,
                    rename.old.relative_path,
                    if duplicate {
                        "ambiguous"
                    } else {
                        "unambiguous"
                    },
                ],
            )?;
            if duplicate {
                transaction.execute(
                    "UPDATE photos SET identity_status = 'ambiguous'
                     WHERE metadata_hash = ?1 AND identity_status = 'unambiguous'",
                    [&rename.new.metadata_hash],
                )?;
            }
            transaction.execute(
                "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)",
                params![rename.new.relative_path, rename.file_version],
            )?;
            retire(&transaction, &rename.old, operation_id, now)?;
            revoke_moved_sidecars(&transaction, &rename.old.relative_path, now)?;
            transaction.execute(
                "DELETE FROM local_retired_photos WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![rename.new.metadata_hash, rename.new.relative_path],
            )?;
        }
        if !pending.is_empty() {
            advance_observation_generation(&transaction)?;
        }
        let count = pending.len().to_string();
        insert_operation_progress(
            &transaction,
            operation_id,
            None,
            STAGE_RENAMES_COMMITTED,
            Some(count.as_bytes()),
        )?;
        let renamed = pending.len();
        transaction.commit()?;
        Ok(renamed)
    }
}
