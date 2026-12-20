//! Storage mode chosen at open through the window (design Section 14.0): a writable folder
//! works in its own `.turbocull.db` without sync; a folder that refuses its database opens
//! in local-copy mode with a note.

use super::paths::{click, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use crate::commands::Command;
use eframe::egui::{Context, Id, Rect, panel::PanelState};

fn open_and_wait(app: &mut DesktopApp, context: &Context) {
    app.open_folder();
    let start = Instant::now();
    while app.folder.is_none() || app.pending_folder.is_some() || app.pending_scan.is_some() {
        frame_with(app, context, Vec::new());
        assert!(
            app.folder_error.is_none(),
            "{:?}",
            app.folder_error.as_deref()
        );
        assert!(start.elapsed() < Duration::from_secs(20), "open timed out");
        std::thread::yield_now();
    }
    app.convert_dialog = false;
}

fn rate_first(app: &mut DesktopApp, rating: u8) {
    let folder = app.folder.as_mut().unwrap();
    let photo = folder.reviewable_root_photos(None).unwrap().remove(0);
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    folder
        .edit_photo(
            &photo.metadata_hash,
            &locator,
            PhotoDecision::Rating(rating),
        )
        .unwrap();
}

/// Draws frames until the folder open finished, with or without a folder.
fn wait_for_open_result(app: &mut DesktopApp, context: &Context) {
    let start = Instant::now();
    while app.pending_folder.is_some() || app.pending_scan.is_some() {
        frame_with(app, context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(20), "open timed out");
        std::thread::yield_now();
    }
    for _ in 0..3 {
        frame_with(app, context, Vec::new());
    }
}

#[test]
fn writable_scan_prompt_cancels_cleanup_and_requires_consent_for_missing_rows() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("scan-renamed-databases");
    let source = root.join("source");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    for directory in [&source, &folder] {
        fs::write(directory.join("one.ARW"), &original).unwrap();
    }
    fs::write(source.join("missing.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&source, &locks).unwrap();
    owner
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "one.ARW")
        .unwrap();
    let locator = RelativeLocator::new(vec![photo.relative_path]).unwrap();
    owner
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    owner.close_and_clean_up(SqliteDurability::Full).unwrap();
    let copy = folder.join(".turbocull copy.db");
    fs::rename(source.join(".turbocull.db"), &copy).unwrap();
    let saved = fs::read(&copy).unwrap();

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder_path = folder.display().to_string();
    open_and_wait(&mut app, &context);
    wait_for_open_result(&mut app, &context);
    assert_eq!(app.scan_copies.as_ref().unwrap().missing_count(), 1);
    assert_eq!(
        app.folder
            .as_ref()
            .unwrap()
            .reviewable_root_photos(None)
            .unwrap()[0]
            .rating,
        4
    );
    if !widgets(&context, "Delete renamed databases").is_empty() {
        click(&mut app, &context, "Delete renamed databases");
    }
    assert!(app.scan_copies.is_some() && copy.is_file());
    click(&mut app, &context, "Cancel");
    assert!(app.scan_copies.is_none());
    assert_eq!(fs::read(&copy).unwrap(), saved);

    app.begin_scan(&context);
    wait_for_open_result(&mut app, &context);
    click(&mut app, &context, "Clean up missing rows");
    click(&mut app, &context, "Delete renamed databases");
    assert!(app.scan_copies.is_none());
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    assert!(!copy.exists());
    assert_eq!(fs::read(folder.join("one.ARW")).unwrap(), original);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unpublished_local_decisions_ask_to_merge_into_the_folder_and_cancel_changes_nothing() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("merge-into-folder");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("one.ARW"), &original).unwrap();

    // A local-copy session rated the photo and ended without publishing it.
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, true)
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
    drop(owner);
    let saved = fs::read(&state).unwrap();

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder_path = folder.display().to_string();

    // Cancel: nothing opens, nothing changes.
    app.open_folder();
    wait_for_open_result(&mut app, &context);
    assert!(app.folder.is_none());
    let prompt = app.unpublished_prompt.as_ref().expect("a question");
    assert!(
        prompt.text.contains("1 of 1 photo(s) decided"),
        "{}",
        prompt.text
    );
    assert!(app.folder_error.is_none() && app.blocking_failures.is_empty());
    click(&mut app, &context, "Cancel");
    assert!(app.unpublished_prompt.is_none() && app.pending_folder.is_none());
    assert!(app.folder.is_none());
    assert!(!folder.join(".turbocull.db").exists(), "nothing created");
    assert_eq!(
        fs::read(&state).unwrap(),
        saved,
        "the local copy is unchanged"
    );

    // Merge Into Folder: the rating reaches the folder database; the copy is kept, clean.
    app.open_folder();
    wait_for_open_result(&mut app, &context);
    click(&mut app, &context, "Merge Into Folder");
    assert!(app.unpublished_prompt.is_none());
    wait_for_open_result(&mut app, &context);
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    let session = app.folder.as_ref().expect("the folder opened");
    assert!(session.is_direct());
    assert_eq!(session.reviewable_root_photos(None).unwrap()[0].rating, 3);
    assert!(state.exists());
    assert!(
        !turbocull_core::db::LocalDatabase::stored_session(&state)
            .unwrap()
            .pending_sync
    );

    stop_app(app);
    assert_eq!(fs::read(folder.join("one.ARW")).unwrap(), original);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_unrecognized_folder_database_is_reported_without_an_open_choice() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("unrecognized-db");
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let foreign = b"not a TurboCull database".repeat(200);
    fs::write(folder.join(".turbocull.db"), &foreign).unwrap();
    let context = debug_context();

    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder_path = folder.display().to_string();
    app.open_folder();
    wait_for_open_result(&mut app, &context);
    assert!(app.folder.is_none());
    assert!(app.unpublished_prompt.is_none() && app.earlier_prompt.is_none());
    let error = app.folder_error.as_deref().unwrap_or_default();
    assert!(
        error.contains("not made by this version") && error.contains("left unchanged"),
        "{error}"
    );
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), foreign);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Closes the open folder once its preview workers stopped (they hold the folder lock).
fn close(app: &mut DesktopApp) -> Option<String> {
    app.clear_viewer();
    for worker in std::mem::take(&mut app.stopping_workers) {
        let start = Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown"
            );
            std::thread::yield_now();
        }
    }
    app.release_folder()
}

