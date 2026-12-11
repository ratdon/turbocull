//! Review pages, decision edits, generations and manual groups.

use super::*;

#[test]
fn the_view_index_pages_in_view_order_and_key_lookups_keep_the_requested_order() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    // 40 photos, more than one page, and two batch boundaries for the key lookup.
    for index in 0..250 {
        let locator = RelativeLocator::new(vec![format!("{index:03}.ARW")]).unwrap();
        database
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"version"))
            .unwrap();
    }
    let view = PhotoView::default();

    // Paging with the cursor covers every photo exactly once, in view order.
    let whole = database.reviewable_root_photo_index(&view).unwrap();
    assert_eq!(whole.len(), 250);
    let mut paged = Vec::new();
    let mut cursor = None;
    loop {
        let page = database
            .reviewable_root_photo_index_page(&view, cursor.as_ref(), 60)
            .unwrap();
        if page.is_empty() {
            break;
        }
        cursor = page.last().map(|(_, cursor)| cursor.clone());
        paged.extend(page.into_iter().map(|(key, _)| key));
    }
    assert_eq!(
        paged, whole,
        "paged listing must match the whole-view order"
    );

    // Records come back in the order the keys were given, across batches.
    let keys: Vec<PhotoRecordKey> = whole.iter().rev().take(210).cloned().collect();
    let records = database.reviewable_photos_by_keys(&keys).unwrap();
    assert_eq!(records.len(), 210);
    let requested: Vec<&str> = keys.iter().map(|key| key.relative_path.as_str()).collect();
    let resolved: Vec<&str> = records
        .iter()
        .map(|photo| photo.relative_path.as_str())
        .collect();
    assert_eq!(resolved, requested);

    // A key that is gone leaves the result short, which is how the caller learns its
    // index no longer matches.
    let mut stale = keys.clone();
    stale.truncate(10);
    stale.push(PhotoRecordKey {
        metadata_hash: keys[0].metadata_hash.clone(),
        relative_path: "999.ARW".into(),
    });
    assert_eq!(
        database.reviewable_photos_by_keys(&stale).unwrap().len(),
        10
    );
}

#[test]
fn reviewable_root_photos_page_excludes_uncertain_targets() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert!(matches!(
        database.reviewable_root_photos(None),
        Err(DatabaseError::UnboundFolder)
    ));
    database.bind_folder(b"folder").unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    for index in 0..133 {
        let locator = RelativeLocator::new(vec![format!("{index:03}.ARW")]).unwrap();
        database
            .observe_photo_versioned(&locator, &metadata, Some(42), Some(b"version"))
            .unwrap();
    }
    let first = RelativeLocator::new(vec!["000.ARW".into()]).unwrap();
    let key = metadata_hash(&first, &metadata).unwrap();
    let before = database.reviewable_root_photos(None).unwrap();
    assert!(database.is_reviewable_root_photo(&before[0]).unwrap());
    let mut stale = before[0].clone();
    stale.file_version = b"stale".to_vec();
    assert!(!database.is_reviewable_root_photo(&stale).unwrap());
    stale = before[0].clone();
    stale.metadata_hash.push('0');
    assert!(!database.is_reviewable_root_photo(&stale).unwrap());
    database
        .edit_photo(&key, &first, PhotoDecision::Rating(4))
        .unwrap();
    database
        .edit_photo(&key, &first, PhotoDecision::Tagged(true))
        .unwrap();
    let conflict = RelativeLocator::new(vec!["001.ARW".into()]).unwrap();
    let replacement = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:41".into()),
        ..CameraMetadata::default()
    };
    assert_eq!(
        database
            .observe_photo_versioned(&conflict, &replacement, Some(43), Some(b"other"))
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    let unidentified = RelativeLocator::new(vec!["002.ARW".into()]).unwrap();
    database
        .note_unidentified_photo_versioned(
            &unidentified,
            UnidentifiedReason::Invalid,
            Some(3),
            Some(b"invalid"),
        )
        .unwrap();
    database
        .connection
        .execute(
            "UPDATE photos SET presence_state = 'missing' WHERE relative_path = '003.ARW'",
            [],
        )
        .unwrap();
    let without_version = RelativeLocator::new(vec!["133.ARW".into()]).unwrap();
    database
        .observe_photo_versioned(&without_version, &metadata, Some(42), None)
        .unwrap();
    let nested = RelativeLocator::new(vec!["nested".into(), "photo.ARW".into()]).unwrap();
    database
        .observe_photo_versioned(&nested, &metadata, Some(42), Some(b"version"))
        .unwrap();
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"folder").unwrap();
    assert!(reopened.is_reviewable_root_photo(&before[0]).unwrap());
    for excluded in &before[1..4] {
        assert!(!reopened.is_reviewable_root_photo(excluded).unwrap());
    }
    let page = reopened.reviewable_root_photos(None).unwrap();
    assert_eq!(page.len(), 128);
    assert_eq!(page[0].relative_path, "000.ARW");
    assert_eq!(page[0].metadata_hash, key);
    assert_eq!((page[0].rating, page[0].tagged), (4, true));
    assert_eq!(page[0].file_version, b"version");
    let remaining = reopened
        .reviewable_root_photos(Some(&page.last().unwrap().relative_path))
        .unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(remaining.last().unwrap().relative_path, "132.ARW");
    assert!(
        reopened
            .reviewable_root_photos(Some("132.ARW"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn failed_observation_generation_rolls_back_insert() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
            .connection
            .execute_batch("CREATE TRIGGER fail_observation BEFORE UPDATE ON local_state BEGIN SELECT RAISE(FAIL, 'disk failure'); END;")
            .unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:02:26 14:59:40".into()),
        ..CameraMetadata::default()
    };
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    assert!(matches!(
        database.observe_photo_versioned(&locator, &metadata, Some(42), Some(b"original")),
        Err(DatabaseError::Sqlite(_))
    ));
    let (count, versions, generation): (i64, i64, i64) = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos), (SELECT count(*) FROM local_photo_versions),
                 portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((count, versions, generation), (0, 0, 0));
    assert!(matches!(
        database.observe_photo_versioned(&locator, &metadata, Some(42), Some(b"")),
        Err(DatabaseError::InvalidFileVersion)
    ));
    assert!(matches!(
        database.observe_photo(&locator, &metadata, Some(u64::MAX)),
        Err(DatabaseError::InvalidFileSize)
    ));
}

