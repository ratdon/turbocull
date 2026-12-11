use super::*;
use crate::settings::SqliteDurability;

fn database(directory: &std::path::Path, name: &str) -> LocalDatabase {
    let mut database = LocalDatabase::open(
        &directory.join(format!("{name}.db")),
        SqliteDurability::Full,
    )
    .unwrap();
    database.bind_folder(name.as_bytes()).unwrap();
    database
}

fn directory() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "turbocull-plain-rows-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// `A.ARW` (rated 4, grouped with `B.ARW`, an unresolved conflict and a version),
/// `B.ARW` (an identity alternative, no version) and the sidecar record `A.xmp`.
fn source(directory: &std::path::Path) -> LocalDatabase {
    let database = database(directory, "source");
    database
        .connection
        .execute_batch(
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
                 VALUES ('g', 1, 1, 5, 6);
             INSERT INTO photos (metadata_hash, relative_path, rating, tagged, stack_id,
                 stack_order, created_at, updated_at)
                 VALUES ('ka', 'A.ARW', 4, 1, 'g', 0, 10, 20),
                        ('kb', 'B.ARW', 2, 0, 'g', 1, 10, 21);
             INSERT INTO local_photo_versions (relative_path, version) VALUES ('A.ARW', x'01');
             INSERT INTO local_portable_conflicts
                 (relative_path, metadata_hash, rating, tagged, created_at, updated_at)
                 VALUES ('A.ARW', 'ka', 1, 0, 10, 20);
             INSERT INTO local_photo_alternatives (relative_path, candidate_hash)
                 VALUES ('B.ARW', 'kb2');
             INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
                 updated_at) VALUES ('A.xmp', 1, 1, 7);",
        )
        .unwrap();
    database
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn count(database: &LocalDatabase, sql: &str) -> i64 {
    database
        .connection
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

#[test]
fn plain_imported_stack_settings_advance_the_edit_clock() {
    let directory = directory();
    let source = source(&directory);
    source
        .connection
        .execute(
            "UPDATE stacks SET updated_at = 8000000000000000000 WHERE id = 'g'",
            [],
        )
        .unwrap();
    let rows = source.plain_rows(&names(&["A.ARW", "B.ARW"])).unwrap();
    let mut destination = database(&directory, "destination");
    destination.import_plain_rows(&rows).unwrap();
    assert!(destination.set_stack_collapsed("g", false).unwrap());
    assert_eq!(
        count(&destination, "SELECT updated_at FROM stacks WHERE id = 'g'"),
        8_000_000_000_000_000_001
    );
}

#[test]
fn rows_travel_with_their_group_open_records_and_sidecars() {
    let directory = directory();
    let source = source(&directory);
    let rows = source
        .plain_rows(&names(&["A.ARW", "A.xmp", "B.ARW", "notes.txt"]))
        .unwrap();
    assert_eq!(rows.photos.len(), 2);
    assert_eq!(rows.sidecars.len(), 1);
    assert_eq!(rows.photos[0].photo.file_version, [1]);
    assert!(rows.photos[1].photo.file_version.is_empty());

    let mut destination = database(&directory, "destination");
    assert!(
        destination
            .plain_overlap(&rows, &PlainRows::default())
            .unwrap()
            .is_empty()
    );
    assert_eq!(destination.import_plain_rows(&rows).unwrap(), 2);
    assert_eq!(
        destination
            .plain_rows(&names(&["A.ARW", "A.xmp", "B.ARW"]))
            .unwrap(),
        rows
    );
    assert_eq!(destination.import_plain_rows(&rows).unwrap(), 0, "replay");
    assert_eq!(
        destination
            .plain_overlap(&rows, &PlainRows::default())
            .unwrap(),
        ["A.ARW", "A.xmp", "B.ARW"]
    );
}

#[test]
fn a_taken_name_or_matching_key_refuses_the_import_with_nothing_changed() {
    let directory = directory();
    let rows = source(&directory)
        .plain_rows(&names(&["A.ARW", "B.ARW"]))
        .unwrap();
    for (index, sql) in [
        "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('other', 'b.arw', 1, 1)",
        "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('kb', 'C.ARW', 1, 1)",
        "INSERT INTO local_unidentified_files (relative_path, reason) VALUES ('B.ARW', 'unknown')",
    ]
    .into_iter()
    .enumerate()
    {
        let mut destination = database(&directory, &format!("taken-{index}"));
        destination.connection.execute(sql, []).unwrap();
        assert_eq!(
            destination
                .plain_overlap(&rows, &PlainRows::default())
                .unwrap(),
            ["B.ARW"],
            "{sql}"
        );
        assert!(matches!(
            destination.import_plain_rows(&rows),
            Err(DatabaseError::TransferDestinationOccupied(name)) if name == "B.ARW"
        ));
        assert_eq!(
            count(&destination, "SELECT count(*) FROM stacks"),
            0,
            "{sql}"
        );
        assert_eq!(
            count(
                &destination,
                "SELECT count(*) FROM photos WHERE relative_path = 'A.ARW'"
            ),
            0
        );
    }
}

/// A move retires the source rows with tombstones; a Roll Back carries them back.
#[test]
fn retired_rows_leave_tombstones_and_come_back_whole() {
    let directory = directory();
    let mut source = source(&directory);
    let rows = source
        .plain_rows(&names(&["A.ARW", "A.xmp", "B.ARW"]))
        .unwrap();
    assert_eq!(source.remove_plain_rows(&rows, Some("plain-1")).unwrap(), 2);
    assert_eq!(source.remove_plain_rows(&rows, Some("plain-1")).unwrap(), 0);
    assert_eq!(count(&source, "SELECT count(*) FROM photos"), 0);
    assert_eq!(count(&source, "SELECT count(*) FROM xmp_sidecars"), 0);
    assert_eq!(
        count(&source, "SELECT count(*) FROM local_retired_photos"),
        2
    );
    assert_eq!(count(&source, "SELECT count(*) FROM stacks"), 0);

    assert_eq!(source.import_plain_rows(&rows).unwrap(), 2);
    assert_eq!(
        source
            .plain_rows(&names(&["A.ARW", "A.xmp", "B.ARW"]))
            .unwrap(),
        rows
    );
    assert_eq!(
        count(&source, "SELECT count(*) FROM local_retired_photos"),
        0
    );
}

#[test]
fn one_photo_of_a_group_travels_alone() {
    let directory = directory();
    let rows = source(&directory).plain_rows(&names(&["A.ARW"])).unwrap();
    let mut destination = database(&directory, "destination");
    destination.import_plain_rows(&rows).unwrap();
    assert_eq!(count(&destination, "SELECT count(*) FROM stacks"), 0);
    assert_eq!(
        count(
            &destination,
            "SELECT count(*) FROM photos WHERE stack_id IS NULL"
        ),
        1
    );
}

fn renamed(rows: &PlainRows, names: &[(&str, &str)]) -> PlainRows {
    let to = |name: &str| {
        names
            .iter()
            .find(|(from, _)| *from == name)
            .map_or(name.to_owned(), |(_, to)| (*to).to_owned())
    };
    PlainRows {
        photos: rows
            .photos
            .iter()
            .map(|row| row.clone().renamed(&to(&row.photo.relative_path)).unwrap())
            .collect(),
        sidecars: rows
            .sidecars
            .iter()
            .map(|sidecar| PlainSidecar {
                relative_path: to(&sidecar.relative_path),
                ..sidecar.clone()
            })
            .collect(),
    }
}

#[test]
fn a_renamed_row_takes_the_key_of_its_new_name() {
    let directory = directory();
    let rows = source(&directory)
        .plain_rows(&names(&["A.ARW", "B.ARW"]))
        .unwrap();
    let a = rows.photos[0].clone().renamed("C.ARW").unwrap();
    let key = metadata_hash_for_name(&a.photo, "C.ARW").unwrap();
    assert_eq!(a.photo.metadata_hash, key);
    assert_eq!(a.conflict.as_ref().unwrap().metadata_hash, key);
    assert_eq!(a.photo.original_filename.as_deref(), Some("A.ARW"));
    assert_eq!(a.photo.file_version, [1]);
    let back = a.renamed("A.ARW").unwrap();
    assert_eq!(back.photo.original_filename, None);
    assert_eq!(
        back.photo.metadata_hash,
        metadata_hash_for_name(&back.photo, "A.ARW").unwrap()
    );
    let b = rows.photos[1].clone().renamed("D.ARW").unwrap();
    assert!(b.alternatives.is_empty() && b.photo.file_version.is_empty());
    let same = rows.photos[1].clone().renamed("B.ARW").unwrap();
    assert_eq!(same, rows.photos[1], "an unchanged name keeps the row");
}

/// A swap `A.ARW` <-> `B.ARW` passes through job-owned names, each step in one transaction.
#[test]
fn a_swap_passes_through_temporary_names() {
    let directory = directory();
    let mut database = source(&directory);
    let all = names(&["A.ARW", "A.xmp", "B.ARW"]);
    let old = database.plain_rows(&all).unwrap();
    let swap = [("A.ARW", "B.ARW"), ("B.ARW", "A.ARW"), ("A.xmp", "B.xmp")];
    let new = renamed(&old, &swap);
    assert_eq!(
        database.plain_overlap(&new, &PlainRows::default()).unwrap(),
        ["A.ARW", "B.ARW"]
    );
    assert!(database.plain_overlap(&new, &old).unwrap().is_empty());

    let parked = [("A.ARW", "t-a"), ("B.ARW", "t-b"), ("A.xmp", "t-x")];
    let temporary = renamed(&old, &parked);
    let changed = database.replace_plain_rows(&old, &temporary, Some("plain-1"));
    assert_eq!(changed.unwrap(), 2);
    assert!(database.plain_rows(&all).unwrap().is_empty());
    let at_temporary = database.plain_rows(&names(&["t-a", "t-b", "t-x"])).unwrap();
    let last = [("t-a", "B.ARW"), ("t-b", "A.ARW"), ("t-x", "B.xmp")];
    let new = renamed(&at_temporary, &last);
    assert_eq!(
        database
            .replace_plain_rows(&at_temporary, &new, None)
            .unwrap(),
        2
    );
    let rating = |name: &str| {
        count(
            &database,
            &format!("SELECT rating FROM photos WHERE relative_path = '{name}'"),
        )
    };
    assert_eq!((rating("B.ARW"), rating("A.ARW")), (4, 2));
    assert_eq!(count(&database, "SELECT count(*) FROM stacks"), 1);
    assert_eq!(
        count(
            &database,
            "SELECT count(*) FROM local_portable_conflicts WHERE relative_path = 'B.ARW'"
        ),
        1
    );
    assert_eq!(
        count(
            &database,
            "SELECT count(*) FROM xmp_sidecars WHERE relative_path = 'B.xmp'"
        ),
        1
    );
    let replay = database.plain_rows(&names(&["t-a", "t-b", "t-x"])).unwrap();
    assert!(replay.is_empty());
}

#[test]
fn a_record_at_a_new_name_refuses_the_step_with_nothing_changed() {
    let directory = directory();
    let mut database = source(&directory);
    database
        .connection
        .execute(
            "INSERT INTO local_unidentified_files (relative_path, reason) VALUES ('C.ARW', 'unknown')",
            [],
        )
        .unwrap();
    let old = database.plain_rows(&names(&["A.ARW"])).unwrap();
    let new = renamed(&old, &[("A.ARW", "C.ARW")]);
    assert_eq!(database.plain_overlap(&new, &old).unwrap(), ["C.ARW"]);
    assert!(matches!(
        database.replace_plain_rows(&old, &new, Some("plain-1")),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "C.ARW"
    ));
    assert_eq!(database.plain_rows(&names(&["A.ARW"])).unwrap(), old);
    assert_eq!(
        count(&database, "SELECT count(*) FROM local_retired_photos"),
        0
    );
}

/// TASK_182: a read-only source reads its folder database without writing the folder.
#[test]
fn a_closed_folder_database_opens_read_only_for_its_rows() {
    let directory = directory();
    let path = directory.join(".turbocull.db");
    let folder = LocalDatabase::open_direct(
        &path,
        &directory.join("control.sqlite"),
        b"folder",
        SqliteDurability::Full,
    )
    .unwrap();
    folder
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at,
                 updated_at) VALUES ('ka', 'A.ARW', 4, 1, 10, 20);
             INSERT INTO local_photo_versions (relative_path, version) VALUES ('A.ARW', x'01');",
        )
        .unwrap();
    folder.close().unwrap();
    let before = std::fs::read(&path).unwrap();

    let reader = LocalDatabase::open_folder_read_only(&path).unwrap();
    let rows = reader.plain_rows(&names(&["A.ARW"])).unwrap();
    assert_eq!(rows.photos.len(), 1);
    assert_eq!(
        (
            rows.photos[0].photo.rating,
            rows.photos[0].photo.file_version.clone()
        ),
        (4, vec![1])
    );
    assert!(reader.connection.execute("DELETE FROM photos", []).is_err());
    drop(reader);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!directory.join(format!(".turbocull.db{suffix}")).exists());
    }

    // A local database is not a folder database.
    assert!(LocalDatabase::open_folder_read_only(&directory.join("other.db")).is_err());
    database(&directory, "local").close().unwrap();
    assert!(LocalDatabase::open_folder_read_only(&directory.join("local.db")).is_err());
}

