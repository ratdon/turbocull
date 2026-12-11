//! A local-copy publication carries the folder records of the folder database it replaces
//! (owner decision 2026-10-21 (g)).

use super::*;

#[test]
fn a_local_copy_publication_carries_the_replaced_folder_records_that_still_apply() {
    let directory = TestDirectory::new();
    let previous = directory.0.join("previous.db");
    let snapshot = directory.0.join("snapshot.db");

    // The folder database as a direct-mode session left it.
    let mut folder = LocalDatabase::open(
        &directory.0.join("folder-source.sqlite"),
        SqliteDurability::Full,
    )
    .unwrap();
    folder.bind_folder(b"folder").unwrap();
    folder
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('k', 'p.ARW', 3, 10, 20), ('kq', 'q.ARW', 2, 10, 20);",
        )
        .unwrap();
    folder.create_portable_snapshot(&previous).unwrap();
    drop(folder);
    let written = Connection::open(&previous).unwrap();
    written
        .execute_batch(
            "INSERT INTO local_portable_conflicts
                 (relative_path, metadata_hash, rating, tagged, created_at, updated_at)
                 VALUES ('p.ARW', 'k', 5, 1, 10, 20), ('q.ARW', 'kq', 4, 0, 10, 20);
             INSERT INTO local_retired_photos (metadata_hash, relative_path, operation_id, retired_at)
                 VALUES ('old', 'old.ARW', 'move-1', 5), ('k', 'p.ARW', 'move-0', 4);
             INSERT INTO local_displaced_photos
                 (metadata_hash, relative_path, identity_status, presence_state, rating, tagged,
                  stack_order, created_at, updated_at, displaced_at, replacement_hash,
                  replacement_version, resolution_kind)
                 VALUES ('gone', 'r.ARW', 'unambiguous', 'missing', 4, 1, 0, 1, 2, 3, 'new',
                         x'01', 'new_occupant');
             INSERT INTO local_photo_versions (relative_path, version) VALUES ('p.ARW', x'0102');",
        )
        .unwrap();
    drop(written);

    // This computer's local copy: p.ARW still holds the conflicting edit time, q.ARW has a
    // newer edit, and a retired record of its own stays local as before.
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
                 VALUES ('k', 'p.ARW', 3, 10, 20), ('kq', 'q.ARW', 1, 10, 30);
             INSERT INTO local_retired_photos (metadata_hash, relative_path, operation_id, retired_at)
                 VALUES ('mine', 'mine.ARW', 'move-2', 6);",
        )
        .unwrap();
    local
        .create_portable_snapshot_carrying(&snapshot, Some(&previous))
        .unwrap();

    let published =
        Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let list = |sql: &str| -> Vec<String> {
        let mut statement = published.prepare(sql).unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        list("SELECT relative_path FROM local_portable_conflicts"),
        ["p.ARW"],
        "a conflict superseded by a newer edit is not carried"
    );
    assert_eq!(
        list("SELECT relative_path FROM local_retired_photos"),
        ["old.ARW"],
        "a retired key with a live row is not carried; this computer's own stays local"
    );
    assert_eq!(
        list("SELECT relative_path FROM local_displaced_photos"),
        ["r.ARW"]
    );
    assert!(
        list("SELECT relative_path FROM local_photo_versions").is_empty(),
        "observation records are rebuilt by the next scan"
    );
    let integrity: String = published
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let foreign_keys: i64 = published
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(foreign_keys, 0);

    // Without a previous file (first publication), nothing is carried.
    let first = directory.0.join("first.db");
    local
        .create_portable_snapshot_carrying(&first, None)
        .unwrap();
    let first = Connection::open_with_flags(&first, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let records: i64 = first
        .query_row(
            "SELECT (SELECT count(*) FROM local_portable_conflicts)
                + (SELECT count(*) FROM local_retired_photos)
                + (SELECT count(*) FROM local_displaced_photos)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(records, 0);
}