#[test]
fn decision_edits_advance_generation_only_after_a_real_change() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('same', 'one.ARW', 5, 5), ('same', 'two.ARW', 5, 5)",
            [],
        )
        .unwrap();
    let one = RelativeLocator::new(vec!["one.ARW".into()]).unwrap();
    let two = RelativeLocator::new(vec!["two.ARW".into()]).unwrap();
    assert_eq!(
        database
            .edit_photo_at("same", &one, PhotoDecision::Rating(4), 10)
            .unwrap(),
        EditOutcome::Changed {
            updated_at: 10,
            generation: 1
        }
    );
    assert_eq!(
        database
            .edit_photo_at("same", &two, PhotoDecision::Tagged(true), 10)
            .unwrap(),
        EditOutcome::Changed {
            updated_at: 11,
            generation: 2
        }
    );
    assert_eq!(
        database
            .edit_photo_at("same", &one, PhotoDecision::Rating(4), 10)
            .unwrap(),
        EditOutcome::Unchanged
    );
    let (rating, tagged, updated_at): (u8, bool, i64) = database
        .connection
        .query_row(
            "SELECT rating, tagged, updated_at FROM photos WHERE relative_path = 'one.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let (generation, pending_sync): (i64, bool) = database
        .connection
        .query_row(
            "SELECT portable_generation, pending_sync FROM local_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, tagged, updated_at), (4, false, 10));
    assert_eq!((generation, pending_sync), (2, true));
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened
            .edit_photo_at("same", &one, PhotoDecision::Tagged(true), 10)
            .unwrap(),
        EditOutcome::Changed {
            updated_at: 12,
            generation: 3
        }
    );
}

