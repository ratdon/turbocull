use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::settings::shortcuts::{Key, ShortcutAction, ShortcutBinding};
use turbocull_core::settings::{Settings, VERSION};
use turbocull_egui::platform::{load_settings, load_settings_file, save_settings};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "turbocull-startup-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn settings_path(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        let suffix = "Library/Application Support/TurboCull/settings.json";
        #[cfg(not(target_os = "macos"))]
        let suffix = "TurboCull/settings.json";
        self.0.join(suffix)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn start_with_config_home(directory: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_turbocull"));
    command.arg("--check-settings");
    #[cfg(target_os = "macos")]
    command.env("HOME", directory);
    #[cfg(target_os = "windows")]
    command.env("APPDATA", directory);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    command.env("XDG_CONFIG_HOME", directory);
    command.output().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn icon_export_matches_the_window_icon_without_loading_settings() {
    let directory = TestDirectory::new();
    fs::create_dir_all(directory.settings_path().parent().unwrap()).unwrap();
    fs::write(directory.settings_path(), b"invalid settings").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_turbocull"))
        .env("XDG_CONFIG_HOME", &directory.0)
        .arg("--export-icon")
        .output()
        .unwrap();
    assert!(output.status.success());
    let icon = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!((icon.width(), icon.height()), (256, 256));
    assert_eq!(icon.into_raw(), turbocull_egui::icon_art::icon_rgba(256));
}

#[test]
fn desktop_startup_reads_local_settings_without_replacing_corrupt_data() {
    let directory = TestDirectory::new();
    let missing = start_with_config_home(&directory.0);
    assert!(missing.status.success());
    assert!(!directory.settings_path().exists());

    save_settings(&directory.settings_path(), &Settings::default()).unwrap();
    assert!(start_with_config_home(&directory.0).status.success());

    fs::write(directory.settings_path(), b"invalid settings").unwrap();
    let invalid = start_with_config_home(&directory.0);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("cannot load settings"));
    assert_eq!(
        fs::read(directory.settings_path()).unwrap(),
        b"invalid settings"
    );
}

#[test]
fn desktop_startup_keeps_previous_shortcuts_and_other_settings() {
    let directory = TestDirectory::new();
    let path = directory.settings_path();
    let mut chosen = Settings {
        auto_advance: true,
        ..Settings::default()
    };
    for binding in &mut chosen.shortcuts {
        match binding.action {
            ShortcutAction::ToggleFullscreen => {
                *binding = ShortcutBinding::new(binding.action, Key::Function(11));
            }
            ShortcutAction::ScanPhotos => {
                *binding = ShortcutBinding::new(binding.action, Key::Function(5));
            }
            _ => {}
        }
    }
    save_settings(&path, &chosen).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(start_with_config_home(&directory.0).status.success());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(load_settings(&path).unwrap(), chosen);
}

#[test]
fn desktop_startup_preserves_other_settings_versions_and_keeps_invalid_files() {
    let directory = TestDirectory::new();
    let path = directory.settings_path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let chosen = Settings {
        read_only_source: true,
        auto_advance: true,
        ..Settings::default()
    };
    let mut document: serde_json::Value =
        serde_json::from_slice(&chosen.to_json().unwrap()).unwrap();
    assert_eq!(document["version"], VERSION);

    for version in [13, 1, VERSION + 1] {
        document["version"] = version.into();
        document["obsolete_option"] = true.into();
        let original = serde_json::to_vec(&document).unwrap();
        fs::write(&path, &original).unwrap();
        let started = start_with_config_home(&directory.0);
        assert!(started.status.success(), "{version}");
        assert_eq!(load_settings_file(&path).unwrap(), chosen);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    assert_eq!(load_settings(&path).unwrap(), chosen);
    save_settings(&path, &chosen).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], VERSION);
    assert!(saved.get("obsolete_option").is_none());

    document.as_object_mut().unwrap().remove("version");
    let unversioned = serde_json::to_vec(&document).unwrap();
    fs::write(&path, &unversioned).unwrap();
    assert!(!start_with_config_home(&directory.0).status.success());
    assert_eq!(fs::read(&path).unwrap(), unversioned);

    // A current-version file keeps the user's values.
    save_settings(&path, &chosen).unwrap();
    assert!(start_with_config_home(&directory.0).status.success());
    assert_eq!(load_settings(&path).unwrap(), chosen);

    // An invalid recognized value is an error and stays unchanged.
    document["version"] = VERSION.into();
    document["profiled"]["worker_count"] = 0.into();
    let invalid = serde_json::to_vec(&document).unwrap();
    fs::write(&path, &invalid).unwrap();
    let failed = start_with_config_home(&directory.0);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("cannot load settings"));
    assert_eq!(fs::read(&path).unwrap(), invalid);
}
