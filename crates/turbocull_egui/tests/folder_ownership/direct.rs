//! Storage-mode choice at open (design Section 14.0): direct mode for a writable folder,
//! local-copy fallback for a folder that refuses its database, and fail-closed refusals.

use super::*;
use turbocull_egui::platform::SessionCleanup;

const NAME: &str = "one.ARW";

fn open(folder: &std::path::Path, locks: &std::path::Path, read_only: bool) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, read_only)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

fn rate(session: &mut FolderSession, rating: u8) {
    let locator = RelativeLocator::new(vec![NAME.into()]).unwrap();
    let header = synthetic_arw_header();
    let key = metadata_hash(&locator, &read_tiff_metadata(header.as_slice()).unwrap()).unwrap();
    session
        .edit_photo(&key, &locator, PhotoDecision::Rating(rating))
        .unwrap();
}

fn rating(session: &FolderSession) -> u8 {
    session.reviewable_root_photos(None).unwrap()[0].rating
}

fn side_files(folder: &std::path::Path) -> Vec<bool> {
    ["-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| folder.join(format!(".turbocull.db{suffix}")).exists())
        .collect()
}

#[test]
fn a_writable_folder_works_in_its_own_database_and_closes_to_one_standalone_file() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(NAME), synthetic_arw_header()).unwrap();

    let mut session = open(&folder, &locks, false);
    assert!(session.is_direct() && !session.folder_not_writable());
    rate(&mut session, 4);
    assert!(folder.join(".turbocull.db").exists());
    assert!(side_files(&folder)[0], "WAL beside the photos while open");
    assert!(
        !session.local_state_path().exists(),
        "no OS-local decision copy in direct mode"
    );
    assert!(session.control_store_path().exists());
    assert!(matches!(
        session.sync_now(false, &CancellationToken::default()),
        Err(FolderSessionError::DirectMode)
    ));

    // A job connection sees the committed decision.
    let job = session.job_session(SqliteDurability::Full).unwrap();
    assert!(job.is_direct());
    assert_eq!(rating(&job), 4);
    drop(job);

    assert_eq!(
        session.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );
    assert_eq!(side_files(&folder), [false, false, false]);

    // The closed file is a standalone database a local-copy reader accepts.
    let local_copy = open(&folder, &locks, true);
    assert!(!local_copy.is_direct());
    assert_eq!(rating(&local_copy), 4);
    // The window closes a folder through cleanup; a copy equal to the folder file is removed.
    assert_eq!(
        local_copy
            .close_and_clean_up(SqliteDurability::Full)
            .unwrap(),
        SessionCleanup::Removed
    );
    // Direct mode opens again without a question.
    let reopened = open(&folder, &locks, false);
    assert!(reopened.is_direct());
    assert_eq!(rating(&reopened), 4);
    assert_eq!(
        reopened.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );
    assert_eq!(fs::read(folder.join(NAME)).unwrap(), synthetic_arw_header());
}

#[test]
fn unpublished_local_decisions_of_the_same_folder_refuse_direct_mode_unchanged() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(NAME), synthetic_arw_header()).unwrap();

    let mut local_copy = open(&folder, &locks, true);
    rate(&mut local_copy, 3);
    let state = local_copy.local_state_path();
    drop(local_copy);

    let mut refused = FolderSession::open_in(&folder, &locks).unwrap();
    let result = refused.open_database(SqliteDurability::Full, LocalStateAccess::Open, false);
    let Err(FolderSessionError::UnpublishedLocalCopy(local)) = result else {
        panic!("expected the unpublished local copy, got {result:?}");
    };
    assert_eq!((local.photos, local.decided_photos), (1, 1));
    assert!(!refused.is_direct());
    drop(refused);
    assert!(!folder.join(".turbocull.db").exists(), "nothing created");
    assert!(state.exists(), "the local copy is kept");

    let resumed = open(&folder, &locks, true);
    assert!(resumed.resumed_saved_state());
    assert_eq!(rating(&resumed), 3);
}

#[test]
fn merge_into_folder_publishes_the_local_copy_keeps_it_clean_and_opens_direct() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(NAME), synthetic_arw_header()).unwrap();

    let mut direct = open(&folder, &locks, false);
    rate(&mut direct, 2);
    direct.close_and_clean_up(SqliteDurability::Full).unwrap();
    // Folder records a direct-mode session wrote (a move retired a location; a replaced
    // file displaced a decision) survive the local-copy publication (owner decision
    // 2026-10-21 (g)).
    rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .execute_batch(
            "INSERT INTO local_retired_photos (metadata_hash, relative_path, operation_id, retired_at)
                 VALUES ('old', 'moved.ARW', 'move-1', 5);
             INSERT INTO local_displaced_photos
                 (metadata_hash, relative_path, identity_status, presence_state, rating, tagged,
                  stack_order, created_at, updated_at, displaced_at, replacement_hash,
                  replacement_version, resolution_kind)
                 VALUES ('gone', 'r.ARW', 'unambiguous', 'missing', 4, 1, 0, 1, 2, 3, 'new',
                         x'01', 'new_occupant');",
        )
        .unwrap();
    let mut local_copy = open(&folder, &locks, true);
    assert_eq!(rating(&local_copy), 2);
    rate(&mut local_copy, 5);
    let state = local_copy.local_state_path();
    drop(local_copy);

    let mut merged = FolderSession::open_in(&folder, &locks).unwrap();
    merged
        .merge_local_copy_into_folder(SqliteDurability::Full)
        .unwrap();
    assert!(merged.is_direct());
    merged
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(
        rating(&merged),
        5,
        "the newer local decision is in the folder"
    );
    assert_eq!(
        merged.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::ClosedInFolder
    );
    let kept = turbocull_core::db::LocalDatabase::stored_session(&state).unwrap();
    assert!(!kept.pending_sync, "the kept local copy is marked clean");
    let carried: (i64, i64) = rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .query_row(
            "SELECT (SELECT count(*) FROM local_retired_photos WHERE relative_path = 'moved.ARW'),
                    (SELECT count(*) FROM local_displaced_photos WHERE relative_path = 'r.ARW')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(carried, (1, 1), "the folder records were carried");

    let reopened = open(&folder, &locks, false);
    assert!(reopened.is_direct(), "no question after the merge");
    assert_eq!(rating(&reopened), 5);
    drop(reopened);
    assert_eq!(fs::read(folder.join(NAME)).unwrap(), synthetic_arw_header());
}

