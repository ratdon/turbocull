//! Recording what a scan observed, including files it could not identify.

use super::*;

impl LocalDatabase {
    pub fn observe_photo(
        &mut self,
        locator: &RelativeLocator,
        metadata: &CameraMetadata,
        size_bytes: Option<u64>,
    ) -> Result<ObservationOutcome, DatabaseError> {
        self.observe_photo_versioned(locator, metadata, size_bytes, None)
    }

    pub fn observe_photo_versioned(
        &mut self,
        locator: &RelativeLocator,
        metadata: &CameraMetadata,
        size_bytes: Option<u64>,
        version: Option<&[u8]>,
    ) -> Result<ObservationOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = observe_in(&transaction, locator, metadata, size_bytes, version)?;
        transaction.commit()?;
        Ok(outcome)
    }

    /// Records the observations in order in one transaction, so a scan pays one commit per
    /// batch instead of one per photo. Each has the effect of [`Self::observe_photo_versioned`];
    /// nothing is written when one fails. Read the files before the call, never inside it, so
    /// the write lock is held only for the database work.
    pub fn observe_photos_versioned(
        &mut self,
        observations: &[PhotoObservation],
    ) -> Result<Vec<ObservationOutcome>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcomes = observations
            .iter()
            .map(|observation| {
                observe_in(
                    &transaction,
                    &observation.locator,
                    &observation.metadata,
                    observation.size_bytes,
                    observation.version.as_deref(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        transaction.commit()?;
        Ok(outcomes)
    }
}

/// What a scan read from one file, for [`LocalDatabase::observe_photos_versioned`].
#[derive(Debug)]
pub struct PhotoObservation {
    pub locator: RelativeLocator,
    pub metadata: CameraMetadata,
    pub size_bytes: Option<u64>,
    pub version: Option<Vec<u8>>,
}

/// The body of an observation inside the caller's transaction. Writes only what changed; the
/// caller commits.
fn observe_in(
    transaction: &Transaction<'_>,
    locator: &RelativeLocator,
    metadata: &CameraMetadata,
    size_bytes: Option<u64>,
    version: Option<&[u8]>,
) -> Result<ObservationOutcome, DatabaseError> {
    if version.is_some_and(|value| value.is_empty()) {
        return Err(DatabaseError::InvalidFileVersion);
    }
    let Some(metadata_hash) = metadata_hash(locator, metadata) else {
        note_unidentified_in(
            transaction,
            locator,
            UnidentifiedReason::Unknown,
            size_bytes,
            version,
        )?;
        return Ok(ObservationOutcome::InsufficientMetadata);
    };
    let file_size = size_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| DatabaseError::InvalidFileSize)?;
    let relative_path = locator.segments().join("/");
    transaction.execute(
        "DELETE FROM local_unidentified_files WHERE relative_path = ?1",
        [&relative_path],
    )?;
    let existing: Option<(String, Option<i64>, String, String)> = transaction
        .query_row(
            "SELECT metadata_hash, file_size, identity_status, presence_state
                 FROM photos WHERE relative_path = ?1",
            [&relative_path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    if let Some((previous_hash, previous_size, status, presence)) = existing {
        let previous_version: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT version FROM local_photo_versions WHERE relative_path = ?1",
                [&relative_path],
                |row| row.get(0),
            )
            .optional()?;
        if previous_hash != metadata_hash
            || (version.is_none()
                && (matches!((previous_size, file_size), (Some(old), Some(new)) if old != new)
                    || presence != "present"))
        {
            record_photo_alternative(
                transaction,
                &relative_path,
                &metadata_hash,
                file_size,
                version,
            )?;
            if status != "ambiguous" || presence != "missing" {
                transaction.execute(
                    "UPDATE photos SET identity_status = 'ambiguous', presence_state = 'missing'
                         WHERE relative_path = ?1",
                    [&relative_path],
                )?;
                advance_observation_generation(transaction)?;
            }
            return Ok(ObservationOutcome::ConflictingPath);
        }
        if let Some(version) = version {
            return confirm_present_photo(
                transaction,
                &relative_path,
                metadata_hash,
                (previous_size, file_size),
                &status,
                &presence,
                (previous_version.as_deref(), version),
                Some(metadata),
            );
        }
        if previous_version.as_deref() != version || status == "insufficient" {
            record_photo_alternative(
                transaction,
                &relative_path,
                &metadata_hash,
                file_size,
                version,
            )?;
            if status != "insufficient" {
                transaction.execute(
                    "UPDATE photos SET identity_status = 'insufficient' WHERE relative_path = ?1",
                    [&relative_path],
                )?;
                advance_observation_generation(transaction)?;
            }
            return Ok(ObservationOutcome::ConflictingPath);
        }
        if previous_size.is_none()
            && let Some(file_size) = file_size
        {
            transaction.execute(
                "UPDATE photos SET file_size = ?2 WHERE relative_path = ?1",
                params![relative_path, file_size],
            )?;
            advance_observation_generation(transaction)?;
        }
        return Ok(ObservationOutcome::Existing {
            metadata_hash,
            ambiguous: status != "unambiguous",
        });
    }

    let duplicate: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1)",
        [&metadata_hash],
        |row| row.get(0),
    )?;
    let now = utc_now_micros()?;
    transaction.execute(
        "INSERT INTO photos (metadata_hash, relative_path, capture_time, capture_subsec,
             capture_offset, camera_model, camera_serial, file_size, identity_status,
             created_at, updated_at, iso, aperture, exposure_seconds, focal_length_mm)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, ?13, ?14)",
        params![
            metadata_hash,
            relative_path,
            metadata.capture_time.as_deref(),
            metadata.capture_subsec.as_deref(),
            metadata.capture_offset.as_deref(),
            metadata.model.as_deref(),
            metadata.camera_serial.as_deref(),
            file_size,
            if duplicate {
                "ambiguous"
            } else {
                "unambiguous"
            },
            now,
            metadata.exposure.iso_column(),
            metadata.exposure.aperture_column(),
            metadata.exposure.exposure_seconds_column(),
            metadata.exposure.focal_length_column(),
        ],
    )?;
    if duplicate {
        transaction.execute(
            "UPDATE photos SET identity_status = 'ambiguous'
                 WHERE metadata_hash = ?1 AND identity_status = 'unambiguous'",
            [&metadata_hash],
        )?;
    }
    if let Some(version) = version {
        transaction.execute(
            "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)",
            params![relative_path, version],
        )?;
    }
    advance_observation_generation(transaction)?;
    Ok(ObservationOutcome::Inserted {
        metadata_hash,
        ambiguous: duplicate,
    })
}

