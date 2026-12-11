//! Local and portable state ownership, saved-state resume, earlier state and refusals.

use super::*;

#[test]
fn a_replaced_path_does_not_retain_the_old_session_identity() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let displaced = root.0.join("displaced");
    let local = root.0.join("locks");
    fs::create_dir(&folder).unwrap();

    let owner = FolderSession::open_in(&folder, &local).unwrap();
    assert!(owner.verify_identity().is_ok());
    fs::rename(&folder, &displaced).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(matches!(
        owner.verify_identity(),
        Err(FolderSessionError::Lock(FolderLockError::IdentityChanged))
    ));

    let replacement_owner = FolderSession::open_in(&folder, &local).unwrap();
    assert!(replacement_owner.verify_identity().is_ok());
}

#[test]
fn local_database_requires_ownership_and_resumes_only_its_own_folder() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let displaced = root.0.join("displaced");
    let locks = root.0.join("app-data/locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("original.ARW"), b"unchanged").unwrap();

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    let path = owner.local_state_path();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(path.exists());
    assert!(!owner.resumed_saved_state());
    assert!(matches!(
        owner.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::DatabaseAlreadyOpen)
    ));
    drop(owner);

    // Saved state of this same folder resumes without a prompt.
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    assert_eq!(reopened.local_state_path(), path);
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(reopened.resumed_saved_state());

    fs::rename(&folder, &displaced).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(matches!(
        reopened.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::Lock(FolderLockError::IdentityChanged))
    ));
    drop(reopened);
    let mut replacement = FolderSession::open_in(&folder, &locks).unwrap();
    assert_eq!(replacement.local_state_path(), path);
    let refused = replacement.open_local_database(SqliteDurability::Full, LocalStateAccess::Open);
    let Err(FolderSessionError::EarlierFolderState(earlier)) = refused else {
        panic!("expected the earlier folder's state, got {refused:?}");
    };
    assert_eq!(earlier.photos, 0);
    assert!(!earlier.folder.is_empty());
    assert!(path.exists());
    assert_eq!(
        fs::read(displaced.join("original.ARW")).unwrap(),
        b"unchanged"
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

/// Rates `name` in a fresh session of `folder` and returns the session's state path.
fn rate_only_photo(
    folder: &std::path::Path,
    locks: &std::path::Path,
    name: &str,
    bytes: &[u8],
    rating: u8,
    access: LocalStateAccess,
) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, access)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let locator = RelativeLocator::new(vec![name.into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(bytes).unwrap()).unwrap();
    session
        .edit_photo(&key, &locator, PhotoDecision::Rating(rating))
        .unwrap();
    session
}

