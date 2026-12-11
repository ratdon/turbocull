//! Database creation, identity lookup, constraints, reopening and the operation journal.

use super::*;

#[test]
fn creates_a_versioned_wal_database_without_a_photo_folder() {
    let directory = TestDirectory::new();
    let database = LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    let version = database.schema_version().unwrap();
    let application_id: i64 = database
        .connection
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .unwrap();
    let journal: String = database
        .connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    let foreign_keys: i64 = database
        .connection
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .unwrap();
    let synchronous: i64 = database
        .connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(application_id, APPLICATION_ID);
    assert_eq!(journal, "wal");
    assert_eq!(foreign_keys, 1);
    assert_eq!(synchronous, 2);
    drop(database);
    assert!(directory.database_path().exists());
}

#[test]
fn folder_identity_lookup_is_read_only_for_live_wal_and_unknown_state() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    assert!(matches!(
        LocalDatabase::stored_folder_identity(&path),
        Err(DatabaseError::Sqlite(_))
    ));
    assert!(!path.exists());

    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert_eq!(LocalDatabase::stored_folder_identity(&path).unwrap(), None);
    database.bind_folder(b"original-folder").unwrap();
    assert_eq!(
        LocalDatabase::stored_folder_identity(&path).unwrap(),
        Some(b"original-folder".to_vec())
    );
    assert_eq!(database.schema_version().unwrap(), SCHEMA_VERSION);

    let foreign = directory.0.join("foreign.db");
    let connection = Connection::open(&foreign).unwrap();
    connection
        .execute_batch("CREATE TABLE unrelated (id INTEGER); PRAGMA user_version = 4")
        .unwrap();
    assert!(matches!(
        LocalDatabase::stored_folder_identity(&foreign),
        Err(DatabaseError::UnrecognizedDatabase)
    ));
}

#[test]
fn duplicate_evidence_is_allowed_but_locations_and_decisions_are_constrained() {
    let directory = TestDirectory::new();
    let database = LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    let connection = &database.connection;
    connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('same-evidence', 'one.ARW', 1, 1), ('same-evidence', 'two.ARW', 1, 1)",
            [],
        )
        .unwrap();
    assert!(
        connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('different-evidence', 'one.ARW', 1, 1)",
                [],
            )
            .is_err()
    );
    assert!(
        connection
            .execute(
                "UPDATE photos SET rating = 6 WHERE relative_path = 'one.ARW'",
                []
            )
            .is_err()
    );
    assert!(
        connection
            .execute(
                "UPDATE photos SET tagged = 2 WHERE relative_path = 'one.ARW'",
                []
            )
            .is_err()
    );
    assert!(
        connection
            .execute(
                "UPDATE photos SET stack_id = 'missing' WHERE relative_path = 'one.ARW'",
                []
            )
            .is_err()
    );
    let count: i64 = connection
        .query_row("SELECT count(*) FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn reopening_retains_rows_and_allows_explicit_normal_durability() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('evidence', 'photo.ARW', 4, 10, 11)",
            [],
        )
        .unwrap();
    drop(database);

    let reopened = LocalDatabase::open(&path, SqliteDurability::Normal).unwrap();
    let (rating, updated_at): (i64, i64) = reopened
        .connection
        .query_row(
            "SELECT rating, updated_at FROM photos WHERE relative_path = 'photo.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let synchronous: i64 = reopened
        .connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    assert_eq!((rating, updated_at), (4, 11));
    assert_eq!(synchronous, 1);
}

