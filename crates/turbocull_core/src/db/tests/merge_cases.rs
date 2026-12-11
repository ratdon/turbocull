//! Portable snapshots, merges, conflicts and publication.

use super::*;

#[test]
fn portable_snapshot_includes_wal_edits_but_not_local_control() {
    let directory = TestDirectory::new();
    let snapshot = directory.0.join("portable.db");
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('key', 'photo.ARW', 5, 10, 20);
             INSERT INTO local_photo_versions (relative_path, version)
                 VALUES ('photo.ARW', x'0102');
             INSERT INTO local_retired_photos (metadata_hash, relative_path, operation_id, retired_at)
                 VALUES ('old', 'old.ARW', 'move-1', 5);",
        )
        .unwrap();
    database
        .connection
        .execute(
            "UPDATE local_state SET portable_generation = 7, pending_sync = 1 WHERE id = 1",
            [],
        )
        .unwrap();

    assert_eq!(database.create_portable_snapshot(&snapshot).unwrap(), 7);
    let portable =
        Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rating: u8 = portable
        .query_row(
            "SELECT rating FROM photos WHERE relative_path = 'photo.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let control_tables: i64 = portable
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table'
             AND name IN ('local_state', 'local_operation_journals', 'local_operation_progress')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let folder_records: i64 = portable
        .query_row(
            "SELECT (SELECT count(*) FROM local_photo_versions)
                + (SELECT count(*) FROM local_displaced_photos)
                + (SELECT count(*) FROM local_unidentified_files)
                + (SELECT count(*) FROM local_photo_alternatives)
                + (SELECT count(*) FROM local_retired_photos)
                + (SELECT count(*) FROM local_portable_conflicts)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let version: i64 = portable
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let integrity: String = portable
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .unwrap();
    assert_eq!(
        (
            rating,
            control_tables,
            folder_records,
            version,
            integrity.as_str()
        ),
        (5, 0, 0, 2, "ok")
    );
    assert!(LocalDatabase::portable_fingerprint(&snapshot).is_ok());
    assert!(matches!(
        LocalDatabase::portable_fingerprint(&directory.database_path()),
        Err(DatabaseError::UnsupportedVersion(_))
    ));
}

#[test]
fn portable_snapshot_refuses_existing_output_and_unfinished_local_work() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    let output = directory.0.join("existing.db");
    fs::write(&output, b"keep this output").unwrap();
    assert!(matches!(
        database.create_portable_snapshot(&output),
        Err(DatabaseError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists
    ));
    assert_eq!(fs::read(&output).unwrap(), b"keep this output");

    database
        .prepare_operation("pending-copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    let blocked = directory.0.join("blocked.db");
    assert!(matches!(
        database.create_portable_snapshot(&blocked),
        Err(DatabaseError::PortableMergeBlocked)
    ));
    assert!(!blocked.exists());
    assert!(database.operation_plan("pending-copy").unwrap().is_some());
}

#[test]
fn portable_merge_unites_decisions_without_importing_file_versions() {
    let directory = TestDirectory::new();
    let mut source =
        LocalDatabase::open(&directory.0.join("source.db"), SqliteDurability::Full).unwrap();
    source.bind_folder(b"folder").unwrap();
    source.connection.execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
             VALUES ('same', 'same.ARW', 5, 1, 10, 100),
                    ('remote', 'remote.ARW', 4, 0, 11, 101);",
        ).unwrap();
    let portable_path = directory.0.join("portable.db");
    source.create_portable_snapshot(&portable_path).unwrap();
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local.connection.execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
             VALUES ('same', 'same.ARW', 2, 0, 12, 90),
                    ('local', 'local.ARW', 3, 1, 13, 200);
             INSERT INTO local_photo_versions (relative_path, version) VALUES ('same.ARW', x'0102');",
        ).unwrap();

    assert_eq!(local.merge_portable(&portable_path).unwrap(), 2);
    let photos: Vec<(String, u8, bool, String, i64)> = local
        .connection
        .prepare(
            "SELECT relative_path, rating, tagged, presence_state, updated_at
                 FROM photos ORDER BY relative_path",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        photos,
        [
            ("local.ARW".into(), 3, true, "present".into(), 200),
            ("remote.ARW".into(), 4, false, "missing".into(), 101),
            ("same.ARW".into(), 5, true, "present".into(), 100),
        ]
    );
    let (version, generation): (Vec<u8>, i64) = local
        .connection
        .query_row(
            "SELECT version, portable_generation FROM local_photo_versions
                 CROSS JOIN local_state WHERE relative_path = 'same.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((version, generation), (vec![1, 2], 1));
    assert_eq!(local.merge_portable(&portable_path).unwrap(), 0);
}

#[test]
fn passive_local_observation_does_not_outvote_an_older_portable_edit() {
    let directory = TestDirectory::new();
    let mut source =
        LocalDatabase::open(&directory.0.join("source.db"), SqliteDurability::Full).unwrap();
    source.bind_folder(b"folder").unwrap();
    source
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('key', 'photo.ARW', 5, 10, 20)",
            [],
        )
        .unwrap();
    let portable = directory.0.join("portable.db");
    source.create_portable_snapshot(&portable).unwrap();
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('key', 'photo.ARW', 0, 100, 100);
             INSERT INTO local_photo_versions (relative_path, version)
             VALUES ('photo.ARW', x'01');",
        )
        .unwrap();

    assert_eq!(local.merge_portable(&portable).unwrap(), 1);
    let (rating, updated_at): (u8, i64) = local
        .connection
        .query_row(
            "SELECT rating, updated_at FROM photos WHERE relative_path = 'photo.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, updated_at), (5, 20));
}

