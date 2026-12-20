//! Explicit ratings-only XMP jobs (design Section 11): export star ratings to `<stem>.xmp`
//! sidecars, import valid ratings back (read-only), and purge only sidecars TurboCull created
//! and nobody changed since. All run on a job session under the held folder lock and never
//! touch image files. Each sidecar write is
//! staged, flushed and published atomically, then recorded; an interruption can only leave a
//! job-owned staged file (removed by the next job) or a record that is more conservative than
//! the file (an unrecorded write counts as pre-existing, a mismatched digest revokes purge).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::db::{DatabaseError, SidecarWrite};
use turbocull_core::filesystem::{ProviderError, RelativeLocator};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::xmp::{
    self, AssociationError, SidecarRating, SidecarTarget, XmpError, content_digest, folded_names,
    is_staged_sidecar_name, new_sidecar, primary_stems, sidecar_target, staged_sidecar_name,
};

use super::transfer::{list_root, publish_no_replace, sync_folder};
use super::{FolderSession, FolderSessionError, NEXT_TEMP};

mod import;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct XmpProgress {
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Default)]
pub struct XmpExportReport {
    /// Sidecars TurboCull created (owned and purge-eligible).
    pub created: Vec<String>,
    /// Existing sidecars whose rating was rewritten, other contents kept.
    pub updated: Vec<String>,
    /// Sidecars that already held the rating.
    pub unchanged: Vec<String>,
    /// Owned sidecars another app changed: they are kept but can no longer be purged.
    pub revoked: Vec<String>,
    /// `(photo, reason)` for photos whose sidecar was not written.
    pub failed: Vec<(String, String)>,
    pub cancelled: bool,
}

#[derive(Debug, Default)]
pub struct XmpPurgeReport {
    /// Sidecar files deleted, because they held nothing but what TurboCull wrote.
    pub removed: Vec<String>,
    /// Sidecars that kept their file and lost only the TurboCull marker.
    pub markers_removed: Vec<String>,
    /// `(sidecar or photo, reason)` for sidecars kept.
    pub kept: Vec<(String, String)>,
    pub cancelled: bool,
}

#[derive(Debug, Default)]
pub struct XmpImportReport {
    /// `(photo, rating)` applied as new decisions.
    pub imported: Vec<(String, u8)>,
    /// Photos whose sidecar already held TurboCull's rating.
    pub unchanged: Vec<String>,
    /// Photos whose sidecar marker is older than the database's own stamp, so the sidecar
    /// loses and nothing was imported.
    pub older: Vec<String>,
    /// Photos with no sidecar or no rating in it; their TurboCull rating is kept.
    pub no_rating: Vec<String>,
    /// `(sidecar, value)` ratings other than 0-5 (for example `-1`): kept, not imported.
    pub unsupported: Vec<(String, String)>,
    /// `(photo, reason)` for photos whose sidecar could not be used.
    pub failed: Vec<(String, String)>,
    /// Cancelled before applying: no rating was changed.
    pub cancelled: bool,
}

#[derive(Debug, Default)]
pub struct XmpRebuildReport {
    /// Photos whose ratings were read from sidecars and written to the new database.
    pub rebuilt: Vec<(String, u8)>,
    /// Photos that had no sidecar or no rating; database has no rating for them.
    pub no_rating: Vec<String>,
    /// `(sidecar, value)` ratings other than 0-5 (for example `-1`): kept in sidecar, not imported.
    pub unsupported: Vec<(String, String)>,
    /// `(photo, reason)` for photos that could not be processed.
    pub failed: Vec<(String, String)>,
    /// Path to the backup of the previous database.
    pub backup_path: Option<String>,
    /// Cancelled before completing: no database was replaced.
    pub cancelled: bool,
}

