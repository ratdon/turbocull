//! Key changes, identity recovery, group edits and legacy decisions.

use super::*;

#[test]
fn same_key_replacement_revalidates_and_preserves_the_rating() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let photo = folder.join("photo.ARW");
    let original = synthetic_arw_header();
    fs::write(&photo, &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let cancellation = CancellationToken::default();
    assert_eq!(
        owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        1
    );
    let path = owner.local_state_path();
    let connection = rusqlite::Connection::open(&path).unwrap();
    let key: String = connection
        .query_row("SELECT metadata_hash FROM photos", [], |row| row.get(0))
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    let saved_at: i64 = connection
        .query_row("SELECT updated_at FROM photos", [], |row| row.get(0))
        .unwrap();
    drop(connection);
    drop(owner);

    let retained_original = root.0.join("original.ARW");
    fs::rename(&photo, &retained_original).unwrap();
    fs::write(&photo, &original).unwrap();
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(matches!(
        reopened.edit_photo(&key, &locator, PhotoDecision::Rating(1)),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionMismatch
        ))
    ));
    let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!((progress.conflicts, progress.existing), (0, 1));
    let connection = rusqlite::Connection::open(&path).unwrap();
    let (rating, updated_at, archived): (u8, i64, i64) = connection
        .query_row(
            "SELECT rating, updated_at, (SELECT count(*) FROM local_displaced_photos) FROM photos",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((rating, updated_at, archived), (5, saved_at, 0));
    reopened
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    assert_eq!(fs::read(&photo).unwrap(), original);
    assert_eq!(fs::read(&retained_original).unwrap(), original);
}