#[test]
fn equal_time_conflicts_persist_until_an_explicit_choice() {
    for choice in [ConflictChoice::UsePortable, ConflictChoice::KeepLocal] {
        let directory = TestDirectory::new();
        let (mut local, portable_path) = conflicted_pair(&directory);
        assert_eq!(local.merge_portable(&portable_path).unwrap(), 1);
        assert_eq!(decision(&local, "shared.ARW"), (4, false, 20));
        assert_eq!(decision(&local, "newer.ARW"), (2, false, 30));
        let expected = PortableConflict {
            metadata_hash: "shared".into(),
            relative_path: "shared.ARW".into(),
            local_rating: 4,
            local_tagged: false,
            local_updated_at: 20,
            portable_rating: 5,
            portable_tagged: true,
            portable_updated_at: 20,
        };
        assert_eq!(
            local.portable_conflicts(None).unwrap(),
            std::slice::from_ref(&expected)
        );
        assert_eq!(local.merge_portable(&portable_path).unwrap(), 0);
        assert_eq!(local.portable_conflict_count().unwrap(), 1);
        let blocked = directory.0.join("blocked.db");
        assert!(matches!(
            local.create_portable_snapshot(&blocked),
            Err(DatabaseError::PortableConflictsUnresolved(1))
        ));
        assert!(!blocked.exists());
        let key = PhotoRecordKey {
            metadata_hash: "shared".into(),
            relative_path: "shared.ARW".into(),
        };
        assert!(matches!(
            local.transfer_photos(std::slice::from_ref(&key)),
            Err(DatabaseError::PortableConflictsUnresolved(1))
        ));
        drop(local);

        let mut local =
            LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
        local.bind_folder(b"folder").unwrap();
        assert_eq!(
            local.portable_conflicts(None).unwrap(),
            std::slice::from_ref(&expected)
        );
        let stale = PortableConflict {
            local_rating: 3,
            ..expected.clone()
        };
        assert!(matches!(
            local.resolve_portable_conflict_at(&stale, choice, 10),
            Err(DatabaseError::PhotoNotInConflict)
        ));
        let generation = local.sync_status().unwrap().generation;
        assert_eq!(
            local
                .resolve_portable_conflict_at(&expected, choice, 10)
                .unwrap(),
            31
        );
        let chosen = match choice {
            ConflictChoice::UsePortable => (5, true, 31),
            ConflictChoice::KeepLocal => (4, false, 31),
        };
        assert_eq!(decision(&local, "shared.ARW"), chosen);
        assert_eq!(local.portable_conflict_count().unwrap(), 0);
        assert_eq!(local.sync_status().unwrap().generation, generation + 1);
        assert_eq!(local.merge_portable(&portable_path).unwrap(), 0);
        assert_eq!(decision(&local, "shared.ARW"), chosen);
        assert_eq!(local.portable_conflict_count().unwrap(), 0);
        local
            .create_portable_snapshot(&directory.0.join("published.db"))
            .unwrap();
    }
}

