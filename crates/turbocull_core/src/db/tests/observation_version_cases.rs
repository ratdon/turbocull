use super::*;

#[test]
fn version_evidence_survives_restart_and_unchanged_rescans_are_noops() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    assert!(matches!(
        database.observed_file_version(&key, &locator),
        Err(DatabaseError::UnboundFolder)
    ));
    database.bind_folder(b"photos").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    let EditOutcome::Changed {
        updated_at,
        generation,
    } = database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap()
    else {
        panic!("expected a saved rating");
    };
    assert_eq!(generation, 2);
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened.observed_file_version(&key, &locator).unwrap(),
        b"original"
    );
    assert!(matches!(
        reopened.observed_file_version("other", &locator),
        Err(DatabaseError::PhotoNotFound)
    ));
    assert_eq!(
        reopened
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key,
            ambiguous: false
        }
    );
    let saved: (u8, i64, i64) = reopened
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(saved, (4, updated_at, generation));
}

#[test]
fn matching_key_refreshes_changed_version_but_missing_evidence_blocks_edits() {
    for current in [Some(b"replacement".as_slice()), None] {
        let directory = TestDirectory::new();
        let path = directory.database_path();
        let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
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
            panic!("expected a saved rating");
        };
        assert_eq!(
            database
                .observe_photo_versioned(&locator, &metadata, Some(42), current)
                .unwrap(),
            if current.is_some() {
                ObservationOutcome::Existing {
                    metadata_hash: key.clone(),
                    ambiguous: false,
                }
            } else {
                ObservationOutcome::ConflictingPath
            }
        );
        if current.is_none() {
            assert!(matches!(
                database.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
                Err(DatabaseError::PhotoNotFound)
            ));
            let alternatives = database.unresolved_photo_alternatives(None).unwrap();
            assert_eq!(alternatives.len(), 1);
            assert_eq!(alternatives[0].previous_hash, key);
            assert_eq!(alternatives[0].candidate_hash, key);
            assert_eq!(alternatives[0].file_version, None);
        }
        drop(database);
        let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
        reopened.bind_folder(b"photos").unwrap();
        assert_eq!(
            reopened
                .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
                .unwrap(),
            ObservationOutcome::Existing {
                metadata_hash: key.clone(),
                ambiguous: false
            }
        );
        assert!(
            reopened
                .unresolved_photo_alternatives(None)
                .unwrap()
                .is_empty()
        );
        let retained: (u8, i64, String, i64, Vec<u8>) = reopened.connection.query_row(
                "SELECT rating, updated_at, presence_state, portable_generation, version
                 FROM photos JOIN local_photo_versions USING (relative_path) CROSS JOIN local_state",
                [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            ).unwrap();
        assert_eq!(
            retained,
            (
                4,
                updated_at,
                "present".into(),
                if current.is_some() { 2 } else { 4 },
                b"original".to_vec(),
            )
        );
    }
}

#[test]
fn native_matching_key_refreshes_size_without_changing_the_decision_time() {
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
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"old"))
        .unwrap();
    let EditOutcome::Changed { updated_at, .. } = database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap()
    else {
        panic!("expected a saved rating");
    };
    assert_eq!(
        database
            .observe_photo_versioned(&locator, &metadata, Some(43), Some(b"new"))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key.clone(),
            ambiguous: false
        }
    );
    let saved: (u8, i64, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, file_size, portable_generation
                 FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(saved, (4, updated_at, 43, 3));
    assert_eq!(
        database.observed_file_version(&key, &locator).unwrap(),
        b"new"
    );
}

#[test]
fn only_the_exact_stored_version_confirms_a_photo_without_its_metadata() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let named = RelativeLocator::new(vec!["named.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let name_key = metadata_hash(&named, &CameraMetadata::default()).unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    database
        .observe_photo_versioned(&named, &CameraMetadata::default(), Some(7), Some(b"named"))
        .unwrap();
    let generation = |database: &LocalDatabase| -> i64 {
        database
            .connection
            .query_row("SELECT portable_generation FROM local_state", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    let before = generation(&database);
    assert_eq!(
        database
            .observe_unchanged_photo(&locator, Some(42), b"original")
            .unwrap(),
        Some((
            ObservationOutcome::Existing {
                metadata_hash: key,
                ambiguous: false
            },
            false
        ))
    );
    assert_eq!(
        database
            .observe_unchanged_photo(&named, Some(7), b"named")
            .unwrap(),
        Some((
            ObservationOutcome::Existing {
                metadata_hash: name_key,
                ambiguous: false
            },
            true
        ))
    );
    assert_eq!(generation(&database), before);

    // Another version (an edit, or a FAT file-index change) or an unknown path is not
    // proven; the scan reads the file instead.
    for (path, version) in [(&locator, &b"other"[..]), (&locator, b"original\0")] {
        assert_eq!(
            database
                .observe_unchanged_photo(path, Some(42), version)
                .unwrap(),
            None
        );
    }
    let absent = RelativeLocator::new(vec!["absent.ARW".into()]).unwrap();
    assert_eq!(
        database
            .observe_unchanged_photo(&absent, Some(42), b"original")
            .unwrap(),
        None
    );
    assert!(matches!(
        database.observe_unchanged_photo(&locator, Some(42), b""),
        Err(DatabaseError::InvalidFileVersion)
    ));

    // A pending identity review at the path is never confirmed by the stored version.
    let replacement = CameraMetadata {
        capture_time: Some("2026:02:26 15:00:00".into()),
        ..metadata
    };
    assert_eq!(
        database
            .observe_photo_versioned(&locator, &replacement, Some(43), Some(b"replacement"))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    assert_eq!(
        database
            .observe_unchanged_photo(&locator, Some(42), b"original")
            .unwrap(),
        None
    );
}

#[test]
fn a_batch_observes_in_order_and_writes_nothing_when_one_fails() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let observation = |folder: &str, metadata: &CameraMetadata, version: &[u8]| PhotoObservation {
        locator: RelativeLocator::new(vec![folder.into(), "photo.ARW".into()]).unwrap(),
        metadata: CameraMetadata {
            model: metadata.model.clone(),
            capture_time: metadata.capture_time.clone(),
            ..CameraMetadata::default()
        },
        size_bytes: Some(42),
        version: Some(version.to_vec()),
    };
    let photo_count = |database: &LocalDatabase| -> i64 {
        database
            .connection
            .query_row("SELECT count(*) FROM photos", [], |row| row.get(0))
            .unwrap()
    };

    let failing = [
        observation("one", &metadata, b"a"),
        observation("two", &metadata, b""),
    ];
    assert!(matches!(
        database.observe_photos_versioned(&failing),
        Err(DatabaseError::InvalidFileVersion)
    ));
    assert_eq!(photo_count(&database), 0);

    let key = metadata_hash(&failing[0].locator, &metadata).unwrap();
    let batch = [
        observation("one", &metadata, b"a"),
        observation("two", &metadata, b"b"),
    ];
    assert_eq!(
        database.observe_photos_versioned(&batch).unwrap(),
        [
            ObservationOutcome::Inserted {
                metadata_hash: key.clone(),
                ambiguous: false
            },
            ObservationOutcome::Inserted {
                metadata_hash: key.clone(),
                ambiguous: true
            },
        ]
    );
    assert_eq!(photo_count(&database), 2);
    assert_eq!(
        database
            .observe_unchanged_photo(&batch[0].locator, Some(42), b"a")
            .unwrap(),
        Some((
            ObservationOutcome::Existing {
                metadata_hash: key,
                ambiguous: true
            },
            false
        ))
    );
}
