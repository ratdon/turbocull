use super::*;
use std::time::Duration;

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-settings-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn settings(&self) -> PathBuf {
        self.0.join("settings.json")
    }

    fn problems(&self) -> PathBuf {
        self.0.join("problems.log")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn missing_settings_default_then_save_and_reopen() {
    let directory = TestDirectory::new();
    let path = directory.settings();
    let mut settings = load_settings(&path).unwrap();
    assert_eq!(settings, Settings::default());
    settings.auto_advance = true;
    save_settings(&path, &settings).unwrap();
    assert_eq!(load_settings(&path).unwrap(), settings);
    settings.reset();
    save_settings(&path, &settings).unwrap();
    assert_eq!(load_settings(&path).unwrap(), Settings::default());
}

#[test]
fn the_failure_log_appends_lines_and_starts_fresh_at_its_cap() {
    let directory = TestDirectory::new();
    let path = directory.problems();
    // The log lives beside the settings, so a user can attach it to a report.
    assert_eq!(
        default_problem_log_path().map(|path| path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()),
        Some("problems.log".to_string())
    );
    append_problem_line(&path, "first line").unwrap();
    append_problem_line(&path, "second line").unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "first line\nsecond line\n",
        "each failure is appended in order"
    );
    // A log at its cap is replaced rather than grown, so the newest failures are kept.
    fs::write(&path, "x".repeat(PROBLEM_LOG_MAX_BYTES as usize + 1)).unwrap();
    append_problem_line(&path, "after the cap").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "after the cap\n");
}

#[test]
fn a_background_read_waits_for_a_foreground_read_on_the_same_folder_device() {
    use turbocull_core::jobs::FOREGROUND_POLL;

    let directory = TestDirectory::new();
    fs::write(directory.0.join("photo.arw"), vec![7u8; 64 * 1024]).unwrap();
    let lock = std::sync::Arc::new(
        folder_lock::try_lock_folder(&directory.0, &directory.0.join("local")).unwrap(),
    );
    let locator = RelativeLocator::new(vec!["photo.arw".to_string()]).unwrap();

    fn open(
        lock: &std::sync::Arc<folder_lock::FolderLock>,
        locator: &RelativeLocator,
        class: ReadClass,
    ) -> Box<dyn turbocull_core::filesystem::ReadStream> {
        let provider = native_provider::NativeProvider::with_class(lock, class);
        let reference = provider
            .resolve_file(&provider.root(), locator, &CancellationToken::default())
            .unwrap();
        provider
            .open_read(&reference, &CancellationToken::default())
            .unwrap()
    }

    // Nothing in flight: a background read goes straight through.
    let mut background = open(&lock, &locator, ReadClass::Background);
    let started = std::time::Instant::now();
    assert!(
        background
            .read_chunk(&mut [0; 8192], &CancellationToken::default())
            .unwrap()
            > 0
    );
    assert!(started.elapsed() < FOREGROUND_POLL);

    // A foreground read in flight holds the device: the next background read waits for it.
    let reading = lock.reads().foreground_read();
    let (thread_lock, thread_locator) = (std::sync::Arc::clone(&lock), locator.clone());
    let reader = std::thread::spawn(move || {
        let mut background = open(&thread_lock, &thread_locator, ReadClass::Background);
        let started = std::time::Instant::now();
        let count = background
            .read_chunk(&mut [0; 8192], &CancellationToken::default())
            .unwrap();
        (count, started.elapsed())
    });
    std::thread::sleep(Duration::from_millis(60));
    drop(reading);
    let (count, waited) = reader.join().unwrap();
    assert!(count > 0);
    assert!(waited >= Duration::from_millis(50), "{waited:?}");

    // The visible photo's own read is not throttled by a background one, and the folder's
    // read count is back to nothing once every read has finished.
    let background = lock.reads().background_read();
    let mut foreground = open(&lock, &locator, ReadClass::Foreground);
    let started = std::time::Instant::now();
    assert!(
        foreground
            .read_chunk(&mut [0; 8192], &CancellationToken::default())
            .unwrap()
            > 0
    );
    assert!(started.elapsed() < FOREGROUND_POLL);
    assert_eq!(lock.reads().reading(), 0);
    drop(background);
}

#[test]
fn invalid_or_corrupt_settings_do_not_replace_a_valid_file() {
    let directory = TestDirectory::new();
    let path = directory.settings();
    save_settings(&path, &Settings::default()).unwrap();
    let original = fs::read(&path).unwrap();
    let invalid = Settings {
        thumbnail_memory_bytes: u64::MAX,
        ..Default::default()
    };
    assert!(matches!(
        save_settings(&path, &invalid),
        Err(SettingsStoreError::Settings(SettingsError::InvalidValue(_)))
    ));
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::write(&path, b"not json").unwrap();
    assert!(matches!(
        load_settings(&path),
        Err(SettingsStoreError::Settings(SettingsError::Json(_)))
    ));
}

#[test]
fn explicit_custom_load_reports_missing_file_and_does_not_change_default() {
    let directory = TestDirectory::new();
    let default_path = directory.settings();
    let custom_path = directory.0.join("custom.json");
    let settings = Settings {
        auto_advance: true,
        ..Default::default()
    };
    save_settings(&default_path, &Settings::default()).unwrap();
    save_settings(&custom_path, &settings).unwrap();

    assert_eq!(load_settings_file(&custom_path).unwrap(), settings);
    assert_eq!(load_settings(&default_path).unwrap(), Settings::default());
    fs::remove_file(&custom_path).unwrap();
    assert!(matches!(
        load_settings_file(&custom_path),
        Err(SettingsStoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound
    ));
    assert_eq!(load_settings(&default_path).unwrap(), Settings::default());
}

#[test]
fn default_locks_live_outside_the_settings_file_and_photo_folder() {
    let locks = default_lock_directory().unwrap();
    assert!(locks.is_absolute());
    assert!(locks.ends_with("TurboCull/locks"));
    assert_ne!(locks, default_settings_path().unwrap().parent().unwrap());
}
