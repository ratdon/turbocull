//! Preview reader, settings storage, and the default per-user paths.

use turbocull_core::filesystem::FileRef;

use super::*;

impl PreviewReader {
    /// The same reader with its reads classified for the lane about to use it, so only the
    /// foreground lane holds the device while it reads (design Section 2.1).
    pub fn with_reads(&self, class: ReadClass) -> Self {
        Self {
            lock: Arc::clone(&self.lock),
            class,
        }
    }

    /// This folder session's device reads, so a job on it waits for foreground reads too.
    pub fn reads(&self) -> ReadThrottle {
        self.lock.reads()
    }

    pub(crate) fn verify_version(
        &self,
        photo: &ReviewablePhoto,
        cancellation: &CancellationToken,
    ) -> Result<(), FolderSessionError> {
        self.lock
            .verify_identity()
            .map_err(FolderSessionError::Lock)?;
        let provider = native_provider::NativeProvider::with_class(&self.lock, self.class);
        let locator = RelativeLocator::new(vec![photo.relative_path.clone()])
            .map_err(FolderSessionError::Provider)?;
        let file = provider
            .resolve_file(&provider.root(), &locator, cancellation)
            .map_err(FolderSessionError::Provider)?;
        Self::check_version(&provider, &file, photo, cancellation)
    }

    fn check_version(
        provider: &dyn FileSystemProvider,
        file: &FileRef,
        photo: &ReviewablePhoto,
        cancellation: &CancellationToken,
    ) -> Result<(), FolderSessionError> {
        let metadata = provider
            .metadata(file, cancellation)
            .map_err(FolderSessionError::Provider)?;
        if metadata.version.as_deref() != Some(photo.file_version.as_slice()) {
            return Err(FolderSessionError::Database(
                DatabaseError::FileVersionMismatch,
            ));
        }
        Ok(())
    }

    pub fn load(
        &self,
        photo: &ReviewablePhoto,
        purpose: PreviewPurpose,
        cancellation: &CancellationToken,
    ) -> Result<EmbeddedPreview, FolderSessionError> {
        self.load_with_metadata(photo, purpose, cancellation, None)
            .map(|(preview, _)| preview)
    }

    pub fn load_with_metadata(
        &self,
        photo: &ReviewablePhoto,
        purpose: PreviewPurpose,
        cancellation: &CancellationToken,
        heif_prefetch_bytes: Option<u64>,
    ) -> Result<(EmbeddedPreview, CameraMetadata), FolderSessionError> {
        self.lock
            .verify_identity()
            .map_err(FolderSessionError::Lock)?;
        let locator = RelativeLocator::new(vec![photo.relative_path.clone()])
            .map_err(FolderSessionError::Provider)?;
        let Some(format) = root_photo_format(&photo.relative_path) else {
            return Err(FolderSessionError::Provider(ProviderError::Unsupported(
                "only root RAW, JPEG and HEIF files have preview support",
            )));
        };
        let provider = native_provider::NativeProvider::with_class(&self.lock, self.class);
        let file = provider
            .resolve_file(&provider.root(), &locator, cancellation)
            .map_err(FolderSessionError::Provider)?;
        Self::check_version(&provider, &file, photo, cancellation)?;
        let limits = crate::decode_memory::limits();
        let verify = |metadata: &CameraMetadata| {
            if metadata_hash(&locator, metadata).as_deref() == Some(&photo.metadata_hash) {
                Ok(())
            } else {
                Err(FolderSessionError::Database(
                    DatabaseError::PhotoEvidenceMismatch,
                ))
            }
        };
        let metadata = if format == PhotoFormat::Jpeg {
            None
        } else {
            let metadata = read_photo_metadata(&provider, &file, format, cancellation)
                .map_err(metadata_error)?;
            verify(&metadata)?;
            Some(metadata)
        };
        let preview = match format {
            PhotoFormat::Raw => {
                extract_embedded_jpeg_for(&provider, &file, purpose, limits, cancellation)
            }
            PhotoFormat::Jpeg => read_source_jpeg(&provider, &file, limits, cancellation)
                .map(|source| source.preview),
            PhotoFormat::Heif => crate::heif_decoder::load_preview(
                &provider,
                &file,
                limits,
                cancellation,
                heif_prefetch_bytes,
            ),
        }
        .map_err(FolderSessionError::Preview)?;
        let metadata = match metadata {
            Some(metadata) => metadata,
            None => {
                // Discovery also treats malformed JPEG EXIF as unknown camera fields.
                let metadata = turbocull_core::discovery::jpeg_camera_metadata(&preview.jpeg)
                    .unwrap_or_default();
                verify(&metadata)?;
                metadata
            }
        };
        Self::check_version(&provider, &file, photo, cancellation)?;
        self.lock
            .verify_identity()
            .map_err(FolderSessionError::Lock)?;
        Ok((preview, metadata))
    }
}

