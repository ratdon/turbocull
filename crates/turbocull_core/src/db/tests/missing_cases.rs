//! Unidentified files and missing-file reconciliation.

use super::*;

#[test]
fn unidentified_files_are_local_and_absence_requires_successful_probes() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    let unknown = RelativeLocator::new(vec!["unknown.ARW".into()]).unwrap();
    let invalid = RelativeLocator::new(vec!["invalid.ARW".into()]).unwrap();
    database
        .note_unidentified_photo_versioned(
            &unknown,
            UnidentifiedReason::Unknown,
            Some(64),
            Some(b"v1"),
        )
        .unwrap();
    database
        .note_unidentified_photo_versioned(
            &invalid,
            UnidentifiedReason::Invalid,
            Some(3),
            Some(b"v2"),
        )
        .unwrap();
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"folder").unwrap();
    let (photos, generation, unidentified): (i64, i64, i64) = reopened
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos), portable_generation,
             (SELECT count(*) FROM local_unidentified_files WHERE presence_state = 'present')
             FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((photos, generation, unidentified), (0, 0, 2));
    let stored: Vec<(String, String, i64, Vec<u8>)> = reopened
        .connection
        .prepare(
            "SELECT relative_path, reason, file_size, file_version
                      FROM local_unidentified_files ORDER BY relative_path",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        stored,
        [
            ("invalid.ARW".into(), "invalid".into(), 3, b"v2".to_vec()),
            ("unknown.ARW".into(), "unknown".into(), 64, b"v1".to_vec()),
        ]
    );

    let cancellation = CancellationToken::default();
    assert!(matches!(
        reopened.reconcile_missing_root_arws(
            &cancellation,
            |locator| {
                if locator == &unknown {
                    Err(ProviderError::Offline)
                } else {
                    Ok(false)
                }
            },
            || Ok(())
        ),
        Err(DatabaseError::Provider(ProviderError::Offline))
    ));
    let still_present: i64 = reopened
        .connection
        .query_row(
            "SELECT count(*) FROM local_unidentified_files WHERE presence_state = 'present'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(still_present, 2);
    assert_eq!(
        reopened
            .reconcile_missing_root_arws(
                &cancellation,
                |locator| Ok(locator == &unknown),
                || Ok(())
            )
            .unwrap(),
        1
    );
    let (missing, generation): (i64, i64) = reopened.connection.query_row(
            "SELECT (SELECT count(*) FROM local_unidentified_files WHERE presence_state = 'missing'),
             portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
    assert_eq!((missing, generation), (1, 0));
}

#[test]
fn missing_reconciliation_is_scoped_and_rolls_back_failed_probes() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    for (index, path) in [
        "gone.ARW",
        "here.arw",
        "later.ARW",
        "nested/other.ARW",
        "note.txt",
        "shot.JPEG",
    ]
    .iter()
    .enumerate()
    {
        database.connection.execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
                 VALUES (?1, ?2, 5, 1, 10, 20)",
                params![format!("hash-{index}"), path],
            ).unwrap();
    }
    let cancellation = CancellationToken::default();
    let error = database.reconcile_missing_root_arws(
        &cancellation,
        |locator| {
            if locator.segments()[0] == "later.ARW" {
                Err(ProviderError::Offline)
            } else {
                Ok(false)
            }
        },
        || Ok(()),
    );
    assert!(matches!(
        error,
        Err(DatabaseError::Provider(ProviderError::Offline))
    ));
    let unchanged: i64 = database
        .connection
        .query_row(
            "SELECT count(*) FROM photos WHERE presence_state = 'present' AND rating = 5
             AND tagged = 1 AND updated_at = 20",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unchanged, 6);

    let mut checked = Vec::new();
    let missing = database
        .reconcile_missing_root_arws(
            &cancellation,
            |locator| {
                let path = &locator.segments()[0];
                checked.push(path.clone());
                Ok(path == "here.arw")
            },
            || Ok(()),
        )
        .unwrap();
    assert_eq!(missing, 3);
    assert_eq!(checked, ["gone.ARW", "here.arw", "later.ARW", "shot.JPEG"]);
    let (missing, present, generation): (i64, i64, i64) = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos WHERE presence_state = 'missing'),
                    (SELECT count(*) FROM photos WHERE presence_state = 'present'),
                    portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!((missing, present, generation), (3, 3, 1));
    assert_eq!(
        database
            .reconcile_missing_root_arws(&cancellation, |_| Ok(true), || Ok(()))
            .unwrap(),
        0
    );
    let generation: i64 = database
        .connection
        .query_row("SELECT portable_generation FROM local_state", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(generation, 1);
}

