//! Portable sync between stores and computers, and decisions copies.

use super::*;

#[test]
fn portable_sync_reopens_decisions_from_a_different_local_store() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    let portable_path = folder.join(".turbocull.db");
    let locks = root.0.join("first-app-data");
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    assert!(owner.sync_status().unwrap().pending);
    assert!(matches!(
        owner.sync_now(true, &CancellationToken::default()),
        Err(FolderSessionError::ReadOnlySource)
    ));
    assert!(!portable_path.exists());
    let published = owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(published.generation, published.last_published_generation);
    assert!(!published.pending);
    assert!(!folder.join(".turbocull.db-wal").exists());
    let portable = rusqlite::Connection::open_with_flags(
        &portable_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (rating, tagged): (u8, bool) = portable
        .query_row(
            "SELECT rating, tagged FROM photos WHERE relative_path = 'photo.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, tagged), (5, true));
    let has_local_tables: bool = portable
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'local_state')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_local_tables);
    drop(portable);
    drop(owner);

    let mut other = FolderSession::open_in(&folder, &root.0.join("second-app-data")).unwrap();
    other
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let progress = other
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!((progress.existing, progress.conflicts), (1, 0));
    assert_eq!(other.reviewable_root_photos(None).unwrap()[0].rating, 5);
    assert!(other.reviewable_root_photos(None).unwrap()[0].tagged);
    other
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    assert!(
        !other
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    drop(other);

    let mut resumed = FolderSession::open_in(&folder, &locks).unwrap();
    resumed
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    resumed
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let reviewed = resumed.reviewable_root_photos(None).unwrap();
    assert_eq!((reviewed[0].rating, reviewed[0].tagged), (4, true));
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
}

#[test]
fn a_background_sync_session_publishes_while_the_viewer_keeps_editing() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let mut photos = Vec::new();
    for index in 0..40 {
        let name = format!("photo-{index:02}.ARW");
        let time: [u8; 20] = format!("2026:09:28 12:00:{index:02}\0")
            .into_bytes()
            .try_into()
            .unwrap();
        let bytes = synthetic_arw_header_at(&time);
        fs::write(folder.join(&name), &bytes).unwrap();
        let locator = RelativeLocator::new(vec![name]).unwrap();
        let key = metadata_hash(&locator, &read_tiff_metadata(bytes.as_slice()).unwrap()).unwrap();
        photos.push((key, locator, bytes));
    }
    let mut viewer = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    viewer
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    viewer
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let mut background = viewer.job_session(SqliteDurability::Full).unwrap();
    let syncing = std::thread::spawn(move || {
        let results: Vec<_> = (0..5)
            .map(|_| background.sync_now(false, &CancellationToken::default()))
            .collect();
        (background, results)
    });
    for rating in 1..=3 {
        for (key, locator, _) in &photos {
            viewer
                .edit_photo(key, locator, PhotoDecision::Rating(rating))
                .unwrap();
        }
    }
    let (background, results) = syncing.join().unwrap();
    for result in &results {
        assert!(result.is_ok(), "{result:?}");
    }
    assert!(!viewer.portable_present());
    viewer.adopt_portable_state(&background);
    drop(background);
    assert!(viewer.portable_present());
    let status = viewer.sync_status().unwrap();
    assert_eq!(
        status.pending,
        status.last_published_generation < status.generation,
        "a snapshot taken before later edits never marks them published: {status:?}"
    );
    assert!(
        !viewer
            .sync_now(false, &CancellationToken::default())
            .unwrap()
            .pending
    );
    let portable = rusqlite::Connection::open_with_flags(
        folder.join(".turbocull.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let ratings: Vec<u8> = portable
        .prepare("SELECT rating FROM photos")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ratings, [3; 40]);
    drop(portable);
    for (_, locator, bytes) in &photos {
        assert_eq!(
            &fs::read(folder.join(&locator.segments()[0])).unwrap(),
            bytes
        );
    }
}