/// Loads the settings file the app starts with. A missing file gives defaults.
pub fn load_settings(path: &Path) -> Result<Settings, SettingsStoreError> {
    let loaded = load_settings_with_report(path)?;
    if let Some((missing, existing)) = loaded.shortcut_conflicts.first() {
        return Err(SettingsStoreError::Settings(
            SettingsError::ShortcutConflict(*missing, *existing),
        ));
    }
    Ok(loaded.settings)
}

pub fn load_settings_with_report(
    path: &Path,
) -> Result<turbocull_core::settings::SettingsLoad, SettingsStoreError> {
    match load_settings_file_with_report(path) {
        Err(SettingsStoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            Ok(turbocull_core::settings::SettingsLoad {
                settings: Settings::default(),
                shortcut_conflicts: Vec::new(),
            })
        }
        result => result,
    }
}

pub fn load_settings_file(path: &Path) -> Result<Settings, SettingsStoreError> {
    let loaded = load_settings_file_with_report(path)?;
    if let Some((missing, existing)) = loaded.shortcut_conflicts.first() {
        return Err(SettingsStoreError::Settings(
            SettingsError::ShortcutConflict(*missing, *existing),
        ));
    }
    Ok(loaded.settings)
}

pub fn load_settings_file_with_report(
    path: &Path,
) -> Result<turbocull_core::settings::SettingsLoad, SettingsStoreError> {
    let file = File::open(path).map_err(SettingsStoreError::Io)?;
    let mut bytes = Vec::new();
    file.take((MAX_DOCUMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(SettingsStoreError::Io)?;
    Settings::from_json_with_report(&bytes).map_err(SettingsStoreError::Settings)
}

pub fn save_settings(path: &Path, settings: &Settings) -> Result<(), SettingsStoreError> {
    let bytes = settings.to_json().map_err(SettingsStoreError::Settings)?;
    write_replacing(path, &bytes)
}

/// The shared recent-paths list; a missing file is an empty list.
pub fn load_recent_paths(path: &Path) -> io::Result<RecentPaths> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(RecentPaths::default()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_RECENT_DOCUMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    RecentPaths::from_json(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))
}

pub fn save_recent_paths(path: &Path, recent: &RecentPaths) -> io::Result<()> {
    write_replacing(path, &recent.to_json()).map_err(|error| match error {
        SettingsStoreError::Io(error) => error,
        error => io::Error::other(format!("{error:?}")),
    })
}

/// The shared recent name templates; a missing file is an empty list.
pub fn load_recent_templates(path: &Path) -> io::Result<RecentTemplates> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(RecentTemplates::default());
        }
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_RECENT_TEMPLATES_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    RecentTemplates::from_json(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))
}

pub fn save_recent_templates(path: &Path, recent: &RecentTemplates) -> io::Result<()> {
    write_replacing(path, &recent.to_json()).map_err(|error| match error {
        SettingsStoreError::Io(error) => error,
        error => io::Error::other(format!("{error:?}")),
    })
}

