//! Purge, decision import and database rebuild from XMP sidecars.

use std::path::PathBuf;

use super::*;

impl FolderSession {
    /// Removes TurboCull's mark from the targets' sidecars (design Sections 11.2-11.3).
    ///
    /// A sidecar TurboCull created that still holds nothing but the rating, pick flag and
    /// marker it wrote is deleted. Without a database record the entire sidecar is kept.
    /// Other tracked sidecars lose only the `turbocull:updated_at` marker when safe.
    /// Ratings in TurboCull are unchanged either way.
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
            let text = match xmp::sidecar_text(&bytes) {
                Ok(text) => text,
                Err(error) => {
                    report.kept.push((name, xmp_error_text(&error)));
                    continue;
                }
            };
            let Some(record) = record else {
                let reason = match xmp::read_marker(text) {
                    Ok(_) => "no ownership record in this database; sidecar left unchanged".into(),
                    Err(error) => xmp_error_text(&error),
                };
                report.kept.push((name, reason));
                continue;
            };
            // Tracked but not ours to delete: strip the marker and leave every other field alone.
            let stripped = match xmp::without_marker(text) {
                Ok(Some(stripped)) => stripped,
                Ok(None) => {
                    let reason = if record.created_by_turbocull {
                        "no longer eligible for deletion and no TurboCull marker"
                    } else {
                        "pre-existing sidecar with no TurboCull marker"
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

    /// Imports valid ratings and Keep flags as one decision transaction. Sidecars and photos
    /// are never written. Fresh scan defaults do not compete with sidecar decisions.
    pub fn import_decisions_from_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        cancellation: &CancellationToken,
        on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpImportReport, FolderSessionError> {
        let scope = self.xmp_scope(targets, false, cancellation)?;
        self.apply_xmp_decisions(scope, false, cancellation, on_progress)
    }

    /// Creates a backup beside the working database, then imports decisions. Unlike ordinary
    /// import, a sidecar with third-party fields wins even if its TurboCull marker is older.
    pub fn rebuild_database_from_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        cancellation: &CancellationToken,
        on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpRebuildReport, FolderSessionError> {
        let scope = self.xmp_scope(targets, false, cancellation)?;
        let suffix = format!("backup-{}", job_id());
        let backup = if self.is_direct() {
            let mut path = self.portable_path().into_os_string();
            path.push(format!(".{suffix}"));
            PathBuf::from(path)
        } else {
            self.local_state_path().with_extension(suffix)
        };
        self.db_mut()?
            .backup_to(&backup)
            .map_err(FolderSessionError::Database)?;
        let decisions = self.apply_xmp_decisions(scope, true, cancellation, on_progress)?;
        Ok(XmpRebuildReport {
            decisions,
            backup_path: backup.display().to_string(),
        })
    }

    fn apply_xmp_decisions(
        &mut self,
        scope: Scope,
        rebuild: bool,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpImportReport, FolderSessionError> {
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
                    report.no_decision.push(photo.clone());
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
                let keep = xmp::read_keep(text).map_err(|error| xmp_error_text(&error))?;
                let database_updated_at =
                    (!current.unedited_observation).then_some(current.updated_at);
                let wins = xmp::sidecar_decision_wins(text, database_updated_at, rebuild)
                    .map_err(|error| xmp_error_text(&error))?;
                Ok((rating, keep, wins))
            });
            let (rating, keep, wins) = match sidecar {
                Ok(sidecar) => sidecar,
                Err(reason) => {
                    report.failed.push((photo.clone(), reason));
                    continue;
                }
            };
            let absent = rating == SidecarRating::Absent && keep == SidecarKeep::Absent;
            let rating = match rating {
                SidecarRating::Absent => None,
                SidecarRating::Valid(value) => Some(value),
                SidecarRating::Unsupported(value) => {
                    report.unsupported.push((name.clone(), value));
                    None
                }
            };
            let keep = match keep {
                SidecarKeep::Absent => None,
                SidecarKeep::Keep => Some(true),
                SidecarKeep::Unflagged => Some(false),
                SidecarKeep::Rejected => {
                    report.unsupported_keep.push((name, "-1".into()));
                    None
                }
                SidecarKeep::Unsupported(value) => {
                    report.unsupported_keep.push((name, value));
                    None
                }
            };
            if absent {
                report.no_decision.push(photo.clone());
            } else if rating.is_some() || keep.is_some() {
                if !wins {
                    report.older.push(photo.clone());
                } else if rating.is_none_or(|value| value == current.rating)
                    && keep.is_none_or(|value| value == current.tagged)
                {
                    report.unchanged.push(photo.clone());
                } else {
                    candidates.push((key.clone(), SidecarDecision { rating, keep }));
                }
            }
        }
        let mut verified = Vec::with_capacity(candidates.len());
        for (key, decision) in candidates {
            cancellation.wait_while_paused();
            if cancellation.is_cancelled() {
                report.cancelled = true;
                return Ok(report);
            }
            let locator = RelativeLocator::new(vec![key.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            match self.verify_photo_target(&key.metadata_hash, &locator) {
                Ok(()) => verified.push((key, decision)),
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
        if cancellation.is_cancelled() {
            report.cancelled = true;
            return Ok(report);
        }
        if verified.is_empty() {
            return Ok(report);
        }
        self.verify_identity()?;
        self.db_mut()?
            .import_xmp_decisions(&verified)
            .map_err(FolderSessionError::Database)?;
        report.imported = verified
            .into_iter()
            .map(|(key, _)| key.relative_path)
            .collect();
        Ok(report)
    }
}
