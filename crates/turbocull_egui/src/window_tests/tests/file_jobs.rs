//! Copy, move and rename from the window, and culling beside a running file job.

use super::*;
use crate::commands::Command;

pub(super) fn wait_for_file_job(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{} timed out (progress: {:?}, unavailable: {:?})",
            app.job_label,
            app.job_progress,
            app.destination_unavailable_path,
        );
        // The real UI does not busy-poll a worker running at lower OS priority.
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn culling_continues_during_a_file_job_except_for_its_busy_photos() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-busy-{}-{}-{}",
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
    fs::write(
        folder.join("busy.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    fs::write(
        folder.join("free.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:01\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    let key = |name: &str| {
        record_key(
            photos
                .iter()
                .find(|photo| photo.relative_path == name)
                .unwrap(),
        )
    };
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = true;
    app.refresh_photos(&context);

    let job_session = app
        .folder
        .as_ref()
        .unwrap()
        .job_session(SqliteDurability::Full)
        .unwrap();
    let (sender, receiver) = mpsc::sync_channel(4);
    app.pending_job = Some(receiver);
    app.job_label = "Renaming";
    app.job_busy.insert(key("busy.ARW"));

    app.selection.insert(key("busy.ARW"));
    app.edit_selection(BulkEdit::Rating(4));
    assert_eq!(app.selection_error.as_deref(), Some(BUSY_MESSAGE));
    app.selection.clear();
    app.selection.insert(key("free.ARW"));
    app.edit_selection(BulkEdit::Rating(4));
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    let states = job_session
        .selected_photo_states(&[key("free.ARW"), key("busy.ARW")])
        .unwrap();
    let rating = |name: &str| {
        states
            .iter()
            .find(|state| state.key == key(name))
            .unwrap()
            .rating
    };
    assert_eq!((rating("free.ARW"), rating("busy.ARW")), (4, 0));

    type Refusal = Box<dyn Fn(&mut DesktopApp)>;
    let scan_context = context.clone();
    let refusals: [Refusal; 3] = [
        Box::new(DesktopApp::begin_sync),
        Box::new(move |app: &mut DesktopApp| app.begin_scan(&scan_context)),
        Box::new(DesktopApp::begin_rename),
    ];
    for refused in refusals {
        app.job_error = None;
        refused(&mut app);
        assert!(
            app.job_error
                .as_deref()
                .unwrap()
                .contains("Renaming is still running"),
            "{:?}",
            app.job_error
        );
        assert!(app.folder.is_some() && app.pending_scan.is_none());
    }
    app.convert.root = root.display().to_string();
    app.start_conversion_in(locks.clone());
    assert!(!app.converting());
    assert!(app.convert_error.as_deref().unwrap().contains("Renaming"));

    // Wait and Close resumes a paused job, which would otherwise never finish.
    let token = CancellationToken::default();
    token.pause();
    app.job_cancellation = Some(token.clone());
    app.job_pausable = true;
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();
    assert!(!app.request_close(CloseTarget::Folder));
    app.resolve_close(true, false);
    assert!(!token.is_paused() && !token.is_cancelled());
    // Wait and Close keeps the folder open; the after-job bar asks when the job ends.
    assert!(app.close_after_jobs.is_none());
    assert_eq!(
        app.switch.after_job,
        Some(crate::app::switch::AfterJob {
            open: None,
            label: "Renaming"
        })
    );
    app.switch.after_job = None;
    app.job_cancellation = None;

    drop(job_session);
    drop(sender);
    let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
    output.textures_delta.clear();
    assert!(app.pending_job.is_none() && app.job_busy.is_empty());
    assert!(app.folder.is_some());
    app.selection.clear();
    app.selection.insert(key("busy.ARW"));
    app.edit_selection(BulkEdit::Rating(2));
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);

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
fn file_jobs_create_folders_copy_move_and_rename_from_the_window() {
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
    let destination = root.join("new").join("copies");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    fs::write(
        folder.join("other.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:01\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "photo.ARW")
        .unwrap();
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(3),
        )
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let displayed = app.selected_photo.clone().unwrap();
    app.selection.insert(record_key(&photo));
    app.destination_path = destination.display().to_string();
    assert_eq!(app.collision_policy, CollisionPolicy::Ask, "design default");
    app.collision_policy = CollisionPolicy::Stop;
    app.settings.read_only_targets = true;
    app.begin_transfer();
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("Target folders are read-only")
    );
    assert!(app.folder.is_some() && app.pending_job.is_none());
    app.settings.read_only_targets = false;

    let wait = |app: &mut DesktopApp| wait_for_file_job(app, &context);
    let run = |app: &mut DesktopApp, create: bool| {
        app.start_transfer_in(destination.clone(), create, locks.clone());
        assert!(app.folder.is_some() && app.pending_job.is_some());
        assert_eq!(
            app.job_busy.len(),
            usize::from(app.transfer_kind == TransferKind::Move)
        );
        wait(app);
        assert!(app.job_busy.is_empty());
    };
    app.begin_transfer();
    assert_eq!(
        app.create_folder_prompt
            .as_ref()
            .map(|prompt| &prompt.target),
        Some(&destination)
    );
    assert!(app.folder.is_some() && !destination.exists());

    fs::write(root.join("blocker"), b"file").unwrap();
    app.start_transfer_in(root.join("blocker").join("copies"), true, locks.clone());
    wait(&mut app);
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("Could not create"),
        "{:?}",
        app.job_error
    );
    assert!(app.folder.is_some());

    run(&mut app, true);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("Copied 1 photo"), "{message}");
    assert!(
        message.contains("Decisions saved in the destination folder's .turbocull.db."),
        "{message}"
    );
    assert!(!message.contains("published"), "{message}");
    // new_bugs.txt item 3: time, files/s and bytes/s of the finished copy.
    assert!(
        message.contains(" Took ") && message.contains(" files/s, "),
        "{message}"
    );
    assert!(
        message.ends_with("B/s).") || message.ends_with("bytes/s)."),
        "{message}"
    );
    assert!(app.job_clock.is_none());
    assert!(app.folder.is_some());
    assert_eq!(app.selection.len(), 1);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        displayed.relative_path
    );
    assert_eq!(fs::read(destination.join("photo.ARW")).unwrap(), original);
    assert!(destination.join(".turbocull.db").exists());
    assert!(!destination.join("other.ARW").exists());

    // The writable destination works in its own database (direct mode), so a second copy
    // opens that folder database again without asking anything.
    run(&mut app, false);
    assert!(app.earlier_prompt.is_none());
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("already has photo.ARW"),
        "{:?}",
        app.job_error
    );
    assert!(app.folder.is_some());
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);

    // Ask stops before any change and lists the photo; Continue needs every answer.
    app.collision_policy = CollisionPolicy::Ask;
    let before = fs::read(destination.join("photo.ARW")).unwrap();
    run(&mut app, false);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("1 photo(s) would take names")
    );
    assert!(!app.job_message.as_deref().unwrap().contains("Took"));
    let prompt = app.collision_prompt.as_ref().unwrap();
    assert_eq!(prompt.questions.len(), 1);
    assert_eq!(prompt.questions[0].collision.names, ["photo.ARW"]);
    assert!(prompt.questions[0].collision.replaceable);
    assert_eq!(fs::read(destination.join("photo.ARW")).unwrap(), before);
    let mut output = context.run_ui(Default::default(), |ui| {
        app.collision_window(ui.ctx());
    });
    output.textures_delta.clear();
    app.continue_after_collisions();
    assert!(app.pending_job.is_none() && app.collision_prompt.is_some());
    app.collision_prompt
        .as_mut()
        .unwrap()
        .answer_remaining(CollisionPolicy::Replace);
    app.continue_after_collisions();
    assert!(app.collision_prompt.is_none() && app.pending_job.is_some());
    wait(&mut app);
    let message = app.job_message.clone().unwrap();
    assert!(
        message.contains("Replaced the previous destination file(s): photo.ARW"),
        "{message} {:?}",
        app.job_error
    );
    assert_eq!(fs::read(destination.join("photo.ARW")).unwrap(), original);

    app.collision_policy = CollisionPolicy::Replace;
    run(&mut app, false);
    let message = app.job_message.clone().unwrap();
    assert!(
        message.contains("Replaced the previous destination file(s): photo.ARW"),
        "{message} {:?}",
        app.job_error
    );
    assert_eq!(fs::read(destination.join("photo.ARW")).unwrap(), original);
    app.job_error = None;
    app.begin_rename();
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("copy and move only"),
        "{:?}",
        app.job_error
    );
    assert!(app.pending_job.is_none());

    app.transfer_kind = TransferKind::Move;
    app.collision_policy = CollisionPolicy::KeepBoth;
    app.begin_transfer();
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("removes source files")
    );
    app.folder_write_enabled = true;
    run(&mut app, false);
    let message = app.job_message.clone().unwrap();
    assert!(
        message.contains("Moved 1 photo"),
        "{message} {:?}",
        app.job_error
    );
    assert!(!folder.join("photo.ARW").exists());
    assert_eq!(fs::read(destination.join("photo-1.ARW")).unwrap(), original);
    assert!(app.selection_summary.found == 0 && app.photo_page.len() == 1);

    let other = app.photo_page[0].clone();
    app.selection.clear();
    app.selection.insert(record_key(&other));
    app.name_template = "trip_{seq:3}".into();
    app.sequence_start = 7;
    assert_eq!(app.name_examples().unwrap(), ["other.ARW -> trip_007.ARW"]);
    app.begin_rename();
    wait(&mut app);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("Renamed 1 photo")
    );
    let message = app.job_message.as_deref().unwrap();
    assert!(
        message.contains(" photos/s).") && !message.contains("B/s"),
        "{message}"
    );
    assert!(folder.join("trip_007.ARW").exists() && !folder.join("other.ARW").exists());
    assert_eq!(app.photo_page[0].relative_path, "trip_007.ARW");
    let renamed = app.photo_page[0].clone();
    app.selection.clear();
    app.selection.insert(record_key(&renamed));
    app.name_template = "trip_{name}".into();
    assert_eq!(app.name_examples().unwrap(), ["trip_007.ARW (unchanged)"]);
    app.name_timezone.avoid_repeats = false;
    assert_eq!(
        app.name_examples().unwrap(),
        ["trip_007.ARW -> trip_trip_007.ARW"]
    );

    app.transfer_kind = TransferKind::Copy;
    app.collision_policy = CollisionPolicy::Stop;
    app.leaf_template = "{date".into();
    assert!(app.leaf_examples().unwrap_err().starts_with("Leaf folder:"));
    app.start_transfer_in(destination.clone(), false, locks.clone());
    assert!(app.pending_job.is_none() && app.job_error.is_some());
    app.leaf_template = "{date}".into();
    assert_eq!(
        app.leaf_examples().unwrap(),
        ["trip_007.ARW -> 2026-09-29/"]
    );
    run(&mut app, false);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("Copied 1 photo"), "{message}");
    assert!(message.contains("2026-09-29"), "{message}");
    assert!(destination.join("2026-09-29").join("trip_007.ARW").exists());
    assert!(!destination.join("trip_007.ARW").exists());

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
    let mut copied = FolderSession::open_in(&destination, &locks).unwrap();
    copied
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let saved = copied.reviewable_root_photos(None).unwrap();
    assert_eq!(
        saved
            .iter()
            .map(|photo| (photo.relative_path.as_str(), photo.rating))
            .collect::<Vec<_>>(),
        [("photo-1.ARW", 3), ("photo.ARW", 3)]
    );
    drop(copied);
    fs::remove_dir_all(root).unwrap();
}

