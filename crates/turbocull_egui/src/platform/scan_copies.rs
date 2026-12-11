//! Consolidate renamed portable databases after a complete, writable folder scan.

use std::collections::HashSet;
use std::ffi::OsString;

use super::*;

const MAX_COPIES: usize = 128;
const MAX_MISSING: usize = 100_000;
const SIDECARS: &[&str] = &["-wal", "-shm", "-journal"];

pub struct ScanCopies {
    lock: Arc<folder_lock::FolderLock>,
    canonical_key: String,
    copies: Vec<(OsString, [u8; 32])>,
    missing: HashSet<RelativeLocator>,
    merged: usize,
    warnings: Vec<String>,
    copies_have_missing: bool,
}

impl ScanCopies {
    pub fn merged(&self) -> usize {
        self.merged
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn copies_have_missing(&self) -> bool {
        self.copies_have_missing
    }

    pub fn missing_count(&self) -> usize {
        self.missing.len()
    }

    pub fn can_delete(&self) -> bool {
        !self.copies.is_empty() && self.warnings.is_empty()
    }
}

impl FolderSession {
    pub fn merge_scan_copies(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Option<ScanCopies>, FolderSessionError> {
        self.verify_identity()?;
        if !self.is_direct() {
            return Ok(None);
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(self.folder()).map_err(FolderSessionError::StateIo)? {
            check_cancelled(cancellation)?;
            let name = entry.map_err(FolderSessionError::StateIo)?.file_name();
            if !name.to_str().is_some_and(is_copy_name) {
                continue;
            }
            if names.len() == MAX_COPIES {
                return Err(limit_error(
                    "Too many renamed databases to merge in one scan",
                ));
            }
            names.push(name);
        }
        if names.is_empty() {
            return Ok(None);
        }
        names.sort_unstable();
        let lock = Arc::clone(&self.lock);
        let provider = native_provider::NativeProvider::new(&lock);
        let mut report = ScanCopies {
            lock: Arc::clone(&lock),
            canonical_key: database_key(&self.portable_path())?,
            copies: Vec::new(),
            missing: HashSet::new(),
            merged: 0,
            warnings: Vec::new(),
            copies_have_missing: false,
        };
        let mut job = self.job_session(SqliteDurability::Full)?;
        job.db()?
            .check_renamed_portable_cleanup()
            .map_err(FolderSessionError::Database)?;
        for name in names {
            check_cancelled(cancellation)?;
            let result = (|| {
                let path = self.folder().join(&name);
                let fingerprint = self.scan_copy_fingerprint(&path)?;
                let mut found_missing = false;
                let keep = job
                    .db_mut()?
                    .merge_renamed_portable(&path, cancellation, |locator| {
                        if !root_photo_absent(&provider, locator, cancellation)? {
                            return Ok(false);
                        }
                        found_missing = true;
                        record_missing(&mut report.missing, locator)?;
                        Ok(true)
                    })
                    .map_err(FolderSessionError::Database)?;
                report.merged += 1;
                report.copies_have_missing |= found_missing;
                if self.scan_copy_fingerprint(&path)? != fingerprint {
                    return Err(FolderSessionError::PortableStateChanged);
                }
                if keep {
                    report.warnings.push(format!(
                        "{} contains recovery or XMP ownership records that were not merged.",
                        name.to_string_lossy()
                    ));
                } else {
                    report.copies.push((name.clone(), fingerprint));
                }
                Ok(())
            })();
            if let Err(error) = result {
                report.warnings.push(format!(
                    "{}: {}",
                    name.to_string_lossy(),
                    crate::summaries::folder_error(error)
                ));
            }
        }
        job.db()?
            .visit_missing_root_photos(|locator| {
                if root_photo_absent(&provider, locator, cancellation)? {
                    record_missing(&mut report.missing, locator)?;
                }
                Ok(())
            })
            .map_err(FolderSessionError::Database)?;
        check_cancelled(cancellation)?;
        self.check_scan_destination(&report)?;
        Ok(Some(report))
    }

    pub fn delete_scan_copies(
        &self,
        report: &ScanCopies,
        clean_missing: bool,
    ) -> Result<(usize, usize), FolderSessionError> {
        if !self.is_direct() {
            return Err(FolderSessionError::ReadOnlySource);
        }
        if !report.can_delete() || (report.copies_have_missing && !clean_missing) {
            return Err(FolderSessionError::PortableStateChanged);
        }
        self.check_scan_destination(report)?;
        let mut job = self.job_session(SqliteDurability::Full)?;
        job.db()?
            .check_renamed_portable_cleanup()
            .map_err(FolderSessionError::Database)?;
        if job.incomplete_operations()? != 0 {
            return Err(FolderSessionError::PortableStateChanged);
        }
        for (name, fingerprint) in &report.copies {
            if self.scan_copy_fingerprint(&self.folder().join(name))? != *fingerprint {
                return Err(FolderSessionError::PortableStateChanged);
            }
        }
        let mut removed_rows = 0;
        if clean_missing {
            let provider = native_provider::NativeProvider::new(&self.lock);
            let cancellation = CancellationToken::default();
            for locator in &report.missing {
                if !root_photo_absent(&provider, locator, &cancellation)
                    .map_err(FolderSessionError::Database)?
                {
                    return Err(FolderSessionError::PortableStateChanged);
                }
            }
            removed_rows = job
                .db_mut()?
                .remove_confirmed_missing_root_photos(report.missing.iter().filter_map(|locator| {
                    let segments = locator.segments();
                    (segments.len() == 1).then(|| &segments[0])
                }))
                .map_err(FolderSessionError::Database)?;
        }
        job.db()?
            .flush_renamed_portable_merge()
            .map_err(FolderSessionError::Database)?;
        for (name, fingerprint) in &report.copies {
            let path = self.folder().join(name);
            self.check_scan_destination(report)?;
            let key = self.check_scan_copy(&path)?;
            LocalDatabase::guard_portable_publication(&path, *fingerprint)
                .and_then(|guard| guard.release())
                .map_err(FolderSessionError::Database)?;
            if self.check_scan_copy(&path)? != key {
                return Err(FolderSessionError::PortableStateChanged);
            }
            fs::remove_file(path).map_err(FolderSessionError::StateIo)?;
        }
        self.verify_identity()?;
        Ok((report.copies.len(), removed_rows))
    }

    fn check_scan_destination(&self, report: &ScanCopies) -> Result<(), FolderSessionError> {
        self.verify_identity()?;
        if !Arc::ptr_eq(&report.lock, &self.lock)
            || database_key(&self.portable_path())? != report.canonical_key
        {
            return Err(FolderSessionError::PortableStateChanged);
        }
        Ok(())
    }

    fn scan_copy_fingerprint(&self, path: &Path) -> Result<[u8; 32], FolderSessionError> {
        let key = self.check_scan_copy(path)?;
        let fingerprint =
            LocalDatabase::portable_fingerprint(path).map_err(FolderSessionError::Database)?;
        if self.check_scan_copy(path)? != key {
            return Err(FolderSessionError::PortableStateChanged);
        }
        Ok(fingerprint)
    }

    fn check_scan_copy(&self, path: &Path) -> Result<String, FolderSessionError> {
        self.verify_identity()?;
        for suffix in SIDECARS {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(suffix);
            match fs::symlink_metadata(sidecar) {
                Ok(_) => return Err(FolderSessionError::PortableDatabaseBusy),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(FolderSessionError::StateIo(error)),
            }
        }
        database_key(path)
    }
}

fn database_key(path: &Path) -> Result<String, FolderSessionError> {
    let metadata = fs::symlink_metadata(path).map_err(FolderSessionError::StateIo)?;
    if !metadata.is_file() || native_provider::is_link(&metadata) {
        return Err(FolderSessionError::InvalidPortableStatePath);
    }
    folder_lock::folder_key(path, &metadata).map_err(FolderSessionError::Lock)
}

fn root_photo_absent(
    provider: &native_provider::NativeProvider<'_>,
    locator: &RelativeLocator,
    cancellation: &CancellationToken,
) -> Result<bool, DatabaseError> {
    let [name] = locator.segments() else {
        return Ok(false);
    };
    if cfg!(windows) && name.contains(':') {
        return Err(DatabaseError::InvalidPortableDatabase);
    }
    provider
        .file_present(locator, cancellation)
        .map(|present| !present)
        .map_err(DatabaseError::Provider)
}

fn record_missing(
    missing: &mut HashSet<RelativeLocator>,
    locator: &RelativeLocator,
) -> Result<(), DatabaseError> {
    if missing.len() == MAX_MISSING && !missing.contains(locator) {
        return Err(DatabaseError::SelectionTooLarge);
    }
    missing.insert(locator.clone());
    Ok(())
}

fn limit_error(message: &str) -> FolderSessionError {
    FolderSessionError::StateIo(io::Error::other(message))
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), FolderSessionError> {
    if cancellation.is_cancelled() {
        return Err(FolderSessionError::Provider(ProviderError::Cancelled));
    }
    Ok(())
}

fn is_copy_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name == ".turbocull.db" || SIDECARS.iter().any(|suffix| name.ends_with(suffix)) {
        return false;
    }
    if let Some(suffix) = name.strip_prefix(".turbocull.db") {
        return !suffix.starts_with("-mj")
            && !SIDECARS.iter().any(|sidecar| suffix.starts_with(sidecar));
    }
    name.strip_prefix(".turbocull")
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|rest| {
            rest.starts_with(" (") || rest.starts_with(" copy") || rest.starts_with(" - copy")
        })
}
