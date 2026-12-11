//! Merging a portable database into the local one.

use super::*;
use crate::jobs::CancellationToken;

pub(super) type MissingPhotoCheck<'a> =
    dyn FnMut(&RelativeLocator) -> Result<bool, DatabaseError> + 'a;
type RenamedScan<'a> = (&'a CancellationToken, &'a mut MissingPhotoCheck<'a>);

impl LocalDatabase {
    pub(super) fn merge_portable_checked(
        &mut self,
        path: &std::path::Path,
        source: MergeSource,
    ) -> Result<usize, DatabaseError> {
        self.merge_portable_rows(path, source, None)
            .map(|(changed, _)| changed)
    }

    /// Merge only verified root photos. The callback records confirmed absent paths.
    /// The second result indicates whether the source has other records that must be kept.
    pub fn merge_renamed_portable(
        &mut self,
        path: &std::path::Path,
        cancellation: &CancellationToken,
        mut record_missing: impl FnMut(&RelativeLocator) -> Result<bool, DatabaseError>,
    ) -> Result<bool, DatabaseError> {
        self.merge_portable_rows(
            path,
            MergeSource::External,
            Some((cancellation, &mut record_missing)),
        )
        .map(|(_, keep_source)| keep_source)
    }

    fn merge_portable_rows(
        &mut self,
        path: &std::path::Path,
        source: MergeSource,
        mut renamed_scan: Option<RenamedScan<'_>>,
    ) -> Result<(usize, bool), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let renamed = renamed_scan.is_some();
        let require_verified_match = source != MergeSource::Folder;
        let mut portable =
            crate::db::sqlite_path::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        validate_closed_portable(&portable)?;
        let portable = portable.transaction()?;
        self.ensure_portable_sync_ready()?;
        let keep_source = renamed && retains_unmerged_records(&portable)?;
        let invalid_groups: bool = portable.query_row(
            "SELECT (SELECT count(*) FROM stacks) > ?1
                OR EXISTS(SELECT 1 FROM stacks WHERE length(id) > 128 OR length(id) = 0)
                OR EXISTS(SELECT 1 FROM xmp_sidecars WHERE length(relative_path) > 4096
                          OR length(last_written_digest) > 256)",
            [MAX_PORTABLE_STACKS],
            |row| row.get(0),
        )?;
        if invalid_groups {
            return Err(DatabaseError::InvalidPortableDatabase);
        }
        let oversized: bool = portable.query_row(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE length(metadata_hash) > 128
                OR length(relative_path) > 4096 OR length(original_filename) > 4096
                OR length(capture_time) > 4096 OR length(capture_subsec) > 4096
                OR length(capture_offset) > 4096 OR length(camera_model) > 4096
                OR length(camera_serial) > 4096 OR length(identity_status) > 32
                OR length(presence_state) > 32 OR length(stack_id) > 128
                OR file_size < 0)",
            [],
            |row| row.get(0),
        )?;
        if oversized {
            return Err(DatabaseError::InvalidPortableDatabase);
        }

        let mut stacks = StackMapper::load(&portable)?;
        // Immediate: a deferred read upgraded to a write fails with SQLITE_BUSY_SNAPSHOT when
        // another connection (the viewer) commits in between, and busy_timeout cannot retry it.
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut other_changes = false;
        let mut statement = portable.prepare(
            "SELECT metadata_hash, relative_path, original_filename, capture_time,
                    capture_subsec, capture_offset, camera_model, camera_serial, file_size,
                    iso, aperture, exposure_seconds, focal_length_mm, identity_status,
                    rating, tagged, stack_id, stack_order, created_at, updated_at
             FROM photos ORDER BY relative_path",
        )?;
        let photos = statement.query_map([], |row| {
            Ok(PortablePhoto {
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
                identity_status: row.get(13)?,
                rating: row.get(14)?,
                tagged: row.get(15)?,
                stack_id: row.get(16)?,
                stack_order: row.get(17)?,
                created_at: row.get(18)?,
                updated_at: row.get(19)?,
            })
        })?;
        let mut changed = 0;
        let mut conflicts_changed = false;
        let mut latest_edit = self.last_edit_at;
        let mut verified_match = false;
        let mut portable_has_photos = false;
        for result in photos {
            if renamed_scan
                .as_ref()
                .is_some_and(|(token, _)| token.is_cancelled())
            {
                return Err(DatabaseError::Provider(
                    crate::filesystem::ProviderError::Cancelled,
                ));
            }
            let photo = result?;
            portable_has_photos = true;
            let locator =
                RelativeLocator::new(photo.relative_path.split('/').map(str::to_owned).collect())
                    .map_err(|_| DatabaseError::InvalidPortableDatabase)?;
            let retired: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_retired_photos
                               WHERE metadata_hash = ?1 AND relative_path = ?2)
                    AND NOT EXISTS(SELECT 1 FROM photos
                                   WHERE metadata_hash = ?1 AND relative_path = ?2)",
                params![photo.metadata_hash, photo.relative_path],
                |row| row.get(0),
            )?;
            if retired && !renamed {
                continue;
            }
            // An explicit Same Photo / New Occupant choice archived this key at this path;
            // a folder-database row no newer than the archived decision is that same
            // superseded record. A newer one still reaches the key-mismatch refusal.
            let superseded: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_displaced_photos
                               WHERE metadata_hash = ?1 AND relative_path = ?2
                                 AND updated_at >= ?3)
                    AND NOT EXISTS(SELECT 1 FROM photos
                                   WHERE metadata_hash = ?1 AND relative_path = ?2)",
                params![photo.metadata_hash, photo.relative_path, photo.updated_at],
                |row| row.get(0),
            )?;
            if superseded && !renamed {
                continue;
            }
            let existing: Option<LocalPhoto> = transaction
                .query_row(
                    "SELECT photos.metadata_hash, rating, tagged, stack_id, stack_order,
                            updated_at, created_at, presence_state, identity_status,
                            local_photo_versions.version, file_size
                     FROM photos LEFT JOIN local_photo_versions USING (relative_path)
                     WHERE photos.relative_path = ?1",
                    [&photo.relative_path],
                    |row| {
                        Ok(LocalPhoto {
                            hash: row.get(0)?,
                            rating: row.get(1)?,
                            tagged: row.get(2)?,
                            stack_id: row.get(3)?,
                            stack_order: row.get(4)?,
                            updated_at: row.get(5)?,
                            created_at: row.get(6)?,
                            presence: row.get(7)?,
                            status: row.get(8)?,
                            version: row.get(9)?,
                            file_size: row.get(10)?,
                        })
                    },
                )
                .optional()?;
            if let Some((_, record_missing)) = renamed_scan.as_mut()
                && (locator.segments().len() != 1
                    || photo.capture_time.as_deref().is_none_or(str::is_empty)
                    || photo.camera_model.as_deref().is_none_or(str::is_empty)
                    || photo.file_size.is_none()
                    || existing.as_ref().is_none_or(|local| {
                        local.hash != photo.metadata_hash || !verified_photo(local, &photo)
                    }))
            {
                if record_missing(&locator)? {
                    continue;
                }
                return Err(DatabaseError::PortableMergeConflict(photo.relative_path));
            }
            if let Some(local) = existing {
                let verified = verified_photo(&local, &photo);
                // Another folder's file can share names with this one; skip what isn't ours.
                if source == MergeSource::External
                    && (local.hash != photo.metadata_hash || !verified)
                {
                    continue;
                }
                let stack_id = match &photo.stack_id {
                    Some(id) => Some(stacks.map(&transaction, id)?),
                    None => None,
                };
                let same_placement = (local.stack_id.as_deref(), local.stack_order)
                    == (stack_id.as_deref(), photo.stack_order);
                if local.hash != photo.metadata_hash
                    || (local.updated_at == photo.updated_at && !same_placement)
                {
                    return Err(
                        if require_verified_match && local.hash != photo.metadata_hash {
                            DatabaseError::PortableIdentityUncertain
                        } else {
                            DatabaseError::PortableMergeConflict(photo.relative_path)
                        },
                    );
                }
                verified_match |= require_verified_match && verified;
                if local.updated_at == photo.updated_at
                    && (local.rating, local.tagged) != (photo.rating, photo.tagged)
                {
                    if renamed {
                        return Err(DatabaseError::PortableMergeConflict(photo.relative_path));
                    }
                    conflicts_changed |= transaction.execute(
                        "INSERT INTO local_portable_conflicts
                            (relative_path, metadata_hash, rating, tagged, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT(relative_path) DO UPDATE SET
                            metadata_hash = excluded.metadata_hash, rating = excluded.rating,
                            tagged = excluded.tagged, created_at = excluded.created_at,
                            updated_at = excluded.updated_at
                         WHERE (metadata_hash, rating, tagged, created_at, updated_at) IS NOT
                               (excluded.metadata_hash, excluded.rating, excluded.tagged,
                                excluded.created_at, excluded.updated_at)",
                        params![
                            photo.relative_path,
                            photo.metadata_hash,
                            photo.rating,
                            photo.tagged,
                            photo.created_at,
                            photo.updated_at
                        ],
                    )? != 0;
                    latest_edit = latest_edit.max(photo.updated_at);
                    continue;
                }
                let unedited_observation = verified
                    && local.rating == 0
                    && !local.tagged
                    && local.stack_id.is_none()
                    && local.stack_order == 0
                    && local.created_at == local.updated_at;
                if photo.updated_at > local.updated_at
                    || (unedited_observation && photo.updated_at < local.updated_at)
                {
                    if let Some(id) = &photo.stack_id {
                        other_changes |= stacks.apply(&transaction, id)?;
                    }
                    transaction.execute(
                        "UPDATE photos SET rating = ?2, tagged = ?3, stack_id = ?4,
                         stack_order = ?5, updated_at = ?6, created_at = MIN(created_at, ?7)
                         WHERE relative_path = ?1",
                        params![
                            photo.relative_path,
                            photo.rating,
                            photo.tagged,
                            stack_id,
                            photo.stack_order,
                            photo.updated_at,
                            photo.created_at
                        ],
                    )?;
                    changed += 1;
                }
                // A strictly newer portable edit supersedes an earlier equal-time candidate;
                // an identical row means the conflict was settled the same way elsewhere.
                let identical = local.updated_at == photo.updated_at;
                conflicts_changed |= transaction.execute(
                    "DELETE FROM local_portable_conflicts WHERE relative_path = ?1
                     AND (updated_at < ?2 OR (?3 AND updated_at = ?2))",
                    params![photo.relative_path, photo.updated_at, identical],
                )? != 0;
            } else if source == MergeSource::External {
                continue;
            } else {
                let stack_id = match &photo.stack_id {
                    Some(id) => {
                        let mapped = stacks.map(&transaction, id)?;
                        other_changes |= stacks.apply(&transaction, id)?;
                        Some(mapped)
                    }
                    None => None,
                };
                transaction.execute(
                    "INSERT INTO photos (metadata_hash, relative_path, original_filename,
                     capture_time, capture_subsec, capture_offset, camera_model, camera_serial,
                     file_size, iso, aperture, exposure_seconds, focal_length_mm, identity_status,
                     presence_state, rating, tagged, stack_id, stack_order, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                             'missing', ?15, ?16, ?17, ?18, ?19, ?20)",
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
                        photo.identity_status,
                        photo.rating,
                        photo.tagged,
                        stack_id,
                        photo.stack_order,
                        photo.created_at,
                        photo.updated_at
                    ],
                )?;
                changed += 1;
            }
            latest_edit = latest_edit.max(photo.updated_at);
        }
        drop(statement);
        let external_without_match = source == MergeSource::External && !verified_match;
        if !renamed
            && ((require_verified_match && portable_has_photos && !verified_match)
                || external_without_match)
        {
            return Err(DatabaseError::PortableIdentityUncertain);
        }
        // Newer settings for groups this folder already has, even when no member changed.
        let ids: Vec<String> = stacks.portable.keys().cloned().collect();
        for id in ids {
            if renamed && !stacks.mapped.contains_key(&id) {
                continue;
            }
            let target = stacks.mapped.get(&id).unwrap_or(&id).clone();
            if local_stack_created(&transaction, &target)? == Some(stacks.portable[&id].created_at)
            {
                let stack = &stacks.portable[&id];
                if renamed
                    && stack_settings_conflict(
                        &transaction,
                        &target,
                        stack.collapsed,
                        stack.updated_at,
                    )?
                {
                    return Err(DatabaseError::PortableMergeConflict(target));
                }
                stacks.map(&transaction, &id)?;
                other_changes |= stacks.apply(&transaction, &id)?;
                latest_edit = latest_edit.max(stacks.portable[&id].updated_at);
            }
        }
        if changed != 0 {
            // A group whose members all left it (here or on another computer) is no longer
            // referenced; displaced history keeps any group it still names.
            other_changes |= transaction.execute(
                "DELETE FROM stacks WHERE NOT EXISTS (SELECT 1 FROM photos
                                                      WHERE photos.stack_id = stacks.id)
                 AND NOT EXISTS (SELECT 1 FROM local_displaced_photos AS displaced
                                 WHERE displaced.stack_id = stacks.id)",
                [],
            )? != 0;
        }
        if source != MergeSource::External {
            other_changes |= merge_sidecars(&portable, &transaction)?;
        }
        if changed != 0 || other_changes {
            advance_observation_generation(&transaction)?;
        }
        if renamed_scan
            .as_ref()
            .is_some_and(|(token, _)| token.is_cancelled())
        {
            return Err(DatabaseError::Provider(
                crate::filesystem::ProviderError::Cancelled,
            ));
        }
        if changed != 0 || conflicts_changed || other_changes {
            transaction.commit()?;
        }
        self.last_edit_at = latest_edit;
        Ok((changed, keep_source))
    }
}

fn verified_photo(local: &LocalPhoto, photo: &PortablePhoto) -> bool {
    local.presence == "present"
        && local.status == "unambiguous"
        && photo.identity_status == "unambiguous"
        && local.version.is_some()
        && (photo.file_size.is_none() || local.file_size == photo.file_size)
}

fn retains_unmerged_records(portable: &Connection) -> Result<bool, DatabaseError> {
    let sidecars = portable.query_row("SELECT EXISTS(SELECT 1 FROM xmp_sidecars)", [], |row| {
        row.get::<_, bool>(0)
    })?;
    let version: i64 = portable.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if sidecars || version == 1 {
        return Ok(sidecars);
    }
    portable
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM local_displaced_photos)
             OR EXISTS(SELECT 1 FROM local_unidentified_files)
             OR EXISTS(SELECT 1 FROM local_photo_alternatives)
             OR EXISTS(SELECT 1 FROM local_retired_photos)
             OR EXISTS(SELECT 1 FROM local_portable_conflicts)",
            [],
            |row| row.get(0),
        )
        .map_err(Into::into)
}