impl LocalDatabase {
    /// Whether any photo record (present or not) exists at `locator`.
    pub fn has_photo_at(&self, locator: &RelativeLocator) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM photos WHERE relative_path = ?1)",
                [locator.segments().join("/")],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// Scan fast path (owner decision 2026-11-24 (b)): when the file at `locator` shows
    /// exactly the stored version under which its record's key was read, the record is
    /// confirmed with that key and no metadata is read. Returns `None` when this is not
    /// proven: no record, no or another stored version, an `insufficient` record, an
    /// unidentified-file entry or a pending identity review at the path. The caller then
    /// reads the file. On `Some`, the flag is true for a name-keyed record (design 8.1).
    pub fn observe_unchanged_photo(
        &mut self,
        locator: &RelativeLocator,
        size_bytes: Option<u64>,
        version: &[u8],
    ) -> Result<Option<(ObservationOutcome, bool)>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if version.is_empty() {
            return Err(DatabaseError::InvalidFileVersion);
        }
        let file_size = size_bytes
            .map(i64::try_from)
            .transpose()
            .map_err(|_| DatabaseError::InvalidFileSize)?;
        let relative_path = locator.segments().join("/");
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        type Stored = (String, Option<i64>, String, String, bool);
        let stored: Option<Stored> = transaction
            .query_row(
                "SELECT p.metadata_hash, p.file_size, p.identity_status, p.presence_state,
                 coalesce(p.capture_time, '') = '' OR coalesce(p.camera_model, '') = ''
                 FROM photos p JOIN local_photo_versions v ON v.relative_path = p.relative_path
                 WHERE p.relative_path = ?1 AND v.version = ?2
                 AND p.identity_status != 'insufficient'
                 AND NOT EXISTS(SELECT 1 FROM local_unidentified_files u
                     WHERE u.relative_path = ?1)
                 AND NOT EXISTS(SELECT 1 FROM local_photo_alternatives a
                     WHERE a.relative_path = ?1)",
                params![relative_path, version],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((metadata_hash, previous_size, status, presence, name_keyed)) = stored else {
            return Ok(None);
        };
        let outcome = confirm_present_photo(
            &transaction,
            &relative_path,
            metadata_hash,
            (previous_size, file_size),
            &status,
            &presence,
            (Some(version), version),
            None,
        )?;
        transaction.commit()?;
        Ok(Some((outcome, name_keyed)))
    }

    pub fn note_unidentified_photo_versioned(
        &mut self,
        locator: &RelativeLocator,
        reason: UnidentifiedReason,
        size_bytes: Option<u64>,
        version: Option<&[u8]>,
    ) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        note_unidentified_in(&transaction, locator, reason, size_bytes, version)?;
        transaction.commit()?;
        Ok(())
    }
}

