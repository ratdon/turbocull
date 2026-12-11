//! Direct mode: the folder database as the working store (design Section 14.0).

use super::*;

fn folder_paths(directory: &TestDirectory) -> (std::path::PathBuf, std::path::PathBuf) {
    let folder = directory.0.join("photos");
    fs::create_dir(&folder).unwrap();
    (
        folder.join(".turbocull.db"),
        directory.0.join("control.sqlite"),
    )
}

fn open_direct(
    database: &std::path::Path,
    control: &std::path::Path,
    identity: &[u8],
) -> Result<LocalDatabase, DirectOpenError> {
    LocalDatabase::open_direct(database, control, identity, SqliteDurability::Full)
}

fn sidecars(path: &std::path::Path) -> Vec<bool> {
    ["-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            std::path::PathBuf::from(name).exists()
        })
        .collect()
}

fn table_names(connection: &Connection, schema: &str) -> Vec<String> {
    connection
        .prepare(&format!(
            "SELECT name FROM {schema}.sqlite_master WHERE type = 'table' ORDER BY name"
        ))
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn direct_reopen_uses_stack_settings_as_the_last_edit() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let database = open_direct(&path, &control, b"folder").unwrap();
    database
        .connection
        .execute(
            "INSERT INTO stacks (id, created_at, updated_at)
             VALUES ('g', 1, 8000000000000000000)",
            [],
        )
        .unwrap();
    database.close().unwrap();

    let mut reopened = open_direct(&path, &control, b"folder").unwrap();
    assert!(reopened.set_stack_collapsed("g", false).unwrap());
    let updated: i64 = reopened
        .connection
        .query_row("SELECT updated_at FROM stacks WHERE id = 'g'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(updated, 8_000_000_000_000_000_001);
    reopened.close().unwrap();
}

#[test]
fn edits_commit_to_the_folder_database_and_close_leaves_one_standalone_file() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let mut database = open_direct(&path, &control, b"folder").unwrap();
    assert!(database.is_direct());
    let (version, application_id, journal): (i64, i64, String) = (
        database
            .connection
            .pragma_query_value(Some("main"), "user_version", |row| row.get(0))
            .unwrap(),
        database
            .connection
            .pragma_query_value(Some("main"), "application_id", |row| row.get(0))
            .unwrap(),
        database
            .connection
            .pragma_query_value(Some("main"), "journal_mode", |row| row.get(0))
            .unwrap(),
    );
    assert_eq!(
        (version, application_id, journal.as_str()),
        (PORTABLE_SCHEMA_VERSION, PORTABLE_APPLICATION_ID, "wal")
    );
    // This computer's binding and journals stay in the control store.
    let main_tables = table_names(&database.connection, "main");
    assert!(
        CONTROL_TABLES
            .iter()
            .all(|table| !main_tables.contains(&table.to_string()))
    );
    let mut control_tables = table_names(&database.connection, "control");
    control_tables.sort_unstable();
    let mut expected: Vec<String> = CONTROL_TABLES
        .iter()
        .map(|table| table.to_string())
        .collect();
    expected.sort_unstable();
    assert_eq!(control_tables, expected);

    database
        .connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, created_at, updated_at)
             VALUES ('key', 'photo.ARW', 1, 1)",
            [],
        )
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    assert!(matches!(
        database
            .edit_photo("key", &locator, PhotoDecision::Rating(4))
            .unwrap(),
        EditOutcome::Changed { .. }
    ));
    database
        .prepare_operation("copy-1", OperationKind::Copy, 1, b"plan")
        .unwrap();
    // The commit is in the folder's WAL before close.
    let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rating: u8 = reader
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rating, 4);
    drop(reader);

    database.close().unwrap();
    assert_eq!(sidecars(&path), [false, false, false]);
    // A local-copy reader accepts the closed file as a portable database.
    LocalDatabase::portable_fingerprint(&path).unwrap();

    let reopened = open_direct(&path, &control, b"folder").unwrap();
    assert_eq!(decision(&reopened, "photo.ARW").0, 4);
    assert!(reopened.operation_plan("copy-1").unwrap().is_some());
    reopened.close().unwrap();
}