#[test]
fn a_local_copy_that_only_merged_the_folder_database_does_not_ask() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(NAME), synthetic_arw_header()).unwrap();

    let mut direct = open(&folder, &locks, false);
    rate(&mut direct, 4);
    direct.close_and_clean_up(SqliteDurability::Full).unwrap();
    // A local-copy session that only merged the folder file, then ended without cleanup
    // (as after a crash): its copy is marked pending but holds nothing new.
    let local_copy = open(&folder, &locks, true);
    let state = local_copy.local_state_path();
    drop(local_copy);
    assert!(
        turbocull_core::db::LocalDatabase::stored_session(&state)
            .unwrap()
            .pending_sync
    );
    let before = fs::read(&state).unwrap();

    let reopened = open(&folder, &locks, false);
    assert!(reopened.is_direct());
    assert_eq!(rating(&reopened), 4);
    drop(reopened);
    assert_eq!(
        fs::read(&state).unwrap(),
        before,
        "the copy is kept unchanged"
    );
}

#[test]
fn an_unrecognized_folder_database_is_refused_unchanged() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let foreign = b"not a TurboCull database, written by another program".repeat(100);
    fs::write(folder.join(".turbocull.db"), &foreign).unwrap();

    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    let result = session.open_database(SqliteDurability::Full, LocalStateAccess::Open, false);
    assert!(
        matches!(
            result,
            Err(FolderSessionError::FolderDatabaseUnrecognized(_))
        ),
        "{result:?}"
    );
    drop(session);
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), foreign);
    assert_eq!(side_files(&folder), [false, false, false]);

    // Local-copy mode refuses it too (owner decision 2026-10-21: only current versions).
    let mut local_copy = FolderSession::open_in(&folder, &locks).unwrap();
    let result = local_copy.open_database(SqliteDurability::Full, LocalStateAccess::Open, true);
    assert!(result.is_err(), "{result:?}");
    drop(local_copy);
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), foreign);
}

#[test]
fn a_folder_that_refuses_its_database_opens_in_local_copy_mode() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(NAME), synthetic_arw_header()).unwrap();

    let mut direct = open(&folder, &locks, false);
    rate(&mut direct, 2);
    direct.close_and_clean_up(SqliteDurability::Full).unwrap();
    let database = folder.join(".turbocull.db");
    let published = fs::read(&database).unwrap();
    let mut permissions = fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&database, permissions.clone()).unwrap();

    let mut fallback = open(&folder, &locks, false);
    assert!(!fallback.is_direct() && fallback.folder_not_writable());
    assert_eq!(
        rating(&fallback),
        2,
        "decisions merged from the folder database"
    );
    rate(&mut fallback, 5);
    assert!(fallback.local_state_path().exists());
    drop(fallback);
    assert_eq!(
        fs::read(&database).unwrap(),
        published,
        "folder file unchanged"
    );
    assert_eq!(side_files(&folder), [false, false, false]);

    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&database, permissions).unwrap();
}

#[test]
fn a_direct_mode_folder_saves_a_decisions_copy_that_another_folder_merges() {
    let root = TestDirectory::new();
    let first = root.0.join("first");
    let second = root.0.join("second");
    let copies = root.0.join("copies");
    let locks = root.0.join("locks");
    for folder in [&first, &second, &copies] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(first.join(NAME), synthetic_arw_header()).unwrap();
    fs::write(second.join(NAME), synthetic_arw_header()).unwrap();

    let mut source = open(&first, &locks, false);
    assert!(source.is_direct());
    rate(&mut source, 4);
    let copy = source.save_decisions_copy(&copies).unwrap();
    assert!(copy.starts_with(fs::canonicalize(&copies).unwrap()));
    assert_eq!(rating(&source), 4, "the folder database is unchanged");
    source.close_and_clean_up(SqliteDurability::Full).unwrap();
    assert_eq!(side_files(&first), [false, false, false]);

    let mut target = open(&second, &locks, false);
    assert!(target.is_direct());
    assert_eq!(rating(&target), 0);
    assert_eq!(target.merge_decisions_file(&copy).unwrap(), 1);
    assert_eq!(rating(&target), 4);
    target.close_and_clean_up(SqliteDurability::Full).unwrap();

    // The merged decision is in the second folder's own database.
    let reader = open(&second, &locks, true);
    assert_eq!(rating(&reader), 4);
    drop(reader);
    for folder in [&first, &second] {
        assert_eq!(fs::read(folder.join(NAME)).unwrap(), synthetic_arw_header());
    }
}
