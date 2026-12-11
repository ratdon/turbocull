use std::collections::HashMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::db::{DatabaseError, GroupOutcome, PageRequest, PhotoDecision};
use turbocull_core::filesystem::{ProviderError, RelativeLocator};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::{NameTemplate, NamingError};
use turbocull_core::review::{PhotoOrder, PhotoRecordKey, PhotoView, SortDirection, SortField};
use turbocull_core::settings::SqliteDurability;
use turbocull_core::transfer::{CollisionPolicy, TransferError, TransferKind};
use turbocull_egui::platform::transfer::{
    DESTINATION_RETRY_INTERVAL, RoutedTransferReport, SourceDatabase, TransferOptions,
    TransferProgress, TransferReport, TransferTarget,
};
use turbocull_egui::platform::{
    FolderSession, FolderSessionError, LocalStateAccess, SessionCleanup,
};

mod bundles;
mod copy;
mod decisions;
mod heif;
mod moves;
mod naming;
mod plain;
mod plain_rows;
mod replace;
mod speed;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-transfer-{}-{}-{}",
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

fn options(kind: TransferKind, policy: CollisionPolicy) -> TransferOptions {
    TransferOptions {
        kind,
        policy,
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

fn arw(second: u8, padding: usize) -> Vec<u8> {
    arw_at(&format!("2026:09:29 12:00:{second:02}"), padding)
}

fn arw_at(capture: &str, padding: usize) -> Vec<u8> {
    let capture = format!("{capture}\0");
    assert_eq!(capture.len(), 20);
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

fn rate(session: &mut FolderSession, key: &PhotoRecordKey, decision: PhotoDecision) {
    session
        .edit_photo(
            &key.metadata_hash,
            &RelativeLocator::new(vec![key.relative_path.clone()]).unwrap(),
            decision,
        )
        .unwrap();
}

/// Source with A (+JPG, +ARW.xmp), B and an unselected C, rated A=4 Keep and B=2.
fn rated_source(folder: &Path, locks: &Path) -> (FolderSession, Vec<PhotoRecordKey>) {
    fs::write(folder.join("A.ARW"), arw(1, 200_000)).unwrap();
    fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("A.ARW.xmp"), b"<x:xmpmeta/>").unwrap();
    fs::write(folder.join("B.ARW"), arw(2, 90_000)).unwrap();
    fs::write(folder.join("C.ARW"), arw(3, 10)).unwrap();
    fs::write(folder.join("notes.txt"), b"not a companion").unwrap();
    let mut session = open(folder, locks, LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let keys = keys(&session);
    rate(&mut session, &keys[0], PhotoDecision::Rating(4));
    rate(&mut session, &keys[0], PhotoDecision::Tagged(true));
    rate(&mut session, &keys[1], PhotoDecision::Rating(2));
    (session, keys[..2].to_vec())
}

fn snapshot(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

fn names(folder: &Path) -> Vec<String> {
    snapshot(folder).into_iter().map(|(name, _)| name).collect()
}

/// Turns the closed `.turbocull.db` of `folder` into a portable v1 file (decision tables
/// only), as an older TurboCull wrote it.
fn to_portable_v1(folder: &Path) {
    let v1 = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    for table in [
        "local_portable_conflicts",
        "local_photo_alternatives",
        "local_photo_versions",
        "local_retired_photos",
        "local_unidentified_files",
        "local_displaced_photos",
    ] {
        v1.execute_batch(&format!("DROP TABLE {table};")).unwrap();
    }
    v1.pragma_update(None, "user_version", 1).unwrap();
}

fn portable_version(folder: &Path) -> i64 {
    rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn decisions(session: &FolderSession) -> Vec<(String, u8, bool)> {
    session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.rating, photo.tagged))
        .collect()
}

fn updated_at(session: &FolderSession, name: &str) -> i64 {
    rusqlite::Connection::open(session.local_state_path())
        .unwrap()
        .query_row(
            "SELECT updated_at FROM photos WHERE relative_path = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap()
}

fn transfer(
    source: &mut FolderSession,
    destination: &mut FolderSession,
    keys: &[PhotoRecordKey],
    options: &TransferOptions,
) -> Result<TransferReport, FolderSessionError> {
    source.transfer_selection_to(
        destination,
        keys,
        options,
        &CancellationToken::default(),
        |_| {},
        |_| {}, // on_destination_unavailable
        || {},  // on_destination_available
    )
}

/// Like [`arw_at`] with ISO (SHORT) and f-number (tenths) in the EXIF IFD.
fn arw_exposed(capture: &str, iso: u16, f_tenths: u32) -> Vec<u8> {
    let capture = format!("{capture}\0");
    assert_eq!(capture.len(), 20);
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
    bytes.extend(3u16.to_le_bytes());
    let mut iso_value = iso.to_le_bytes().to_vec();
    iso_value.resize(4, 0);
    for (tag, format, count, value) in [
        (0x829du16, 5u16, 1u32, 80u32.to_le_bytes().to_vec()),
        (0x8827, 3, 1, iso_value),
        (0x9003, 2, 20, 88u32.to_le_bytes().to_vec()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    assert_eq!(bytes.len(), 80);
    bytes.extend(f_tenths.to_le_bytes());
    bytes.extend(10u32.to_le_bytes());
    bytes.extend(capture.as_bytes());
    bytes
}

fn occupied_destination(folder: &Path, locks: &Path) -> FolderSession {
    fs::write(folder.join("A.ARW"), arw(9, 500)).unwrap();
    fs::write(folder.join("A.JPG"), b"older jpeg").unwrap();
    fs::write(folder.join("B.ARW"), arw(7, 3)).unwrap();
    fs::write(folder.join("D.ARW"), arw(8, 5)).unwrap();
    let mut destination = open(folder, locks, LocalStateAccess::Open);
    destination
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let prior = keys(&destination)
        .into_iter()
        .find(|key| key.relative_path == "A.ARW")
        .unwrap();
    rate(&mut destination, &prior, PhotoDecision::Rating(5));
    destination
}

/// A small JPEG whose EXIF segment carries the same model and capture time as `arw_at`.
fn camera_jpeg(capture: &str) -> Vec<u8> {
    let (width, height) = (32, 16);
    let pixels = vec![90_u8; width * height * 3];
    let mut bytes = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let tiff = arw_at(capture, 0);
    let mut segment = vec![0xff, 0xe1];
    segment.extend(((tiff.len() + 8) as u16).to_be_bytes());
    segment.extend(b"Exif\0\0");
    segment.extend(tiff);
    bytes.splice(2..2, segment);
    bytes
}

fn is_reviewable(session: &FolderSession, name: &str) -> bool {
    keys(session).iter().any(|key| key.relative_path == name)
}

fn groups(session: &FolderSession) -> Vec<(String, Option<String>)> {
    session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.stack_id))
        .collect()
}
