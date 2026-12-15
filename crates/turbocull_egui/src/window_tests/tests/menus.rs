//! Menus, toolbar, context menus and the Problems log.

use super::*;

#[test]
fn menus_toolbar_and_context_menus_act_on_the_displayed_photo_or_the_selection() {
    use commands::{Command, HelpPage};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-commands-{}-{}-{}",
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
    let pixels = vec![90_u8; 48 * 24 * 3];
    let plain = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 48,
            pitch: 48 * 3,
            height: 24,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let mut originals = Vec::new();
    for (name, time) in [
        ("a.jpg", b"2026:09:30 09:00:00\0"),
        ("b.jpg", b"2026:09:30 09:00:05\0"),
        ("c.jpg", b"2026:09:30 09:00:10\0"),
    ] {
        let tiff = synthetic_arw_header_at(time);
        let jpeg = jpeg_with_exif(plain.clone(), &tiff);
        fs::write(folder.join(name), &jpeg).unwrap();
        originals.push((name, jpeg));
    }
    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    let mut render = |app: &mut DesktopApp| {
        let mut output = context.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        });
        output.textures_delta.clear();
    };

    // Without a folder only app-wide commands are offered, and a refused command is inert.
    render(&mut app);
    assert_eq!(
        app.command_state(Command::Rate(3)),
        Err("Open a folder first")
    );
    assert_eq!(
        app.command_state(Command::ScanPhotos),
        Err("Open a folder first")
    );
    assert_eq!(app.command_state(Command::Settings), Ok(()));
    assert_eq!(app.command_state(Command::Quit), Ok(()));
    app.run_command(Command::Rate(3), &context);

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let wait_presented = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while !app.displayed_editable() {
            app.check_previews(&context);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview timed out"
            );
            std::thread::yield_now();
        }
    };
    wait_presented(&mut app);
    let rating = |app: &DesktopApp, name: &str| {
        let key = app
            .photo_page
            .iter()
            .find(|photo| photo.relative_path == name)
            .map(record_key)
            .unwrap();
        let states = app
            .folder
            .as_ref()
            .unwrap()
            .selected_photo_states(&[key])
            .unwrap();
        (states[0].rating, states[0].tagged)
    };

    // Zoom needs a drawn viewer; the frame also draws the menu bar and toolbar.
    assert_eq!(
        app.command_state(Command::ZoomActual),
        Err("No photo is displayed yet")
    );
    render(&mut app);
    assert_eq!(app.command_state(Command::ZoomActual), Ok(()));
    // A 48 px preview already shows at 100% when fitted, so zoom in to leave fit.
    app.run_command(Command::ZoomActual, &context);
    assert!(app.zoom.is_fit());
    app.run_command(Command::ZoomIn, &context);
    assert!(!app.zoom.is_fit());
    app.run_command(Command::ZoomOut, &context);
    assert!(app.zoom.is_fit());
    app.run_command(Command::ZoomIn, &context);
    app.run_command(Command::ZoomFit, &context);
    assert!(app.zoom.is_fit());

    // With no selection, Rate follows the displayed photo like the rating keys.
    assert_eq!(app.edit_target_text(), "Applies to the displayed photo");
    app.run_command(Command::Rate(4), &context);
    app.run_command(Command::ToggleKeep, &context);
    assert_eq!(rating(&app, "a.jpg"), (4, true));

    // With a selection, Rate and Toggle Keep change only the selection; the viewer's own
    // menu still changes only the displayed photo.
    let third = app.photo_page[2].clone();
    app.toggle_selection(&third);
    assert_eq!(app.edit_target_text(), "Applies to the 1 selected photo(s)");
    app.run_command(Command::Rate(2), &context);
    app.run_command(Command::ToggleKeep, &context);
    assert_eq!(rating(&app, "c.jpg"), (2, true));
    assert_eq!(rating(&app, "a.jpg"), (4, true));
    app.run_command(Command::RateDisplayed(1), &context);
    app.run_command(Command::ToggleKeepDisplayed, &context);
    assert_eq!(rating(&app, "a.jpg"), (1, false));
    assert_eq!(rating(&app, "c.jpg"), (2, true));
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");

    // Unsafe or incomplete file actions stay disabled with a reason and change nothing.
    assert_eq!(
        app.command_state(Command::TransferSelected),
        Err("Enter a target folder first")
    );
    assert_eq!(
        app.command_state(Command::RenameSelected),
        Err(turbocull_egui::constants::READ_ONLY_FOLDER)
    );
    assert_eq!(
        app.command_state(Command::ExportXmp),
        Err(turbocull_egui::constants::READ_ONLY_FOLDER)
    );
    assert_eq!(
        app.command_state(Command::SyncNow),
        Err(turbocull_egui::constants::READ_ONLY_FOLDER)
    );
    app.run_command(Command::SyncNow, &context);
    app.run_command(Command::RenameSelected, &context);
    assert!(app.pending_sync.is_none() && app.pending_job.is_none());
    app.destination_path = root.join("out").display().to_string();
    // Copy only reads this folder; targets are writable by default.
    assert_eq!(app.command_state(Command::TransferSelected), Ok(()));
    app.settings.read_only_targets = true;
    assert_eq!(
        app.command_state(Command::TransferSelected),
        Err(turbocull_egui::constants::READ_ONLY_TARGETS)
    );
    app.settings.read_only_targets = false;

    // Import only reads sidecars, so it asks for confirmation of the frozen selection.
    app.run_command(Command::ImportXmp, &context);
    let (action, targets) = app.xmp_confirm.take().unwrap();
    assert_eq!(action, XmpAction::Import);
    assert_eq!(targets, vec![record_key(&third)]);

    // Context menus draw their entries; nothing runs without a click.
    let mut output = context.run_ui(Default::default(), |ui| {
        assert_eq!(app.viewer_menu(ui), None);
        let (mut show, mut toggle) = (false, false);
        assert_eq!(app.tile_menu(ui, &third, &mut show, &mut toggle), None);
        assert!(!show && !toggle);
    });
    output.textures_delta.clear();

    app.run_command(Command::ClearSelection, &context);
    assert!(!app.has_targets());
    assert_eq!(
        app.command_state(Command::GroupSelected),
        Err("Select photos or a group first")
    );
    app.run_command(Command::ToggleGroups, &context);
    assert!(!app.photo_view.stacks);
    app.run_command(Command::ToggleGroups, &context);
    assert!(app.photo_view.stacks);

    render(&mut app);
    app.run_command(Command::Next, &context);
    wait_presented(&mut app);
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "b.jpg");
    render(&mut app);
    app.run_command(Command::Previous, &context);
    wait_presented(&mut app);
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");

    app.run_command(Command::Shortcuts, &context);
    assert_eq!(app.help_page, Some(HelpPage::Shortcuts));
    render(&mut app);
    app.run_command(Command::About, &context);
    render(&mut app);
    // About reads these from the workspace manifest, so a release bump updates it.
    assert_eq!(env!("CARGO_PKG_AUTHORS"), "ratdon");
    assert_eq!(env!("CARGO_PKG_LICENSE"), "Unlicense OR MIT OR Apache-2.0");
    app.run_command(Command::ConvertFolder, &context);
    assert!(app.convert_dialog);
    app.convert_dialog = false;

    for (name, bytes) in &originals {
        assert_eq!(&fs::read(folder.join(name)).unwrap(), bytes);
    }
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
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failures_are_recorded_grouped_and_shown_behind_problems() {
    use commands::Command;
    // The failure log is the in-app list plus the file beside the settings; a failure must
    // never be reported only once in place (owner decision 2026-10-03).
    let root = std::env::temp_dir().join(format!(
        "turbocull-problems-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    let log = root.join("problems.log");
    let context = super::paths::debug_context();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    app.problem_log = Some(log.clone());
    let mut render = |app: &mut DesktopApp| {
        let mut output = context.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        });
        output.textures_delta.clear();
    };

    // Nothing has failed, so there is nothing to read.
    assert_eq!(app.problems.unread(), 0);
    assert_eq!(app.problems.entries().count(), 0);
    render(&mut app);
    assert!(!app.problems_open);

    // Three failures of the same kind on the same photo are one entry with a count, and
    // they are written to the log file so they survive a restart.
    for _ in 0..3 {
        app.record_problem(
            ProblemKind::PreviewUnavailable,
            "no usable embedded image",
            Some("DSC0001.ARW".into()),
        );
    }
    app.record_problem(
        ProblemKind::DecodeRefused,
        "colour profile not usable",
        Some("DSC0002.ARW".into()),
    );
    assert_eq!(app.problems.entries().count(), 2);
    assert_eq!(app.problems.unread(), 4);
    assert_eq!(app.problems.unresolved(), 2);
    let written = fs::read_to_string(&log).unwrap();
    assert_eq!(written.lines().count(), 4, "every failure is written");
    assert!(written.contains("Preview unavailable [DSC0001.ARW]"));
    assert!(written.contains("x3"), "repeats are counted: {}", written);

    // The menu item carries the unread count, and opening the list marks it read.
    render(&mut app);
    app.run_command(Command::Problems, &context);
    assert!(app.problems_open);
    render(&mut app);
    render(&mut app);
    assert_eq!(app.problems.unread(), 0, "opening the list marks it read");
    assert_eq!(app.problems.entries().count(), 2);
    let clear = || {
        let [button] = super::paths::widgets(&context, "Clear").try_into().unwrap();
        button
    };
    let before = clear();

    // A later success resolves the failure rather than leaving it looking ongoing.
    assert!(
        app.problems
            .resolve(ProblemKind::DecodeRefused, Some("DSC0002.ARW"))
    );
    assert_eq!(app.problems.unresolved(), 1);

    app.problems.clear();
    assert_eq!(app.problems.entries().count(), 0);
    render(&mut app);
    assert_eq!(clear(), before);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_failure_kind_reaches_the_problem_log() {
    // The four kinds that were reported only where they happen: a refused transfer, a
    // conversion that produced nothing, a database operation the local state refused, and a
    // photo that could not be identified. Each is recorded through the real request path.
    let root = std::env::temp_dir().join(format!(
        "turbocull-problem-kinds-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    let log = root.join("problems.log");
    let mut app = DesktopApp::new(Default::default());
    app.problem_log = Some(log.clone());

    // A copy refused because its leaf-folder template cannot be parsed.
    app.leaf_template = "{unclosed".into();
    app.start_transfer_in(root.join("out"), false, root.join("lock"));
    assert!(
        app.job_error
            .as_deref()
            .is_some_and(|e| e.contains("Leaf folder")),
        "the refusal is still shown where the job reports: {:?}",
        app.job_error
    );
    assert!(
        app.problems.contains(ProblemKind::TransferRefused, None),
        "a refused transfer is recorded"
    );

    // A conversion refused before it started, and one that could not convert a photo.
    app.convert.source = "not-a-full-path".into();
    app.start_conversion_in(root.join("lock"));
    let report = ExportReport {
        failed: vec![
            ("DSC0001.ARW".into(), "no embedded JPEG".into()),
            ("DSC0002.ARW".into(), "no embedded JPEG".into()),
        ],
        ..Default::default()
    };
    let (message, problems) = app.conversion_summary(report);
    assert!(message.starts_with("Converted 0 photo(s)"));
    assert!(
        problems
            .as_deref()
            .is_some_and(|p| p.contains("No JPEG for"))
    );
    assert!(
        app.problems.contains(ProblemKind::ConversionFailed, None),
        "a refused conversion is recorded"
    );
    assert!(
        app.problems
            .contains(ProblemKind::ConversionFailed, Some("DSC0001.ARW")),
        "each photo that produced no JPEG is recorded on its own"
    );

    // The local state that cannot be listed is a database failure, shown and recorded.
    fs::create_dir_all(root.join("state")).unwrap();
    fs::write(root.join("state").join("sessions"), b"not a folder").unwrap();
    app.local_directory = Some(root.join("state"));
    app.check_retained_sessions();
    assert!(
        app.retained_error.is_some(),
        "the retained-copy list still shows why it is empty"
    );
    assert!(
        app.problems.contains(ProblemKind::DatabaseFailed, None),
        "a database operation the local state refused is recorded"
    );

    // A photo whose identity is unresolved is recorded once, however often the list is
    // re-read, and a saved choice resolves the entry.
    let entry = UnresolvedPhotoAlternative {
        relative_path: "DSC0009.ARW".into(),
        previous_hash: "old".into(),
        candidate_hash: "new".into(),
        file_size: Some(1),
        file_version: Some(vec![1]),
        previous_rating: 0,
        previous_tagged: false,
        previous_capture_time: None,
        previous_model: None,
        previous_file_size: Some(1),
        previous_updated_at: 0,
    };
    app.note_pending_identity(std::slice::from_ref(&entry));
    app.note_pending_identity(std::slice::from_ref(&entry));
    let pending = app
        .problems
        .entries()
        .find(|(_, problem)| {
            problem.kind == ProblemKind::IdentityUnresolved
                && problem.subject.as_deref() == Some("DSC0009.ARW")
        })
        .expect("the photo waiting for a choice is recorded")
        .1
        .clone();
    assert_eq!(pending.count, 1, "re-reading the list is not a new failure");
    assert!(
        app.problems
            .resolve(ProblemKind::IdentityUnresolved, Some("DSC0009.ARW"))
    );
    assert_eq!(
        app.problems.unresolved(),
        5,
        "the transfer, the two conversions, both photos and the database entry are open"
    );

    // Each failure reached the log file too, so it can be attached to a report.
    let written = fs::read_to_string(&log).unwrap();
    for expected in [
        "Transfer refused",
        "Conversion failed [DSC0001.ARW]",
        "Database error",
        "Photo not identified [DSC0009.ARW]",
    ] {
        assert!(
            written.contains(expected),
            "{expected} is written: {written}"
        );
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
