use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::db::{CleanupBlock, PhotoDecision};
use turbocull_core::discovery::{metadata_hash, read_tiff_metadata};
use turbocull_core::filesystem::RelativeLocator;
use turbocull_core::jobs::CancellationToken;
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::folder_lock::FolderLockError;
use turbocull_egui::platform::sessions::{delete_inactive_session, inactive_sessions};
use turbocull_egui::platform::{
    FolderSession, FolderSessionError, LocalStateAccess, SessionCleanup,
};

struct TestDirectory(PathBuf);

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-session-cleanup-{}-{}-{}",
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
    bytes.extend(b"2026:09:28 12:00:00\0");
    bytes
}

fn open(folder: &Path, locks: &Path, access: LocalStateAccess) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, access)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

fn session_files(locks: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(locks.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
}

#[test]
fn a_closed_session_is_removed_only_once_the_folder_database_holds_every_decision() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    let locks = root.0.join("app-data");

    let mut owner = open(&folder, &locks, LocalStateAccess::Open);
    let state = owner.local_state_path();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    assert_eq!(
        owner.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::Retained(CleanupBlock::NotPublished)
    );
    assert!(
        state.exists(),
        "an unpublished decision keeps the local copy"
    );

    let mut owner = open(&folder, &locks, LocalStateAccess::Open);
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let job = owner.job_session(SqliteDurability::Full).unwrap();
    assert_eq!(
        owner.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::Retained(CleanupBlock::StillOpen)
    );
    drop(job);
    assert!(state.exists());

    // Another computer publishes a newer edit: this copy no longer matches.
    let mut other = open(
        &folder,
        &root.0.join("other-app-data"),
        LocalStateAccess::Open,
    );
    other
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    other
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    drop(other);
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    // Opening merged the newer folder edit, so this copy is pending until it publishes again.
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(
        owner.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::Removed
    );
    assert!(!state.exists());
    assert!(
        session_files(&locks).is_empty(),
        "no log files are left behind"
    );

    let reopened = open(&folder, &locks, LocalStateAccess::Open);
    let photo = &reopened.reviewable_root_photos(None).unwrap()[0];
    assert_eq!((photo.rating, photo.tagged), (5, true));
    drop(reopened);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[test]
fn a_folder_database_edited_after_publication_keeps_the_local_copy() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    let locks = root.0.join("app-data");
    let mut owner = open(&folder, &locks, LocalStateAccess::Open);
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(2))
        .unwrap();
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let portable = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    portable
        .execute(
            "UPDATE photos SET rating = 1, updated_at = updated_at + 1",
            [],
        )
        .unwrap();
    drop(portable);
    assert_eq!(
        owner.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::Retained(CleanupBlock::PortableDiffers)
    );
    assert_eq!(session_files(&locks).len(), 1);
}

#[test]
fn a_cancelled_sync_publishes_nothing_and_keeps_the_edit_pending() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    let mut owner = open(&folder, &root.0.join("app-data"), LocalStateAccess::Open);
    let cancelled = CancellationToken::default();
    cancelled.cancel();

    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(2))
        .unwrap();
    assert!(matches!(
        owner.sync_now(false, &cancelled),
        Err(FolderSessionError::SyncCancelled)
    ));
    assert_eq!(
        fs::read_dir(&folder).unwrap().count(),
        1,
        "no folder database and no staged file"
    );
    assert!(owner.sync_status().unwrap().pending);

    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let published = fs::read(folder.join(".turbocull.db")).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert!(matches!(
        owner.sync_now(false, &cancelled),
        Err(FolderSessionError::SyncCancelled)
    ));
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), published);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    assert!(owner.sync_status().unwrap().pending);
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!owner.sync_status().unwrap().pending);
}

#[test]
fn only_inactive_recognised_sessions_are_listed_and_deleted_on_request() {
    let root = TestDirectory::new();
    let first = root.0.join("first");
    let second = root.0.join("second");
    let locks = root.0.join("app-data");
    let original = synthetic_arw_header();
    for folder in [&first, &second] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("photo.ARW"), &original).unwrap();
    }
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    for folder in [&first, &second] {
        let mut session = open(folder, &locks, LocalStateAccess::Open);
        session
            .edit_photo(&key, &locator, PhotoDecision::Rating(3))
            .unwrap();
    }
    let unrelated = locks.join("sessions").join("notes.sqlite");
    fs::write(&unrelated, b"not a session").unwrap();

    let listed = inactive_sessions(&locks).unwrap();
    assert_eq!(listed.len(), 2);
    assert!(
        listed.iter().all(|session| session.pending_sync
            && session.decided_photos == 1
            && session.bytes > 0)
    );

    let held = FolderSession::open_in(&first, &locks).unwrap();
    let active = held.local_state_path();
    let listed = inactive_sessions(&locks).unwrap();
    assert_eq!(listed.len(), 1, "an open folder's session is never offered");
    assert!(listed[0].folder.ends_with("second"));
    let stale = inactive_sessions(&root.0.join("elsewhere")).unwrap();
    assert!(stale.is_empty());
    drop(held);

    let all = inactive_sessions(&locks).unwrap();
    let first_listed = all
        .iter()
        .find(|session| session.state_path == active)
        .unwrap()
        .clone();
    let held = FolderSession::open_in(&first, &locks).unwrap();
    assert!(matches!(
        delete_inactive_session(&locks, &first_listed),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    drop(held);

    let mut session = open(&first, &locks, LocalStateAccess::Open);
    session
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    drop(session);
    assert!(matches!(
        delete_inactive_session(&locks, &first_listed),
        Err(FolderSessionError::RetainedSessionChanged)
    ));
    assert!(active.exists());

    for session in inactive_sessions(&locks).unwrap() {
        delete_inactive_session(&locks, &session).unwrap();
    }
    assert_eq!(session_files(&locks), std::slice::from_ref(&unrelated));
    assert_eq!(fs::read(&unrelated).unwrap(), b"not a session");
    for folder in [&first, &second] {
        assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    }
}