#[test]
fn nested_missing_reconciliation_rolls_back_and_keeps_saved_decisions() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    for (index, path) in [
        "roll/here.ARW",
        "roll/missing.ARW",
        "roll/note.txt",
        "root.ARW",
    ]
    .iter()
    .enumerate()
    {
        database
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES (?1, ?2, 5, 10, 20)",
                params![format!("hash-{index}"), path],
            )
            .unwrap();
    }
    let cancellation = CancellationToken::default();
    assert!(matches!(
        database.reconcile_missing_arws(
            &cancellation,
            |locator| {
                if locator.segments().last().unwrap() == "missing.ARW" {
                    Err(ProviderError::Offline)
                } else {
                    Ok(false)
                }
            },
            || Ok(())
        ),
        Err(DatabaseError::Provider(ProviderError::Offline))
    ));
    let still_present: i64 = database
        .connection
        .query_row(
            "SELECT count(*) FROM photos WHERE presence_state = 'present' AND rating = 5",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(still_present, 4);

    let mut checked = Vec::new();
    assert_eq!(
        database
            .reconcile_missing_arws(
                &cancellation,
                |locator| {
                    checked.push(locator.segments().join("/"));
                    Ok(locator.segments().last().unwrap() == "here.ARW")
                },
                || Ok(())
            )
            .unwrap(),
        2
    );
    assert_eq!(checked, ["roll/here.ARW", "roll/missing.ARW", "root.ARW"]);
    let (missing, rating, edit_at, generation): (i64, u8, i64, i64) = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos WHERE presence_state = 'missing'),
                    rating, updated_at, portable_generation FROM photos CROSS JOIN local_state
                    WHERE relative_path = 'roll/missing.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!((missing, rating, edit_at, generation), (2, 5, 20, 1));
}

#[test]
fn missing_reconciliation_rolls_back_late_failure_and_cancellation() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    for index in 0..130 {
        database
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES (?1, ?2, 4, 10, 20)",
                params![format!("hash-{index}"), format!("photo-{index:03}.ARW")],
            )
            .unwrap();
    }
    let mut checked = 0;
    let cancellation = CancellationToken::default();
    let error = database.reconcile_missing_root_arws(
        &cancellation,
        |_| {
            checked += 1;
            if checked == 130 {
                Err(ProviderError::Offline)
            } else {
                Ok(false)
            }
        },
        || Ok(()),
    );
    assert!(matches!(
        error,
        Err(DatabaseError::Provider(ProviderError::Offline))
    ));
    assert_eq!(checked, 130);

    let cancelled = CancellationToken::default();
    let error = database.reconcile_missing_root_arws(
        &cancelled,
        |_| {
            cancelled.cancel();
            Ok(false)
        },
        || Ok(()),
    );
    assert!(matches!(
        error,
        Err(DatabaseError::Provider(ProviderError::Cancelled))
    ));
    let error = database.reconcile_missing_root_arws(
        &cancellation,
        |_| Ok(false),
        || Err(ProviderError::Partial("folder identity changed".into())),
    );
    assert!(matches!(
        error,
        Err(DatabaseError::Provider(ProviderError::Partial(_)))
    ));
    let (present, generation): (i64, i64) = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos WHERE presence_state = 'present'
             AND rating = 4 AND updated_at = 20), portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((present, generation), (130, 0));

    assert_eq!(
        database
            .reconcile_missing_root_arws(&cancellation, |_| Ok(false), || Ok(()))
            .unwrap(),
        130
    );
    let (missing, generation): (i64, i64) = database
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos WHERE presence_state = 'missing'
             AND rating = 4 AND updated_at = 20), portable_generation FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((missing, generation), (130, 1));
}
