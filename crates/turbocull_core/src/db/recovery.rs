//! Identity recovery, continuity confirmation and observed file versions.

use super::*;

impl LocalDatabase {
    pub fn recover_photo_versioned(
        &mut self,
        locator: &RelativeLocator,
        previous_hash: &str,
        metadata: &CameraMetadata,
        size_bytes: Option<u64>,
        version: &[u8],
    ) -> Result<ObservationOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if version.is_empty() {
            return Err(DatabaseError::InvalidFileVersion);
        }
        let replacement_hash =
            metadata_hash(locator, metadata).ok_or(DatabaseError::InsufficientPhotoEvidence)?;
        let file_size = size_bytes
            .map(i64::try_from)
            .transpose()
            .map_err(|_| DatabaseError::InvalidFileSize)?;
        let relative_path = locator.segments().join("/");
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_conflicted_photo(&transaction, &relative_path, previous_hash)?;
        archive_conflicted_photo(
            &transaction,
            &relative_path,
            previous_hash,
            &replacement_hash,
            version,
            "new_occupant",
        )?;
        transaction.execute(
            "DELETE FROM photos WHERE relative_path = ?1",
            [&relative_path],
        )?;
        let now = utc_now_micros()?;
        let duplicate: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE metadata_hash = ?1)",
            [&replacement_hash],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO photos (metadata_hash, relative_path, capture_time, capture_subsec,
             capture_offset, camera_model, camera_serial, file_size, identity_status,
             created_at, updated_at, iso, aperture, exposure_seconds, focal_length_mm)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, ?13, ?14)",
            params![
                replacement_hash,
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
                [&replacement_hash],
            )?;
        }
        transaction.execute(
            "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)",
            params![relative_path, version],
        )?;
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        Ok(ObservationOutcome::Inserted {
            metadata_hash: replacement_hash,
            ambiguous: duplicate,
        })
    }

    pub fn confirm_photo_continuity_versioned(
        &mut self,
        locator: &RelativeLocator,
        previous_hash: &str,
        metadata: &CameraMetadata,
        size_bytes: Option<u64>,
        version: &[u8],
    ) -> Result<ObservationOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if version.is_empty() {
            return Err(DatabaseError::InvalidFileVersion);
        }
        let current_hash =
            metadata_hash(locator, metadata).ok_or(DatabaseError::InsufficientPhotoEvidence)?;
        let file_size = size_bytes
            .map(i64::try_from)
            .transpose()
            .map_err(|_| DatabaseError::InvalidFileSize)?;
        let relative_path = locator.segments().join("/");
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_conflicted_photo(&transaction, &relative_path, previous_hash)?;
        archive_conflicted_photo(
            &transaction,
            &relative_path,
            previous_hash,
            &current_hash,
            version,
            "same_photo",
        )?;
        transaction.execute(
            "DELETE FROM local_photo_alternatives WHERE relative_path = ?1",
            [&relative_path],
        )?;
        let duplicate: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM photos
             WHERE metadata_hash = ?1 AND relative_path != ?2)",
            params![current_hash, relative_path],
            |row| row.get(0),
        )?;
        transaction.execute(
            "UPDATE photos SET metadata_hash = ?2, capture_time = ?3, capture_subsec = ?4,
             capture_offset = ?5, camera_model = ?6, camera_serial = ?7,
             file_size = COALESCE(?8, file_size),
             identity_status = ?9, presence_state = 'present', iso = ?10, aperture = ?11,
             exposure_seconds = ?12, focal_length_mm = ?13 WHERE relative_path = ?1",
            params![
                relative_path,
                current_hash,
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
                metadata.exposure.iso_column(),
                metadata.exposure.aperture_column(),
                metadata.exposure.exposure_seconds_column(),
                metadata.exposure.focal_length_column(),
            ],
        )?;
        transaction.execute(
            "INSERT INTO local_photo_versions (relative_path, version) VALUES (?1, ?2)
             ON CONFLICT(relative_path) DO UPDATE SET version = excluded.version",
            params![relative_path, version],
        )?;
        if duplicate {
            transaction.execute(
                "UPDATE photos SET identity_status = 'ambiguous'
                 WHERE metadata_hash = ?1 AND identity_status = 'unambiguous'",
                [&current_hash],
            )?;
        }
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        Ok(ObservationOutcome::Existing {
            metadata_hash: current_hash,
            ambiguous: duplicate,
        })
    }

    pub fn observed_file_version(
        &self,
        metadata_hash: &str,
        locator: &RelativeLocator,
    ) -> Result<Vec<u8>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let version: Option<Option<Vec<u8>>> = self
            .connection
            .query_row(
                "SELECT local_photo_versions.version FROM photos
                 LEFT JOIN local_photo_versions USING (relative_path)
                 WHERE photos.metadata_hash = ?1 AND photos.relative_path = ?2
                 AND presence_state = 'present' AND identity_status != 'insufficient'",
                params![metadata_hash, locator.segments().join("/")],
                |row| row.get(0),
            )
            .optional()?;
        version
            .ok_or(DatabaseError::PhotoNotFound)?
            .ok_or(DatabaseError::FileVersionUnavailable)
    }
}
