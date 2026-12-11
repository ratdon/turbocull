//! Schema migrations from every earlier version.

use super::*;

#[test]
fn migrates_v7_by_adding_only_the_conflict_table() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('key', 'photo.ARW', 3, 1, 5);
                 INSERT INTO local_retired_photos VALUES ('old', 'old.ARW', 'op', 4);
                 DROP TABLE local_portable_conflicts; PRAGMA user_version = 7;",
        )
        .unwrap();
    drop(database);
    let mut upgraded = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    upgraded.bind_folder(b"folder").unwrap();
    assert_eq!(upgraded.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(decision(&upgraded, "photo.ARW"), (3, false, 5));
    assert_eq!(upgraded.portable_conflict_count().unwrap(), 0);
    let retired: i64 = upgraded
        .connection
        .query_row("SELECT count(*) FROM local_retired_photos", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(retired, 1);
}

#[test]
fn migrates_v1_without_inventing_versions_and_revalidates_a_matching_key() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let old = Connection::open(&path).unwrap();
    old.execute_batch(DECISION_SCHEMA_V1).unwrap();
    old.execute_batch(LOCAL_STATE_V1).unwrap();
    old.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    old.pragma_update(None, "user_version", 1).unwrap();
    old.execute(
        "INSERT INTO local_state (id, folder_identity, portable_generation,
             last_published_generation, pending_sync) VALUES (1, ?1, 7, 3, 1)",
        [b"photos".as_slice()],
    )
    .unwrap();
    old.execute_batch(
            "INSERT INTO stacks (id, user_modified, created_at, updated_at) VALUES ('manual', 1, 10, 20);
             INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
             last_written_digest, updated_at) VALUES ('photo.xmp', 1, 0, 'retained', 30);",
        ).unwrap();
    old.execute(
            "INSERT INTO photos (metadata_hash, relative_path, file_size, rating, tagged,
             stack_id, stack_order, created_at, updated_at) VALUES (?1, 'photo.ARW', 42, 5, 1, 'manual', 2, 10, 20)",
            [&key],
        ).unwrap();
    drop(old);

    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert_eq!(database.schema_version().unwrap(), SCHEMA_VERSION);
    database.bind_folder(b"photos").unwrap();
    let preserved: bool = database.connection.query_row(
            "SELECT rating = 5 AND tagged = 1 AND stack_id = 'manual' AND stack_order = 2
             AND photos.created_at = 10 AND photos.updated_at = 20 AND identity_status = 'unambiguous'
             AND portable_generation = 7 AND last_published_generation = 3 AND pending_sync = 1
             AND (SELECT count(*) FROM local_photo_versions) = 0
             AND (SELECT user_modified = 1 AND updated_at = 20 FROM stacks WHERE id = 'manual')
             AND (SELECT purge_eligible = 0 AND last_written_digest = 'retained'
                  FROM xmp_sidecars WHERE relative_path = 'photo.xmp')
             FROM photos CROSS JOIN local_state",
            [],
            |row| row.get(0),
        ).unwrap();
    assert!(preserved);
    assert!(matches!(
        database.observed_file_version(&key, &locator),
        Err(DatabaseError::FileVersionUnavailable)
    ));
    assert_eq!(
        database
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"current"))
            .unwrap(),
        ObservationOutcome::Existing {
            metadata_hash: key.clone(),
            ambiguous: false
        }
    );
    let retained: bool = database
        .connection
        .query_row(
            "SELECT rating = 5 AND tagged = 1 AND stack_id = 'manual' AND stack_order = 2
             AND updated_at = 20 AND identity_status = 'unambiguous' AND presence_state = 'present'
             AND portable_generation = 7 AND (SELECT count(*) FROM local_photo_versions) = 1
             FROM photos CROSS JOIN local_state",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(retained);
    drop(database);
    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened.observed_file_version(&key, &locator).unwrap(),
        b"current"
    );
    let preserved: (u8, bool, String, i64, i64, i64, i64, i64) = reopened
        .connection
        .query_row(
            "SELECT rating, tagged, stack_id, stack_order, created_at, updated_at,
                 portable_generation, (SELECT count(*) FROM local_displaced_photos
                     WHERE file_version IS NULL AND resolution_kind = 'same_photo')
                 FROM photos CROSS JOIN local_state",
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
    assert_eq!(preserved, (5, true, "manual".into(), 2, 10, 20, 7, 0));
}