#[test]
fn unrelated_or_future_databases_are_not_migrated() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let foreign = Connection::open(&path).unwrap();
    foreign
        .execute("CREATE TABLE unrelated (data TEXT)", [])
        .unwrap();
    drop(foreign);
    assert!(matches!(
        LocalDatabase::open(&path, SqliteDurability::Full),
        Err(DatabaseError::UnrecognizedDatabase)
    ));
    let foreign = Connection::open(&path).unwrap();
    let version: i64 = foreign
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let journal: String = foreign
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 0);
    assert_eq!(journal, "delete");

    foreign
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    drop(foreign);
    assert!(matches!(
        LocalDatabase::open(&path, SqliteDurability::Full),
        Err(DatabaseError::UnsupportedVersion(version)) if version == SCHEMA_VERSION + 1
    ));
}

#[test]
fn operation_journal_commits_before_progress_and_survives_restart() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    assert!(matches!(
        database.prepare_operation("transfer", OperationKind::Move, 1, b"plan"),
        Err(DatabaseError::UnboundFolder)
    ));
    database.bind_folder(b"folder").unwrap();
    assert!(matches!(
        database.prepare_operation(" ", OperationKind::Move, 1, b"plan"),
        Err(DatabaseError::InvalidOperationJournal)
    ));
    assert!(matches!(
        database.prepare_operation("transfer", OperationKind::Move, 0, b"plan"),
        Err(DatabaseError::InvalidOperationJournal)
    ));
    assert!(matches!(
        database.prepare_operation("transfer", OperationKind::Move, 1, b""),
        Err(DatabaseError::InvalidOperationJournal)
    ));
    assert!(matches!(
        database.append_operation_progress("transfer", Some(0), "published", None),
        Err(DatabaseError::OperationNotFound)
    ));
    database
        .prepare_operation("transfer", OperationKind::Move, 1, b"original plan")
        .unwrap();
    assert!(matches!(
        database.prepare_operation("transfer", OperationKind::Copy, 1, b"replacement"),
        Err(DatabaseError::Sqlite(_))
    ));
    assert!(matches!(
        database.append_operation_progress("transfer", None, " ", None),
        Err(DatabaseError::InvalidOperationJournal)
    ));
    assert_eq!(
        database
            .append_operation_progress("transfer", Some(0), "destination_staged", Some(b"v1"))
            .unwrap(),
        1
    );
    assert_eq!(
        database
            .append_operation_progress("transfer", Some(0), "destination_published", None)
            .unwrap(),
        2
    );
    let (generation, pending): (i64, i64) = database
        .connection
        .query_row(
            "SELECT portable_generation, pending_sync FROM local_state",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((generation, pending), (0, 0));
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"folder").unwrap();
    assert_eq!(reopened.operation_ids(None).unwrap(), vec!["transfer"]);
    assert_eq!(
        reopened.operation_ids(Some("transfer")).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        reopened.operation_plan("transfer").unwrap(),
        Some(OperationJournalPlan {
            kind: OperationKind::Move,
            version: 1,
            payload: b"original plan".to_vec(),
        })
    );
    assert_eq!(
        reopened.operation_progress("transfer", 0).unwrap(),
        vec![
            OperationJournalProgress {
                sequence: 1,
                member_index: Some(0),
                stage: "destination_staged".into(),
                evidence: Some(b"v1".to_vec()),
            },
            OperationJournalProgress {
                sequence: 2,
                member_index: Some(0),
                stage: "destination_published".into(),
                evidence: None,
            }
        ]
    );
    assert_eq!(reopened.operation_progress("transfer", 1).unwrap().len(), 1);
    assert_eq!(
        reopened
            .append_operation_progress("transfer", None, "state_committed", None)
            .unwrap(),
        3
    );
    assert!(matches!(
        reopened.append_operation_progress("missing", None, "done", None),
        Err(DatabaseError::OperationNotFound)
    ));
    let progress: i64 = reopened
        .connection
        .query_row(
            "SELECT count(*) FROM local_operation_progress WHERE journal_id = 'transfer'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(progress, 3);
}