#[test]
fn a_folder_database_row_superseded_by_an_identity_choice_is_skipped_not_refused() {
    let directory = TestDirectory::new();
    let archived =
        "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                        VALUES ('old', 'p.ARW', 4, 1, 30);";
    let same = portable_from(&directory, "same", archived);
    let newer = portable_from(&directory, "newer", &archived.replace("1, 30)", "1, 31)"));
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('new', 'p.ARW', 40, 40);
                 INSERT INTO local_displaced_photos (
                    metadata_hash, relative_path, identity_status, presence_state, rating,
                    tagged, stack_order, created_at, updated_at, displaced_at,
                    replacement_hash, replacement_version, resolution_kind)
                 VALUES ('old', 'p.ARW', 'unambiguous', 'present', 4, 0, 0, 1, 30, 40,
                         'new', x'01', 'new_occupant');",
        )
        .unwrap();

    assert_eq!(local.merge_portable(&same).unwrap(), 0);
    assert_eq!(decision(&local, "p.ARW").0, 0);
    assert!(
        local.merge_portable(&newer).is_err(),
        "an edit made elsewhere after the archived decision still needs a choice"
    );
    local
        .create_portable_snapshot(&directory.0.join("published.db"))
        .unwrap();
}

#[test]
fn stacks_merge_by_identity_and_a_reused_id_never_joins_unrelated_photos() {
    let directory = TestDirectory::new();
    let portable = portable_from(
            &directory,
            "source",
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
             VALUES ('g', 0, 1, 5, 50), ('x', 1, 1, 7, 30), ('lonely', 1, 1, 8, 8);
             INSERT INTO photos (metadata_hash, relative_path, stack_id, stack_order, created_at, updated_at)
             VALUES ('a', 'a.ARW', 'g', 0, 1, 30), ('b', 'b.ARW', 'g', 1, 1, 30),
                    ('c', 'c.ARW', 'x', 0, 1, 30), ('d', 'd.ARW', 'x', 1, 1, 30),
                    ('n', 'n.ARW', 'lonely', 0, 1, 8);",
        );
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
            .connection
            .execute_batch(
                "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
                 VALUES ('g', 1, 1, 5, 20), ('x', 1, 1, 99, 99);
                 INSERT INTO photos (metadata_hash, relative_path, stack_id, stack_order, created_at, updated_at)
                 VALUES ('a', 'a.ARW', NULL, 0, 1, 10), ('b', 'b.ARW', NULL, 0, 1, 10),
                        ('c', 'c.ARW', NULL, 0, 1, 10), ('d', 'd.ARW', NULL, 0, 1, 10),
                        ('e', 'e.ARW', 'x', 0, 1, 99), ('f', 'f.ARW', 'x', 1, 1, 99),
                        ('n', 'n.ARW', NULL, 0, 1, 40);",
            )
            .unwrap();
    let generation = local.sync_status().unwrap().generation;

    assert_eq!(local.merge_portable(&portable).unwrap(), 4);
    let expected = vec![
        ("a.ARW".into(), Some("g".into()), 0),
        ("b.ARW".into(), Some("g".into()), 1),
        ("c.ARW".into(), Some("x~7".into()), 0),
        ("d.ARW".into(), Some("x~7".into()), 1),
        ("e.ARW".into(), Some("x".into()), 0),
        ("f.ARW".into(), Some("x".into()), 1),
        ("n.ARW".into(), None, 0),
    ];
    assert_eq!(placements(&local), expected);
    let stacks: Vec<(String, bool, i64, i64)> = local
        .connection
        .prepare("SELECT id, collapsed, created_at, updated_at FROM stacks ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        stacks,
        [
            ("g".into(), false, 5, 50),
            ("x".into(), true, 99, 99),
            ("x~7".into(), true, 7, 30),
        ]
    );
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);

    assert_eq!(local.merge_portable(&portable).unwrap(), 0);
    assert_eq!(placements(&local), expected);
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);
    let republished = directory.0.join("republished.db");
    local.create_portable_snapshot(&republished).unwrap();
    assert_eq!(local.merge_portable(&republished).unwrap(), 0);
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);
}