fn only_rating(path: &std::path::Path) -> u8 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn keeping_earlier_state_aside_preserves_the_previous_folders_decisions() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let old_folder = root.0.join("old-media");
    let new_folder = root.0.join("new-media");
    let locks = root.0.join("locks");
    let original = synthetic_arw_header();
    let replacement = synthetic_arw_header_at(b"2026:09:28 13:00:00\0");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old.ARW"), &original).unwrap();

    let owner = rate_only_photo(
        &folder,
        &locks,
        "old.ARW",
        &original,
        5,
        LocalStateAccess::Open,
    );
    let path = owner.local_state_path();
    drop(owner);
    // The earlier folder is still open elsewhere: its state is not touched.
    let active_original = FolderSession::open_in(&folder, &locks).unwrap();
    fs::rename(&folder, &old_folder).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("new.ARW"), &replacement).unwrap();

    let mut incoming = FolderSession::open_in(&folder, &locks).unwrap();
    assert_eq!(incoming.local_state_path(), path);
    let refused = incoming.open_local_database(SqliteDurability::Full, LocalStateAccess::Open);
    let Err(FolderSessionError::EarlierFolderState(earlier)) = refused else {
        panic!("expected the earlier folder's state, got {refused:?}");
    };
    assert_eq!((earlier.photos, earlier.decided_photos), (1, 1));
    assert!(matches!(
        incoming.open_local_database(SqliteDurability::Full, LocalStateAccess::SetAsideEarlier),
        Err(FolderSessionError::EarlierStateInUse)
    ));
    assert_eq!(only_rating(&path), 5);
    drop(active_original);
    drop(incoming);

    let incoming = rate_only_photo(
        &folder,
        &locks,
        "new.ARW",
        &replacement,
        2,
        LocalStateAccess::SetAsideEarlier,
    );
    assert_eq!(incoming.local_state_path(), path);
    assert!(!incoming.resumed_saved_state());
    drop(incoming);
    let sessions: Vec<PathBuf> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|entry| entry.extension().is_some_and(|ext| ext == "sqlite"))
        .collect();
    assert_eq!(sessions.len(), 2);
    let aside = sessions.into_iter().find(|entry| *entry != path).unwrap();
    assert_eq!((only_rating(&path), only_rating(&aside)), (2, 5));

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(reopened.resumed_saved_state());
    drop(reopened);

    // The earlier folder comes back and finds its own state under its own key.
    fs::rename(&folder, &new_folder).unwrap();
    fs::rename(&old_folder, &folder).unwrap();
    let mut original_owner = FolderSession::open_in(&folder, &locks).unwrap();
    assert_eq!(original_owner.local_state_path(), aside);
    original_owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(original_owner.resumed_saved_state());
    assert_eq!(
        original_owner.reviewable_root_photos(None).unwrap()[0].rating,
        5
    );
    assert_eq!(fs::read(folder.join("old.ARW")).unwrap(), original);
    assert_eq!(fs::read(new_folder.join("new.ARW")).unwrap(), replacement);
}

#[test]
fn deleting_earlier_state_opens_the_new_folder_fresh() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    let original = synthetic_arw_header();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old.ARW"), &original).unwrap();
    let owner = rate_only_photo(
        &folder,
        &locks,
        "old.ARW",
        &original,
        5,
        LocalStateAccess::Open,
    );
    let path = owner.local_state_path();
    drop(owner);
    fs::rename(&folder, root.0.join("gone")).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("old.ARW"), &original).unwrap();

    let mut incoming = FolderSession::open_in(&folder, &locks).unwrap();
    incoming
        .open_local_database(SqliteDurability::Full, LocalStateAccess::DeleteEarlier)
        .unwrap();
    assert!(!incoming.resumed_saved_state());
    incoming
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(incoming.reviewable_root_photos(None).unwrap()[0].rating, 0);
    drop(incoming);
    let files: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|entry| entry.extension().is_some_and(|ext| ext == "sqlite"))
        .collect();
    assert_eq!(files, vec![path]);
}

#[test]
fn discarding_saved_state_reopens_from_the_folder_database_alone() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    let original = synthetic_arw_header();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = rate_only_photo(
        &folder,
        &locks,
        "photo.ARW",
        &original,
        3,
        LocalStateAccess::Open,
    );
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    drop(owner);
    let owner = rate_only_photo(
        &folder,
        &locks,
        "photo.ARW",
        &original,
        1,
        LocalStateAccess::Open,
    );
    let path = owner.local_state_path();
    assert!(owner.resumed_saved_state());
    let busy = owner.job_session(SqliteDurability::Full).unwrap();
    let Err(FolderSessionError::LocalStateInUse) = owner.discard_local_state() else {
        panic!("a second connection must block the discard");
    };
    drop(busy);

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(
        owner.discard_local_state().unwrap(),
        folder.canonicalize().unwrap()
    );
    assert!(!path.exists());
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(!reopened.resumed_saved_state());
    assert_eq!(reopened.reviewable_root_photos(None).unwrap()[0].rating, 3);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[test]
