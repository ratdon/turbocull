//! The root scan (design Section 8.2). Pass 1 confirms stored photos whose file version is
//! unchanged, with no photo bytes read; photos matching the window's filter come first. Pass 2
//! lists the folder and reads new and changed files. Confirmed photos are handed to the window
//! in batches, so it can list them while the scan runs ("Listing during a scan").

use std::collections::HashSet;
use std::time::{Duration, Instant};

use turbocull_core::db::{DatabaseError, ObservationOutcome, PhotoObservation, UnidentifiedReason};
use turbocull_core::discovery::{CameraMetadata, DiscoveryError, FolderScan, PhotoFormat};
use turbocull_core::filesystem::{
    EntryRef, FileSystemProvider, FolderRef, ProviderError, RelativeLocator,
};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::review::PhotoFilter;
use turbocull_core::transfer::fold_name;

use super::{DiscoveryProgress, FolderSession, FolderSessionError, native_provider};

/// Confirmed photos are handed over at most this often, so the window lists them in steps
/// instead of after every file.
pub const LISTING_INTERVAL: Duration = Duration::from_millis(500);

/// Stored records read per pass 1 query.
const PASS_ONE_PAGE: usize = 256;

/// Most pass 2 observations written in one transaction. One commit per photo cost about
/// 4 ms each on an SSD with full durability (TASK_136, 2026-11-30).
const OBSERVE_BATCH: usize = 64;

/// What the first listing found: case-folded RAW stems, so a same-stem JPEG or HEIF is known to
/// be a companion wherever it appears, and the number of photo files that are not companions.
struct RootListing {
    raw_stems: HashSet<String>,
    photos: usize,
}

fn list_root(
    provider: &native_provider::NativeProvider<'_>,
    root: &FolderRef,
    cancellation: &CancellationToken,
) -> Result<RootListing, FolderSessionError> {
    let mut scan = FolderScan::new(provider, root);
    let mut raw_stems = HashSet::new();
    let mut raws = 0;
    let mut rendered_stems = Vec::new();
    loop {
        let page = scan
            .next_page(cancellation)
            .map_err(FolderSessionError::Provider)?;
        for entry in page.entries {
            if let (EntryRef::File(_), Some((format, extension))) =
                (&entry.reference, PhotoFormat::of(&entry.display_name))
            {
                let name = &entry.display_name;
                let stem = fold_name(&name[..name.len() - extension]);
                if format.is_rendered() {
                    rendered_stems.push(stem);
                } else {
                    raws += 1;
                    raw_stems.insert(stem);
                }
            }
        }
        if page.complete {
            let companions = rendered_stems
                .iter()
                .filter(|stem| raw_stems.contains(*stem))
                .count();
            return Ok(RootListing {
                photos: raws + rendered_stems.len() - companions,
                raw_stems,
            });
        }
    }
}

/// What the scan reports: progress, and confirmed root photos waiting to be handed to the
/// window.
struct Listed<F: FnMut(Vec<String>), P: FnMut(DiscoveryProgress)> {
    waiting: Vec<String>,
    last: Instant,
    send: F,
    on_page: P,
}

impl<F: FnMut(Vec<String>), P: FnMut(DiscoveryProgress)> Listed<F, P> {
    fn push(&mut self, path: String) {
        self.waiting.push(path);
    }

    /// Hands the waiting photos over when the interval has passed, or `now`. Returns true
    /// when it did.
    fn flush(&mut self, now: bool) -> bool {
        if !self.waiting.is_empty() && (now || self.last.elapsed() >= LISTING_INTERVAL) {
            (self.send)(std::mem::take(&mut self.waiting));
            self.last = Instant::now();
            return true;
        }
        false
    }
}

impl FolderSession {
    /// Before a scan starts on a job session: this session lists nothing until
    /// [`Self::list_scanned_photos`] names the photos the scan confirmed.
    pub fn begin_scan_listing(&mut self) -> Result<(), FolderSessionError> {
        self.db_mut()?
            .begin_scan_listing()
            .map_err(FolderSessionError::Database)?;
        if let Some(worker) = self.pages.get_mut() {
            worker.begin_scan_listing();
        }
        Ok(())
    }