/// OWN-2026-12-01-c: a portable v1 folder database is read, not migrated. Its rows carry the
/// common fields and no version, so the next open reads the header.
#[test]
fn a_v1_folder_database_gives_its_common_fields_read_only() {
    let directory = directory();
    let path = directory.join(".turbocull.db");
    let folder = LocalDatabase::open_direct(
        &path,
        &directory.join("control.sqlite"),
        b"folder",
        SqliteDurability::Full,
    )
    .unwrap();
    folder
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at,
                 updated_at) VALUES ('ka', 'A.ARW', 4, 1, 10, 20);
             INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, updated_at)
                 VALUES ('A.ARW.xmp', 1, 20);",
        )
        .unwrap();
    folder.close().unwrap();
    {
        let v1 = Connection::open(&path).unwrap();
        for table in crate::db::schema::PORTABLE_FOLDER_TABLES {
            v1.execute_batch(&format!("DROP TABLE {table};")).unwrap();
        }
        v1.pragma_update(None, "user_version", 1).unwrap();
    }
    let before = std::fs::read(&path).unwrap();

    let reader = LocalDatabase::open_folder_read_only(&path).unwrap();
    let rows = reader.plain_rows(&names(&["A.ARW", "A.ARW.xmp"])).unwrap();
    let row = &rows.photos[0];
    assert_eq!(rows.photos.len(), 1);
    assert_eq!(
        (row.photo.rating, row.photo.tagged, row.photo.updated_at),
        (4, true, 20)
    );
    assert!(row.photo.file_version.is_empty() && row.conflict.is_none());
    assert_eq!(rows.sidecars.len(), 1);
    drop(reader);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// PLF-13: Replace of the same photo settles its decision as a culling copy does (WC-6); a
