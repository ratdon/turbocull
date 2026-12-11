use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::db::{
    BulkEdit, BulkEditOutcome, EditOutcome, PageRequest, PhotoDecision, PhotoKey,
};
use turbocull_core::discovery::{
    CameraMetadata, FolderScan, FolderTreeScan, metadata_hash, read_tiff_metadata,
};
use turbocull_core::filesystem::{EntryRef, FileSystemProvider, ProviderError, RelativeLocator};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::review::{
    FilterCombine, PhotoFilter, PhotoOrder, PhotoRecordKey, PhotoView, RatingRange, SortDirection,
    SortField, TagFilter,
};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::{
    FolderSession, FolderSessionError, LocalStateAccess, PhotoRecoveryChoice,
    folder_lock::FolderLockError,
};
use turbocull_egui::preview_decode::decode_preview;

mod direct;
mod direct_jobs;
mod identity;
mod identity_bulk;
mod provider;
mod scan;
mod scan_copies;
mod state;
mod sync;

struct TestDirectory(PathBuf);

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-lock-process-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn synthetic_arw_header() -> Vec<u8> {
    synthetic_arw_header_at(b"2026:09:28 12:00:00\0")
}

fn synthetic_arw_header_at(capture_time: &[u8; 20]) -> Vec<u8> {
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(2u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x0110u16, 2u16, 4u32, *b"cam\0"),
        (0x8769, 4, 1, 38u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(0x9003u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(56u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(capture_time);
    bytes
}

#[test]
fn second_process_cannot_open_same_folder_and_crash_releases_session() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let independent = root.0.join("independent");
    let app_data = root.0.join("app-data");
    #[cfg(target_os = "macos")]
    let local = app_data.join("Library/Application Support/TurboCull/locks");
    #[cfg(target_os = "windows")]
    let local = app_data.join("TurboCull/locks");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let local = app_data.join("TurboCull/locks");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&independent).unwrap();
    fs::create_dir(&app_data).unwrap();
    fs::write(folder.join("original.ARW"), b"unchanged").unwrap();

    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "hold_folder_session", "--nocapture"])
        .env("TURBOCULL_TEST_FOLDER_LOCK", &folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(target_os = "macos")]
    command.env("HOME", &app_data);
    #[cfg(target_os = "windows")]
    command.env("LOCALAPPDATA", &app_data);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    command.env("XDG_STATE_HOME", &app_data);
    let mut child = command.spawn().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "lock holder exited"
        );
        if line.contains("FOLDER_LOCK_HELD") {
            break;
        }
    }

    let collided = matches!(
        FolderSession::open_in(&folder, &local),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    );
    #[cfg(unix)]
    let alias_collided = {
        let alias = root.0.join("alias");
        std::os::unix::fs::symlink(&folder, &alias).unwrap();
        matches!(
            FolderSession::open_in(&alias, &local),
            Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
        )
    };
    let independent_owner = FolderSession::open_in(&independent, &local).unwrap();
    let lock_files: Vec<_> = fs::read_dir(&local)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "lock")
        })
        .collect();
    assert_eq!(lock_files.len(), 2);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(lock_files.iter().all(|path| path.is_file()));
    assert!(collided);
    #[cfg(unix)]
    assert!(alias_collided);
    let mut owner = FolderSession::open_in(&folder, &local).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(owner.resumed_saved_state());
    assert_eq!(owner.folder(), folder.canonicalize().unwrap());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert_eq!(fs::read(folder.join("original.ARW")).unwrap(), b"unchanged");
    drop(owner);
    drop(independent_owner);
}

#[test]
fn hold_folder_session() {
    let Some(folder) = std::env::var_os("TURBOCULL_TEST_FOLDER_LOCK") else {
        return;
    };
    let mut owner = FolderSession::open(&PathBuf::from(folder)).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    println!("FOLDER_LOCK_HELD");
    std::io::stdout().flush().unwrap();
    let mut input = [0];
    // Held until killed; end-of-input only means the parent test is already finishing.
    let _ = std::io::stdin().read(&mut input);
}