#[test]
fn conflicting_key_recovery_checks_live_evidence_and_retains_decisions() {
    for choice in [
        PhotoRecoveryChoice::NewOccupant,
        PhotoRecoveryChoice::SamePhoto,
    ] {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let locks = root.0.join("locks");
        fs::create_dir(&folder).unwrap();
        let photo = folder.join("photo.ARW");
        let original = synthetic_arw_header();
        let replacement = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
        fs::write(&photo, &original).unwrap();
        let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
        owner
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        let cancellation = CancellationToken::default();
        owner.discover_root_arws(&cancellation, |_| {}).unwrap();
        let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
        let old_key =
            metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
        let new_key = metadata_hash(
            &locator,
            &read_tiff_metadata(replacement.as_slice()).unwrap(),
        )
        .unwrap();
        owner
            .edit_photo(&old_key, &locator, PhotoDecision::Rating(5))
            .unwrap();
        let path = owner.local_state_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let saved_at: i64 = connection
            .query_row("SELECT updated_at FROM photos", [], |row| row.get(0))
            .unwrap();
        drop(connection);

        let retained_original = root.0.join("retained.ARW");
        fs::rename(&photo, &retained_original).unwrap();
        fs::write(&photo, &replacement).unwrap();
        let progress = owner.discover_root_arws(&cancellation, |_| {}).unwrap();
        assert_eq!((progress.conflicts, progress.existing), (1, 0));
        let pending = owner.unresolved_photo_alternatives(None).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].relative_path, "photo.ARW");
        assert_eq!(pending[0].previous_hash, old_key);
        assert_eq!(pending[0].candidate_hash, new_key);
        assert_eq!(pending[0].file_size, Some(replacement.len() as i64));
        drop(owner);

        let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
        owner
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        assert_eq!(owner.unresolved_photo_alternatives(None).unwrap(), pending);
        let provider = owner.read_only_provider().unwrap();
        let file = provider
            .resolve_file(&provider.root(), &locator, &cancellation)
            .unwrap();
        let version = provider
            .metadata(&file, &cancellation)
            .unwrap()
            .version
            .unwrap();
        drop(provider);
        assert_eq!(pending[0].file_version.as_deref(), Some(version.as_slice()));
        assert!(matches!(
            owner.recover_root_arw_conflict(&locator, &old_key, &new_key, b"stale", choice),
            Err(FolderSessionError::Database(
                turbocull_core::db::DatabaseError::PhotoEvidenceMismatch
            ))
        ));
        assert!(matches!(
            owner.recover_root_arw_conflict(&locator, &old_key, &old_key, &version, choice),
            Err(FolderSessionError::Database(
                turbocull_core::db::DatabaseError::PhotoEvidenceMismatch
            ))
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        let still_blocked: bool = connection
            .query_row(
                "SELECT rating = 5 AND metadata_hash = ?1 AND identity_status = 'ambiguous'
                 AND (SELECT count(*) FROM local_displaced_photos) = 0 FROM photos",
                [&old_key],
                |row| row.get(0),
            )
            .unwrap();
        assert!(still_blocked);
        drop(connection);
        assert_eq!(owner.unresolved_photo_alternatives(None).unwrap(), pending);
        owner
            .recover_root_arw_conflict(&locator, &old_key, &new_key, &version, choice)
            .unwrap();
        assert!(
            owner
                .unresolved_photo_alternatives(None)
                .unwrap()
                .is_empty()
        );
        let connection = rusqlite::Connection::open(&path).unwrap();
        let current: (String, u8, i64) = connection
            .query_row(
                "SELECT metadata_hash, rating, updated_at FROM photos",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        let archived: (String, u8, String) = connection
            .query_row(
                "SELECT metadata_hash, rating, resolution_kind FROM local_displaced_photos",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(current.0, new_key);
        assert_eq!(archived.0, old_key);
        assert_eq!(archived.1, 5);
        match choice {
            PhotoRecoveryChoice::NewOccupant => {
                assert_eq!(current.1, 0);
                assert_eq!(archived.2, "new_occupant");
            }
            PhotoRecoveryChoice::SamePhoto => {
                assert_eq!((current.1, current.2), (5, saved_at));
                assert_eq!(archived.2, "same_photo");
            }
        }
        drop(connection);
        owner
            .edit_photo(&new_key, &locator, PhotoDecision::Rating(3))
            .unwrap();
        drop(owner);

        let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
        reopened
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        assert!(
            reopened
                .unresolved_photo_alternatives(None)
                .unwrap()
                .is_empty()
        );
        let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
        assert_eq!((progress.existing, progress.conflicts), (1, 0));
        let connection = rusqlite::Connection::open(&path).unwrap();
        let ratings: (u8, u8) = connection
            .query_row(
                "SELECT photos.rating, local_displaced_photos.rating
                 FROM photos CROSS JOIN local_displaced_photos",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(ratings, (3, 5));
        assert_eq!(fs::read(&photo).unwrap(), replacement);
        assert_eq!(fs::read(&retained_original).unwrap(), original);
    }
}

#[test]
fn a_changed_group_member_prevents_all_group_edits() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("first.ARW"), &original).unwrap();
    fs::write(folder.join("second.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let metadata = read_tiff_metadata(original.as_slice()).unwrap();
    let first = RelativeLocator::new(vec!["first.ARW".into()]).unwrap();
    let second = RelativeLocator::new(vec!["second.ARW".into()]).unwrap();
    let first_key = metadata_hash(&first, &metadata).unwrap();
    let second_key = metadata_hash(&second, &metadata).unwrap();
    owner
        .edit_photo(&first_key, &first, PhotoDecision::Rating(5))
        .unwrap();
    let members = [
        PhotoKey {
            metadata_hash: &first_key,
            locator: &first,
        },
        PhotoKey {
            metadata_hash: &second_key,
            locator: &second,
        },
    ];
    fs::rename(folder.join("second.ARW"), root.0.join("retained.ARW")).unwrap();
    fs::write(folder.join("second.ARW"), &original).unwrap();
    assert!(matches!(
        owner.create_manual_stack("manual", &members),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionMismatch
        ))
    ));
    fs::remove_file(folder.join("second.ARW")).unwrap();
    assert!(matches!(
        owner.create_manual_stack("manual", &members),
        Err(FolderSessionError::Provider(_))
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.0.join("retained.ARW"), folder.join("second.ARW")).unwrap();
        assert!(matches!(
            owner.create_manual_stack("manual", &members),
            Err(FolderSessionError::Provider(
                ProviderError::InvalidReference
            ))
        ));
    }
    let connection = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    let retained: bool = connection
        .query_row(
            "SELECT (SELECT count(*) FROM stacks) = 0
         AND (SELECT count(*) FROM photos WHERE stack_id IS NOT NULL) = 0
         AND (SELECT rating FROM photos WHERE relative_path = 'first.ARW') = 5
         AND portable_generation = 3 FROM local_state",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(retained);
    assert_eq!(fs::read(folder.join("first.ARW")).unwrap(), original);
    assert_eq!(fs::read(root.0.join("retained.ARW")).unwrap(), original);
}

#[test]
fn filtered_selection_bulk_edits_recheck_every_file_and_survive_reopen() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let names = ["a.ARW", "b.ARW", "c.ARW"];
    let times: [&[u8; 20]; 3] = [
        b"2026:09:28 12:00:02\0",
        b"2026:09:28 12:00:00\0",
        b"2026:09:28 12:00:01\0",
    ];
    let mut originals = Vec::new();
    for (name, time) in names.iter().zip(times) {
        let bytes = synthetic_arw_header_at(time);
        fs::write(folder.join(name), &bytes).unwrap();
        originals.push(bytes);
    }
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let by_capture = PhotoView {
        order: PhotoOrder {
            field: SortField::CaptureTime,
            direction: SortDirection::Ascending,
        },
        ..PhotoView::default()
    };
    let page = owner
        .reviewable_root_photo_page(&by_capture, PageRequest::First)
        .unwrap();
    assert_eq!(
        page.photos
            .iter()
            .map(|photo| photo.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["b.ARW", "c.ARW", "a.ARW"]
    );
    let all: Vec<PhotoRecordKey> = owner
        .reviewable_root_photo_keys(&PhotoFilter::default())
        .unwrap();
    assert_eq!(all.len(), 3);
    assert!(matches!(
        owner.edit_photos(&all[..2], BulkEdit::Rating(4)),
        Ok(BulkEditOutcome::Changed { photos: 2, .. })
    ));
    let four = PhotoFilter {
        rating: Some(RatingRange::exactly(4).unwrap()),
        ..PhotoFilter::default()
    };
    let selected = owner.reviewable_root_photo_keys(&four).unwrap();
    assert_eq!(selected, all[..2]);
    let generation = owner.sync_status().unwrap().generation;

    fs::write(
        folder.join("b.ARW"),
        [originals[1].as_slice(), b"changed"].concat(),
    )
    .unwrap();
    assert!(matches!(
        owner.edit_photos(&selected, BulkEdit::ToggleKeep),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionMismatch
        ))
    ));
    assert_eq!(owner.sync_status().unwrap().generation, generation);
    let states = owner.selected_photo_states(&selected).unwrap();
    assert!(
        states
            .iter()
            .all(|state| state.rating == 4 && !state.tagged)
    );

    fs::write(folder.join("b.ARW"), &originals[1]).unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(matches!(
        owner.edit_photos(&selected, BulkEdit::ToggleKeep),
        Ok(BulkEditOutcome::Changed { photos: 2, .. })
    ));
    drop(owner);

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let kept_four = PhotoFilter {
        tag: TagFilter::Tagged,
        rating: Some(RatingRange::exactly(4).unwrap()),
        combine: FilterCombine::And,
    };
    assert_eq!(
        reopened.reviewable_root_photo_keys(&kept_four).unwrap(),
        selected
    );
    let unrated = reopened.selected_photo_states(&all[2..]).unwrap().remove(0);
    assert_eq!((unrated.rating, unrated.tagged), (0, false));
    for (name, original) in names.iter().zip(&originals) {
        assert_eq!(&fs::read(folder.join(name)).unwrap(), original);
    }
}