/// B3b: a copy only reads the open folder, so it runs beside a conversion of that folder.
/// Move and Rename queue behind it (B3c, `job_queue.rs`).
#[test]
fn copy_runs_beside_a_conversion_of_the_open_folder() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-copy-convert-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let destination = root.join("copies");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&destination).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = true;
    app.lock_directory = Some(locks.clone());
    app.refresh_photos(&context);
    let photo = app.selected_photo.clone().unwrap();
    app.selection.insert(record_key(&photo));
    app.destination_path = destination.display().to_string();
    app.collision_policy = CollisionPolicy::Stop;

    // A conversion of the open folder holds the folder lock through its own reader.
    let reader = app.folder.as_ref().unwrap().preview_reader().unwrap();
    let (convert_sender, convert_receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    app.add_conversion(
        convert_receiver,
        app.folder.as_ref().unwrap().folder().to_path_buf(),
        &PathBuf::new(),
        Default::default(),
    );
    assert!(app.converting_open_folder());

    app.transfer_kind = TransferKind::Copy;
    assert_eq!(app.command_state(Command::TransferSelected), Ok(()));
    app.begin_transfer();
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.pending_job.is_some(),
        "the copy starts during the conversion"
    );
    wait_for_file_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("Copied 1 photo")
    );
    assert_eq!(fs::read(destination.join("photo.ARW")).unwrap(), original);
    assert_eq!(fs::read(folder.join("photo.ARW")).unwrap(), original);
    assert!(app.converting() && app.converting_open_folder());

    drop(convert_sender);
    drop(reader);
    app.conversions.clear();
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
