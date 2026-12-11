//! Decisions copies, idle and close sync, and retained-copy cleanup.

use super::*;

#[test]
fn a_read_only_folder_saves_a_decisions_copy_elsewhere_and_merges_it_back() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-copy-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let elsewhere = root.join("backup");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let open = |locks: &str| {
        let mut owner = FolderSession::open_in(&folder, &root.join(locks)).unwrap();
        owner
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        owner
    };
    let mut owner = open("first");
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(4),
        )
        .unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    let wait_for_sync = |app: &mut DesktopApp| {
        let start = Instant::now();
        while app.pending_sync.is_some() {
            let mut output = context.run_ui(Default::default(), |ui| app.check_sync(ui));
            output.textures_delta.clear();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "database action timed out"
            );
            std::thread::yield_now();
        }
    };
    app.begin_database_action(SyncAction::SaveCopy(PathBuf::from("backup")));
    wait_for_sync(&mut app);
    assert!(app.sync_error.as_deref().unwrap().contains("full path"));
    app.begin_database_action(SyncAction::SaveCopy(elsewhere.clone()));
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(
        app.sync_message
            .as_deref()
            .unwrap()
            .contains("still pending")
    );
    assert!(!folder.join(".turbocull.db").exists());
    assert!(app.folder.as_ref().unwrap().sync_status().unwrap().pending);
    let copy = fs::read_dir(&elsewhere)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    for worker in workers {
        let start = Instant::now();
        while !worker.is_stopped() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
    }

    app.folder = Some(open("second"));
    app.refresh_photos(&context);
    assert_eq!(app.photo_page[0].rating, 0);
    app.begin_database_action(SyncAction::MergeFile(copy));
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(app.sync_message.as_deref().unwrap().contains("1 photo(s)"));
    assert_eq!(app.photo_page[0].rating, 4);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = Instant::now();
        while !worker.is_stopped() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn idle_and_close_sync_publish_pending_decisions_once_per_generation() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-idle-sync-{}-{}-{}",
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
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    owner
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(3))
        .unwrap();
    let state = owner.local_state_path();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    let idle = Duration::from_secs(app.settings.idle_sync_secs.into());
    let wait_for_sync = |app: &mut DesktopApp| {
        let start = Instant::now();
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
    let now = Instant::now();
    app.last_activity = now - idle - Duration::from_secs(1);
    assert_eq!(app.maybe_idle_sync(now), None);
    assert!(app.pending_sync.is_none(), "writes are not allowed yet");

    app.folder_write_enabled = true;
    app.last_activity = now;
    assert!(app.maybe_idle_sync(now).is_some_and(|due| due <= idle));
    assert!(app.pending_sync.is_none());

    let busy = folder.join(".turbocull.db-wal");
    fs::write(&busy, b"another writer").unwrap();
    app.last_activity = now - idle;
    assert_eq!(app.maybe_idle_sync(now), None);
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_some());
    assert_eq!(app.maybe_idle_sync(now), None);
    assert!(
        app.pending_sync.is_none(),
        "a failed generation is not retried"
    );
    fs::remove_file(&busy).unwrap();

    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    // Edited past the database worker: the window's own commits forget the shown status.
    app.folder.as_ref().unwrap().forget_frame_reads();
    assert_eq!(app.maybe_idle_sync(now), None);
    wait_for_sync(&mut app);
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(!app.folder.as_ref().unwrap().sync_status().unwrap().pending);
    assert_eq!(app.maybe_idle_sync(now), None);
    assert!(app.pending_sync.is_none());

    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(5))
        .unwrap();
    app.close_with_final_sync(CloseTarget::Folder, false, &context);
    assert!(app.pending_sync.is_some() && app.close_after_sync.is_some());
    wait_for_sync(&mut app);
    assert!(app.folder.is_none() && app.close_after_sync.is_none());
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    assert!(
        app.sync_message
            .as_deref()
            .is_some_and(|message| message.contains("working copy was removed")),
        "{:?}",
        app.sync_message
    );
    assert!(
        !state.exists(),
        "a fully published closed session is removed"
    );
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown timed out"
            );
            std::thread::yield_now();
        }
    }
    let mut reader = FolderSession::open_in(&folder, &root.join("other-locks")).unwrap();
    reader
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(reader.reviewable_root_photos(None).unwrap()[0].rating, 5);
    drop(reader);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retained_copies_prompt_at_the_limit_and_delete_only_confirmed_selections() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-retained-{}-{}-{}",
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
    let original = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    owner
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(2))
        .unwrap();
    let state = owner.local_state_path();
    drop(owner);

    let mut app = DesktopApp::new(Default::default());
    app.check_retained_sessions();
    assert!(!app.retained_prompt, "no state directory, no listing");
    app.local_directory = Some(locks.clone());
    app.check_retained_sessions();
    assert!(!app.retained_prompt, "well under the default 500 MB");
    app.settings.unsynced_prompt_bytes = 1;
    app.check_retained_sessions();
    assert!(app.retained_prompt);
    assert_eq!(app.retained_sessions.len(), 1);
    assert!(app.retained_sessions[0].pending_sync);

    app.increase_retained_limit();
    assert!(!app.retained_prompt);
    assert_eq!(app.settings.unsynced_prompt_bytes, RETAINED_LIMIT_STEP);
    assert!(state.exists());

    app.settings.unsynced_prompt_bytes = 1;
    app.check_retained_sessions();
    let context = eframe::egui::Context::default();
    let mut output = context.run_ui(Default::default(), |ui| {
        app.retained_sessions_window(ui.ctx())
    });
    output.textures_delta.clear();
    app.retained_selected.insert(state.clone());
    app.delete_selected_sessions();
    assert!(
        state.exists(),
        "deletion needs the explicit acknowledgement"
    );
    app.retained_confirm = true;
    app.delete_selected_sessions();
    assert!(!state.exists());
    assert!(!app.retained_prompt && app.retained_error.is_none());
    assert!(
        app.retained_status
            .as_deref()
            .unwrap()
            .contains("Deleted 1")
    );

    app.retained_dismissed = true;
    app.retained_prompt = false;
    app.check_retained_sessions();
    assert!(!app.retained_prompt);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}
