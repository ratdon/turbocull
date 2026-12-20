//! Purge, rating import and database rebuild from XMP sidecars.

use std::path::PathBuf;

use super::*;

impl FolderSession {
    /// Removes TurboCull's mark from the targets' sidecars (design Sections 11.2-11.3).
    ///
    /// A sidecar TurboCull created that still holds nothing but the rating, pick flag and
    /// marker it wrote is deleted. Anything else keeps its file and loses **only** the
    /// `turbocull:updated_at` marker: another application may own the rating, and TurboCull
    /// cannot tell. Every other sidecar is kept and reported. Ratings in TurboCull are
    /// unchanged either way.
    pub fn purge_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        writes_allowed: bool,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpPurgeReport, FolderSessionError> {
        if !writes_allowed {
            return Err(FolderSessionError::ReadOnlySource);
        }
        let scope = self.xmp_scope(targets, true, cancellation)?;
        let folder = self.folder().to_owned();
        let mut report = XmpPurgeReport::default();
        let total = scope.photos.len();
        let mut done = 0;
        for (index, (key, _)) in scope.photos.iter().enumerate() {
            cancellation.wait_while_paused();
            if cancellation.is_cancelled() {
                report.cancelled = true;
                break;
            }
            on_progress(XmpProgress { done: index, total });
            done = index + 1;
            let name = match sidecar_target(&key.relative_path, &scope.primaries, &scope.folded) {
                Ok(SidecarTarget::New(_)) => continue,
                Ok(SidecarTarget::Existing(name)) => name,
                Err(error) => {
                    report
                        .kept
                        .push((key.relative_path.clone(), association_text(error).into()));
                    continue;
                }
            };
            let record = self
                .db_mut()?
                .sidecar_record(&name)
                .map_err(FolderSessionError::Database)?;
            let path = folder.join(&name);
            let (bytes, permissions) = match read_sidecar(&path) {
                Ok(read) => read,
                Err(reason) => {
                    report.kept.push((name, reason));
                    continue;
                }
            };
            // The delete case needs an unbroken chain of evidence: TurboCull created the file,
            // has not lost purge eligibility, and the bytes are still the ones it last wrote.
            let expected = record
                .as_ref()
                .filter(|record| record.created_by_turbocull && record.purge_eligible)
                .and_then(|record| record.last_written_digest.clone());
            if let Some(expected) = expected {
                let unchanged = content_digest(&bytes) == expected;
                if !unchanged {
                    self.db_mut()?
                        .revoke_sidecar(&name)
                        .map_err(FolderSessionError::Database)?;
                    report
                        .kept
                        .push((name, "changed since TurboCull wrote it".into()));
                    continue;
                }
                self.verify_identity()?;
                let still = read_sidecar(&path)
                    .is_ok_and(|(current, _)| content_digest(&current) == expected);
                if !still {
                    report.kept.push((name, "changed while purging".into()));
                    continue;
                }
                fs::remove_file(&path).map_err(FolderSessionError::StateIo)?;
                self.db_mut()?
                    .revoke_sidecar(&name)
                    .map_err(FolderSessionError::Database)?;
                report.removed.push(name);
                continue;
            }
            // Not ours to delete: strip the marker and leave every other field alone.
            let text = match xmp::sidecar_text(&bytes) {
                Ok(text) => text,
                Err(error) => {
                    report.kept.push((name, xmp_error_text(&error)));
                    continue;
                }
            };
            let stripped = match xmp::without_marker(text) {
                Ok(Some(stripped)) => stripped,
                Ok(None) => {
                    let reason = if record.is_some() {
                        "not created by TurboCull"
                    } else {
                        "no TurboCull marker"
                    };
                    report.kept.push((name, reason.into()));
                    continue;
                }
                Err(error) => {
                    report.kept.push((name, xmp_error_text(&error)));
                    continue;
                }
            };
            let staged = staged_sidecar_name(&job_id(), index);
            let io_failure = |error: io::Error| FolderSessionError::StateIo(error);
            stage(&folder, &staged, stripped.as_bytes()).map_err(io_failure)?;
            fs::set_permissions(folder.join(&staged), permissions).map_err(io_failure)?;
            self.verify_identity()?;
            // Last check right before the atomic replace; another app is not locked out.
            let still = read_sidecar(&path)
                .is_ok_and(|(current, _)| content_digest(&current) == content_digest(&bytes));
            if !still {
                let _ = fs::remove_file(folder.join(&staged));
                report.kept.push((name, "changed while purging".into()));
                continue;
            }
            fs::rename(folder.join(&staged), &path).map_err(io_failure)?;
            self.db_mut()?
                .revoke_sidecar(&name)
                .map_err(FolderSessionError::Database)?;
            report.markers_removed.push(name);
        }
        on_progress(XmpProgress { done, total });
        sync_folder(&folder)?;
        Ok(report)
    }