#[test]
fn legacy_decisions_require_version_recovery_before_native_edits() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    let path = owner.local_state_path();
    drop(owner);
    let legacy = rusqlite::Connection::open(&path).unwrap();
    legacy
        .execute_batch(
            "DROP TABLE local_portable_conflicts;
             DROP TABLE local_retired_photos;
                 DROP TABLE local_photo_alternatives;
             DROP TABLE local_operation_progress;
             DROP TABLE local_operation_journals;
             DROP TABLE local_unidentified_files;
             DROP TABLE local_displaced_photos;
             DROP TABLE local_photo_versions;
             PRAGMA user_version = 1;",
        )
        .unwrap();
    drop(legacy);

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert!(matches!(
        reopened.edit_photo(&key, &locator, PhotoDecision::Tagged(true)),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionUnavailable
        ))
    ));
    let progress = reopened
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!((progress.conflicts, progress.existing), (0, 1));
    reopened
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    let connection = rusqlite::Connection::open(&path).unwrap();
    let retained: bool = connection.query_row(
        "SELECT rating = 5 AND tagged = 1 AND presence_state = 'present'
         AND identity_status = 'unambiguous' AND (SELECT count(*) FROM local_photo_versions) = 1 FROM photos",
        [], |row| row.get(0),
    ).unwrap();
    assert!(retained);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}
