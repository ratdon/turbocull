use super::*;

#[test]
fn stack_edits_are_newer_than_imported_and_reopened_stack_settings() {
    let directory = TestDirectory::new();
    let portable = portable_from(
        &directory,
        "source",
        "INSERT INTO stacks (id, created_at, updated_at)
         VALUES ('g', 1, 8000000000000000000);
         INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
         VALUES ('a', 'a.ARW', 'g', 1, 2), ('b', 'b.ARW', 'g', 1, 2);",
    );
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO stacks (id, created_at, updated_at) VALUES ('g', 1, 5);
             INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
             VALUES ('a', 'a.ARW', 'g', 1, 2), ('b', 'b.ARW', 'g', 1, 2);",
        )
        .unwrap();
    assert_eq!(local.merge_portable(&portable).unwrap(), 0);
    assert!(local.set_stack_collapsed("g", false).unwrap());
    let updated = |database: &LocalDatabase| -> i64 {
        database
            .connection
            .query_row("SELECT updated_at FROM stacks WHERE id = 'g'", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    assert_eq!(updated(&local), 8_000_000_000_000_000_001);
    drop(local);

    let mut reopened =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"folder").unwrap();
    assert!(reopened.set_stack_collapsed("g", true).unwrap());
    assert_eq!(updated(&reopened), 8_000_000_000_000_000_002);
}

#[test]
fn stack_merge_preserves_manual_overrides_at_equal_and_older_times() {
    for local_time in [50, 60] {
        let directory = TestDirectory::new();
        let portable = portable_from(
            &directory,
            "source",
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
             VALUES ('g', 0, 1, 5, 50);
             INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
             VALUES ('a', 'a.ARW', 'g', 1, 20), ('b', 'b.ARW', 'g', 1, 20);",
        );
        let mut local =
            LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
        local.bind_folder(b"folder").unwrap();
        let collapsed = local_time == 60;
        local
            .connection
            .execute_batch(&format!(
                "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
                 VALUES ('g', {}, 0, 5, {local_time});
                 INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
                 VALUES ('a', 'a.ARW', 'g', 1, 20), ('b', 'b.ARW', 'g', 1, 20);",
                u8::from(collapsed)
            ))
            .unwrap();
        let generation = local.sync_status().unwrap().generation;
        assert_eq!(local.merge_portable(&portable).unwrap(), 0);
        let state: (bool, bool, i64) = local
            .connection
            .query_row(
                "SELECT collapsed, user_modified, updated_at FROM stacks WHERE id = 'g'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, (collapsed, true, local_time));
        assert_eq!(local.sync_status().unwrap().generation, generation + 1);
    }
}

#[test]
fn equal_time_conflicting_stack_settings_refuse_without_changes() {
    let directory = TestDirectory::new();
    let portable = portable_from(
        &directory,
        "source",
        "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
         VALUES ('g', 1, 1, 5, 50);
         INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
         VALUES ('a', 'a.ARW', 'g', 1, 20), ('b', 'b.ARW', 'g', 1, 20);",
    );
    let before = fs::read(&portable).unwrap();
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
             VALUES ('g', 0, 0, 5, 50);
             INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
             VALUES ('a', 'a.ARW', 'g', 1, 20), ('b', 'b.ARW', 'g', 1, 20);",
        )
        .unwrap();
    assert!(matches!(
        local.merge_portable(&portable),
        Err(DatabaseError::PortableMergeConflict(_))
    ));
    let state: (bool, bool, i64) = local
        .connection
        .query_row(
            "SELECT collapsed, user_modified, updated_at FROM stacks WHERE id = 'g'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, (false, false, 50));
    assert_eq!(fs::read(&portable).unwrap(), before);

    let transaction = local.connection.transaction().unwrap();
    let stack = crate::transfer::TransferStack {
        id: "g".into(),
        order: 0,
        collapsed: true,
        user_modified: true,
        created_at: 5,
        updated_at: 50,
    };
    assert!(matches!(
        crate::db::transfer::placement::upsert_stack(&transaction, "g", &stack),
        Err(DatabaseError::TransferDecisionConflict(_))
    ));
}