fn job_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn xmp_error_text(error: &XmpError) -> String {
    match error {
        XmpError::TooLarge => "not enough free memory to read the sidecar".into(),
        XmpError::NotUtf8 => "sidecar is not UTF-8 text".into(),
        XmpError::Malformed(detail) => format!("sidecar is not valid XMP ({detail})"),
        XmpError::NoDescription => "sidecar has no rdf:Description to hold a rating".into(),
        XmpError::AmbiguousRating => "sidecar has more than one rating".into(),
        XmpError::AmbiguousPick => "sidecar has more than one pick flag".into(),
        XmpError::AmbiguousMarker => "sidecar has more than one TurboCull update marker".into(),
        XmpError::UnsupportedRatingForm => {
            "sidecar stores its rating in an unsupported form".into()
        }
    }
}

fn association_text(error: AssociationError) -> &'static str {
    match error {
        AssociationError::NotAPhoto => "not a supported photo",
        AssociationError::SharedStem => {
            "another photo shares its base name, so the sidecar could belong to either"
        }
        AssociationError::CaseTwins => "several sidecars differ only in letter case",
    }
}

/// The exact bytes of a plain sidecar file, refusing links and folders. Only free memory
/// bounds the size (FR-23): a refused allocation is reported, not an abort.
fn read_sidecar(path: &Path) -> Result<(Vec<u8>, fs::Permissions), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.file_type().is_file() {
        return Err("sidecar is not a plain file".into());
    }
    let mut bytes = Vec::new();
    usize::try_from(metadata.len())
        .ok()
        .and_then(|size| bytes.try_reserve_exact(size).ok())
        .ok_or_else(|| xmp_error_text(&XmpError::TooLarge))?;
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    Ok((bytes, metadata.permissions()))
}

fn stage(folder: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(folder.join(name))?;
    let result = file.write_all(contents).and_then(|()| file.sync_all());
    if result.is_err() {
        let _ = fs::remove_file(folder.join(name));
    }
    result
}

/// A photo's decision as the sidecar records it: the rating, the keep flag, and the database's
/// own edit stamp, which is also what the TurboCull marker carries.
#[derive(Clone, Copy)]
struct Decision {
    rating: u8,
    tagged: bool,
    updated_at: u64,
}

/// Photo names and decisions for `targets`, plus the root listing used for association.
struct Scope {
    photos: Vec<(PhotoRecordKey, Option<Decision>)>,
    primaries: HashMap<String, usize>,
    folded: HashMap<String, Vec<String>>,
}

impl FolderSession {
    fn xmp_scope(
        &mut self,
        targets: &[PhotoRecordKey],
        remove_staged: bool,
        cancellation: &CancellationToken,
    ) -> Result<Scope, FolderSessionError> {
        self.verify_identity()?;
        let states = self.selected_photo_states(targets)?;
        let decisions: HashMap<&PhotoRecordKey, Decision> = states
            .iter()
            .map(|state| {
                (
                    &state.key,
                    Decision {
                        rating: state.rating,
                        tagged: state.tagged,
                        updated_at: u64::try_from(state.updated_at).unwrap_or(0),
                    },
                )
            })
            .collect();
        let photos = targets
            .iter()
            .map(|key| (key.clone(), decisions.get(key).copied()))
            .collect();
        let listed = {
            let provider = self.read_only_provider()?;
            list_root(&provider, cancellation)?
        };
        let folder = self.folder().to_owned();
        for (name, _) in &listed {
            if remove_staged
                && is_staged_sidecar_name(name)
                && fs::symlink_metadata(folder.join(name)).is_ok_and(|meta| meta.is_file())
            {
                fs::remove_file(folder.join(name)).map_err(FolderSessionError::StateIo)?;
            }
        }
        let primaries = primary_stems(listed.iter().map(|(name, _)| name.as_str()));
        let folded = folded_names(listed.into_iter().map(|(name, _)| name));
        Ok(Scope {
            photos,
            primaries,
            folded,
        })
    }