#[test]
fn foreign_portable_database_cannot_assign_decisions_to_a_reused_path() {
    let root = TestDirectory::new();
    let first = root.0.join("first");
    let second = root.0.join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let original = synthetic_arw_header();
    let unrelated = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
    fs::write(first.join("photo.ARW"), &original).unwrap();
    fs::write(second.join("photo.ARW"), &unrelated).unwrap();
    let mut first_owner = FolderSession::open_in(&first, &root.0.join("first-app")).unwrap();
    first_owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    first_owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    first_owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    first_owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let foreign = second.join(".turbocull.db");
    fs::copy(first.join(".turbocull.db"), &foreign).unwrap();
    let portable_bytes = fs::read(&foreign).unwrap();
    drop(first_owner);

    let mut second_owner = FolderSession::open_in(&second, &root.0.join("second-app")).unwrap();
    assert!(matches!(
        second_owner.open_local_database(SqliteDurability::Full, LocalStateAccess::Open),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::PortableIdentityUncertain
        ))
    ));
    assert_eq!(fs::read(&foreign).unwrap(), portable_bytes);
    assert_eq!(fs::read(second.join("photo.ARW")).unwrap(), unrelated);
}

#[test]
fn a_decisions_copy_saved_elsewhere_merges_back_with_its_groups() {
    let root = TestDirectory::new();
    let folder = root.0.join("100MSDCF");
    let elsewhere = root.0.join("backup");
    let other = root.0.join("other-card");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    fs::create_dir(&other).unwrap();
    let first_bytes = synthetic_arw_header();
    let second_bytes = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
    fs::write(folder.join("a.ARW"), &first_bytes).unwrap();
    fs::write(folder.join("b.ARW"), &second_bytes).unwrap();
    fs::write(
        other.join("a.ARW"),
        synthetic_arw_header_at(b"2026:09:28 13:00:00\0"),
    )
    .unwrap();
    let a = RelativeLocator::new(vec!["a.ARW".into()]).unwrap();
    let b = RelativeLocator::new(vec!["b.ARW".into()]).unwrap();
    let a_key = metadata_hash(&a, &read_tiff_metadata(first_bytes.as_slice()).unwrap()).unwrap();
    let b_key = metadata_hash(&b, &read_tiff_metadata(second_bytes.as_slice()).unwrap()).unwrap();
    let cancellation = CancellationToken::default();

    let mut card = FolderSession::open_in(&folder, &root.0.join("first-app")).unwrap();
    card.open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    card.discover_root_arws(&cancellation, |_| {}).unwrap();
    card.edit_photo(&a_key, &a, PhotoDecision::Rating(5))
        .unwrap();
    let members = [
        PhotoKey {
            metadata_hash: &a_key,
            locator: &a,
        },
        PhotoKey {
            metadata_hash: &b_key,
            locator: &b,
        },
    ];
    card.create_manual_stack("burst", &members).unwrap();
    assert!(matches!(
        card.save_decisions_copy(&folder),
        Err(FolderSessionError::SameFolder)
    ));
    assert!(matches!(
        card.save_decisions_copy(std::path::Path::new("backup")),
        Err(FolderSessionError::NotAFolder(_))
    ));
    let copy = card.save_decisions_copy(&elsewhere).unwrap();
    let name = copy.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("100MSDCF decisions ") && name.ends_with("Z.turbocull.db"),
        "{name}"
    );
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 1);
    assert!(!folder.join(".turbocull.db").exists());
    assert!(card.sync_status().unwrap().pending);
    drop(card);

    let mut unrelated = FolderSession::open_in(&other, &root.0.join("first-app")).unwrap();
    unrelated
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    unrelated.discover_root_arws(&cancellation, |_| {}).unwrap();
    let generation = unrelated.sync_status().unwrap().generation;
    assert!(matches!(
        unrelated.merge_decisions_file(&copy),
        Err(FolderSessionError::NoMatchingPhotos)
    ));
    assert_eq!(unrelated.sync_status().unwrap().generation, generation);
    drop(unrelated);

    let mut fresh = FolderSession::open_in(&folder, &root.0.join("second-app")).unwrap();
    fresh
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    fresh.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(fresh.merge_decisions_file(&copy).unwrap(), 2);
    assert_eq!(fresh.merge_decisions_file(&copy).unwrap(), 0);
    let published = fresh
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!published.pending);
    drop(fresh);

    let mut reopened = FolderSession::open_in(&folder, &root.0.join("third-app")).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let connection = rusqlite::Connection::open(reopened.local_state_path()).unwrap();
    let rows: Vec<(String, u8, Option<String>)> = connection
        .prepare("SELECT relative_path, rating, stack_id FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("a.ARW".into(), 5, Some("burst".into())),
            ("b.ARW".into(), 0, Some("burst".into())),
        ]
    );
    assert_eq!(fs::read(folder.join("a.ARW")).unwrap(), first_bytes);
    assert_eq!(fs::read(folder.join("b.ARW")).unwrap(), second_bytes);
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 1);
}

