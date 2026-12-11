//! Photo identity review: candidate choice, unavailable candidates, retained-state prompt, pending pages.

use super::*;

#[test]
fn inspected_candidate_choice_reopens_with_only_the_intended_decision() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pixels = vec![96_u8; 4 * 2 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    for choice in [
        PhotoRecoveryChoice::SamePhoto,
        PhotoRecoveryChoice::NewOccupant,
    ] {
        let root = std::env::temp_dir().join(format!(
            "turbocull-inspected-review-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        let folder = root.join("photos");
        let locks = root.join("locks");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("photo.ARW");
        let original = sony_arw_preview_at(b"2026:09:28 12:00:00\0", &jpeg);
        let candidate = sony_arw_preview_at(b"2026:09:28 12:00:01\0", &jpeg);
        fs::write(&path, &original).unwrap();
        let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
        owner
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
        let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
        owner
            .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(5))
            .unwrap();
        owner
            .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Tagged(true))
            .unwrap();
        let retained = root.join("retained.ARW");
        fs::rename(&path, &retained).unwrap();
        fs::write(&path, &candidate).unwrap();
        assert_eq!(
            owner
                .discover_root_arws(&CancellationToken::default(), |_| {})
                .unwrap()
                .conflicts,
            1
        );

        let context = eframe::egui::Context::default();
        let mut app = DesktopApp::new(Default::default());
        app.folder = Some(owner);
        app.refresh_photos(&context);
        app.refresh_review();
        let pending = app.pending_review[0].clone();
        assert_eq!(
            (pending.previous_rating, pending.previous_tagged),
            (5, true)
        );
        app.select_review(pending);
        app.review_choice = Some(choice);
        app.confirm_review();
        assert_eq!(app.pending_review.len(), 1);
        let start = std::time::Instant::now();
        while app.presented_review.is_none() {
            app.check_previews(&context);
            assert!(app.review_error.is_none(), "{:?}", app.review_error);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "review preview timed out"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            app.presented_review
                .as_ref()
                .unwrap()
                .metadata
                .model
                .as_deref(),
            Some("ILCE-1")
        );
        assert!(app.presented_photo.is_none());
        app.edit_presented(PhotoDecision::Rating(1));
        app.review_choice = Some(choice);
        app.confirm_review();
        assert!(app.review_error.is_none());
        assert!(app.pending_review.is_empty());
        let photo = app
            .photo_page
            .iter()
            .find(|photo| photo.relative_path == "photo.ARW")
            .unwrap();
        assert_eq!(
            (photo.rating, photo.tagged),
            match choice {
                PhotoRecoveryChoice::SamePhoto => (5, true),
                PhotoRecoveryChoice::NewOccupant => (0, false),
            }
        );
        assert_eq!(fs::read(&path).unwrap(), candidate);
        assert_eq!(fs::read(&retained).unwrap(), original);
        let mut worker = app.photo_worker.take().unwrap();
        worker.stop();
        drop(app);
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker shutdown timed out"
            );
            std::thread::yield_now();
        }
        drop(worker);
        let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
        reopened
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        reopened
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let photo = reopened.reviewable_root_photos(None).unwrap().remove(0);
        assert_eq!(
            (photo.rating, photo.tagged),
            match choice {
                PhotoRecoveryChoice::SamePhoto => (5, true),
                PhotoRecoveryChoice::NewOccupant => (0, false),
            }
        );
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn unavailable_or_changed_review_cannot_reassign_a_saved_decision() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pixels = vec![96_u8; 4 * 2 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    for unavailable in [false, true] {
        let root = std::env::temp_dir().join(format!(
            "turbocull-review-refusal-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        let folder = root.join("photos");
        let locks = root.join("locks");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("photo.ARW");
        let original = sony_arw_preview_at(b"2026:09:28 12:00:00\0", &jpeg);
        fs::write(&path, &original).unwrap();
        let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
        owner
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
        let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
        owner
            .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(5))
            .unwrap();
        let retained = root.join("retained.ARW");
        fs::rename(&path, &retained).unwrap();
        let candidate = sony_arw_preview_at(
            b"2026:09:28 12:00:01\0",
            if unavailable { &[] } else { &jpeg },
        );
        fs::write(&path, &candidate).unwrap();
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();

        let context = eframe::egui::Context::default();
        let mut app = DesktopApp::new(Default::default());
        app.folder = Some(owner);
        app.refresh_photos(&context);
        app.refresh_review();
        let pending = app.pending_review[0].clone();
        app.select_review(pending.clone());
        let start = std::time::Instant::now();
        while app.presented_review.is_none() && app.review_error.is_none() {
            app.check_previews(&context);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "review result timed out"
            );
            std::thread::yield_now();
        }
        if unavailable {
            assert!(app.review_error.is_some());
            assert!(app.presented_review.is_none());
        } else {
            fs::write(&path, sony_arw_preview_at(b"2026:09:28 12:00:02\0", &jpeg)).unwrap();
        }
        app.review_choice = Some(PhotoRecoveryChoice::NewOccupant);
        app.confirm_review();
        assert!(app.pending_review.contains(&pending));
        assert!(app.photo_page.is_empty());
        if !unavailable {
            assert!(app.review_error.as_deref().unwrap().contains("not saved"));
        }
        assert_eq!(fs::read(&retained).unwrap(), original);
        let mut worker = app.photo_worker.take().unwrap();
        worker.stop();
        drop(app);
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker shutdown timed out"
            );
            std::thread::yield_now();
        }
        drop(worker);
        let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
        reopened
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        assert_eq!(
            reopened.unresolved_photo_alternatives(None).unwrap(),
            vec![pending]
        );
        let connection = rusqlite::Connection::open(reopened.local_state_path()).unwrap();
        let saved: (String, u8) = connection
            .query_row(
                "SELECT metadata_hash, rating FROM photos WHERE relative_path = 'photo.ARW'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(saved, (photo.metadata_hash, 5));
        drop(connection);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn earlier_folder_state_asks_to_keep_it_aside_instead_of_failing() {
    let path = PathBuf::from("/temporary/other-media");
    let (sender, receiver) = mpsc::sync_channel(1);
    sender
        .send(Err(FolderSessionError::EarlierFolderState(
            crate::platform::EarlierState {
                folder: "/temporary/deleted-media".into(),
                photos: 29,
                decided_photos: 4,
                pending_sync: true,
            },
        )))
        .unwrap();
    let mut app = DesktopApp {
        folder_path: path.display().to_string(),
        pending_folder_path: Some(path.clone()),
        pending_folder: Some(receiver),
        ..DesktopApp::new(Default::default())
    };
    let context = eframe::egui::Context::default();
    let mut output = context.run_ui(Default::default(), |ui| {
        app.check_folder_open(ui);
    });
    output.textures_delta.clear();
    let prompt = app
        .earlier_prompt
        .as_ref()
        .expect("a question, not a failure");
    assert_eq!(prompt.open, Some(path));
    assert!(
        prompt.text.contains("/temporary/deleted-media"),
        "{}",
        prompt.text
    );
    assert!(app.pending_folder.is_none());
    assert!(app.folder_error.is_none());
    assert!(app.blocking_failures.is_empty());
}

#[test]
fn pending_review_pages_after_scan_without_changing_saved_decisions() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-review-{}-{}-{}",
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
    let candidate = synthetic_arw_header_at(b"2026:09:28 12:00:01\0");
    for index in 0..129 {
        fs::write(folder.join(format!("{index:03}.ARW")), &original).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let connection = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    let saved_key: String = connection
        .query_row(
            "SELECT metadata_hash FROM photos WHERE relative_path = '000.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(connection);
    owner
        .edit_photo(
            &saved_key,
            &RelativeLocator::new(vec!["000.ARW".into()]).unwrap(),
            PhotoDecision::Rating(5),
        )
        .unwrap();
    for index in 0..129 {
        fs::write(folder.join(format!("{index:03}.ARW")), &candidate).unwrap();
    }
    let progress = owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(progress.conflicts, 129);

    let (sender, receiver) = mpsc::sync_channel(1);
    assert!(
        sender
            .send(ScanEvent::Finished(owner, Ok(progress)))
            .is_ok()
    );
    let mut app = DesktopApp {
        pending_scan: Some(receiver),
        scanning_path: Some(folder.clone()),
        scan_cancellation: Some(CancellationToken::default()),
        ..DesktopApp::new(Default::default())
    };
    let context = eframe::egui::Context::default();
    let mut output = context.run_ui(Default::default(), |ui| app.check_scan(ui));
    output.textures_delta.clear();
    assert!(app.pending_scan.is_none());
    assert!(app.pending_review_error.is_none());
    assert_eq!(app.pending_review.len(), 128);
    assert_eq!(app.pending_review[0].relative_path, "000.ARW");
    assert!(app.review_has_more);

    app.next_review_page();
    assert_eq!(app.pending_review.len(), 1);
    assert_eq!(app.pending_review[0].relative_path, "128.ARW");
    assert_eq!(app.review_history.len(), 1);
    assert!(!app.review_has_more);
    app.previous_review_page();
    assert_eq!(app.pending_review[0].relative_path, "000.ARW");
    assert!(app.review_has_more);

    let connection =
        rusqlite::Connection::open(app.folder.as_ref().unwrap().local_state_path()).unwrap();
    let (rating, identity_status): (u8, String) = connection
        .query_row(
            "SELECT rating, identity_status FROM photos WHERE relative_path = '000.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((rating, identity_status.as_str()), (5, "ambiguous"));
    assert_eq!(fs::read(folder.join("000.ARW")).unwrap(), candidate);
    drop(connection);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
