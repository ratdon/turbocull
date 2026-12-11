//! Root scans, missing files, unknown tags, previews and preview readers.

use super::*;

#[test]
fn interrupted_root_scan_preserves_existing_ratings_without_marking_files_missing() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for index in 0..130 {
        fs::write(
            folder.join(format!("photo-{index:03}.ARW")),
            b"bad metadata",
        )
        .unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let connection = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    connection
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES ('prior', 'absent.ARW', 5, 1, 1)",
            [],
        )
        .unwrap();
    let cancellation = CancellationToken::default();
    let mut pages = 0;
    let result = owner.discover_root_arws(&cancellation, |progress| {
        // The first events report the photo count and pass 1 (no stored photo here).
        if progress.entries == 0 {
            return;
        }
        pages += 1;
        assert!(!progress.complete);
        cancellation.cancel();
    });
    assert!(matches!(
        result,
        Err(FolderSessionError::Provider(ProviderError::Cancelled))
    ));
    assert_eq!(pages, 1);
    let (rating, presence, generation): (u8, String, i64) = connection
        .query_row(
            "SELECT rating, presence_state, portable_generation FROM photos CROSS JOIN local_state
             WHERE relative_path = 'absent.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    // The first page lists 128 photos under name keys; the absent record is untouched.
    assert_eq!((rating, presence.as_str(), generation), (5, "present", 128));
}