fn shown(context: &Context, name: &str) -> bool {
    !super::paths::widgets(context, name).is_empty()
}

#[test]
fn direct_mode_hides_sync_and_database_controls_unless_the_setting_shows_them() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("direct-controls");
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("one.ARW"), &original).unwrap();
    let context = debug_context();

    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder_path = folder.display().to_string();
    open_and_wait(&mut app, &context);
    assert!(app.folder.as_ref().unwrap().is_direct());
    frame_with(&mut app, &context, Vec::new());
    assert!(shown(&context, "XMP ⏷") && shown(&context, "Scan Photos"));
    let [group]: [Rect; 1] = super::paths::widgets(&context, "Group ⏷")
        .try_into()
        .unwrap();
    let [xmp]: [Rect; 1] = super::paths::widgets(&context, "XMP ⏷").try_into().unwrap();
    assert!(group.right() <= xmp.left());
    assert!((group.center().y - xmp.center().y).abs() < 2.0);
    let commands = || {
        PanelState::load(&context, Id::new("commands"))
            .unwrap()
            .outer_rect
    };
    let idle = commands();
    let (_sender, receiver) = mpsc::channel();
    app.pending_scan = Some(receiver);
    app.scan_progress = Some(DiscoveryProgress {
        photos: 1000,
        ..Default::default()
    });
    frame_with(&mut app, &context, Vec::new());
    let [cancel]: [Rect; 1] = super::paths::widgets(&context, "Cancel Scan")
        .try_into()
        .unwrap();
    assert!(
        (0.0..cancel.height()).contains(&(idle.bottom() - cancel.bottom())),
        "{idle:?} {cancel:?}"
    );
    assert_eq!(commands().bottom(), idle.bottom());
    app.pending_scan = None;
    app.scan_progress = None;
    frame_with(&mut app, &context, Vec::new());
    assert!(!shown(&context, "Cancel Scan"));
    assert_eq!(commands().bottom(), idle.bottom());
    for hidden in ["Sync Now", "Database ⏷", "Discard Saved State"] {
        assert!(!shown(&context, hidden), "{hidden}");
    }
    // The Sync Now key does nothing: the command is unavailable.
    assert!(app.command_state(Command::SyncNow).is_err());
    app.run_command(Command::SyncNow, &context);
    assert!(app.pending_sync.is_none() && app.syncing_path.is_none());

    // The setting shows the database status and menu, never Sync Now.
    app.settings.show_database_actions = true;
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert!(shown(&context, "Database ⏷"));
    assert_eq!(commands().bottom(), idle.bottom());
    assert!(!shown(&context, "Sync Now"));
    click(&mut app, &context, "Database ⏷");
    for item in [
        "Save Decisions Copy to Folder",
        "Merge Decisions From File",
        "Local Decision Copies",
    ] {
        assert!(shown(&context, item), "{item}");
    }
    app.settings.show_database_actions = false;
    close(&mut app);

    // Local-copy mode keeps every database control without the setting.
    app.settings.read_only_source = true;
    open_and_wait(&mut app, &context);
    assert!(!app.folder.as_ref().unwrap().is_direct());
    // The note says why no .turbocull.db appears in the folder.
    assert_eq!(app.sync_message.as_deref(), Some(READ_ONLY_SETTING_NOTE));
    frame_with(&mut app, &context, Vec::new());
    assert!(shown(&context, "Sync Now") && shown(&context, "Database ⏷"));
    assert_ne!(
        app.command_state(Command::SyncNow),
        Err("Decisions are saved in the folder's .turbocull.db; nothing to sync")
    );
    click(&mut app, &context, "XMP ⏷");
    assert!(shown(&context, "Import Ratings and Keep Flags"));
    click(&mut app, &context, "Whole folder");
    assert!(app.xmp_whole_folder && app.xmp_confirm.is_none());
    click(&mut app, &context, "Selected photos");
    assert!(!app.xmp_whole_folder && app.xmp_confirm.is_none());
    click(&mut app, &context, "Import Ratings and Keep Flags");
    assert!(!shown(&context, "Whole folder"));
    assert_eq!(
        app.xmp_confirm.take(),
        Some((
            XmpAction::Import,
            vec![record_key(app.selected_photo.as_ref().unwrap())],
        ))
    );

    stop_app(app);
    assert_eq!(fs::read(folder.join("one.ARW")).unwrap(), original);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_writable_folder_opens_in_direct_mode_and_a_refusing_one_keeps_decisions_locally() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("storage-mode");
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("one.ARW"), &original).unwrap();
    let context = debug_context();

    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder_path = folder.display().to_string();
    open_and_wait(&mut app, &context);
    assert!(app.folder.as_ref().unwrap().is_direct());
    assert!(app.sync_message.is_none());
    rate_first(&mut app, 2);
    assert_eq!(app.sync_wanted(), None, "direct mode never syncs");
    assert!(
        app.maybe_idle_sync(Instant::now() + Duration::from_secs(86_400))
            .is_none()
    );
    assert!(app.pending_sync.is_none());
    assert_eq!(
        close(&mut app).as_deref(),
        Some("Folder closed. Decisions are saved in the folder's .turbocull.db.")
    );
    let database = folder.join(".turbocull.db");
    assert!(!folder.join(".turbocull.db-wal").exists());

    let mut permissions = fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&database, permissions.clone()).unwrap();
    open_and_wait(&mut app, &context);
    let session = app.folder.as_ref().unwrap();
    assert!(!session.is_direct() && session.folder_not_writable());
    assert_eq!(session.reviewable_root_photos(None).unwrap()[0].rating, 2);
    assert_eq!(app.sync_message.as_deref(), Some(FOLDER_NOT_WRITABLE_NOTE));
    frame_with(&mut app, &context, Vec::new());

    stop_app(app);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&database, permissions).unwrap();
    assert_eq!(fs::read(folder.join("one.ARW")).unwrap(), original);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_move_that_empties_a_direct_mode_folder_says_so_and_the_close_removes_its_database() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("direct-move");
    let folder = root.join("photos");
    let destination = root.join("moved");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("one.ARW"), &original).unwrap();
    fs::write(
        folder.join("two.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:01\0"),
    )
    .unwrap();
    let context = debug_context();

    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.folder_path = folder.display().to_string();
    open_and_wait(&mut app, &context);
    assert!(app.folder.as_ref().unwrap().is_direct());
    rate_first(&mut app, 3);
    app.refresh_photos(&context);
    let photo = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "one.ARW")
        .unwrap()
        .clone();
    app.selection.clear();
    app.selection.insert(record_key(&photo));
    app.transfer_kind = TransferKind::Move;
    app.collision_policy = CollisionPolicy::Stop;
    app.start_transfer_in(destination.clone(), true, locks);
    let start = Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "move timed out");
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("Moved 1 photo"), "{message}");
    assert!(
        message.contains("It holds no more decisions, so it is removed when the folder closes."),
        "{message}"
    );
    assert!(folder.join(".turbocull.db").exists(), "kept while open");
    assert_eq!(fs::read(destination.join("one.ARW")).unwrap(), original);

    assert_eq!(
        close(&mut app).as_deref(),
        Some(
            "Folder closed. No decision was left in the folder after the move, so its .turbocull.db was removed."
        )
    );
    let mut left: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["two.ARW"]);
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
