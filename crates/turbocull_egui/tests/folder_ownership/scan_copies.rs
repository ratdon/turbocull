use super::*;
use std::path::Path;

const FIRST: &str = "A.ARW";
const SECOND: &str = "B.ARW";
const MISSING: &str = "Absent.ARW";
const FIRST_COPY: &str = ".turbocull (1).db";
const SECOND_COPY: &str = ".turbocull.db.2";

fn open(folder: &Path, root: &TestDirectory, read_only: bool) -> FolderSession {
    let mut session = FolderSession::open_in(folder, &root.0.join("locks")).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, read_only)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

fn write_photo(folder: &Path, name: &str) {
    fs::write(folder.join(name), synthetic_arw_header()).unwrap();
}

fn make_copy(root: &TestDirectory, folder: &Path, copy: &str, decisions: &[(&str, i64)]) {
    let source = root.0.join(copy);
    fs::create_dir(&source).unwrap();
    for (name, _) in decisions {
        write_photo(&source, name);
    }
    open(&source, root, false)
        .close_and_clean_up(SqliteDurability::Full)
        .unwrap();
    let db = source.join(".turbocull.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    for (name, rating) in decisions {
        connection.execute(
            "UPDATE photos SET rating = ?2, created_at = 1, updated_at = 2 WHERE relative_path = ?1",
            rusqlite::params![name, rating],
        ).unwrap();
    }
    drop(connection);
    fs::rename(db, folder.join(copy)).unwrap();
}

#[test]
fn scan_consolidates_renamed_copies_and_keeps_them_until_cleanup_is_confirmed() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for name in [FIRST, SECOND, MISSING] {
        write_photo(&folder, name);
    }
    let mut session = open(&folder, &root, false);
    fs::remove_file(folder.join(MISSING)).unwrap();
    make_copy(&root, &folder, FIRST_COPY, &[(FIRST, 4), (MISSING, 3)]);
    make_copy(&root, &folder, SECOND_COPY, &[(SECOND, 5)]);
    let sidecar = folder.join(".turbocull.db.3-wal");
    fs::write(&sidecar, b"not a standalone database").unwrap();
    let renamed_sidecar = folder.join(".turbocull.db-shm (1)");
    fs::write(&renamed_sidecar, b"also not a standalone database").unwrap();
    let cancellation = CancellationToken::default();
    session.discover_root_arws(&cancellation, |_| {}).unwrap();
    let report = session.merge_scan_copies(&cancellation).unwrap().unwrap();
    assert_eq!(report.merged(), 2);
    assert_eq!(report.missing_count(), 1);
    assert!(report.can_delete(), "{:?}", report.warnings());
    assert!(report.copies_have_missing());
    let connection = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    for (name, rating) in [(FIRST, 4), (SECOND, 5)] {
        assert_eq!(
            connection
                .query_row(
                    "SELECT rating FROM photos WHERE relative_path = ?1",
                    [name],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            rating,
        );
    }
    assert!(session.delete_scan_copies(&report, false).is_err());
    assert!(folder.join(FIRST_COPY).is_file());
    assert!(folder.join(SECOND_COPY).is_file());
    assert_eq!(session.delete_scan_copies(&report, true).unwrap(), (2, 1));
    assert!(!folder.join(FIRST_COPY).exists());
    assert!(!folder.join(SECOND_COPY).exists());
    assert!(sidecar.is_file());
    assert!(renamed_sidecar.is_file());
    assert_eq!(
        fs::read(folder.join(FIRST)).unwrap(),
        synthetic_arw_header()
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM photos", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2,
    );
}

#[test]
fn equal_time_conflict_keeps_the_source_and_does_not_apply_its_other_rows() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for name in [FIRST, SECOND] {
        write_photo(&folder, name);
    }
    make_copy(&root, &folder, FIRST_COPY, &[(SECOND, 4)]);
    make_copy(&root, &folder, SECOND_COPY, &[(FIRST, 5), (SECOND, 2)]);
    let session = open(&folder, &root, false);
    let report = session
        .merge_scan_copies(&CancellationToken::default())
        .unwrap()
        .unwrap();
    assert_eq!(report.merged(), 1);
    assert_eq!(report.warnings().len(), 1);
    assert!(!report.can_delete());
    let mut ratings = session
        .reviewable_root_photos(None)
        .unwrap()
        .iter()
        .map(|photo| photo.rating)
        .collect::<Vec<_>>();
    ratings.sort_unstable();
    assert_eq!(ratings, [0, 4]);
    assert!(session.delete_scan_copies(&report, false).is_err());
    assert!(folder.join(FIRST_COPY).is_file());
    assert!(folder.join(SECOND_COPY).is_file());
}

#[test]
fn read_only_scan_and_changed_copy_refuse_cleanup() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    write_photo(&folder, FIRST);
    write_photo(&folder, MISSING);
    make_copy(&root, &folder, FIRST_COPY, &[(FIRST, 4)]);
    let session = open(&folder, &root, true);
    let cancellation = CancellationToken::default();
    assert!(session.merge_scan_copies(&cancellation).unwrap().is_none());
    assert!(!folder.join(".turbocull.db").exists());
    session.close_and_clean_up(SqliteDurability::Full).unwrap();

    let mut session = open(&folder, &root, false);
    fs::remove_file(folder.join(MISSING)).unwrap();
    session.discover_root_arws(&cancellation, |_| {}).unwrap();
    let report = session.merge_scan_copies(&cancellation).unwrap().unwrap();
    assert!(report.can_delete());
    assert_eq!(report.missing_count(), 1);
    assert!(!report.copies_have_missing());
    let path = folder.join(FIRST_COPY);
    let saved = fs::read(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE photos SET rating = 3", []).unwrap();
    drop(db);
    assert!(session.delete_scan_copies(&report, false).is_err());
    assert!(path.is_file());
    fs::write(&path, saved).unwrap();
    assert_eq!(session.delete_scan_copies(&report, false).unwrap(), (1, 0));
    let main = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    assert_eq!(
        main.query_row(
            "SELECT presence_state FROM photos WHERE relative_path = ?1",
            [MISSING],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "missing"
    );
}