#[test]
fn failed_v1_migration_leaves_version_and_decisions_intact() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let old = Connection::open(&path).unwrap();
    old.execute_batch(DECISION_SCHEMA_V1).unwrap();
    old.execute_batch(LOCAL_STATE_V1).unwrap();
    old.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    old.pragma_update(None, "user_version", 1).unwrap();
    old.execute_batch(
        "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('prior', 'photo.ARW', 5, 10, 20);
             CREATE VIEW local_photo_versions AS SELECT relative_path FROM photos;",
    )
    .unwrap();
    drop(old);
    assert!(matches!(
        LocalDatabase::open(&path, SqliteDurability::Full),
        Err(DatabaseError::Sqlite(_))
    ));
    let retained = Connection::open(&path).unwrap();
    let version: i64 = retained
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let decision: (u8, i64) = retained
        .query_row("SELECT rating, updated_at FROM photos", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(version, 1);
    assert_eq!(decision, (5, 20));
}

#[test]
fn claimed_version_without_turbocull_tables_is_refused() {
    let directory = TestDirectory::new();
    let path = directory.database_path();
    let foreign = Connection::open(&path).unwrap();
    foreign
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .unwrap();
    drop(foreign);
    assert!(matches!(
        LocalDatabase::open(&path, SqliteDurability::Full),
        Err(DatabaseError::UnrecognizedDatabase)
    ));
}

#[test]
fn portable_v1_files_still_merge_and_migrate_while_newer_or_altered_files_are_refused() {
    let directory = TestDirectory::new();
    let published = portable_from(
        &directory,
        "published",
        "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
         VALUES ('key', 'photo.ARW', 4, 1, 50);",
    );
    // A file published before portable v2 has the decision tables only.
    {
        let v1 = Connection::open(&published).unwrap();
        for table in PORTABLE_FOLDER_TABLES {
            v1.execute_batch(&format!("DROP TABLE {table};")).unwrap();
        }
        v1.pragma_update(None, "user_version", 1).unwrap();
        v1.execute_batch("VACUUM").unwrap();
    }
    assert!(LocalDatabase::portable_fingerprint(&published).is_ok());
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    assert_eq!(local.merge_portable(&published).unwrap(), 1);
    assert_eq!(decision(&local, "photo.ARW"), (4, false, 50));

    let migrated = directory.0.join("migrated.db");
    fs::copy(&published, &migrated).unwrap();
    {
        let mut connection = Connection::open(&migrated).unwrap();
        let transaction = connection.transaction().unwrap();
        migrate_portable(&transaction, 1).unwrap();
        transaction.commit().unwrap();
        validate_portable_database(&connection).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let rating: u8 = connection
            .query_row("SELECT rating FROM photos", [], |row| row.get(0))
            .unwrap();
        assert_eq!((version, rating), (PORTABLE_SCHEMA_VERSION, 4));
    }

    let newer = directory.0.join("newer.db");
    fs::copy(&migrated, &newer).unwrap();
    Connection::open(&newer)
        .unwrap()
        .pragma_update(None, "user_version", PORTABLE_SCHEMA_VERSION + 1)
        .unwrap();
    let before = fs::read(&newer).unwrap();
    assert!(matches!(
        LocalDatabase::portable_fingerprint(&newer),
        Err(DatabaseError::UnsupportedVersion(3))
    ));
    assert!(matches!(
        local.merge_portable(&newer),
        Err(DatabaseError::UnsupportedVersion(3))
    ));
    assert_eq!(fs::read(&newer).unwrap(), before);

    // A v2 file missing a folder table, or with an extra table, is not a TurboCull file.
    for change in [
        "DROP TABLE local_retired_photos;",
        "CREATE TABLE extra (id INTEGER);",
    ] {
        let altered = directory.0.join("altered.db");
        fs::copy(&migrated, &altered).unwrap();
        Connection::open(&altered)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(matches!(
            LocalDatabase::portable_fingerprint(&altered),
            Err(DatabaseError::InvalidPortableDatabase)
        ));
        fs::remove_file(&altered).unwrap();
    }
}