    /// Writes each target's current star rating (0-5, including 0), keep flag and TurboCull
    /// update marker to its `<stem>.xmp` sidecar, creating it when absent. Photos with an
    /// ambiguous, malformed or changed sidecar are reported and left untouched; nothing else in
    /// a sidecar changes, and a `xmp:Pick` value TurboCull cannot represent (`-1`, rejected) is
    /// left as it is rather than overwritten.
    pub fn export_ratings_to_xmp(
        &mut self,
        targets: &[PhotoRecordKey],
        writes_allowed: bool,
        cancellation: &CancellationToken,
        mut on_progress: impl FnMut(XmpProgress),
    ) -> Result<XmpExportReport, FolderSessionError> {
        if !writes_allowed {
            return Err(FolderSessionError::ReadOnlySource);
        }
        let scope = self.xmp_scope(targets, true, cancellation)?;
        let folder = self.folder().to_owned();
        let id = job_id();
        let mut report = XmpExportReport::default();
        let total = scope.photos.len();
        let mut done = 0;
        for (index, (key, decision)) in scope.photos.iter().enumerate() {
            cancellation.wait_while_paused();
            if cancellation.is_cancelled() {
                report.cancelled = true;
                break;
            }
            on_progress(XmpProgress { done: index, total });
            done = index + 1;
            let photo = &key.relative_path;
            let Some(decision) = *decision else {
                report
                    .failed
                    .push((photo.clone(), "no longer a reviewable photo".into()));
                continue;
            };
            let target = match sidecar_target(photo, &scope.primaries, &scope.folded) {
                Ok(target) => target,
                Err(error) => {
                    report
                        .failed
                        .push((photo.clone(), association_text(error).into()));
                    continue;
                }
            };
            let staged = staged_sidecar_name(&id, index);
            match self.export_one(&folder, key, &target, decision, &staged, &mut report) {
                Ok(()) => {}
                Err(ExportFailure::Photo(reason)) => report.failed.push((photo.clone(), reason)),
                Err(ExportFailure::Fatal(error)) => {
                    let _ = fs::remove_file(folder.join(&staged));
                    let _ = sync_folder(&folder);
                    return Err(error);
                }
            }
            let _ = fs::remove_file(folder.join(&staged));
        }
        on_progress(XmpProgress { done, total });
        sync_folder(&folder)?;
        Ok(report)
    }

