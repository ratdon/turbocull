//! Reviewable photos and photos waiting for an identity choice.

use super::*;

impl LocalDatabase {
    pub fn reviewable_root_photos(
        &self,
        after_path: Option<&str>,
    ) -> Result<Vec<ReviewablePhoto>, DatabaseError> {
        let cursor = after_path.map(|path| PhotoCursor {
            sort_key: Some(path.to_owned()),
            relative_path: path.to_owned(),
        });
        let request = cursor
            .as_ref()
            .map_or(PageRequest::First, PageRequest::After);
        Ok(self
            .reviewable_root_photo_page(&Default::default(), request, REVIEW_PAGE_LIMIT)?
            .photos)
    }

    pub fn is_reviewable_root_photo(&self, photo: &ReviewablePhoto) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .query_row(
                &format!(
                    "SELECT EXISTS(
                     SELECT 1 FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                     WHERE photos.metadata_hash = ?1 AND photos.relative_path = ?2
                       AND versions.version = ?3 AND {})",
                    review::REVIEWABLE_ROOT
                ),
                params![photo.metadata_hash, photo.relative_path, photo.file_version],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    pub fn unresolved_photo_alternatives(
        &self,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let (after_path, after_hash) = after.unwrap_or(("", ""));
        let mut statement = self.connection.prepare(
            "SELECT alternatives.relative_path, photos.metadata_hash,
             alternatives.candidate_hash, alternatives.file_size, alternatives.file_version,
             photos.rating, photos.tagged, photos.capture_time, photos.camera_model,
             photos.file_size, photos.updated_at
             FROM local_photo_alternatives AS alternatives JOIN photos USING (relative_path)
             WHERE alternatives.relative_path > ?1 OR
             (alternatives.relative_path = ?1 AND alternatives.candidate_hash > ?2)
             ORDER BY alternatives.relative_path, alternatives.candidate_hash LIMIT 128",
        )?;
        let rows = statement.query_map(params![after_path, after_hash], |row| {
            Ok(UnresolvedPhotoAlternative {
                relative_path: row.get(0)?,
                previous_hash: row.get(1)?,
                candidate_hash: row.get(2)?,
                file_size: row.get(3)?,
                file_version: row.get(4)?,
                previous_rating: row.get(5)?,
                previous_tagged: row.get(6)?,
                previous_capture_time: row.get(7)?,
                previous_model: row.get(8)?,
                previous_file_size: row.get(9)?,
                previous_updated_at: row.get(10)?,
            })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn is_unresolved_photo_alternative(
        &self,
        alternative: &UnresolvedPhotoAlternative,
    ) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.connection
            .query_row(
                "SELECT EXISTS(
                 SELECT 1 FROM local_photo_alternatives AS alternatives
                 JOIN photos USING (relative_path)
                 WHERE alternatives.relative_path = ?1 AND photos.metadata_hash = ?2
                   AND alternatives.candidate_hash = ?3 AND alternatives.file_size IS ?4
                   AND alternatives.file_version IS ?5 AND photos.rating = ?6
                   AND photos.tagged = ?7 AND photos.capture_time IS ?8
                   AND photos.camera_model IS ?9 AND photos.file_size IS ?10
                   AND photos.updated_at = ?11)",
                params![
                    alternative.relative_path,
                    alternative.previous_hash,
                    alternative.candidate_hash,
                    alternative.file_size,
                    alternative.file_version,
                    alternative.previous_rating,
                    alternative.previous_tagged,
                    alternative.previous_capture_time,
                    alternative.previous_model,
                    alternative.previous_file_size,
                    alternative.previous_updated_at,
                ],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }
}
