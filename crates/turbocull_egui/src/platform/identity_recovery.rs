//! Explicitly approved identity recovery across all review pages.

use super::*;

pub struct IdentityRecoveryReport {
    pub total: usize,
    pub resolved: usize,
    pub stopped: Option<(String, FolderSessionError)>,
}

impl FolderSession {
    /// Freezes the pending scope before the user confirms. Competing candidates for one
    /// path need individual review; a bulk choice must not select one by sort order.
    pub fn pending_identity_snapshot(
        &self,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, FolderSessionError> {
        let mut result: Vec<UnresolvedPhotoAlternative> = Vec::new();
        loop {
            let after = result
                .last()
                .map(|last| (last.relative_path.as_str(), last.candidate_hash.as_str()));
            let page = self.unresolved_photo_alternatives(after)?;
            if page.is_empty() {
                return Ok(result);
            }
            for entry in page {
                if result
                    .last()
                    .is_some_and(|last| last.relative_path == entry.relative_path)
                {
                    return Err(FolderSessionError::MultiplePhotoCandidates(
                        entry.relative_path,
                    ));
                }
                result.push(entry);
            }
        }
    }

    /// Each success is committed and archived independently. A stop keeps completed work,
    /// and leaves the failed and unvisited rows pending for review or a later retry.
    pub fn recover_photo_identities(
        &mut self,
        alternatives: &[UnresolvedPhotoAlternative],
        choice: PhotoRecoveryChoice,
        cancellation: &CancellationToken,
        mut progress: impl FnMut(transfer::TransferProgress),
    ) -> IdentityRecoveryReport {
        let mut report = IdentityRecoveryReport {
            total: alternatives.len(),
            resolved: 0,
            stopped: None,
        };
        if alternatives.is_empty() {
            report.stopped = Some((
                String::new(),
                FolderSessionError::Database(DatabaseError::InvalidBulkEdit),
            ));
            return report;
        }
        for alternative in alternatives {
            cancellation.wait_while_paused();
            let result = (|| {
                if cancellation.is_cancelled() {
                    return Err(FolderSessionError::Provider(ProviderError::Cancelled));
                }
                if !self.is_unresolved_photo_alternative(alternative)? {
                    return Err(FolderSessionError::Database(
                        DatabaseError::PhotoEvidenceMismatch,
                    ));
                }
                let locator = RelativeLocator::new(vec![alternative.relative_path.clone()])
                    .map_err(FolderSessionError::Provider)?;
                let version =
                    alternative
                        .file_version
                        .as_deref()
                        .ok_or(FolderSessionError::Database(
                            DatabaseError::FileVersionUnavailable,
                        ))?;
                self.recover_root_arw_conflict(
                    &locator,
                    &alternative.previous_hash,
                    &alternative.candidate_hash,
                    version,
                    choice,
                )?;
                Ok(())
            })();
            if let Err(error) = result {
                report.stopped = Some((alternative.relative_path.clone(), error));
                break;
            }
            report.resolved += 1;
            progress(transfer::TransferProgress {
                files_done: report.resolved,
                files_total: report.total,
                ..Default::default()
            });
        }
        report
    }
}