#[test]
fn a_portable_v1_folder_database_is_migrated_in_place_with_its_decisions() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let published = portable_from(
        &directory,
        "published",
        "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
         VALUES ('key', 'photo.ARW', 3, 1, 1, 40);",
    );
    fs::copy(&published, &path).unwrap();
    {
        let v1 = Connection::open(&path).unwrap();
        for table in PORTABLE_FOLDER_TABLES {
            v1.execute_batch(&format!("DROP TABLE {table};")).unwrap();
        }
        v1.pragma_update(None, "user_version", 1).unwrap();
    }

    let mut database = open_direct(&path, &control, b"folder").unwrap();
    let version: i64 = database
        .connection
        .pragma_query_value(Some("main"), "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(
        (version, decision(&database, "photo.ARW")),
        (2, (3, true, 40))
    );
    // The next edit is newer than every stored decision.
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let EditOutcome::Changed { updated_at, .. } = database
        .edit_photo_at("key", &locator, PhotoDecision::Rating(5), 10)
        .unwrap()
    else {
        panic!("the rating changed");
    };
    assert_eq!(updated_at, 41);
    database.close().unwrap();
    LocalDatabase::portable_fingerprint(&path).unwrap();
}

#[test]
fn unrecognized_or_newer_folder_databases_are_refused_unchanged() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let local =
        LocalDatabase::open(&directory.0.join("local-schema.db"), SqliteDurability::Full).unwrap();
    local.close().unwrap();
    let newer = portable_from(&directory, "newer", "");
    Connection::open(&newer)
        .unwrap()
        .pragma_update(None, "user_version", PORTABLE_SCHEMA_VERSION + 1)
        .unwrap();
    let cases: [(&str, Vec<u8>); 3] = [
        (
            "local schema",
            fs::read(directory.0.join("local-schema.db")).unwrap(),
        ),
        ("newer portable", fs::read(&newer).unwrap()),
        (
            "not a database",
            b"not a database, keep these bytes".repeat(200),
        ),
    ];
    for (name, bytes) in cases {
        fs::write(&path, &bytes).unwrap();
        let result = open_direct(&path, &control, b"folder");
        assert!(
            matches!(result, Err(DirectOpenError::Unrecognized(_))),
            "{name}: {result:?}",
            result = result.err()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
        assert_eq!(sidecars(&path), [false, false, false], "{name}");
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn an_unwritable_folder_or_file_falls_back_without_leaving_files() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let missing_folder = directory.0.join("missing").join(".turbocull.db");
    assert!(matches!(
        open_direct(&missing_folder, &control, b"folder"),
        Err(DirectOpenError::NotWritable(DatabaseError::Io(_)))
    ));
    assert!(!missing_folder.parent().unwrap().exists());

    let first = open_direct(&path, &control, b"folder").unwrap();
    first.close().unwrap();
    let before = fs::read(&path).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    let result = open_direct(&path, &control, b"folder");
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    assert!(
        matches!(result, Err(DirectOpenError::NotWritable(_))),
        "{:?}",
        result.err()
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(sidecars(&path), [false, false, false]);
}

#[test]
fn a_control_store_of_another_folder_fails_closed_and_removes_the_new_file() {
    let directory = TestDirectory::new();
    let (path, control) = folder_paths(&directory);
    let other_folder = directory.0.join("other");
    fs::create_dir(&other_folder).unwrap();
    let other = open_direct(&other_folder.join(".turbocull.db"), &control, b"other").unwrap();
    other.close().unwrap();

    assert!(matches!(
        open_direct(&path, &control, b"folder"),
        Err(DirectOpenError::Failed(
            DatabaseError::FolderIdentityMismatch
        ))
    ));
    assert!(!path.exists());
    assert_eq!(sidecars(&path), [false, false, false]);

    let unrelated = directory.0.join("unrelated.sqlite");
    Connection::open(&unrelated)
        .unwrap()
        .execute_batch("CREATE TABLE notes (text TEXT);")
        .unwrap();
    assert!(matches!(
        open_direct(&path, &unrelated, b"folder"),
        Err(DirectOpenError::Failed(DatabaseError::UnrecognizedDatabase))
    ));
    assert!(!path.exists());
    assert!(matches!(
        open_direct(&path, &control, b""),
        Err(DirectOpenError::Failed(
            DatabaseError::InvalidFolderIdentity
        ))
    ));
}