#[test]
fn burst_groups_and_extractions_sync_between_computers() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for (name, time) in [
        ("a.ARW", b"2026:09:30 12:00:00\0"),
        ("b.ARW", b"2026:09:30 12:00:01\0"),
        ("c.ARW", b"2026:09:30 12:00:02\0"),
        ("d.ARW", b"2026:09:30 12:30:00\0"),
    ] {
        fs::write(folder.join(name), synthetic_arw_header_at(time)).unwrap();
    }
    let cancellation = CancellationToken::default();
    let placements = |session: &FolderSession| -> Vec<(String, Option<String>)> {
        session
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .map(|photo| (photo.relative_path, photo.stack_id))
            .collect()
    };
    let key = |session: &FolderSession, name: &str| -> PhotoRecordKey {
        let photo = session
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .find(|photo| photo.relative_path == name)
            .unwrap();
        PhotoRecordKey {
            metadata_hash: photo.metadata_hash,
            relative_path: photo.relative_path,
        }
    };

    let mut first = FolderSession::open_in(&folder, &root.0.join("first-app")).unwrap();
    first
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    first.discover_root_arws(&cancellation, |_| {}).unwrap();
    let grouping = first.group_by_capture_gap(2_000).unwrap();
    assert_eq!((grouping.groups, grouping.photos), (1, 3));
    let burst = placements(&first)[0].1.clone().unwrap();
    assert!(first.set_stack_collapsed(&burst, false).unwrap());
    first
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    drop(first);

    let mut second = FolderSession::open_in(&folder, &root.0.join("second-app")).unwrap();
    second
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    second.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(placements(&second)[2].1.as_deref(), Some(burst.as_str()));
    let summary = &second
        .stack_summaries(std::slice::from_ref(&burst))
        .unwrap()[0];
    assert!(!summary.collapsed && summary.automatic && summary.members.found == 3);
    // A file replaced since the scan refuses the whole change.
    let original = fs::read(folder.join("c.ARW")).unwrap();
    fs::write(folder.join("c.ARW"), [original.as_slice(), b"x"].concat()).unwrap();
    let c = key(&second, "c.ARW");
    assert!(matches!(
        second.ungroup_photos(std::slice::from_ref(&c)),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionMismatch
        ))
    ));
    fs::write(folder.join("c.ARW"), &original).unwrap();
    second.discover_root_arws(&cancellation, |_| {}).unwrap();
    let c = key(&second, "c.ARW");
    second.ungroup_photos(std::slice::from_ref(&c)).unwrap();
    let d = key(&second, "d.ARW");
    let manual = match second.group_photos(&[c, d]).unwrap() {
        turbocull_core::db::GroupOutcome::Changed { stack_id, .. } => stack_id,
        other => panic!("expected a group, got {other:?}"),
    };
    let before_sync = second
        .stack_summaries(std::slice::from_ref(&burst))
        .unwrap();
    assert!(!before_sync[0].automatic, "{before_sync:?}");
    second
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let after_sync = second
        .stack_summaries(std::slice::from_ref(&burst))
        .unwrap();
    assert!(!after_sync[0].automatic, "{after_sync:?}");
    drop(second);

    let mut first = FolderSession::open_in(&folder, &root.0.join("first-app")).unwrap();
    first
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    first.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(
        placements(&first),
        [
            ("a.ARW".into(), Some(burst.clone())),
            ("b.ARW".into(), Some(burst.clone())),
            ("c.ARW".into(), Some(manual.clone())),
            ("d.ARW".into(), Some(manual)),
        ]
    );
    let summary = &first.stack_summaries(std::slice::from_ref(&burst)).unwrap()[0];
    assert!(
        !summary.automatic && summary.members.found == 2,
        "{summary:?}"
    );

    // Dissolving a group on one computer removes its now-empty record on the other.
    let a = key(&first, "a.ARW");
    first.ungroup_photos(&[a]).unwrap();
    first
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    drop(first);
    let mut second = FolderSession::open_in(&folder, &root.0.join("second-app")).unwrap();
    second
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    second.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(placements(&second)[1], ("b.ARW".into(), None));
    assert!(second.stack_summaries(&[burst]).unwrap().is_empty());
}