#[test]
fn an_equal_time_edit_in_a_different_group_still_refuses() {
    let directory = TestDirectory::new();
    let portable = portable_from(
        &directory,
        "source",
        "INSERT INTO stacks (id, created_at, updated_at) VALUES ('g', 5, 30);
             INSERT INTO photos (metadata_hash, relative_path, stack_id, created_at, updated_at)
             VALUES ('a', 'a.ARW', 'g', 1, 30), ('b', 'b.ARW', 'g', 1, 30);",
    );
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
                 VALUES ('a', 'a.ARW', 1, 30), ('b', 'b.ARW', 1, 10);",
        )
        .unwrap();
    assert!(matches!(
        local.merge_portable(&portable),
        Err(DatabaseError::PortableMergeConflict(path)) if path == "a.ARW"
    ));
    let stacks: i64 = local
        .connection
        .query_row("SELECT count(*) FROM stacks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stacks, 0);
    assert_eq!(placements(&local)[1], ("b.ARW".into(), None, 0));
}

#[test]
fn sidecar_ownership_never_gains_purge_eligibility_in_a_merge() {
    let directory = TestDirectory::new();
    let portable = portable_from(
        &directory,
        "source",
        "INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
                last_written_digest, updated_at)
             VALUES ('pre.xmp', 1, 1, 'A', 10), ('revoked.xmp', 1, 1, 'B', 20),
                    ('tie.xmp', 1, 1, 'C', 30), ('new.xmp', 0, 1, 'N', 5),
                    ('owned.xmp', 1, 1, 'O', 5), ('same.xmp', 1, 1, 'S', 40);",
    );
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
                    last_written_digest, updated_at)
                 VALUES ('pre.xmp', 0, 0, 'A', 10), ('revoked.xmp', 1, 0, 'B0', 5),
                        ('tie.xmp', 1, 1, 'D', 30), ('same.xmp', 1, 1, 'S', 40);",
        )
        .unwrap();
    let generation = local.sync_status().unwrap().generation;

    assert_eq!(local.merge_portable(&portable).unwrap(), 0);
    let rows: Vec<(String, bool, bool, String, i64)> = local
        .connection
        .prepare(
            "SELECT relative_path, created_by_turbocull, purge_eligible, last_written_digest,
                        updated_at FROM xmp_sidecars ORDER BY relative_path",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("new.xmp".into(), false, false, "N".into(), 5),
            ("owned.xmp".into(), true, true, "O".into(), 5),
            ("pre.xmp".into(), false, false, "A".into(), 10),
            ("revoked.xmp".into(), true, false, "B".into(), 20),
            ("same.xmp".into(), true, true, "S".into(), 40),
            ("tie.xmp".into(), true, false, "D".into(), 30),
        ]
    );
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);
    assert_eq!(local.merge_portable(&portable).unwrap(), 0);
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);
    assert!(local.transfer_photos(&[]).unwrap().is_empty());
    let occupied = local.folded_locators().unwrap();
    assert!(occupied.contains("owned.xmp"));
    assert!(!occupied.contains("pre.xmp"));
}

#[test]
fn an_external_database_merges_only_verified_matching_photos() {
    let directory = TestDirectory::new();
    let external = portable_from(
            &directory,
            "elsewhere",
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
             VALUES ('same', 'same.ARW', 5, 1, 1, 100), ('theirs', 'reused.ARW', 4, 0, 1, 100),
                    ('extra', 'extra.ARW', 3, 0, 1, 100), ('gone', 'gone.ARW', 2, 0, 1, 100);
             INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible, updated_at)
             VALUES ('same.xmp', 1, 1, 100);",
        );
    let unrelated = portable_from(
        &directory,
        "unrelated",
        "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('theirs', 'reused.ARW', 4, 1, 100);",
    );
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('same', 'same.ARW', 0, 50, 50), ('mine', 'reused.ARW', 2, 1, 10);
                 INSERT INTO photos (metadata_hash, relative_path, presence_state, rating,
                    created_at, updated_at) VALUES ('gone', 'gone.ARW', 'missing', 1, 1, 10);
                 INSERT INTO local_photo_versions (relative_path, version)
                 VALUES ('same.ARW', x'01'), ('reused.ARW', x'02');",
        )
        .unwrap();
    let generation = local.sync_status().unwrap().generation;

    assert!(matches!(
        local.merge_external_portable(&unrelated),
        Err(DatabaseError::PortableIdentityUncertain)
    ));
    assert_eq!(local.sync_status().unwrap().generation, generation);

    assert_eq!(local.merge_external_portable(&external).unwrap(), 1);
    assert_eq!(decision(&local, "same.ARW"), (5, true, 100));
    assert_eq!(decision(&local, "reused.ARW"), (2, false, 10));
    assert_eq!(decision(&local, "gone.ARW"), (1, false, 10));
    let (rows, sidecars): (i64, i64) = local
        .connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos), (SELECT count(*) FROM xmp_sidecars)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rows, sidecars), (3, 0));
    assert_eq!(local.sync_status().unwrap().generation, generation + 1);
}

