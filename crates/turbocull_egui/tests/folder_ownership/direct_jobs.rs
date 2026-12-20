//! Rename, XMP and move jobs in a direct-mode folder (design Sections 10.3 and 14.0): photo
//! rows change in the folder's `.turbocull.db`, operation journals stay in this computer's
//! control store, and a move source with no decision left loses its database at close.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use turbocull_core::naming::NameTemplate;
use turbocull_core::transfer::{CollisionPolicy, TransferKind};
use turbocull_egui::platform::SessionCleanup;
use turbocull_egui::platform::transfer::{SourceDatabase, TransferOptions, TransferTarget};

use super::*;

fn open_direct(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert!(session.is_direct());
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

fn photos(session: &FolderSession) -> Vec<PhotoRecordKey> {
    session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| PhotoRecordKey {
            metadata_hash: photo.metadata_hash,
            relative_path: photo.relative_path,
        })
        .collect()
}

fn ratings(session: &FolderSession) -> Vec<(String, u8)> {
    let mut ratings: Vec<_> = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.rating))
        .collect();
    ratings.sort();
    ratings
}

fn tables(database: &Path) -> Vec<String> {
    let connection =
        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// `(kind, completed)` for every journal in the control store.
fn journals(control: &Path) -> Vec<(String, bool)> {
    let connection =
        Connection::open_with_flags(control, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection
        .prepare(
            "SELECT kind, EXISTS(SELECT 1 FROM local_operation_progress AS progress
                                 WHERE progress.journal_id = journals.id
                                   AND progress.stage = 'complete')
             FROM local_operation_journals AS journals ORDER BY id",
        )
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn rename_and_xmp_jobs_in_a_direct_mode_folder_change_the_folder_database_and_journal_here() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let first = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    let second = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
    fs::write(folder.join("A.ARW"), &first).unwrap();
    fs::write(folder.join("B.ARW"), &second).unwrap();
    fs::write(folder.join("A.JPG"), b"companion").unwrap();

    let mut session = open_direct(&folder, &locks);
    let keys = photos(&session);
    for (key, rating) in keys.iter().zip([4, 2]) {
        session
            .edit_photo(
                &key.metadata_hash,
                &RelativeLocator::new(vec![key.relative_path.clone()]).unwrap(),
                PhotoDecision::Rating(rating),
            )
            .unwrap();
    }

    // The window runs file jobs on a job session over the held lock.
    let mut job = session.job_session(SqliteDurability::Full).unwrap();
    assert!(job.is_direct());
    let report = job
        .rename_selection(
            &keys,
            &NameTemplate::parse("new-{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert_eq!(report.renamed.len(), 2, "{:?}", report.problems);
    assert!(report.problems.is_empty());
    let control = session.control_store_path();
    assert_eq!(journals(&control), [("rename".into(), true)]);
    let folder_database = folder.join(".turbocull.db");
    let folder_tables = tables(&folder_database);
    assert!(folder_tables.contains(&"photos".to_string()));
    assert!(
        !folder_tables.iter().any(|name| name.contains("operation")),
        "journals never go into the folder database: {folder_tables:?}"
    );
    assert!(!session.local_state_path().exists());

    let renamed = photos(&job);
    let export = job
        .export_ratings_to_xmp(&renamed, true, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(export.created.len(), 2, "{:?}", export.failed);
    let rebuild = job
        .rebuild_database_from_xmp(&renamed, &CancellationToken::default(), |_| {})
        .unwrap();
    assert!(rebuild.decisions.imported.is_empty() && rebuild.decisions.failed.is_empty());
    let backup = PathBuf::from(rebuild.backup_path);
    assert_eq!(
        backup.parent().unwrap(),
        fs::canonicalize(&folder).unwrap(),
        "the backup is beside the database it protects: the folder's .turbocull.db"
    );
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(".turbocull.db.backup-")
    );
    assert!(tables(&backup).contains(&"photos".to_string()));
    fs::remove_file(&backup).unwrap();
    drop(job);

    assert_eq!(
        ratings(&session),
        [("new-1.ARW".into(), 4), ("new-2.ARW".into(), 2)]
    );
    assert_eq!(fs::read(folder.join("new-1.ARW")).unwrap(), first);
    assert_eq!(fs::read(folder.join("new-2.ARW")).unwrap(), second);
    assert_eq!(fs::read(folder.join("new-1.JPG")).unwrap(), b"companion");
    assert_eq!(
        session.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );

    // Another computer (its own control store) reads the renamed rows and the sidecar
    // records from the folder database: it can import and purge the sidecars.
    let mut other = open_direct(&folder, &root.0.join("other-locks"));
    assert_eq!(
        ratings(&other),
        [("new-1.ARW".into(), 4), ("new-2.ARW".into(), 2)]
    );
    let renamed = photos(&other);
    let import = other
        .import_decisions_from_xmp(&renamed, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(import.unchanged.len(), 2, "{import:?}");
    let purge = other
        .purge_xmp(&renamed, true, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(purge.removed.len(), 2, "{purge:?}");
    assert!(!folder.join("new-1.xmp").exists() && !folder.join("new-2.xmp").exists());
    assert!(journals(&other.control_store_path()).is_empty());
    other.close_and_clean_up(SqliteDurability::Full).unwrap();
}

/// `A.ARW` (+`A.JPG`, rated 4) and `B.ARW` (rated 2) to move; `C.ARW` stays, rated `c`.
fn direct_move_source(folder: &Path, locks: &Path, c: u8) -> (FolderSession, Vec<PhotoRecordKey>) {
    fs::create_dir(folder).unwrap();
    fs::write(
        folder.join("A.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:00\0"),
    )
    .unwrap();
    fs::write(folder.join("A.JPG"), b"companion").unwrap();
    fs::write(
        folder.join("B.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:01\0"),
    )
    .unwrap();
    fs::write(
        folder.join("C.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:02\0"),
    )
    .unwrap();
    let mut session = open_direct(folder, locks);
    let keys = photos(&session);
    for (key, rating) in keys.iter().zip([4, 2, c]) {
        if rating != 0 {
            session
                .edit_photo(
                    &key.metadata_hash,
                    &RelativeLocator::new(vec![key.relative_path.clone()]).unwrap(),
                    PhotoDecision::Rating(rating),
                )
                .unwrap();
        }
    }
    (session, keys[..2].to_vec())
}

/// Moves `keys` from a job session of `source` (as the window does) into `destination`.
fn move_out(
    source: &FolderSession,
    destination: &Path,
    locks: &Path,
    keys: &[PhotoRecordKey],
) -> (
    FolderSession,
    Option<Result<SourceDatabase, FolderSessionError>>,
) {
    let mut job = source.job_session(SqliteDurability::Full).unwrap();
    let report = job
        .transfer_selection_routed(
            &TransferTarget {
                root: destination.to_owned(),
                leaf: None,
                lock_directory: locks.to_owned(),
                durability: SqliteDurability::Full,
                earlier_state: LocalStateAccess::Open,
            },
            keys,
            &TransferOptions {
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
            },
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        )
        .unwrap();
    assert_eq!(report.folders.len(), 1);
    assert_eq!(report.folders[0].report.sources_removed, ["A.ARW", "B.ARW"]);
    (job, report.source_database)
}

fn column(database: &Path, query: &str) -> Vec<String> {
    let connection =
        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection.prepare(query).unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_move_out_of_a_direct_mode_folder_retires_its_rows_there_and_removes_an_emptied_database_at_close()
 {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let destination = root.0.join("moved");
    let locks = root.0.join("locks");
    fs::create_dir(&destination).unwrap();
    let (session, keys) = direct_move_source(&folder, &locks, 0);
    let control = session.control_store_path();

    let (job, source_database) = move_out(&session, &destination, &locks, &keys);
    assert!(
        matches!(
            source_database,
            Some(Ok(SourceDatabase::InFolder {
                removed_at_close: true
            }))
        ),
        "{source_database:?}"
    );
    // Rows left the folder database in the move's own transaction; tombstones stay there so
    // a stale copy cannot recreate them. The journal is complete, in the control store only.
    let folder_database = folder.join(".turbocull.db");
    assert_eq!(
        column(
            &folder_database,
            "SELECT relative_path FROM photos ORDER BY 1"
        ),
        ["C.ARW"]
    );
    assert_eq!(
        column(
            &folder_database,
            "SELECT relative_path FROM local_retired_photos ORDER BY 1"
        ),
        ["A.ARW", "B.ARW"]
    );
    assert!(
        !tables(&folder_database)
            .iter()
            .any(|name| name.contains("operation"))
    );
    let journals = journals(&control);
    assert_eq!(journals.len(), 1, "{journals:?}");
    assert!(journals[0].1, "{journals:?}");
    assert_eq!(ratings(&session), [("C.ARW".into(), 0)]);
    assert!(!session.local_state_path().exists());
    drop(job);

    assert_eq!(
        session.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::RemovedFromFolder
    );
    assert_eq!(names(&folder), ["C.ARW"], "no database or log file is left");
    assert_eq!(
        fs::read(destination.join("A.JPG")).unwrap(),
        b"companion",
        "the companion moved with its photo"
    );
    let moved = open_direct(&destination, &root.0.join("other-locks"));
    assert_eq!(ratings(&moved), [("A.ARW".into(), 4), ("B.ARW".into(), 2)]);
    moved.close_and_clean_up(SqliteDurability::Full).unwrap();
    let reopened = open_direct(&folder, &root.0.join("fresh-locks"));
    assert_eq!(ratings(&reopened), [("C.ARW".into(), 0)]);
    // A later session that moved nothing keeps its database, even with no decision in it.
    assert_eq!(
        reopened.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );
    assert_eq!(names(&folder), [".turbocull.db", "C.ARW"]);
}

#[test]
fn a_direct_mode_move_source_keeps_its_database_while_a_decision_or_a_connection_remains() {
    let root = TestDirectory::new();
    let destination = root.0.join("moved");
    let locks = root.0.join("locks");
    fs::create_dir(&destination).unwrap();

    // A decision stays: the file stays, without the moved photos.
    let folder = root.0.join("rated");
    let (session, keys) = direct_move_source(&folder, &locks, 3);
    let (job, source_database) = move_out(&session, &destination, &locks, &keys);
    assert!(
        matches!(
            source_database,
            Some(Ok(SourceDatabase::InFolder {
                removed_at_close: false
            }))
        ),
        "{source_database:?}"
    );
    drop(job);
    assert_eq!(
        session.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );
    assert_eq!(names(&folder), [".turbocull.db", "C.ARW"]);
    let reopened = open_direct(&folder, &root.0.join("fresh-locks"));
    assert_eq!(ratings(&reopened), [("C.ARW".into(), 3)]);
    reopened.close_and_clean_up(SqliteDurability::Full).unwrap();

    // No decision is left, but the job connection is still open at close: the close fails
    // and is reported, and the folder database stays with every committed row.
    let folder = root.0.join("busy");
    let second = root.0.join("moved-again");
    fs::create_dir(&second).unwrap();
    let (session, keys) = direct_move_source(&folder, &locks, 0);
    let (job, _) = move_out(&session, &second, &locks, &keys);
    assert!(session.close_and_clean_up(SqliteDurability::Full).is_err());
    drop(job);
    assert!(folder.join(".turbocull.db").exists());
    let reopened = open_direct(&folder, &root.0.join("busy-locks"));
    assert_eq!(ratings(&reopened), [("C.ARW".into(), 0)]);
    reopened.close_and_clean_up(SqliteDurability::Full).unwrap();
}