fn note_unidentified_in(
    transaction: &Transaction<'_>,
    locator: &RelativeLocator,
    reason: UnidentifiedReason,
    size_bytes: Option<u64>,
    version: Option<&[u8]>,
) -> Result<(), DatabaseError> {
    if version.is_some_and(|value| value.is_empty()) {
        return Err(DatabaseError::InvalidFileVersion);
    }
    let file_size = size_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| DatabaseError::InvalidFileSize)?;
    let relative_path = locator.segments().join("/");
    let reason = match reason {
        UnidentifiedReason::Unknown => "unknown",
        UnidentifiedReason::Invalid => "invalid",
    };
    transaction.execute(
        "INSERT INTO local_unidentified_files (relative_path, reason, file_size, file_version)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(relative_path) DO UPDATE SET reason = excluded.reason,
             file_size = excluded.file_size, file_version = excluded.file_version,
             presence_state = 'present'
             WHERE reason IS NOT excluded.reason OR file_size IS NOT excluded.file_size
             OR file_version IS NOT excluded.file_version OR presence_state != 'present'",
        params![relative_path, reason, file_size, version],
    )?;
    let changed = transaction.execute(
        "UPDATE photos SET identity_status = 'insufficient'
             WHERE relative_path = ?1 AND identity_status != 'insufficient'",
        [&relative_path],
    )?;
    if changed != 0 {
        advance_observation_generation(transaction)?;
    }
    Ok(())
}

/// Records that the file at `relative_path` still holds the photo of `metadata_hash`: clears
/// alternatives, recomputes duplicate status, marks it present, stores the version, and
/// refreshes exposure when it was read. Writes only what changed; the caller commits.
#[allow(clippy::too_many_arguments)]
fn confirm_present_photo(
    transaction: &Transaction<'_>,
    relative_path: &str,
    metadata_hash: String,
    (previous_size, file_size): (Option<i64>, Option<i64>),
    status: &str,
    presence: &str,
    (previous_version, version): (Option<&[u8]>, &[u8]),
    metadata: Option<&CameraMetadata>,
) -> Result<ObservationOutcome, DatabaseError> {
    transaction.execute(
        "DELETE FROM local_photo_alternatives WHERE relative_path = ?1",
        [relative_path],
    )?;
    let duplicate: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM photos
         WHERE metadata_hash = ?1 AND relative_path != ?2)",
        params![metadata_hash, relative_path],
        |row| row.get(0),
    )?;
    let next_status = if duplicate {
        "ambiguous"
    } else {
        "unambiguous"
    };
    let next_size = file_size.or(previous_size);
    let portable_changed =
        previous_size != next_size || status != next_status || presence != "present";
    if portable_changed {
        transaction.execute(
            "UPDATE photos SET file_size = ?2, identity_status = ?3,
             presence_state = 'present' WHERE relative_path = ?1",
            params![relative_path, next_size, next_status],
        )?;
        advance_observation_generation(transaction)?;
    }
    if let Some(metadata) = metadata {
        refresh_exposure(transaction, relative_path, metadata)?;
    }
    if previous_version != Some(version) {
        transaction.execute(
            "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)
             ON CONFLICT(relative_path) DO UPDATE SET version = excluded.version",
            params![relative_path, version],
        )?;
    }
    Ok(ObservationOutcome::Existing {
        metadata_hash,
        ambiguous: duplicate,
    })
}