    pub fn list_scanned_photos(&mut self, paths: &[String]) -> Result<(), FolderSessionError> {
        self.db_mut()?
            .list_scanned_photos(paths)
            .map_err(FolderSessionError::Database)?;
        if let Some(worker) = self.pages.get_mut() {
            worker.list_scanned(paths);
        }
        Ok(())
    }

    /// After a complete scan: every reviewable photo is listed again.
    pub fn end_scan_listing(&mut self) -> Result<(), FolderSessionError> {
        self.db_mut()?
            .end_scan_listing()
            .map_err(FolderSessionError::Database)?;
        if let Some(worker) = self.pages.get_mut() {
            worker.end_scan_listing();
        }
        Ok(())
    }

    /// True while an unfinished scan limits this session's listing.
    pub fn scan_listing_limited(&self) -> bool {
        self.database
            .borrow()
            .as_ref()
            .is_some_and(|database| database.scan_listing_limited().unwrap_or(true))
    }

    pub fn discover_root_arws(
        &mut self,
        cancellation: &CancellationToken,
        on_page: impl FnMut(DiscoveryProgress),
    ) -> Result<DiscoveryProgress, FolderSessionError> {
        self.discover_root_photos(cancellation, None, on_page, |_| {})
    }

    /// Scans the root photos. `on_listed` receives the relative paths of confirmed photos in
    /// batches ([`LISTING_INTERVAL`]); `first` puts stored photos matching it first in pass 1.
    pub fn discover_root_photos(
        &mut self,
        cancellation: &CancellationToken,
        first: Option<&PhotoFilter>,
        on_page: impl FnMut(DiscoveryProgress),
        on_listed: impl FnMut(Vec<String>),
    ) -> Result<DiscoveryProgress, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        let interrupted = self.incomplete_operations()?;
        if interrupted != 0 {
            return Err(FolderSessionError::InterruptedOperations(interrupted));
        }
        let lock = std::sync::Arc::clone(&self.lock);
        let provider = native_provider::NativeProvider::new(&lock);
        let root = provider.root();
        let listing = list_root(&provider, &root, cancellation)?;
        let mut progress = DiscoveryProgress {
            photos: listing.photos,
            ..DiscoveryProgress::default()
        };
        let mut listed = Listed {
            waiting: Vec::new(),
            last: Instant::now(),
            send: on_listed,
            on_page,
        };
        (listed.on_page)(progress);
        let confirmed = self.confirm_unchanged(
            &provider,
            &listing.raw_stems,
            first,
            cancellation,
            &mut progress,
            &mut listed,
        )?;
        listed.flush(true);
        (listed.on_page)(progress);
        let mut scan = FolderScan::new(&provider, &root);
        let mut pending = Vec::new();
        loop {
            let page = scan
                .next_page(cancellation)
                .map_err(FolderSessionError::Provider)?;
            progress.entries += page.entries.len();
            for entry in page.entries {
                let EntryRef::File(file) = entry.reference else {
                    progress.skipped += 1;
                    continue;
                };
                // `of` also rejects macOS "._name" AppleDouble files on FAT/exFAT cards.
                let Some((format, extension)) = PhotoFormat::of(&entry.display_name) else {
                    progress.skipped += 1;
                    continue;
                };
                let name = &entry.display_name;
                if format.is_rendered()
                    && listing
                        .raw_stems
                        .contains(&fold_name(&name[..name.len() - extension]))
                {
                    // A RAW's companion JPEG or HEIF. A record from before the RAW appeared
                    // keeps its decisions but stops being reviewable until the RAW is gone.
                    if self
                        .db()?
                        .has_photo_at(&entry.locator)
                        .map_err(FolderSessionError::Database)?
                    {
                        let file_metadata = provider
                            .metadata(&file, cancellation)
                            .map_err(FolderSessionError::Provider)?;
                        self.verify_identity()?;
                        self.db_mut()?
                            .note_unidentified_photo_versioned(
                                &entry.locator,
                                UnidentifiedReason::Unknown,
                                file_metadata.size_bytes,
                                file_metadata.version.as_deref(),
                            )
                            .map_err(FolderSessionError::Database)?;
                        progress.unknown += 1;
                    } else {
                        progress.skipped += 1;
                    }
                    continue;
                }
                let path = entry.locator.segments().join("/");
                if confirmed.contains(&path) {
                    continue;
                }
                progress.checked += 1;
                let listed_metadata = provider
                    .metadata(&file, cancellation)
                    .map_err(FolderSessionError::Provider)?;
                if let Some(version) = listed_metadata
                    .version
                    .as_deref()
                    .filter(|version| native_provider::version_proves_unchanged(version))
                {
                    self.verify_identity()?;
                    if let Some((_, name_keyed)) = self
                        .db_mut()?
                        .observe_unchanged_photo(
                            &entry.locator,
                            listed_metadata.size_bytes,
                            version,
                        )
                        .map_err(FolderSessionError::Database)?
                    {
                        progress.existing += 1;
                        progress.unchanged += 1;
                        progress.name_keyed += usize::from(name_keyed);
                        listed.push(path);
                        listed.flush(false);
                        continue;
                    }
                }
                let metadata = match turbocull_core::discovery::try_read_photo_metadata(
                    &provider,
                    &file,
                    format,
                    cancellation,
                ) {
                    Ok(metadata) => metadata,
                    Err(DiscoveryError::Provider(error)) => {
                        return Err(FolderSessionError::Provider(error));
                    }
                    // Unreadable metadata: the photo is still listed under a name key
                    // (owner decision 2026-11-18) and counted as invalid.
                    Err(DiscoveryError::Metadata(_)) => {
                        progress.invalid += 1;
                        CameraMetadata::default()
                    }
                };
                if metadata.is_name_keyed() {
                    progress.name_keyed += 1;
                }
                let file_metadata = provider
                    .metadata(&file, cancellation)
                    .map_err(FolderSessionError::Provider)?;
                pending.push(PhotoObservation {
                    locator: entry.locator,
                    metadata,
                    size_bytes: file_metadata.size_bytes,
                    version: file_metadata.version,
                });
                if pending.len() >= OBSERVE_BATCH || listed.last.elapsed() >= LISTING_INTERVAL {
                    self.observe_batch(&mut pending, &mut progress, &mut listed)?;
                    listed.flush(false);
                }
            }
            self.observe_batch(&mut pending, &mut progress, &mut listed)?;
            self.verify_identity()?;
            if cancellation.is_cancelled() {
                return Err(FolderSessionError::Provider(ProviderError::Cancelled));
            }
            if page.complete {
                listed.flush(true);
                progress.missing = self
                    .db_mut()?
                    .reconcile_missing_root_arws(
                        cancellation,
                        |locator| provider.file_present(locator, cancellation),
                        || provider.stable_folder_id(&root, cancellation).map(|_| ()),
                    )
                    .map_err(|error| match error {
                        DatabaseError::Provider(error) => FolderSessionError::Provider(error),
                        error => FolderSessionError::Database(error),
                    })?;
                self.verify_identity()?;
            }
            progress.complete = page.complete;
            (listed.on_page)(progress);
            if progress.complete {
                return Ok(progress);
            }
        }
    }

    /// Writes the pass 2 observations read so far in one transaction (one identity check, one
    /// commit) and queues the confirmed photos for the window, so only committed photos are
    /// listed.
    fn observe_batch<F: FnMut(Vec<String>), P: FnMut(DiscoveryProgress)>(
        &mut self,
        pending: &mut Vec<PhotoObservation>,
        progress: &mut DiscoveryProgress,
        listed: &mut Listed<F, P>,
    ) -> Result<(), FolderSessionError> {
        if pending.is_empty() {
            return Ok(());
        }
        self.verify_identity()?;
        let outcomes = self
            .db_mut()?
            .observe_photos_versioned(pending)
            .map_err(FolderSessionError::Database)?;
        for (observation, outcome) in pending.drain(..).zip(outcomes) {
            match outcome {
                ObservationOutcome::Inserted { .. } => progress.inserted += 1,
                ObservationOutcome::Existing { .. } => progress.existing += 1,
                ObservationOutcome::ConflictingPath => {
                    progress.conflicts += 1;
                    continue;
                }
                ObservationOutcome::InsufficientMetadata => {
                    progress.unknown += 1;
                    continue;
                }
            }
            listed.push(observation.locator.segments().join("/"));
        }
        Ok(())
    }

    /// Pass 1: stored root photos (those matching `first`, then the rest) whose file version
    /// proves them unchanged are confirmed under their stored key. Returns their paths; any
    /// other record is left to pass 2, which reads the file as before.
    fn confirm_unchanged<F: FnMut(Vec<String>), P: FnMut(DiscoveryProgress)>(
        &mut self,
        provider: &native_provider::NativeProvider<'_>,
        raw_stems: &HashSet<String>,
        first: Option<&PhotoFilter>,
        cancellation: &CancellationToken,
        progress: &mut DiscoveryProgress,
        listed: &mut Listed<F, P>,
    ) -> Result<HashSet<String>, FolderSessionError> {
        let root = provider.root();
        let mut confirmed = HashSet::new();
        let passes = match first {
            Some(filter) => vec![Some(filter), None],
            None => vec![None],
        };
        for filter in passes {
            let mut after: Option<String> = None;
            loop {
                let page = self
                    .db()?
                    .stored_root_photos_page(filter, after.as_deref(), PASS_ONE_PAGE)
                    .map_err(FolderSessionError::Database)?;
                let Some(last) = page.last() else {
                    break;
                };
                after = Some(last.clone());
                for path in page {
                    if cancellation.is_cancelled() {
                        return Err(FolderSessionError::Provider(ProviderError::Cancelled));
                    }
                    if confirmed.contains(&path) {
                        continue;
                    }
                    let Some((format, extension)) = PhotoFormat::of(&path) else {
                        continue;
                    };
                    if format.is_rendered()
                        && raw_stems.contains(&fold_name(&path[..path.len() - extension]))
                    {
                        continue;
                    }
                    let Ok(locator) = RelativeLocator::new(vec![path.clone()]) else {
                        continue;
                    };
                    // A file that cannot be resolved here (gone, a link, renamed) is left to
                    // the listing in pass 2 and the missing-file check.
                    let listed_metadata = match provider
                        .resolve_file(&root, &locator, cancellation)
                        .and_then(|file| provider.metadata(&file, cancellation))
                    {
                        Ok(metadata) => metadata,
                        Err(ProviderError::Cancelled) => {
                            return Err(FolderSessionError::Provider(ProviderError::Cancelled));
                        }
                        Err(_) => continue,
                    };
                    let Some(version) = listed_metadata
                        .version
                        .as_deref()
                        .filter(|version| native_provider::version_proves_unchanged(version))
                    else {
                        continue;
                    };
                    self.verify_identity()?;
                    if let Some((_, name_keyed)) = self
                        .db_mut()?
                        .observe_unchanged_photo(&locator, listed_metadata.size_bytes, version)
                        .map_err(FolderSessionError::Database)?
                    {
                        progress.checked += 1;
                        progress.existing += 1;
                        progress.unchanged += 1;
                        progress.name_keyed += usize::from(name_keyed);
                        confirmed.insert(path.clone());
                        listed.push(path);
                        if listed.flush(false) {
                            (listed.on_page)(*progress);
                        }
                    }
                }
            }
        }
        Ok(confirmed)
    }
}
