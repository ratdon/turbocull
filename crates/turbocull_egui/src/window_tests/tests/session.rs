//! Background open and scan, interrupted rename on scan, sync consent and conflicts.

use super::*;

#[test]
fn background_open_holds_ownership_until_session_drops() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-background-open-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();

    let open = || {
        spawn_folder_open(
            folder.clone(),
            locks.clone(),
            SqliteDurability::Full,
            LocalStateAccess::Open,
            OpenStorage::LocalCopy,
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
    };
    let owner = open().unwrap();
    assert!(matches!(
        open(),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    drop(owner);
    let resumed = open().unwrap();
    assert!(resumed.resumed_saved_state());
    assert!(resumed.local_state_path().exists());
    drop(resumed);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_scan_returns_the_owned_folder_and_final_progress() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-background-scan-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("unreadable.ARW"), b"bad metadata").unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let seed = owner.job_seed(SqliteDurability::Full).unwrap();
    let receiver = spawn_root_scan(seed, CancellationToken::default(), false, None).unwrap();
    let (job, result) = loop {
        match receiver.recv_timeout(Duration::from_secs(5)).unwrap() {
            ScanEvent::Progress(_) | ScanEvent::Listed(_) => {}
            ScanEvent::Copies(_) => panic!("read-only scan must not merge copies"),
            ScanEvent::Finished(job, result) => break (job, result),
            ScanEvent::StartFailed(error) => panic!("{error:?}"),
        }
    };
    assert_eq!(result.unwrap().invalid, 1);
    job.verify_identity().unwrap();
    drop(job);
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "fault-injection")]
#[test]
fn the_scan_finishes_an_interrupted_rename_only_with_folder_changes_allowed() {
    use turbocull_egui::platform::fault;

    let root = std::env::temp_dir().join(format!(
        "turbocull-scan-recovery-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("a.ARW"),
        synthetic_arw_header_at(b"2026:09:30 10:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec!["a.ARW".into()]).unwrap(),
            PhotoDecision::Rating(3),
        )
        .unwrap();
    let key = PhotoRecordKey {
        metadata_hash: photo.metadata_hash,
        relative_path: photo.relative_path,
    };
    fault::arm(fault::RENAME_TEMPORARY, 1);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        owner.rename_selection(
            &[key],
            &NameTemplate::parse("b").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
    }));
    fault::disarm();
    assert!(crashed.is_err());
    drop(owner);

    let scan = |owner: &FolderSession, writes_allowed: bool| {
        let seed = owner.job_seed(SqliteDurability::Full).unwrap();
        let receiver =
            spawn_root_scan(seed, CancellationToken::default(), writes_allowed, None).unwrap();
        loop {
            if let ScanEvent::Finished(job, result) =
                receiver.recv_timeout(Duration::from_secs(5)).unwrap()
            {
                break (job, result);
            }
        }
    };
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let (job, refused) = scan(&owner, false);
    drop(job);
    let Err(error) = refused else {
        panic!("a read-only scan must wait for the interrupted rename");
    };
    assert!(matches!(
        error,
        FolderSessionError::InterruptedOperations(1)
    ));
    assert!(DesktopApp::folder_error(error).contains("With folders writable"));
    assert!(
        !folder.join("a.ARW").exists() && folder.join("b.ARW").exists(),
        "b.ARW is not an old name in the job, so a.ARW took it directly"
    );

    let (job, finished) = scan(&owner, true);
    drop(job);
    assert_eq!(finished.unwrap().recovered, 1);
    assert!(
        folder.join("a.ARW").exists() && !folder.join("b.ARW").exists(),
        "the file left its old name before the journal recorded it, so the rename rolls back"
    );
    let photos = owner.reviewable_root_photos(None).unwrap();
    assert_eq!(
        photos
            .iter()
            .map(|photo| (photo.relative_path.as_str(), photo.rating))
            .collect::<Vec<_>>(),
        [("a.ARW", 3)]
    );
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_sync_requires_folder_write_consent_and_keeps_culling_available() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-sync-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(5),
        )
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.photo_page = vec![photo.clone()];
    app.selected_photo = Some(photo.clone());
    app.begin_sync();
    assert!(
        app.folder.is_some(),
        "the viewer keeps its session while the sync runs on its own connection"
    );
    app.begin_scan(&context);
    assert!(app.pending_scan.is_none());
    assert_eq!(app.folder_error.as_deref(), Some(SYNC_BUSY_MESSAGE));
    app.folder_error = None;
    let wait_for_sync = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app.pending_sync.is_some() {
            let mut output = context.run_ui(Default::default(), |ui| app.check_sync(ui));
            output.textures_delta.clear();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "sync result timed out"
            );
            std::thread::yield_now();
        }
    };
    wait_for_sync(&mut app);
    assert!(app.sync_error.as_deref().unwrap().contains("read-only"));
    assert!(!folder.join(".turbocull.db").exists());
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        photo.relative_path
    );

    app.folder_write_enabled = true;
    app.begin_sync();
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(2))
        .unwrap();
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert_eq!(
        (
            app.photo_page[0].rating,
            app.selected_photo.as_ref().unwrap().rating
        ),
        (2, 2),
        "the page shows the edit made during the sync without reloading previews"
    );
    // Whether that edit made it into this snapshot depends on timing; the next sync
    // publishes it either way and never marks a newer edit as published.
    app.begin_sync();
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(!app.folder.as_ref().unwrap().sync_status().unwrap().pending);
    let portable = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    let published: u8 = portable
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap();
    drop(portable);
    assert_eq!(published, 2);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        photo.relative_path
    );
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown timed out"
            );
            std::thread::yield_now();
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sync_conflicts_are_listed_and_resolved_from_the_window() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-conflict-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(4),
        )
        .unwrap();
    owner
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let portable = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    portable
        .execute("UPDATE photos SET rating = 2, tagged = 1", [])
        .unwrap();
    drop(portable);

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = true;
    app.load_photo_page(PageRequest::First, PageTarget::Keep);
    let wait_for_sync = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app.pending_sync.is_some() {
            let mut output = context.run_ui(Default::default(), |ui| app.check_sync(ui));
            output.textures_delta.clear();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "sync result timed out"
            );
            std::thread::yield_now();
        }
    };
    app.begin_sync();
    wait_for_sync(&mut app);
    assert!(
        app.sync_error
            .as_deref()
            .unwrap()
            .contains("Sync conflicts")
    );
    assert_eq!(app.conflict_count, 1);
    let conflict = app.conflicts[0].clone();
    assert_eq!(
        (
            conflict.local_rating,
            conflict.local_tagged,
            conflict.portable_rating,
            conflict.portable_tagged
        ),
        (4, false, 2, true)
    );
    assert_eq!(app.photo_page[0].rating, 4);

    let stale = PortableConflict {
        portable_rating: 5,
        ..conflict.clone()
    };
    app.resolve_conflict(stale, ConflictChoice::KeepLocal, &context);
    assert!(app.conflict_error.as_deref().unwrap().contains("not saved"));
    assert_eq!(app.conflict_count, 1);

    app.resolve_conflict(conflict, ConflictChoice::UsePortable, &context);
    assert!(app.conflict_error.is_none(), "{:?}", app.conflict_error);
    assert_eq!(app.conflict_count, 0);
    assert!(app.conflicts.is_empty());
    assert_eq!(
        (app.photo_page[0].rating, app.photo_page[0].tagged),
        (2, true)
    );
    app.begin_sync();
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(!app.folder.as_ref().unwrap().sync_status().unwrap().pending);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown timed out"
            );
            std::thread::yield_now();
        }
    }
    fs::remove_dir_all(root).unwrap();
}