fn unreadable_saved_state_is_refused_unchanged() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    let path = owner.local_state_path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"not a database").unwrap();

    for access in [
        LocalStateAccess::Open,
        LocalStateAccess::SetAsideEarlier,
        LocalStateAccess::DeleteEarlier,
    ] {
        assert!(matches!(
            owner.open_local_database(SqliteDurability::Full, access),
            Err(FolderSessionError::Database(_))
        ));
    }
    assert_eq!(fs::read(&path).unwrap(), b"not a database");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

#[test]
fn unbound_saved_state_is_never_set_aside_or_deleted() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    let path = owner.local_state_path();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    drop(owner);

    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute("UPDATE local_state SET folder_identity = X''", [])
        .unwrap();
    for access in [
        LocalStateAccess::Open,
        LocalStateAccess::SetAsideEarlier,
        LocalStateAccess::DeleteEarlier,
    ] {
        let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
        assert!(matches!(
            reopened.open_local_database(SqliteDurability::Full, access),
            Err(FolderSessionError::Database(
                turbocull_core::db::DatabaseError::FolderIdentityMismatch
            ))
        ));
        assert!(path.exists());
    }
    // Empty unbound state binds to the folder that opens it.
    connection.execute("DELETE FROM local_state", []).unwrap();
    drop(connection);
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(reopened.local_state_path(), path);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}
#[test]
fn malformed_portable_state_blocks_open_without_mutating_it() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("app-data/locks");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(".turbocull.db"), b"retained").unwrap();

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    assert!(matches!(
        owner.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::Database(_))
    ));
    assert!(!owner.local_state_path().exists());
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), b"retained");
}

#[test]
fn conflicting_external_portable_edit_keeps_both_decisions_pending() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("app-data")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert!(
        !owner
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    let portable_path = folder.join(".turbocull.db");
    let portable = rusqlite::Connection::open(&portable_path).unwrap();
    portable
        .execute(
            "UPDATE photos SET rating = 2 WHERE relative_path = 'photo.ARW'",
            [],
        )
        .unwrap();
    drop(portable);

    assert!(matches!(
        owner.sync_now(false, &CancellationToken::default()),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::PortableConflictsUnresolved(1)
        ))
    ));
    assert!(owner.sync_status().unwrap().pending);
    assert_eq!(owner.reviewable_root_photos(None).unwrap()[0].rating, 4);
    let portable = rusqlite::Connection::open(&portable_path).unwrap();
    let saved: u8 = portable
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!(saved, 2);
    drop(portable);
    let conflict = owner.portable_conflicts(None).unwrap().remove(0);
    assert_eq!((conflict.local_rating, conflict.portable_rating), (4, 2));
    let state_path = owner.local_state_path();
    let locks = root.0.join("app-data");
    drop(owner);

    // The conflict survives a restart; reopening merges again without choosing for the user.
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(owner.local_state_path(), state_path);
    assert_eq!(
        owner.portable_conflicts(None).unwrap(),
        std::slice::from_ref(&conflict)
    );
    owner
        .resolve_portable_conflict(&conflict, turbocull_core::db::ConflictChoice::UsePortable)
        .unwrap();
    assert!(
        !owner
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    assert_eq!(owner.portable_conflict_count().unwrap(), 0);
    drop(owner);

    let other_app = root.0.join("other-app");
    let mut reader = FolderSession::open_in(&folder, &other_app).unwrap();
    reader
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(reader.portable_conflict_count().unwrap(), 0);
    assert_eq!(reader.reviewable_root_photos(None).unwrap()[0].rating, 2);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[test]
fn portable_journal_refuses_open_and_sync_without_touching_either_state() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let locks = root.0.join("app-data");
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let state_path = owner.local_state_path();
    let portable_path = folder.join(".turbocull.db");
    let portable_bytes = fs::read(&portable_path).unwrap();
    let journal_path = folder.join(".turbocull.db-wal");
    fs::write(&journal_path, b"unknown live SQLite state").unwrap();

    assert!(matches!(
        owner.sync_now(false, &CancellationToken::default()),
        Err(FolderSessionError::PortableDatabaseBusy)
    ));
    assert!(owner.sync_status().unwrap().pending);
    assert_eq!(fs::read(&portable_path).unwrap(), portable_bytes);
    assert!(state_path.exists());
    drop(owner);
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    assert!(matches!(
        reopened.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::PortableDatabaseBusy)
    ));
    fs::remove_file(&journal_path).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(
        !reopened
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[test]
fn active_portable_writer_refuses_replacement_and_retains_pending_state() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("app-data")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let path = folder.join(".turbocull.db");
    let original_portable = fs::read(&path).unwrap();
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    assert!(
        owner
            .sync_now(false, &CancellationToken::default())
            .is_err()
    );
    assert!(owner.sync_status().unwrap().pending);
    assert_eq!(fs::read(&path).unwrap(), original_portable);
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    assert!(
        !owner
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn a_link_at_the_local_database_path_is_not_followed() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("app-data/locks");
    fs::create_dir(&folder).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    let path = owner.local_state_path();
    let target = root.0.join("other-data");
    fs::write(&target, b"unchanged").unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    assert!(matches!(
        owner.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::InvalidLocalStatePath)
    ));
    assert_eq!(fs::read(&target).unwrap(), b"unchanged");
}