#[test]
fn a_newer_portable_edit_supersedes_an_equal_time_conflict() {
    let directory = TestDirectory::new();
    let (mut local, portable_path) = conflicted_pair(&directory);
    local.merge_portable(&portable_path).unwrap();
    assert_eq!(local.portable_conflict_count().unwrap(), 1);
    let mut later =
        LocalDatabase::open(&directory.0.join("later.db"), SqliteDurability::Full).unwrap();
    later.bind_folder(b"folder").unwrap();
    later
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
                 VALUES ('shared', 'shared.ARW', 1, 0, 1, 40)",
                [],
            )
            .unwrap();
    let newer_portable = directory.0.join("newer-portable.db");
    later.create_portable_snapshot(&newer_portable).unwrap();

    assert_eq!(local.merge_portable(&newer_portable).unwrap(), 1);
    assert_eq!(decision(&local, "shared.ARW"), (1, false, 40));
    assert_eq!(local.portable_conflict_count().unwrap(), 0);
}

#[test]
fn portable_key_mismatch_leaves_both_database_states_intact() {
    {
        let different_hash = true;
        let directory = TestDirectory::new();
        let mut source =
            LocalDatabase::open(&directory.0.join("source.db"), SqliteDurability::Full).unwrap();
        source.bind_folder(b"folder").unwrap();
        source
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('remote', 'shared.ARW', 5, 1, 20)",
                [],
            )
            .unwrap();
        let portable_path = directory.0.join("portable.db");
        source.create_portable_snapshot(&portable_path).unwrap();
        let mut local =
            LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
        local.bind_folder(b"folder").unwrap();
        local
            .connection
            .execute_batch(&format!(
                "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('disjoint', 'first.ARW', 3, 1, 10),
                        ('{}', 'shared.ARW', 4, 1, 20)",
                if different_hash { "other" } else { "remote" }
            ))
            .unwrap();
        assert!(matches!(
            local.merge_portable(&portable_path),
            Err(DatabaseError::PortableMergeConflict(path)) if path == "shared.ARW"
        ));
        let (rows, rating, generation): (i64, u8, i64) = local
            .connection
            .query_row(
                "SELECT (SELECT count(*) FROM photos), rating, portable_generation
                 FROM photos CROSS JOIN local_state WHERE relative_path = 'shared.ARW'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((rows, rating, generation), (2, 4, 0));
        let portable =
            Connection::open_with_flags(&portable_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let saved: u8 = portable
            .query_row(
                "SELECT rating FROM photos WHERE relative_path = 'shared.ARW'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(saved, 5);
    }
}

#[test]
fn publishing_older_snapshot_keeps_later_edits_pending() {
    let directory = TestDirectory::new();
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('key', 'photo.ARW', 10, 10)",
            [],
        )
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    database
        .edit_photo_at("key", &locator, PhotoDecision::Rating(5), 20)
        .unwrap();
    let published = database
        .create_portable_snapshot(&directory.0.join("portable.db"))
        .unwrap();
    database
        .edit_photo_at("key", &locator, PhotoDecision::Tagged(true), 21)
        .unwrap();
    database.mark_published_generation(published).unwrap();
    assert_eq!(
        database.sync_status().unwrap(),
        SyncStatus {
            generation: 2,
            last_published_generation: 1,
            pending: true,
        }
    );
    assert!(matches!(
        database.mark_published_generation(3),
        Err(DatabaseError::InvalidPublishedGeneration)
    ));
    database.mark_published_generation(2).unwrap();
    assert_eq!(
        database.sync_status().unwrap(),
        SyncStatus {
            generation: 2,
            last_published_generation: 2,
            pending: false,
        }
    );
    assert!(matches!(
        database.mark_published_generation(1),
        Err(DatabaseError::InvalidPublishedGeneration)
    ));
}