    fn export_one(
        &mut self,
        folder: &Path,
        key: &PhotoRecordKey,
        target: &SidecarTarget,
        decision: Decision,
        staged: &str,
        report: &mut XmpExportReport,
    ) -> Result<(), ExportFailure> {
        let locator = RelativeLocator::new(vec![key.relative_path.clone()])
            .map_err(|error| ExportFailure::Fatal(FolderSessionError::Provider(error)))?;
        match self.verify_photo_target(&key.metadata_hash, &locator) {
            Ok(()) => {}
            Err(FolderSessionError::Database(
                DatabaseError::FileVersionMismatch
                | DatabaseError::FileVersionUnavailable
                | DatabaseError::PhotoNotFound,
            )) => {
                return Err(ExportFailure::Photo(
                    "photo file changed since the last scan; scan again".into(),
                ));
            }
            Err(FolderSessionError::Provider(error)) if error != ProviderError::Offline => {
                return Err(ExportFailure::Photo(format!(
                    "photo file unavailable ({error})"
                )));
            }
            Err(error) => return Err(ExportFailure::Fatal(error)),
        }
        let name = target.name();
        let path = folder.join(name);
        let io_failure = |error: io::Error| ExportFailure::Photo(error.to_string());
        match target {
            SidecarTarget::New(_) => {
                let contents = new_sidecar(decision.rating, decision.tagged, decision.updated_at);
                stage(folder, staged, contents.as_bytes()).map_err(io_failure)?;
                self.verify_identity().map_err(ExportFailure::Fatal)?;
                match publish_no_replace(&folder.join(staged), folder, name) {
                    Ok(()) => {}
                    Err(FolderSessionError::Transfer(_)) => {
                        return Err(ExportFailure::Photo(
                            "a sidecar appeared while exporting; export again".into(),
                        ));
                    }
                    Err(error) => return Err(ExportFailure::Fatal(error)),
                }
                self.db_mut()
                    .and_then(|database| {
                        database
                            .record_sidecar_write(
                                name,
                                SidecarWrite::Created,
                                &content_digest(contents.as_bytes()),
                            )
                            .map_err(FolderSessionError::Database)
                    })
                    .map_err(ExportFailure::Fatal)?;
                report.created.push(name.to_owned());
            }
            SidecarTarget::Existing(_) => {
                let (bytes, permissions) = read_sidecar(&path).map_err(ExportFailure::Photo)?;
                if permissions.readonly() {
                    return Err(ExportFailure::Photo("sidecar is read-only".into()));
                }
                let text = xmp::sidecar_text(&bytes)
                    .map_err(|error| ExportFailure::Photo(xmp_error_text(&error)))?;
                // A culling action in TurboCull is the newest event, so it overwrites whatever
                // the sidecar says - including a rating and a pick flag another application
                // wrote. The only case where it must not is a database rebuild, which reads a
                // sidecar rather than writing a decision of its own.
                let updated = xmp::with_decision(
                    text,
                    decision.rating,
                    Some(decision.tagged),
                    decision.updated_at,
                )
                .map_err(|error| ExportFailure::Photo(xmp_error_text(&error)))?;
                let before = content_digest(&bytes);
                let record = self
                    .db_mut()
                    .and_then(|database| {
                        database
                            .sidecar_record(name)
                            .map_err(FolderSessionError::Database)
                    })
                    .map_err(ExportFailure::Fatal)?;
                let matched = record
                    .as_ref()
                    .is_some_and(|record| record.last_written_digest.as_deref() == Some(&before));
                if record
                    .as_ref()
                    .is_some_and(|record| record.purge_eligible && !matched)
                {
                    self.db_mut()
                        .and_then(|database| {
                            database
                                .revoke_sidecar(name)
                                .map_err(FolderSessionError::Database)
                        })
                        .map_err(ExportFailure::Fatal)?;
                    report.revoked.push(name.to_owned());
                }
                if updated == text {
                    report.unchanged.push(name.to_owned());
                    return Ok(());
                }
                stage(folder, staged, updated.as_bytes()).map_err(io_failure)?;
                fs::set_permissions(folder.join(staged), permissions).map_err(io_failure)?;
                // Last check right before the atomic replace; another app is not locked out.
                let (current, _) = read_sidecar(&path).map_err(ExportFailure::Photo)?;
                if content_digest(&current) != before {
                    return Err(ExportFailure::Photo(
                        "sidecar changed while exporting; export again".into(),
                    ));
                }
                self.verify_identity().map_err(ExportFailure::Fatal)?;
                fs::rename(folder.join(staged), &path).map_err(io_failure)?;
                self.db_mut()
                    .and_then(|database| {
                        database
                            .record_sidecar_write(
                                name,
                                SidecarWrite::Updated { matched },
                                &content_digest(updated.as_bytes()),
                            )
                            .map_err(FolderSessionError::Database)
                    })
                    .map_err(ExportFailure::Fatal)?;
                report.updated.push(name.to_owned());
            }
        }
        Ok(())
    }
}

enum ExportFailure {
    /// This photo's sidecar was left as it was.
    Photo(String),
    /// The folder, lock or database failed: stop the job.
    Fatal(FolderSessionError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sidecar_over_the_old_4_mib_cap_is_read_whole() {
        let folder = std::env::temp_dir().join(format!("turbocull-xmp-big-{}", job_id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("A.xmp");
        let contents = vec![b'x'; 5 * 1024 * 1024];
        fs::write(&path, &contents).unwrap();
        assert_eq!(read_sidecar(&path).unwrap().0, contents);
        assert!(read_sidecar(&folder).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
