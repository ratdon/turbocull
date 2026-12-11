//! Folder binding, observation, rescans and version evidence.

use super::*;

#[test]
fn folder_binding_does_not_adopt_another_folders_decisions() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert!(matches!(
        database.bind_folder(b""),
        Err(DatabaseError::InvalidFolderIdentity)
    ));
    database.bind_folder(b"folder-one").unwrap();
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert!(matches!(
        reopened.bind_folder(b"folder-two"),
        Err(DatabaseError::FolderIdentityMismatch)
    ));
    assert!(matches!(
        reopened.edit_photo(
            "evidence",
            &RelativeLocator::new(vec!["photo.ARW".into()]).unwrap(),
            PhotoDecision::Rating(4)
        ),
        Err(DatabaseError::UnboundFolder)
    ));
    reopened.bind_folder(b"folder-one").unwrap();
}

#[test]
fn binding_refuses_an_unowned_database_with_existing_decisions() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('other', 'photo.ARW', 5, 1, 2)",
            [],
        )
        .unwrap();
    assert!(matches!(
        database.bind_folder(b"new-folder"),
        Err(DatabaseError::UnboundStateWithDecisions)
    ));
    let identities: i64 = database
        .connection
        .query_row("SELECT count(*) FROM local_state", [], |row| row.get(0))
        .unwrap();
    let rating: u8 = database
        .connection
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!((identities, rating), (0, 5));
    database
        .connection
        .execute("DELETE FROM photos", [])
        .unwrap();
    database
        .connection
        .execute(
            "INSERT INTO local_unidentified_files (relative_path, reason)
             VALUES ('unidentified.ARW', 'unknown')",
            [],
        )
        .unwrap();
    assert!(matches!(
        database.bind_folder(b"new-folder"),
        Err(DatabaseError::UnboundStateWithDecisions)
    ));
}

#[test]
fn observed_photos_keep_decisions_but_block_reused_paths() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        capture_subsec: Some("123".into()),
        ..CameraMetadata::default()
    };
    assert!(matches!(
        database.observe_photo(&locator, &metadata, Some(42)),
        Err(DatabaseError::UnboundFolder)
    ));
    database.bind_folder(b"photos").unwrap();
    let key = metadata_hash(&locator, &metadata).unwrap();
    assert_eq!(
        database
            .observe_photo(&locator, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::Inserted {
            metadata_hash: key.clone(),
            ambiguous: false
        }
    );
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert_eq!(
        database
            .observe_photo(&locator, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key.clone(),
            ambiguous: false
        }
    );
    assert_eq!(
        database
            .observe_photo(&locator, &metadata, Some(43))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    assert!(matches!(
        database.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let (rating, status, presence, generation): (u8, String, String, i64) = database
        .connection
        .query_row(
            "SELECT rating, identity_status, presence_state, portable_generation
                 FROM photos CROSS JOIN local_state WHERE relative_path = 'photo.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (rating, status.as_str(), presence.as_str(), generation),
        (4, "ambiguous", "missing", 3)
    );
    drop(database);
    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened
            .observe_photo(&locator, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
}

#[test]
fn missing_metadata_preserves_but_does_not_reuse_an_existing_decision() {
    // Lost metadata gives a name key (owner decision 2026-11-18): a changed key at a known
    // path, so the old decision is kept and waits for an explicit identity choice.
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    assert_ne!(
        metadata_hash(&locator, &CameraMetadata::default()).unwrap(),
        key
    );
    database
        .observe_photo(&locator, &metadata, Some(42))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert_eq!(
        database
            .observe_photo(&locator, &CameraMetadata::default(), Some(42))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    assert!(matches!(
        database.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let (rating, identity, generation): (u8, String, i64) = database
            .connection
            .query_row(
                "SELECT rating, identity_status, portable_generation FROM photos CROSS JOIN local_state",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
    assert_eq!((rating, identity.as_str(), generation), (4, "ambiguous", 3));

    let duplicate = RelativeLocator::new(vec!["other".into(), "photo.ARW".into()]).unwrap();
    assert!(matches!(
        database
            .observe_photo(&duplicate, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::Inserted {
            ambiguous: true,
            ..
        }
    ));
    assert!(matches!(
        database.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let old_status: String = database
        .connection
        .query_row(
            "SELECT identity_status FROM photos WHERE relative_path = 'photo.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_status, "ambiguous");
}

#[test]
fn recovered_header_clears_local_evidence_without_reassigning_a_saved_rating() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    let EditOutcome::Changed { updated_at, .. } = database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap()
    else {
        panic!("rating did not change");
    };
    database
        .note_unidentified_photo_versioned(
            &locator,
            UnidentifiedReason::Invalid,
            Some(3),
            Some(b"unreadable"),
        )
        .unwrap();
    assert!(matches!(
        database.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let (rating, edit_at, reason): (u8, i64, String) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, reason FROM photos
             JOIN local_unidentified_files USING(relative_path)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (rating, edit_at, reason.as_str()),
        (4, updated_at, "invalid")
    );
    assert_eq!(
        database
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"revalidated"))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key.clone(),
            ambiguous: false
        }
    );
    let (rating, edit_at, unidentified): (u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, (SELECT count(*) FROM local_unidentified_files)
             FROM photos",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((rating, edit_at, unidentified), (4, updated_at, 0));
    assert_eq!(
        database.observed_file_version(&key, &locator).unwrap(),
        b"revalidated"
    );
}

#[test]
fn rescan_retains_new_size_evidence_without_changing_a_rating_timestamp() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    database.observe_photo(&locator, &metadata, None).unwrap();
    let edit = database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    let EditOutcome::Changed { updated_at, .. } = edit else {
        panic!("expected a saved rating");
    };
    assert!(matches!(
        database
            .observe_photo(&locator, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::Existing {
            ambiguous: false,
            ..
        }
    ));
    let (rating, stored_size, stored_edit, generation): (u8, Option<i64>, i64, i64) = database
            .connection
            .query_row(
                "SELECT rating, file_size, updated_at, portable_generation FROM photos CROSS JOIN local_state",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
    assert_eq!(
        (rating, stored_size, stored_edit, generation),
        (4, Some(42), updated_at, 3)
    );
    assert_eq!(
        database
            .observe_photo(&locator, &metadata, Some(43))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
}

#[test]
fn duplicate_metadata_keys_leave_both_paths_independently_editable() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let first = RelativeLocator::new(vec!["one".into(), "photo.ARW".into()]).unwrap();
    let second = RelativeLocator::new(vec!["two".into(), "photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&first, &metadata).unwrap();
    assert_eq!(metadata_hash(&second, &metadata).unwrap(), key);
    assert!(matches!(
        database.observe_photo(&first, &metadata, Some(42)).unwrap(),
        ObservationOutcome::Inserted {
            ambiguous: false,
            ..
        }
    ));
    assert_eq!(
        database
            .observe_photo(&second, &metadata, Some(42))
            .unwrap(),
        ObservationOutcome::Inserted {
            metadata_hash: key.clone(),
            ambiguous: true
        }
    );
    assert_eq!(
        database.observe_photo(&first, &metadata, Some(42)).unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key.clone(),
            ambiguous: true
        }
    );
    database
        .edit_photo(&key, &first, PhotoDecision::Rating(2))
        .unwrap();
    database
        .edit_photo(&key, &second, PhotoDecision::Rating(5))
        .unwrap();
    let ratings: Vec<u8> = database
        .connection
        .prepare("SELECT rating FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ratings, [2, 5]);
    assert_eq!(
        database
            .observe_photo(&first, &CameraMetadata::default(), Some(42))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
}