#[test]
fn complete_root_scan_retains_missing_decisions_and_restores_matching_photos() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("nested")).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("gone.ARW"), &original).unwrap();
    fs::write(folder.join("here.ARW"), &original).unwrap();
    fs::write(folder.join("nested/other.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let cancellation = CancellationToken::default();
    assert_eq!(
        owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        2
    );
    let path = owner.local_state_path();
    let connection = rusqlite::Connection::open(&path).unwrap();
    let locator = RelativeLocator::new(vec!["gone.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    let (updated_at, generation): (i64, i64) = connection
        .query_row(
            "SELECT updated_at, portable_generation FROM photos CROSS JOIN local_state
         WHERE relative_path = 'gone.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();

    let retained = root.0.join("retained.ARW");
    fs::rename(folder.join("gone.ARW"), &retained).unwrap();
    let progress = owner.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert!(progress.complete);
    assert_eq!((progress.existing, progress.missing), (1, 1));
    let (rating, presence, edit_at, next_generation): (u8, String, i64, i64) = connection.query_row(
        "SELECT rating, presence_state, updated_at, portable_generation FROM photos CROSS JOIN local_state
         WHERE relative_path = 'gone.ARW'", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).unwrap();
    assert_eq!(
        (rating, presence.as_str(), edit_at, next_generation),
        (5, "missing", updated_at, generation + 1)
    );
    assert!(
        owner
            .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
            .is_err()
    );
    assert_eq!(
        owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .missing,
        0
    );
    let unchanged_generation: i64 = connection
        .query_row("SELECT portable_generation FROM local_state", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(unchanged_generation, next_generation);
    drop(connection);
    drop(owner);

    fs::rename(&retained, folder.join("gone.ARW")).unwrap();
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!((progress.existing, progress.missing), (2, 0));
    let connection = rusqlite::Connection::open(&path).unwrap();
    let (rating, presence, edit_at): (u8, String, i64) = connection.query_row(
        "SELECT rating, presence_state, updated_at FROM photos WHERE relative_path = 'gone.ARW'",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(
        (rating, presence.as_str(), edit_at),
        (5, "present", updated_at)
    );
    reopened
        .edit_photo(&key, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    assert_eq!(fs::read(folder.join("gone.ARW")).unwrap(), original);
    assert_eq!(fs::read(folder.join("nested/other.ARW")).unwrap(), original);
}

#[test]
fn root_scan_lists_photos_without_readable_metadata_under_name_keys() {
    // Owner decision 2026-11-18: a photo with no or unreadable metadata is listed and
    // rateable under a name key, and counted so the scan reports it.
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let empty_tiff = [b'I', b'I', 42, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    fs::write(folder.join("unknown.ARW"), empty_tiff).unwrap();
    fs::write(folder.join("invalid.ARW"), b"bad metadata").unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let progress = owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(progress.complete);
    assert_eq!(
        (
            progress.inserted,
            progress.name_keyed,
            progress.invalid,
            progress.unknown
        ),
        (2, 2, 1, 0)
    );
    let unknown = RelativeLocator::new(vec!["unknown.ARW".into()]).unwrap();
    let name_key = metadata_hash(&unknown, &CameraMetadata::default()).unwrap();
    owner
        .edit_photo(&name_key, &unknown, PhotoDecision::Rating(3))
        .unwrap();
    let connection = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    let unidentified: i64 = connection
        .query_row("SELECT count(*) FROM local_unidentified_files", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(unidentified, 0);
    drop(connection);
    drop(owner);

    // A readable header later is a changed key at a known path: the name-key decision is
    // kept and waits for an explicit identity choice; it is never reused silently.
    fs::write(folder.join("unknown.ARW"), synthetic_arw_header()).unwrap();
    fs::remove_file(folder.join("invalid.ARW")).unwrap();
    let mut reopened = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let progress = reopened
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(
        (
            progress.conflicts,
            progress.name_keyed,
            progress.invalid,
            progress.missing
        ),
        (1, 0, 0, 1)
    );
    let connection = rusqlite::Connection::open(reopened.local_state_path()).unwrap();
    let (rating, status): (u8, String) = connection
        .query_row(
            "SELECT rating, identity_status FROM photos WHERE relative_path = 'unknown.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, status.as_str()), (3, "ambiguous"));
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn native_root_scan_registers_six_arws_without_touching_source_files() {
    let root = TestDirectory::new();
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let first = folder.join("2026-02-26_14-59-40_DSC08971.ARW");
    let before = fs::metadata(&first).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let path = owner.local_state_path();
    let cancellation = CancellationToken::default();
    let progress = owner.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert!(progress.complete);
    // The four darktable JPEGs are primaries without EXIF capture time: listed under name
    // keys (owner decision 2026-11-18).
    assert_eq!(
        (
            progress.inserted,
            progress.existing,
            progress.unknown,
            progress.name_keyed,
            progress.conflicts
        ),
        (10, 0, 0, 4, 0),
        "{progress:?}"
    );
    let connection = rusqlite::Connection::open(&path).unwrap();
    let key: String = connection
        .query_row(
            "SELECT metadata_hash FROM photos WHERE relative_path = '2026-02-26_14-59-40_DSC08971.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let locator = RelativeLocator::new(vec!["2026-02-26_14-59-40_DSC08971.ARW".into()]).unwrap();
    assert!(matches!(
        owner.edit_photo(&key, &locator, PhotoDecision::Rating(5)),
        Ok(EditOutcome::Changed { .. })
    ));
    drop(connection);
    drop(owner);

    let mut reopened = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(
        (progress.inserted, progress.existing, progress.conflicts),
        (0, 10, 0)
    );
    let connection = rusqlite::Connection::open(&path).unwrap();
    let (count, rating): (i64, u8) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM photos), rating FROM photos
             WHERE relative_path = '2026-02-26_14-59-40_DSC08971.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((count, rating), (10, 5));
    let after = fs::metadata(&first).unwrap();
    assert_eq!(
        (before.len(), before.modified().unwrap()),
        (after.len(), after.modified().unwrap())
    );
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn native_sony_previews_extract_without_source_writes() {
    let root = TestDirectory::new();
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let cancellation = CancellationToken::default();
    owner.discover_root_arws(&cancellation, |_| {}).unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    assert_eq!(photos.len(), 10);
    for (filename, max_width, max_height) in [
        ("2026-02-26_14-59-40_DSC08971.ARW", 8640, 5760),
        ("2026-02-26_14-59-40_DSC08972.ARW", 8640, 5760),
        ("2026-02-26_15-06-02_DSC09124.ARW", 5616, 3744),
        ("2026-02-26_15-09-50_DSC09246.ARW", 8640, 5760),
        ("DSC08991.ARW", 8640, 5760),
        ("DSC09006.ARW", 8640, 5760),
    ] {
        let path = folder.join(filename);
        let before = fs::metadata(&path).unwrap();
        let photo = photos
            .iter()
            .find(|photo| photo.relative_path == filename)
            .unwrap();
        let preview = owner
            .load_reviewable_preview(
                photo,
                turbocull_core::preview::PreviewPurpose::Display {
                    min_long_edge: 2048,
                },
                &cancellation,
            )
            .unwrap();
        assert!(
            preview.width > 1000 && preview.width <= max_width,
            "{filename}"
        );
        assert!(
            preview.height > 1000 && preview.height <= max_height,
            "{filename}"
        );
        assert_eq!(preview.orientation, 1, "{filename}");
        assert!(
            preview.icc_profile.is_some() || preview.source_srgb,
            "{filename}: embedded JPEG has no verified color profile"
        );
        assert!(preview.jpeg.len() <= 32 * 1024 * 1024, "{filename}");
        assert_eq!(&preview.jpeg[..2], &[0xff, 0xd8], "{filename}");
        assert_eq!(
            &preview.jpeg[preview.jpeg.len() - 2..],
            &[0xff, 0xd9],
            "{filename}"
        );
        let decoded = decode_preview(&preview, 2048).unwrap();
        assert!(decoded.width > 1000 && decoded.width <= 2048, "{filename}");
        assert!(
            decoded.height > 1000 && decoded.height <= 2048,
            "{filename}"
        );
        assert_eq!(decoded.pixels.len(), decoded.width * decoded.height * 4);
        let after = fs::metadata(&path).unwrap();
        assert_eq!(
            (before.len(), before.modified().unwrap()),
            (after.len(), after.modified().unwrap()),
            "{filename}"
        );
    }
}

#[test]
fn preview_reader_retains_folder_ownership_and_rejects_changed_targets() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("photo.ARW");
    fs::write(&path, synthetic_arw_header()).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    assert!(owner.is_reviewable_root_photo(&photo).unwrap());
    let reader = owner.preview_reader().unwrap();
    drop(owner);
    assert!(matches!(
        FolderSession::open_in(&folder, &locks),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    drop(reader);

    let mut resumed = FolderSession::open_in(&folder, &locks).unwrap();
    resumed
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    fs::write(&path, b"another file, without a valid TIFF header").unwrap();
    assert!(matches!(
        resumed.load_reviewable_preview(
            &photo,
            turbocull_core::preview::PreviewPurpose::Display {
                min_long_edge: 2048
            },
            &CancellationToken::default(),
        ),
        Err(FolderSessionError::Database(
            turbocull_core::db::DatabaseError::FileVersionMismatch
        ))
    ));
    resumed
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(!resumed.is_reviewable_root_photo(&photo).unwrap());
    assert!(resumed.reviewable_root_photos(None).unwrap().is_empty());
}

#[test]
fn reopen_confirms_unchanged_photos_without_reading_them_and_rereads_a_changed_one() {
    // Owner decision 2026-11-24 (b): an unchanged stored file version keeps the stored key
    // with no metadata read; a changed file is read again and a changed key goes to review.
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let locks = root.0.join("locks");
    fs::create_dir(&folder).unwrap();
    let first = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
    fs::write(folder.join("a.ARW"), &first).unwrap();
    fs::write(
        folder.join("b.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:02\0"),
    )
    .unwrap();
    fs::write(folder.join("named.ARW"), b"bad metadata").unwrap();
    let cancellation = CancellationToken::default();
    let open = || {
        let mut session = FolderSession::open_in(&folder, &locks).unwrap();
        session
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        session
    };
    let mut owner = open();
    assert_eq!(
        owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        3
    );
    let a = RelativeLocator::new(vec!["a.ARW".into()]).unwrap();
    let key = metadata_hash(&a, &read_tiff_metadata(first.as_slice()).unwrap()).unwrap();
    owner
        .edit_photo(&key, &a, PhotoDecision::Rating(4))
        .unwrap();
    drop(owner);

    let mut reopened = open();
    reopened.reads().reset_stats();
    let progress = reopened.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(
        (
            progress.existing,
            progress.unchanged,
            progress.name_keyed,
            progress.inserted,
            progress.conflicts
        ),
        (3, 3, 1, 0, 0)
    );
    assert_eq!(reopened.reads().stats().background_bytes, 0);
    drop(reopened);

    // Same size, other capture time; the write time is set so the version surely differs.
    fs::write(
        folder.join("a.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:09\0"),
    )
    .unwrap();
    fs::File::options()
        .write(true)
        .open(folder.join("a.ARW"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    let mut changed = open();
    changed.reads().reset_stats();
    let progress = changed.discover_root_arws(&cancellation, |_| {}).unwrap();
    assert_eq!(
        (progress.existing, progress.unchanged, progress.conflicts),
        (2, 2, 1)
    );
    assert!(changed.reads().stats().background_bytes > 0);
    let connection = rusqlite::Connection::open(changed.local_state_path()).unwrap();
    let (rating, status): (u8, String) = connection
        .query_row(
            "SELECT rating, identity_status FROM photos WHERE relative_path = 'a.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, status.as_str()), (4, "ambiguous"));
}

#[test]
fn a_rescan_confirms_filter_matches_first_and_never_lists_a_replaced_file() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for (name, time) in [
        ("a.ARW", b"2026:09:28 12:00:00\0"),
        ("b.ARW", b"2026:09:28 12:00:01\0"),
        ("c.ARW", b"2026:09:28 12:00:02\0"),
    ] {
        fs::write(folder.join(name), synthetic_arw_header_at(time)).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let cancellation = CancellationToken::default();
    owner.discover_root_arws(&cancellation, |_| {}).unwrap();
    let rated = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "c.ARW")
        .unwrap();
    owner
        .edit_photo(
            &rated.metadata_hash,
            &RelativeLocator::new(vec!["c.ARW".into()]).unwrap(),
            PhotoDecision::Rating(3),
        )
        .unwrap();
    // Another photo at b.ARW: a different capture time and size.
    let mut replaced = synthetic_arw_header_at(b"2026:10:01 08:00:00\0");
    replaced.extend([0; 16]);
    fs::write(folder.join("b.ARW"), replaced).unwrap();

    let filter = PhotoFilter {
        rating: Some(RatingRange::new(1, 5).unwrap()),
        ..PhotoFilter::default()
    };
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut photos_reported = 0;
    let progress = owner
        .discover_root_photos(
            &cancellation,
            Some(&filter),
            |progress| photos_reported = progress.photos,
            |batch| batches.push(batch),
        )
        .unwrap();
    let listed: Vec<String> = batches.concat();
    assert_eq!(
        listed,
        ["c.ARW", "a.ARW"],
        "the rated photo is confirmed first"
    );
    assert_eq!(
        (progress.unchanged, progress.conflicts, progress.checked),
        (2, 1, 3)
    );
    assert_eq!((photos_reported, progress.photos), (3, 3));
}

#[test]
fn a_first_scan_writes_in_batches_and_lists_only_committed_photos() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    // More photos than one write batch.
    let count = 70;
    for index in 0..count {
        let time = format!("2026:09:28 12:{:02}:{:02}\0", index / 60, index % 60);
        fs::write(
            folder.join(format!("p{index:03}.ARW")),
            synthetic_arw_header_at(time.as_bytes().try_into().unwrap()),
        )
        .unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let observer = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    let mut listed: Vec<String> = Vec::new();
    let progress = owner
        .discover_root_photos(
            &CancellationToken::default(),
            None,
            |_| {},
            |batch| {
                for path in &batch {
                    let committed: bool = observer
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM photos WHERE relative_path = ?1)",
                            [path],
                            |row| row.get(0),
                        )
                        .unwrap();
                    assert!(committed, "{path} was listed before its commit");
                }
                listed.extend(batch);
            },
        )
        .unwrap();
    assert_eq!((progress.inserted, progress.checked), (count, count));
    listed.sort();
    let expected: Vec<String> = (0..count).map(|index| format!("p{index:03}.ARW")).collect();
    assert_eq!(listed, expected);
}