#[test]
fn migrates_v2_without_losing_versions_or_decisions() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    drop(database);
    let v2 = Connection::open(&path).unwrap();
    v2.execute_batch(
        "DROP TABLE local_portable_conflicts;
             DROP TABLE local_retired_photos;
                 DROP TABLE local_photo_alternatives;
             DROP TABLE local_operation_progress;
             DROP TABLE local_operation_journals;
             DROP TABLE local_unidentified_files;
             DROP TABLE local_displaced_photos;
             PRAGMA user_version = 2;",
    )
    .unwrap();
    drop(v2);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(
        reopened.observed_file_version(&key, &locator).unwrap(),
        b"original"
    );
    let saved: (u8, i64, i64) = reopened
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(saved.0, 4);
    assert_eq!(saved.2, 2);
    assert!(saved.1 > 0);
}

#[test]
fn migrates_v3_with_decisions_and_native_versions_unchanged() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original"))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    let before: (u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    drop(database);

    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP TABLE local_portable_conflicts;
             DROP TABLE local_retired_photos;
                 DROP TABLE local_photo_alternatives;
             DROP TABLE local_operation_progress;
             DROP TABLE local_operation_journals;
             DROP TABLE local_unidentified_files;
             PRAGMA user_version = 3;",
    )
    .unwrap();
    drop(old);
    let mut upgraded = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    upgraded.bind_folder(b"folder").unwrap();
    assert_eq!(upgraded.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(
        upgraded.observed_file_version(&key, &locator).unwrap(),
        b"original"
    );
    let after: (u8, i64, i64) = upgraded
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after, before);
    let unidentified = RelativeLocator::new(vec!["invalid.ARW".into()]).unwrap();
    upgraded
        .note_unidentified_photo_versioned(
            &unidentified,
            UnidentifiedReason::Invalid,
            Some(3),
            Some(b"invalid"),
        )
        .unwrap();
    let reason: String = upgraded
        .connection
        .query_row(
            "SELECT reason FROM local_unidentified_files WHERE relative_path = 'invalid.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reason, "invalid");
}

#[test]
fn migrates_v4_without_losing_decisions_or_local_records() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"native"))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    let before: (u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    drop(database);

    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "DROP TABLE local_portable_conflicts;
             DROP TABLE local_retired_photos;
                 DROP TABLE local_photo_alternatives;
             DROP TABLE local_operation_progress;
             DROP TABLE local_operation_journals;
             PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(old);

    let mut upgraded = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    upgraded.bind_folder(b"folder").unwrap();
    assert_eq!(upgraded.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(
        upgraded.observed_file_version(&key, &locator).unwrap(),
        b"native"
    );
    let after: (u8, i64, i64) = upgraded
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after, before);
    upgraded
        .connection
        .execute(
            "INSERT INTO local_operation_journals (id, kind, plan_version, plan)
                 VALUES ('transfer', 'move', 1, ?1)",
            [b"planned bundle".as_slice()],
        )
        .unwrap();
    assert!(
        upgraded
            .connection
            .execute(
                "INSERT INTO local_operation_progress (journal_id, sequence, stage)
                 VALUES ('missing', 1, 'planned')",
                [],
            )
            .is_err()
    );
    drop(upgraded);

    let reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert_eq!(
        LocalDatabase::stored_folder_identity(&path).unwrap(),
        Some(b"folder".to_vec())
    );
    let plan: Vec<u8> = reopened
        .connection
        .query_row(
            "SELECT plan FROM local_operation_journals WHERE id = 'transfer'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(plan, b"planned bundle");
}

#[test]
fn migrates_v5_with_decisions_and_operation_plan_unchanged() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let key = metadata_hash(&locator, &metadata).unwrap();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"native"))
        .unwrap();
    database
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    database
        .prepare_operation("transfer", OperationKind::Move, 1, b"retained plan")
        .unwrap();
    let before: (u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    drop(database);

    let v5 = Connection::open(&path).unwrap();
    v5.execute_batch(
        "DROP TABLE local_portable_conflicts; DROP TABLE local_retired_photos;
                 DROP TABLE local_photo_alternatives; PRAGMA user_version = 5",
    )
    .unwrap();
    drop(v5);
    assert_eq!(
        LocalDatabase::stored_folder_identity(&path).unwrap(),
        Some(b"folder".to_vec())
    );

    let mut upgraded = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    upgraded.bind_folder(b"folder").unwrap();
    assert_eq!(upgraded.schema_version().unwrap(), SCHEMA_VERSION);
    let after: (u8, i64, i64) = upgraded
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(
        upgraded.observed_file_version(&key, &locator).unwrap(),
        b"native"
    );
    assert_eq!(
        upgraded.operation_plan("transfer").unwrap(),
        Some(OperationJournalPlan {
            kind: OperationKind::Move,
            version: 1,
            payload: b"retained plan".to_vec(),
        })
    );
    assert!(
        upgraded
            .unresolved_photo_alternatives(None)
            .unwrap()
            .is_empty()
    );
}