#[test]
fn decisions_survive_reopen_without_writing_to_the_source_photo() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("app-data/locks");
    fs::create_dir(&folder).unwrap();
    let original = folder.join("original.ARW");
    let bytes = synthetic_arw_header();
    fs::write(&original, &bytes).unwrap();
    fs::write(folder.join("other.ARW"), &bytes).unwrap();
    let original_permissions = fs::metadata(&original).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&original, permissions).unwrap();

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let path = owner.local_state_path();
    let cancellation = CancellationToken::default();
    assert_eq!(
        owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        2
    );
    let metadata = read_tiff_metadata(bytes.as_slice()).unwrap();
    let locator = RelativeLocator::new(vec!["original.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &metadata).unwrap();
    let rating = owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    assert!(matches!(rating, EditOutcome::Changed { generation: 3, .. }));
    assert!(matches!(
        owner.edit_photo("reused-path", &locator, PhotoDecision::Rating(3)),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::PhotoNotFound
        ))
    ));
    drop(owner);

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let tagged = reopened
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    assert!(matches!(tagged, EditOutcome::Changed { generation: 4, .. }));
    let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!((progress.existing, progress.conflicts), (2, 0));
    let second = RelativeLocator::new(vec!["other.ARW".into()]).unwrap();
    let second_key = metadata_hash(&second, &metadata).unwrap();
    let members = [
        PhotoKey {
            metadata_hash: &key,
            locator: &locator,
        },
        PhotoKey {
            metadata_hash: &second_key,
            locator: &second,
        },
    ];
    assert!(matches!(
        reopened.create_manual_stack("manual-group", &members),
        Ok(EditOutcome::Changed { generation: 5, .. })
    ));
    drop(reopened);
    let connection = rusqlite::Connection::open(path).unwrap();
    let (stored_rating, stored_tag, stack_id, generation, pending_sync): (
        u8,
        bool,
        String,
        i64,
        bool,
    ) = connection
        .query_row(
            "SELECT rating, tagged, stack_id, portable_generation, pending_sync
             FROM photos CROSS JOIN local_state WHERE relative_path = 'original.ARW'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        (
            stored_rating,
            stored_tag,
            stack_id.as_str(),
            generation,
            pending_sync
        ),
        (5, true, "manual-group", 5, true)
    );
    let second_group: (u8, bool, String) = connection
        .query_row(
            "SELECT rating, tagged, stack_id FROM photos WHERE relative_path = 'other.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(second_group, (0, false, "manual-group".into()));
    assert_eq!(fs::read(&original).unwrap(), bytes);
    fs::set_permissions(&original, original_permissions).unwrap();
}