#[test]
fn invalid_and_stale_edits_leave_decisions_untouched() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('current', 'photo.ARW', 1, 1)",
            [],
        )
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    assert!(matches!(
        database.edit_photo("current", &locator, PhotoDecision::Rating(6)),
        Err(DatabaseError::InvalidRating(6))
    ));
    assert!(matches!(
        database.edit_photo("old", &locator, PhotoDecision::Rating(5)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let (rating, generation): (u8, i64) = database
        .connection
        .query_row(
            "SELECT rating, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, generation), (0, 0));
}

#[test]
fn failed_commit_rolls_back_the_photo_and_generation() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('evidence', 'photo.ARW', 1, 1)",
            [],
        )
        .unwrap();
    database
            .connection
            .execute_batch("CREATE TRIGGER fail_generation BEFORE UPDATE ON local_state BEGIN SELECT RAISE(FAIL, 'disk failure'); END;")
            .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    assert!(matches!(
        database.edit_photo("evidence", &locator, PhotoDecision::Rating(4)),
        Err(DatabaseError::Sqlite(_))
    ));
    let (rating, updated_at, generation): (u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT rating, updated_at, portable_generation FROM photos CROSS JOIN local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((rating, updated_at, generation), (0, 1, 0));
}

#[test]
fn manual_stack_membership_is_one_durable_decision() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
                 VALUES ('same', 'one.ARW', 4, 0, 1, 1), ('same', 'two.ARW', 2, 1, 1, 1)",
                [],
            )
            .unwrap();
    let one = RelativeLocator::new(vec!["one.ARW".into()]).unwrap();
    let two = RelativeLocator::new(vec!["two.ARW".into()]).unwrap();
    let members = [
        PhotoKey {
            metadata_hash: "same",
            locator: &two,
        },
        PhotoKey {
            metadata_hash: "same",
            locator: &one,
        },
    ];
    assert_eq!(
        database
            .create_manual_stack_at(
                "manual-one",
                &[("same", "two.ARW".into(), 0), ("same", "one.ARW".into(), 1)],
                10,
            )
            .unwrap(),
        EditOutcome::Changed {
            updated_at: 10,
            generation: 1
        }
    );
    assert!(matches!(
        database.create_manual_stack("manual-one", &members),
        Err(DatabaseError::ManualStackAlreadyExists)
    ));
    let group: (bool, i64) = database
        .connection
        .query_row("SELECT user_modified, updated_at FROM stacks", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    let rows: Vec<(String, i64, u8, bool, i64)> = database
            .connection
            .prepare("SELECT stack_id, stack_order, rating, tagged, updated_at FROM photos ORDER BY stack_order")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
    assert_eq!(group, (true, 10));
    assert_eq!(
        rows,
        vec![
            ("manual-one".into(), 0, 2, true, 10),
            ("manual-one".into(), 1, 4, false, 10)
        ]
    );
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"photos").unwrap();
    assert_eq!(
        reopened
            .edit_photo_at("same", &one, PhotoDecision::Rating(3), 10)
            .unwrap(),
        EditOutcome::Changed {
            updated_at: 11,
            generation: 2
        }
    );
}

#[test]
fn invalid_manual_group_does_not_partially_stack_photos() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"photos").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('first', 'one.ARW', 1, 1), ('second', 'two.ARW', 1, 1)",
            [],
        )
        .unwrap();
    let one = RelativeLocator::new(vec!["one.ARW".into()]).unwrap();
    let two = RelativeLocator::new(vec!["two.ARW".into()]).unwrap();
    let members = [
        PhotoKey {
            metadata_hash: "first",
            locator: &one,
        },
        PhotoKey {
            metadata_hash: "wrong",
            locator: &two,
        },
    ];
    assert!(matches!(
        database.create_manual_stack("manual", &members),
        Err(DatabaseError::PhotoNotFound)
    ));
    let repeated = [
        PhotoKey {
            metadata_hash: "first",
            locator: &one,
        },
        PhotoKey {
            metadata_hash: "first",
            locator: &one,
        },
    ];
    assert!(matches!(
        database.create_manual_stack("manual", &repeated),
        Err(DatabaseError::InvalidManualStack)
    ));
    let (stack_count, stacked, generation): (i64, i64, i64) = database.connection.query_row(
            "SELECT (SELECT count(*) FROM stacks), (SELECT count(*) FROM photos WHERE stack_id IS NOT NULL), portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
    assert_eq!((stack_count, stacked, generation), (0, 0, 0));
    let valid = [
        PhotoKey {
            metadata_hash: "first",
            locator: &one,
        },
        PhotoKey {
            metadata_hash: "second",
            locator: &two,
        },
    ];
    assert!(matches!(
        database.create_manual_stack("manual", &valid),
        Ok(EditOutcome::Changed { generation: 1, .. })
    ));
    assert!(matches!(
        database.create_manual_stack("other", &valid),
        Err(DatabaseError::PhotoAlreadyStacked)
    ));
}