/// replay keeps the settled row.
#[test]
fn replace_of_the_same_photo_settles_its_decision() {
    use crate::transfer::DecisionChoice::{KeepDestination, KeepNewest, UseSource};
    let directory = directory();
    let mut incoming = source(&directory).plain_rows(&names(&["A.ARW"])).unwrap();
    // A lone group member would dissolve its group as a new edit; test without one.
    incoming.photos[0].photo.stack = None;
    // (target edit time, choice, tie, settled rating and Keep, settled edit time; None: new)
    let cases = [
        (30, KeepNewest, false, (2, false), Some(30)),
        (10, KeepDestination, false, (4, true), Some(20)),
        (20, UseSource, true, (4, true), None),
        (20, KeepDestination, true, (2, false), Some(20)),
        (20, KeepNewest, true, (4, true), None),
    ];
    for (index, (updated, choice, tie, decision, at)) in cases.into_iter().enumerate() {
        let mut destination = database(&directory, &format!("same-{index}"));
        destination
            .connection
            .execute(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at,
                 updated_at) VALUES ('ka', 'A.ARW', 2, 0, 5, ?1)",
                [updated],
            )
            .unwrap();
        let held = destination.plain_rows(&names(&["A.ARW"])).unwrap();
        assert_eq!(held.photos[0].decision_tie(&incoming.photos[0]), tie);
        destination
            .merge_plain_rows(&held, &incoming, Some("plain-1"), choice)
            .unwrap();
        let merged = destination.plain_rows(&names(&["A.ARW"])).unwrap();
        let photo = &merged.photos[0].photo;
        assert_eq!((photo.rating, photo.tagged), decision, "case {index}");
        match at {
            Some(at) => assert_eq!(photo.updated_at, at, "case {index}"),
            None => assert!(photo.updated_at > 20, "case {index}: a new edit"),
        }
        assert_eq!(count(&destination, "SELECT count(*) FROM photos"), 1);
        destination
            .merge_plain_rows(&merged, &incoming, Some("plain-1"), choice)
            .unwrap();
        let replayed = destination.plain_rows(&names(&["A.ARW"])).unwrap();
        assert_eq!(replayed.photos[0].photo, *photo, "case {index}: replay");
    }
}