    /// Reads the targets' `<stem>.xmp` ratings and, unless cancelled, applies every valid
    /// 0-5 rating that differs as one new decision transaction (design Section 11.2). Only
    /// the local database changes: sidecars and photos are read, never written. A missing
    /// rating never clears one; unsupported values such as `-1` are reported, not imported.
    ///
    /// **Which side wins** (owner decision 2026-10-05): a sidecar carrying no
    /// `turbocull:updated_at` marker was written by another application, so it always wins.
    /// With a marker on both sides, the later marker wins, and an equal stamp goes to the
    /// sidecar. The `xmp:Pick` keep flag is written and read by the core policy but is **not
    /// imported yet** - TurboCull's import applies ratings only.
    pub fn import_ratings_from_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpImportReport, FolderSessionError> {
        let scope = self.xmp_scope(targets, false, cancellation)?;
        let folder = self.folder().to_owned();
        let mut report = XmpImportReport::default();
        let mut candidates = Vec::new();
        let total = scope.photos.len();
        for (index, (key, current)) in scope.photos.iter().enumerate() {
            cancellation.wait_while_paused();
            if cancellation.is_cancelled() {
                report.cancelled = true;
                return Ok(report);
            }
            on_progress(XmpProgress { done: index, total });
            let photo = &key.relative_path;
            let Some(current) = *current else {
                report
                    .failed
                    .push((photo.clone(), "no longer a reviewable photo".into()));
                continue;
            };
            let name = match sidecar_target(photo, &scope.primaries, &scope.folded) {
                Ok(SidecarTarget::New(_)) => {
                    report.no_rating.push(photo.clone());
                    continue;
                }
                Ok(SidecarTarget::Existing(name)) => name,
                Err(error) => {
                    report
                        .failed
                        .push((photo.clone(), association_text(error).into()));
                    continue;
                }
            };
            let sidecar = read_sidecar(&folder.join(&name)).and_then(|(bytes, _)| {
                let text = xmp::sidecar_text(&bytes).map_err(|error| xmp_error_text(&error))?;
                let rating = xmp::read_rating(text).map_err(|error| xmp_error_text(&error))?;
                let marker = xmp::read_marker(text).map_err(|error| xmp_error_text(&error))?;
                Ok((rating, marker.value()))
            });
            match sidecar {
                Ok((SidecarRating::Valid(rating), marker)) => {
                    // The marker is absent (another tool wrote last) or not older than the
                    // database's own stamp: the sidecar wins.
                    let sidecar_wins = marker.is_none_or(|stamp| stamp >= current.updated_at);
                    if !sidecar_wins {
                        report.older.push(photo.clone());
                    } else if rating == current.rating {
                        report.unchanged.push(photo.clone());
                    } else {
                        candidates.push((key.clone(), rating));
                    }
                }
                Ok((SidecarRating::Absent, _)) => report.no_rating.push(photo.clone()),
                Ok((SidecarRating::Unsupported(value), _)) => {
                    report.unsupported.push((name, value));
                }
                Err(reason) => report.failed.push((photo.clone(), reason)),
            }
        }
        if cancellation.is_cancelled() {
            report.cancelled = true;
            return Ok(report);
        }
        let mut verified = Vec::with_capacity(candidates.len());
        for (key, rating) in candidates {
            let locator = RelativeLocator::new(vec![key.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            match self.verify_photo_target(&key.metadata_hash, &locator) {
                Ok(()) => verified.push((key, rating)),
                Err(FolderSessionError::Database(
                    DatabaseError::FileVersionMismatch
                    | DatabaseError::FileVersionUnavailable
                    | DatabaseError::PhotoNotFound,
                )) => report.failed.push((
                    key.relative_path,
                    "photo file changed since the last scan; scan again".into(),
                )),
                Err(FolderSessionError::Provider(error)) if error != ProviderError::Offline => {
                    report.failed.push((
                        key.relative_path,
                        format!("photo file unavailable ({error})"),
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        on_progress(XmpProgress { done: total, total });
        if verified.is_empty() {
            return Ok(report);
        }
        self.verify_identity()?;
        self.db_mut()?
            .import_ratings(&verified)
            .map_err(FolderSessionError::Database)?;
        report.imported = verified
            .into_iter()
            .map(|(key, rating)| (key.relative_path, rating))
            .collect();
        Ok(report)
    }

    /// Rebuilds the targets' ratings from their `<stem>.xmp` sidecars (design Section 11.2,
    /// owner decision 2026-10-05). A dated copy of the working database (the local state, or
    /// the folder's `.turbocull.db` in direct mode) is made beside it first, through the
    /// SQLite backup API, and is never written afterwards. A sidecar
    /// holding fields another application wrote wins whatever its marker says; otherwise
    /// the import rule applies (no marker, or a marker not older than the database, wins).
    /// Winning ratings that differ are applied as one decision transaction; ratings only,
    /// as for import.
    pub fn rebuild_database_from_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpRebuildReport, FolderSessionError> {
        let scope = self.xmp_scope(targets, false, cancellation)?;
        let folder = self.folder().to_owned();
        let mut report = XmpRebuildReport::default();
        let total = scope.photos.len();

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| FolderSessionError::Database(DatabaseError::ClockUnavailable))?
            .as_secs();
        // Beside the database being rebuilt (design Section 11.2): in direct mode that is
        // the folder's `.turbocull.db`.
        let backup_path = if self.is_direct() {
            let mut name = self.portable_path().into_os_string();
            name.push(format!(".backup-{stamp}"));
            PathBuf::from(name)
        } else {
            self.local_state_path()
                .with_extension(format!("backup-{stamp}"))
        };
        self.db_mut()?
            .backup_to(&backup_path)
            .map_err(FolderSessionError::Database)?;
        report.backup_path = Some(backup_path.display().to_string());

        let mut candidates = Vec::new();
        for (index, (key, current)) in scope.photos.iter().enumerate() {
            cancellation.wait_while_paused();
            if cancellation.is_cancelled() {
                report.cancelled = true;
                return Ok(report);
            }
            on_progress(XmpProgress { done: index, total });
            let photo = &key.relative_path;
            let Some(current) = *current else {
                report
                    .failed
                    .push((photo.clone(), "no longer a reviewable photo".into()));
                continue;
            };
            let name = match sidecar_target(photo, &scope.primaries, &scope.folded) {
                Ok(SidecarTarget::New(_)) => {
                    report.no_rating.push(photo.clone());
                    continue;
                }
                Ok(SidecarTarget::Existing(name)) => name,
                Err(error) => {
                    report
                        .failed
                        .push((photo.clone(), association_text(error).into()));
                    continue;
                }
            };
            let sidecar = read_sidecar(&folder.join(&name)).and_then(|(bytes, _)| {
                let text = xmp::sidecar_text(&bytes).map_err(|error| xmp_error_text(&error))?;
                let rating = xmp::read_rating(text).map_err(|error| xmp_error_text(&error))?;
                let marker = xmp::read_marker(text).map_err(|error| xmp_error_text(&error))?;
                Ok((rating, marker.value(), xmp::has_extra_fields(text)))
            });
            match sidecar {
                Ok((SidecarRating::Valid(rating), marker, foreign)) => {
                    let sidecar_wins =
                        foreign || marker.is_none_or(|stamp| stamp >= current.updated_at);
                    if sidecar_wins && rating != current.rating {
                        candidates.push((key.clone(), rating));
                    }
                }
                Ok((SidecarRating::Absent, _, _)) => report.no_rating.push(photo.clone()),
                Ok((SidecarRating::Unsupported(value), _, _)) => {
                    report.unsupported.push((name, value));
                }
                Err(reason) => report.failed.push((photo.clone(), reason)),
            }
        }
        if cancellation.is_cancelled() {
            report.cancelled = true;
            return Ok(report);
        }
        let mut verified = Vec::with_capacity(candidates.len());
        for (key, rating) in candidates {
            let locator = RelativeLocator::new(vec![key.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            match self.verify_photo_target(&key.metadata_hash, &locator) {
                Ok(()) => verified.push((key, rating)),
                Err(FolderSessionError::Database(
                    DatabaseError::FileVersionMismatch
                    | DatabaseError::FileVersionUnavailable
                    | DatabaseError::PhotoNotFound,
                )) => report.failed.push((
                    key.relative_path,
                    "photo file changed since the last scan; scan again".into(),
                )),
                Err(FolderSessionError::Provider(error)) if error != ProviderError::Offline => {
                    report.failed.push((
                        key.relative_path,
                        format!("photo file unavailable ({error})"),
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        on_progress(XmpProgress { done: total, total });
        if verified.is_empty() {
            return Ok(report);
        }
        self.verify_identity()?;
        self.db_mut()?
            .import_ratings(&verified)
            .map_err(FolderSessionError::Database)?;
        report.rebuilt = verified
            .into_iter()
            .map(|(key, rating)| (key.relative_path, rating))
            .collect();
        Ok(report)
    }
}
