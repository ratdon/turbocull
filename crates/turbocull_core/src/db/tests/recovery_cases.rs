//! Changed-key candidates and explicit identity recovery.

use super::*;

#[test]
fn unresolved_changed_key_candidates_survive_restart_without_inheriting_decisions() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let first = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:41".into()),
        ..CameraMetadata::default()
    };
    let second = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:42".into()),
        ..CameraMetadata::default()
    };
    let original_hash = metadata_hash(&locator, &metadata).unwrap();
    let first_hash = metadata_hash(&locator, &first).unwrap();
    let second_hash = metadata_hash(&locator, &second).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    database
        .edit_photo(&original_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    for (candidate, size, version) in [
        (&first, 43, b"first".as_slice()),
        (&second, 44, b"second".as_slice()),
    ] {
        assert_eq!(
            database
                .observe_photo_versioned(&locator, candidate, Some(size), Some(version))
                .unwrap(),
            ObservationOutcome::ConflictingPath
        );
    }
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert!(matches!(
        reopened.unresolved_photo_alternatives(None),
        Err(DatabaseError::UnboundFolder)
    ));
    reopened.bind_folder(b"photos").unwrap();
    let alternatives = reopened.unresolved_photo_alternatives(None).unwrap();
    assert_eq!(alternatives.len(), 2);
    assert!(
        reopened
            .is_unresolved_photo_alternative(&alternatives[0])
            .unwrap()
    );
    assert_eq!(alternatives[0].previous_rating, 4);
    assert!(!alternatives[0].previous_tagged);
    assert_eq!(alternatives[0].previous_capture_time, metadata.capture_time);
    assert_eq!(alternatives[0].previous_model, metadata.model);
    assert_eq!(alternatives[0].previous_file_size, Some(42));
    let mut stale = alternatives[0].clone();
    stale.previous_rating = 0;
    assert!(!reopened.is_unresolved_photo_alternative(&stale).unwrap());
    stale = alternatives[0].clone();
    stale.file_version = Some(b"stale".to_vec());
    assert!(!reopened.is_unresolved_photo_alternative(&stale).unwrap());
    for (hash, size, version) in [
        (&first_hash, 43, b"first".as_slice()),
        (&second_hash, 44, b"second".as_slice()),
    ] {
        assert!(alternatives.iter().any(|alternative| {
            alternative.relative_path == "photo.ARW"
                && alternative.previous_hash == original_hash
                && alternative.candidate_hash == *hash
                && alternative.file_size == Some(size)
                && alternative.file_version.as_deref() == Some(version)
        }));
    }
    assert_eq!(
        reopened
            .unresolved_photo_alternatives(Some((
                &alternatives[0].relative_path,
                &alternatives[0].candidate_hash,
            )))
            .unwrap(),
        alternatives[1..]
    );
    for (hash, size, version) in [
        (&first_hash, 43, b"first".as_slice()),
        (&second_hash, 44, b"second".as_slice()),
    ] {
        let saved: (i64, Vec<u8>) = reopened
            .connection
            .query_row(
                "SELECT file_size, file_version FROM local_photo_alternatives
                     WHERE relative_path = ?1 AND candidate_hash = ?2",
                params!["photo.ARW", hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(saved, (size, version.to_vec()));
    }
    let retained: (String, u8, i64, i64) = reopened
        .connection
        .query_row(
            "SELECT metadata_hash, rating, portable_generation,
                 (SELECT count(*) FROM local_photo_alternatives)
                 FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(retained, (original_hash.clone(), 4, 3, 2));
    let saved_at: i64 = reopened
        .connection
        .query_row("SELECT updated_at FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!(alternatives[0].previous_updated_at, saved_at);
    assert_eq!(
        reopened
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"returned"))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: original_hash,
            ambiguous: false,
        }
    );
    assert!(
        reopened
            .unresolved_photo_alternatives(None)
            .unwrap()
            .is_empty()
    );
    let restored: (u8, i64, String) = reopened
        .connection
        .query_row(
            "SELECT rating, updated_at, presence_state FROM photos",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(restored, (4, saved_at, "present".into()));
}

#[test]
fn pending_alternative_reads_page_after_a_large_number_of_candidates() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    for index in 0..130 {
        let candidate = CameraMetadata {
            model: Some("ILCE-1".into()),
            capture_time: Some("2026:02:26 14:59:41".into()),
            capture_subsec: Some(format!("{index:03}")),
            ..CameraMetadata::default()
        };
        assert_eq!(
            database
                .observe_photo_versioned(&locator, &candidate, Some(43), Some(b"candidate"))
                .unwrap(),
            ObservationOutcome::ConflictingPath
        );
    }
    let first = database.unresolved_photo_alternatives(None).unwrap();
    assert_eq!(first.len(), 128);
    let last = first.last().unwrap();
    let second = database
        .unresolved_photo_alternatives(Some((&last.relative_path, &last.candidate_hash)))
        .unwrap();
    assert_eq!(second.len(), 2);
    let last = second.last().unwrap();
    assert!(
        database
            .unresolved_photo_alternatives(Some((&last.relative_path, &last.candidate_hash)))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn explicit_recovery_retains_the_old_decision_without_rating_the_new_occupant() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let replacement_metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:41".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let replacement_key = metadata_hash(&locator, &replacement_metadata).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert!(matches!(
        database.recover_photo_versioned(&locator, &key, &metadata, Some(42), b"original"),
        Err(DatabaseError::PhotoNotInConflict)
    ));
    assert_eq!(
        database
            .observe_photo_versioned(
                &locator,
                &replacement_metadata,
                Some(42),
                Some(b"replacement")
            )
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    assert_eq!(
        database.unresolved_photo_alternatives(None).unwrap().len(),
        1
    );
    database
        .connection
        .execute(
            "UPDATE local_state SET portable_generation = ?1",
            [i64::MAX],
        )
        .unwrap();
    assert!(matches!(
        database.recover_photo_versioned(
            &locator,
            &key,
            &replacement_metadata,
            Some(42),
            b"replacement"
        ),
        Err(DatabaseError::GenerationExhausted)
    ));
    let rolled_back: bool = database
        .connection
        .query_row(
            "SELECT metadata_hash = ?1 AND rating = 4 AND
                 (SELECT count(*) FROM local_displaced_photos) = 0
                 FROM photos WHERE relative_path = 'photo.ARW'",
            [&key],
            |row| row.get(0),
        )
        .unwrap();
    assert!(rolled_back);
    assert_eq!(
        database.unresolved_photo_alternatives(None).unwrap().len(),
        1
    );
    database
        .connection
        .execute("UPDATE local_state SET portable_generation = 3", [])
        .unwrap();
    assert!(matches!(
        database.recover_photo_versioned(
            &locator,
            &key,
            &replacement_metadata,
            Some(42),
            b"replacement"
        ),
        Ok(ObservationOutcome::Inserted { .. })
    ));
    assert!(
        database
            .unresolved_photo_alternatives(None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        database
            .observed_file_version(&replacement_key, &locator)
            .unwrap(),
        b"replacement"
    );
    let retained: (u8, Vec<u8>) = database
            .connection
            .query_row(
                "SELECT rating, file_version FROM local_displaced_photos WHERE relative_path = 'photo.ARW'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
    assert_eq!(retained, (4, b"original".to_vec()));
    let resolution: String = database
        .connection
        .query_row(
            "SELECT resolution_kind FROM local_displaced_photos",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(resolution, "new_occupant");
    let current: u8 = database
        .connection
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!(current, 0);
    drop(database);
    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened
            .observe_photo_versioned(
                &locator,
                &replacement_metadata,
                Some(42),
                Some(b"replacement")
            )
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: replacement_key,
            ambiguous: false
        }
    );
}

#[test]
fn confirmed_continuity_keeps_the_latest_decision_and_group_across_key_change() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let first = RelativeLocator::new(vec!["first.ARW".into()]).unwrap();
    let second = RelativeLocator::new(vec!["second.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let updated_metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:41".into()),
        ..CameraMetadata::default()
    };
    let old_key = metadata_hash(&first, &metadata).unwrap();
    let new_key = metadata_hash(&first, &updated_metadata).unwrap();
    let other_key = metadata_hash(&second, &metadata).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .observe_photo_versioned(&first, &metadata, Some(42), Some(b"first"))
        .unwrap();
    database
        .observe_photo_versioned(&second, &metadata, Some(42), Some(b"second"))
        .unwrap();
    database
        .edit_photo(&old_key, &first, PhotoDecision::Rating(5))
        .unwrap();
    database
        .edit_photo(&old_key, &first, PhotoDecision::Tagged(true))
        .unwrap();
    database
        .create_manual_stack(
            "manual",
            &[
                PhotoKey {
                    metadata_hash: &old_key,
                    locator: &first,
                },
                PhotoKey {
                    metadata_hash: &other_key,
                    locator: &second,
                },
            ],
        )
        .unwrap();
    let saved: (u8, bool, String, i64, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, tagged, stack_id, stack_order, created_at, updated_at
                 FROM photos WHERE relative_path = 'first.ARW'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        database
            .observe_photo_versioned(&first, &updated_metadata, Some(43), Some(b"changed"))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    assert_eq!(
        database.unresolved_photo_alternatives(None).unwrap().len(),
        1
    );
    database
        .connection
        .execute(
            "UPDATE local_state SET portable_generation = ?1",
            [i64::MAX],
        )
        .unwrap();
    assert!(matches!(
        database.confirm_photo_continuity_versioned(
            &first,
            &old_key,
            &updated_metadata,
            None,
            b"changed",
        ),
        Err(DatabaseError::GenerationExhausted)
    ));
    let rolled_back: bool = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM local_displaced_photos) = 0
                 AND metadata_hash = ?1 AND rating = 5 AND identity_status = 'ambiguous'
                 FROM photos WHERE relative_path = 'first.ARW'",
            [&old_key],
            |row| row.get(0),
        )
        .unwrap();
    assert!(rolled_back);
    assert_eq!(
        database.unresolved_photo_alternatives(None).unwrap().len(),
        1
    );
    database
        .connection
        .execute("UPDATE local_state SET portable_generation = 6", [])
        .unwrap();
    assert_eq!(
        database
            .confirm_photo_continuity_versioned(
                &first,
                &old_key,
                &updated_metadata,
                None,
                b"changed",
            )
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: new_key.clone(),
            ambiguous: false
        }
    );
    assert!(
        database
            .unresolved_photo_alternatives(None)
            .unwrap()
            .is_empty()
    );
    let current: (String, u8, bool, String, i64, i64, i64, i64) = database
        .connection
        .query_row(
            "SELECT metadata_hash, rating, tagged, stack_id, stack_order, created_at,
                 updated_at, portable_generation FROM photos CROSS JOIN local_state
                 WHERE relative_path = 'first.ARW'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        current,
        (
            new_key.clone(),
            saved.0,
            saved.1,
            saved.2.clone(),
            saved.3,
            saved.4,
            saved.5,
            7,
        )
    );
    let known_size: i64 = database
        .connection
        .query_row(
            "SELECT file_size FROM photos WHERE relative_path = 'first.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(known_size, 42);
    let archived: (String, u8, String, i64, Vec<u8>, String, Vec<u8>) = database
        .connection
        .query_row(
            "SELECT metadata_hash, rating, stack_id, updated_at, file_version,
                 resolution_kind, replacement_version FROM local_displaced_photos",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        archived,
        (
            old_key,
            5,
            "manual".into(),
            saved.5,
            b"first".to_vec(),
            "same_photo".into(),
            b"changed".to_vec(),
        )
    );
    drop(database);
    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened.observed_file_version(&new_key, &first).unwrap(),
        b"changed"
    );
    let EditOutcome::Changed { updated_at, .. } = reopened
        .edit_photo_at(&new_key, &first, PhotoDecision::Rating(4), saved.5)
        .unwrap()
    else {
        panic!("expected a new decision after recovery");
    };
    assert!(updated_at > saved.5);
}