/// The last used filter and sort order; a missing file is the default view.
pub fn load_last_view(path: &Path) -> io::Result<LastView> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(LastView::default()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_LAST_VIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    LastView::from_json(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))
}

pub fn save_last_view(path: &Path, view: &LastView) -> io::Result<()> {
    write_replacing(path, &view.to_json()).map_err(|error| match error {
        SettingsStoreError::Io(error) => error,
        error => io::Error::other(format!("{error:?}")),
    })
}

/// Writes `bytes` to a new temporary file beside `path`, flushes it, then renames it over
/// `path`, so a crash leaves the old or the new file, never a partial one.
fn write_replacing(path: &Path, bytes: &[u8]) -> Result<(), SettingsStoreError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(SettingsStoreError::InvalidPath)?;
    let name = path.file_name().ok_or(SettingsStoreError::InvalidPath)?;
    fs::create_dir_all(parent).map_err(SettingsStoreError::Io)?;
    let temporary = parent.join(format!(
        ".{}-{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(SettingsStoreError::Io)
}

pub fn default_settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let directory = std::env::var_os("HOME")
        .map(PathBuf::from)?
        .join("Library/Application Support/TurboCull");
    #[cfg(target_os = "windows")]
    let directory = std::env::var_os("APPDATA")
        .map(PathBuf::from)?
        .join("TurboCull");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let directory = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| Path::new(path).is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config").into()))
        .map(PathBuf::from)?
        .join("TurboCull");
    directory
        .is_absolute()
        .then(|| directory.join("settings.json"))
}

/// Where the failure log is written, beside the settings file (design Section 5.6: nothing
/// fails silently, and the log survives a restart).
pub fn default_problem_log_path() -> Option<PathBuf> {
    default_settings_path().map(|path| path.with_file_name("problems.log"))
}

/// The recent-paths list shared by every path field, beside the settings file.
pub fn default_recent_paths_path() -> Option<PathBuf> {
    default_settings_path().map(|path| path.with_file_name("recent-paths.json"))
}

/// The recent name templates shared by the copy, move, rename and conversion dialogs.
pub fn default_recent_templates_path() -> Option<PathBuf> {
    default_settings_path().map(|path| path.with_file_name("recent-templates.json"))
}

/// The last used filter and sort order, beside the settings file.
pub fn default_last_view_path() -> Option<PathBuf> {
    default_settings_path().map(|path| path.with_file_name("last-view.json"))
}

/// Largest failure log kept on disk. A run that fails constantly must not fill the disk, and
/// the in-app log stays bounded at [`ProblemLog::CAPACITY`] entries regardless.
pub const PROBLEM_LOG_MAX_BYTES: u64 = 512 * 1024;

/// Appends one line to the failure log, starting a fresh file when it has reached the cap.
/// Returns whether the line was written; the caller records that as a problem itself, so a log
/// that cannot be written is visible rather than silent.
pub fn append_problem_line(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;

    if fs::metadata(path).is_ok_and(|meta| meta.len() >= PROBLEM_LOG_MAX_BYTES) {
        // Truncate first: the newest failures are the ones worth keeping.
        fs::write(path, b"")?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")
}

/// The app-wide plain-job journal (design ARC-35), in the application-data directory beside
/// the folder locks.
pub fn default_plain_journal_path() -> Option<PathBuf> {
    default_lock_directory()?
        .parent()
        .map(|folder| folder.join("plain-jobs.sqlite"))
}

pub fn default_lock_directory() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let directory = std::env::var_os("HOME")
        .map(PathBuf::from)?
        .join("Library/Application Support/TurboCull");
    #[cfg(target_os = "windows")]
    let directory = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)?
        .join("TurboCull");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let directory = std::env::var_os("XDG_STATE_HOME")
        .filter(|path| Path::new(path).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?
        .join("TurboCull");
    directory.is_absolute().then(|| directory.join("locks"))
}
