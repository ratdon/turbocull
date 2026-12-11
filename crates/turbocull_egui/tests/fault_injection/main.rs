//! Simulated crashes at every recoverable stage of rename, move and Sync Now. Each test
//! panics at a named fault point, drops the sessions as a crash would, reopens the retained
//! local state and checks that the next scan waits for recovery, that recovery completes or
//! rolls back from the journal, and that no photo bytes or decisions are lost.

use std::collections::HashMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use turbocull_core::db::DatabaseError;
use turbocull_core::db::PhotoDecision;
use turbocull_core::filesystem::RelativeLocator;
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::NameTemplate;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::settings::SqliteDurability;
use turbocull_core::transfer::{CollisionPolicy, TransferKind};
use turbocull_egui::platform::fault;
use turbocull_egui::platform::transfer::TransferOptions;
use turbocull_egui::platform::{FolderSession, FolderSessionError, LocalStateAccess};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-fault-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(path.join("source")).unwrap();
        fs::create_dir_all(path.join("destination")).unwrap();
        Self(path)
    }

    fn source(&self) -> PathBuf {
        self.0.join("source")
    }

    fn destination(&self) -> PathBuf {
        self.0.join("destination")
    }

    fn locks(&self) -> PathBuf {
        self.0.join("locks")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn arw(second: u8, padding: usize) -> Vec<u8> {
    let capture = format!("2026:09:29 12:00:{second:02}\0");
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
    bytes.extend(capture.as_bytes());
    bytes.resize(bytes.len() + padding, 0xa5);
    bytes
}

fn open(folder: &Path, locks: &Path, access: LocalStateAccess) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, access)
        .unwrap();
    session
}

fn scan(session: &mut FolderSession) -> Result<(), FolderSessionError> {
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .map(|_| ())
}

fn keys(session: &FolderSession) -> Vec<PhotoRecordKey> {
    session
        .reviewable_root_photos(None)
        .unwrap()
        .iter()
        .map(|photo| PhotoRecordKey {
            metadata_hash: photo.metadata_hash.clone(),
            relative_path: photo.relative_path.clone(),
        })
        .collect()
}

fn rate(session: &mut FolderSession, key: &PhotoRecordKey, rating: u8) {
    session
        .edit_photo(
            &key.metadata_hash,
            &RelativeLocator::new(vec![key.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(rating),
        )
        .unwrap();
}

fn decisions(session: &FolderSession) -> Vec<(String, u8)> {
    session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.rating))
        .collect()
}

fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .filter(|(name, _)| name != ".turbocull.db")
        .collect();
    files.sort();
    files
}

/// Runs `job` with `point` armed at its `hit`-th arrival and requires the simulated crash.
fn crash_at<T>(point: &'static str, hit: u32, job: impl FnOnce() -> T) {
    fault::arm(point, hit);
    let outcome = catch_unwind(AssertUnwindSafe(job));
    fault::disarm();
    assert!(outcome.is_err(), "{point} (hit {hit}) was never reached");
}

/// Reopens retained state after a crash: the scan waits for the journal, Sync Now finishes
/// it, and a second scan then sees the final files.
fn reopen_and_recover(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = open(folder, locks, LocalStateAccess::Open);
    assert_eq!(
        session.portable_merge_deferred(),
        folder.join(".turbocull.db").exists(),
        "an interrupted journal defers the folder database merge instead of refusing to open"
    );
    assert!(matches!(
        scan(&mut session),
        Err(FolderSessionError::InterruptedOperations(1))
    ));
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!session.portable_merge_deferred());
    assert_eq!(session.incomplete_operations().unwrap(), 0);
    scan(&mut session).unwrap();
    session
}

fn no_job_files(folder: &Path) {
    let leftovers: Vec<_> = files(folder)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with(".turbocull"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// Source `A.ARW` (+`A.JPG`, rated 4) and `B.ARW` (rated 2), both selected, plus `C.ARW`.
fn move_source(folder: &Path, locks: &Path) -> (FolderSession, Vec<PhotoRecordKey>) {
    fs::write(folder.join("A.ARW"), arw(1, 5_000)).unwrap();
    fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("B.ARW"), arw(2, 7_000)).unwrap();
    fs::write(folder.join("C.ARW"), arw(3, 10)).unwrap();
    let mut session = open(folder, locks, LocalStateAccess::Open);
    scan(&mut session).unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], 4);
    rate(&mut session, &all[1], 2);
    (session, all[..2].to_vec())
}

fn move_options() -> TransferOptions {
    TransferOptions {
        kind: TransferKind::Move,
        policy: CollisionPolicy::Stop,
        choices: HashMap::new(),
        naming: None,
        sequence_start: 1,
        source_writes_allowed: true,
        destination_writes_allowed: true,
        buffer_bytes: 64 * 1024,
        sequence_numbers: None,
        sync_decisions_sidecars_companions: true,
        extension: turbocull_core::transfer::ExtensionChange::Keep,
        decisions: None,
    }
}

mod crashes;
mod direct;
mod plain;
mod plain_rows;
mod rename;
mod stops;
mod sync;
