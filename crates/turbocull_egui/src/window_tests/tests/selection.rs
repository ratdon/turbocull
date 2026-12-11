//! Filtered views, Explorer-style selection, bulk edits and the Tools dialogs.

use super::*;
use crate::commands::{Command, Tool};
use crate::grid::SelectMode;
use eframe::egui::{Event, Key, Modifiers};

/// One frame of the whole window with these input events.
fn frame_with(app: &mut DesktopApp, context: &eframe::egui::Context, events: Vec<Event>) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(1400.0, 900.0),
            )),
            events,
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
}

fn tap(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .collect()
}

fn wait_job(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "job timed out");
        std::thread::yield_now();
    }
}

#[test]
fn explorer_selection_drives_rating_keys_and_the_tools_dialogs() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-explorer-selection-{}-{}-{}",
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
    let mut originals = Vec::new();
    for second in 0..4u8 {
        let mut time = *b"2026:09:28 12:00:00\0";
        time[18] = b'0' + second;
        let bytes = synthetic_arw_header_at(&time);
        fs::write(folder.join(format!("{second:03}.ARW")), &bytes).unwrap();
        originals.push(bytes);
    }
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
    app.refresh_photos(&context);
    frame_with(&mut app, &context, Vec::new());
    let photos = app.photo_page.clone();
    assert_eq!(photos.len(), 4);
    assert_eq!(app.grid.count(), Some(4), "the grid lists the view");
    let shown = |app: &DesktopApp| app.selected_photo.as_ref().unwrap().relative_path.clone();

    // Click: this photo only, displayed; a selection of one is the displayed photo.
    app.select_in_grid(photos[2].clone(), SelectMode::Only);
    assert_eq!(shown(&app), "002.ARW");
    assert!(app.selection.is_empty());
    assert!(app.tile_selected(&photos[2]) && !app.tile_selected(&photos[0]));
    // Ctrl+click adds a photo and displays the most recent selection.
    app.select_in_grid(photos[0].clone(), SelectMode::Toggle);
    assert_eq!(shown(&app), "000.ARW");
    assert_eq!(app.selection.len(), 2);
    assert!(app.tile_selected(&photos[2]) && !app.tile_selected(&photos[1]));
    // Shift+click: every listed photo from the anchor (the last Ctrl+click) to this one.
    app.select_in_grid(photos[3].clone(), SelectMode::Range);
    assert_eq!(shown(&app), "003.ARW");
    assert_eq!(app.selection.len(), 4);
    // Ctrl+click on a selected photo removes it and keeps the display.
    app.select_in_grid(photos[1].clone(), SelectMode::Toggle);
    assert_eq!(app.selection.len(), 3);
    assert_eq!(shown(&app), "003.ARW");

    // Rating keys change the selection, and only the selection.
    frame_with(&mut app, &context, tap(Key::Num3, Modifiers::NONE));
    let ratings = |app: &DesktopApp| {
        app.folder
            .as_ref()
            .unwrap()
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .map(|photo| photo.rating)
            .collect::<Vec<_>>()
    };
    assert_eq!(ratings(&app), [3, 0, 3, 3]);

    // Esc clears the selection; Ctrl+A selects every photo in the view.
    frame_with(&mut app, &context, tap(Key::Escape, Modifiers::NONE));
    assert!(app.selection.is_empty());
    frame_with(&mut app, &context, tap(Key::A, Modifiers::COMMAND));
    assert_eq!(app.selection.len(), 4);
    // A plain arrow shows the previous photo and collapses the selection to it.
    frame_with(&mut app, &context, tap(Key::ArrowLeft, Modifiers::NONE));
    assert_eq!(shown(&app), "002.ARW");
    assert!(app.selection.is_empty());

    // C opens Copy for the selection; the dialog is a window titled Copy.
    app.select_in_grid(photos[0].clone(), SelectMode::Only);
    app.select_in_grid(photos[1].clone(), SelectMode::Toggle);
    frame_with(&mut app, &context, tap(Key::C, Modifiers::NONE));
    assert_eq!(app.tool_dialog, Some(Tool::Copy));
    assert_eq!(app.transfer_kind, TransferKind::Copy);
    frame_with(&mut app, &context, Vec::new());
    let layer = eframe::egui::LayerId::new(
        eframe::egui::Order::Middle,
        eframe::egui::Id::new(Some("Copy")),
    );
    assert!(context.memory(|memory| memory.areas().visible_last_frame(&layer)));
    assert_eq!(
        app.command_state(Command::TransferSelected),
        Err("Enter a target folder first")
    );
    // A missing target folder asks first and keeps the dialog open.
    let copies = root.join("copies");
    app.destination_path = copies.display().to_string();
    app.run_command(Command::TransferSelected, &context);
    assert_eq!(
        app.create_folder_prompt
            .as_ref()
            .map(|prompt| prompt.target.as_path()),
        Some(copies.as_path())
    );
    assert_eq!(app.tool_dialog, Some(Tool::Copy));
    app.create_folder_prompt = None;
    app.start_transfer_in(copies.clone(), true, locks.clone());
    app.close_tool_after_start();
    assert_eq!(app.tool_dialog, None, "a started job closes its dialog");
    wait_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    for (name, copied) in [("000.ARW", true), ("001.ARW", true), ("002.ARW", false)] {
        assert_eq!(copies.join(name).exists(), copied, "{name}");
    }

    // R with nothing else selected renames the displayed photo; Replace is not offered.
    app.select_in_grid(photos[2].clone(), SelectMode::Only);
    app.collision_policy = CollisionPolicy::Replace;
    frame_with(&mut app, &context, tap(Key::R, Modifiers::NONE));
    assert_eq!(app.tool_dialog, Some(Tool::Rename));
    assert_eq!(app.collision_policy, CollisionPolicy::Ask);
    assert_eq!(
        app.command_state(Command::RenameSelected),
        Err(turbocull_egui::constants::READ_ONLY_FOLDER)
    );
    app.folder_write_enabled = true;
    app.name_template = "{date}_{seq:4}".into();
    app.run_command(Command::RenameSelected, &context);
    assert_eq!(app.tool_dialog, None);
    wait_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(folder.join("2026-09-28_0001.ARW").exists());
    assert!(!folder.join("002.ARW").exists());
    assert!(folder.join("001.ARW").exists() && folder.join("003.ARW").exists());

    // T is the Rename dialog with Convert timezone on; J opens Convert to JPEG.
    frame_with(&mut app, &context, tap(Key::T, Modifiers::NONE));
    assert_eq!(app.tool_dialog, Some(Tool::Timezone));
    assert!(app.name_timezone.enabled);
    frame_with(&mut app, &context, tap(Key::J, Modifiers::NONE));
    assert!(app.convert_dialog);

    // M opens Move dialog.
    frame_with(&mut app, &context, tap(Key::M, Modifiers::NONE));
    assert_eq!(app.tool_dialog, Some(Tool::Move));
    assert_eq!(app.transfer_kind, TransferKind::Move);

    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
    }
    assert_eq!(fs::read(folder.join("000.ARW")).unwrap(), originals[0]);
    assert_eq!(fs::read(copies.join("001.ARW")).unwrap(), originals[1]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn filtered_view_holds_the_displayed_photo_and_bulk_edits_only_the_selection() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-filtered-selection-{}-{}-{}",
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
    let mut originals = Vec::new();
    for (index, time) in [
        b"2026:09:28 12:00:03\0",
        b"2026:09:28 12:00:01\0",
        b"2026:09:28 12:00:02\0",
        b"2026:09:28 12:00:00\0",
    ]
    .into_iter()
    .enumerate()
    {
        let bytes = synthetic_arw_header_at(time);
        fs::write(folder.join(format!("{index:03}.ARW")), &bytes).unwrap();
        originals.push(bytes);
    }
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    for index in [1, 3] {
        owner
            .edit_photo(
                &photos[index].metadata_hash,
                &RelativeLocator::new(vec![photos[index].relative_path.clone()]).unwrap(),
                PhotoDecision::Rating(5),
            )
            .unwrap();
    }
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let displayed = |app: &DesktopApp| app.selected_photo.as_ref().unwrap().relative_path.clone();
    assert_eq!(displayed(&app), "000.ARW");

    let five = PhotoView {
        filter: turbocull_core::review::PhotoFilter {
            rating: Some(RatingRange::exactly(5).unwrap()),
            ..Default::default()
        },
        ..PhotoView::default()
    };
    app.apply_view(five);
    assert_eq!(displayed(&app), "000.ARW");
    assert!(app.held_status().unwrap().contains("outside"));
    assert_eq!(
        app.photo_page
            .iter()
            .map(|photo| photo.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["001.ARW", "003.ARW"]
    );
    app.move_photo(true);
    assert_eq!(displayed(&app), "001.ARW");
    app.move_photo(false);
    assert_eq!(displayed(&app), "001.ARW");

    let by_capture_desc = PhotoView {
        order: turbocull_core::review::PhotoOrder {
            field: SortField::CaptureTime,
            direction: SortDirection::Descending,
        },
        ..five
    };
    app.apply_view(by_capture_desc);
    assert_eq!(displayed(&app), "001.ARW");
    assert_eq!(app.photo_page[0].relative_path, "001.ARW");
    app.move_photo(false);
    assert_eq!(displayed(&app), "001.ARW");
    app.move_photo(true);
    assert_eq!(displayed(&app), "003.ARW");

    app.select_all_in_view();
    assert_eq!(app.selection.len(), 2);
    assert_eq!(app.selection_summary.uniform_rating(), Some(5));
    app.apply_view(PhotoView::default());
    assert_eq!(displayed(&app), "003.ARW");
    let first = app
        .photo_page
        .iter()
        .find(|p| p.relative_path == "000.ARW")
        .cloned();
    assert!(first.is_none(), "page starts at the held photo");
    app.load_photo_page(PageRequest::First, PageTarget::Keep);
    let first = app.photo_page[0].clone();
    app.toggle_selection(&first);
    assert_eq!(app.selection.len(), 3);
    assert_eq!(app.selection_summary.uniform_rating(), None);
    app.apply_view(five);
    assert_eq!(app.selection.len(), 2);
    assert!(
        app.selection_status
            .as_deref()
            .unwrap()
            .contains("deselected")
    );

    app.edit_selection(BulkEdit::Rating(2));
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(app.selection_summary.uniform_rating(), Some(2));
    assert_eq!(app.selected_photo.as_ref().unwrap().rating, 2);
    assert!(app.photo_page.iter().all(|photo| photo.rating == 2));
    assert_eq!(displayed(&app), "003.ARW");
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();
    assert_eq!(
        (displayed(&app), app.selection.len()),
        ("003.ARW".into(), 2)
    );
    // The frame above listed the filtered view, and an edit that can move a photo in or
    // out of that filter drops the listing: grid rows and page moves resolve their
    // records from it by key, so a stale one would keep showing a filtered-out photo.
    assert!(app.grid.index_keys().is_some(), "the view is listed");
    app.edit_selection(BulkEdit::Rating(3));
    assert!(app.grid.index_keys().is_none(), "a filtered edit re-lists");
    app.edit_selection(BulkEdit::ToggleKeep);
    assert_eq!(app.selection_summary.tagged, 2);
    app.selection.clear();
    app.refresh_selection_summary();
    assert!(app.photo_page.iter().all(|photo| photo.tagged));

    fs::write(
        folder.join("002.ARW"),
        [originals[2].as_slice(), b"changed"].concat(),
    )
    .unwrap();
    app.apply_view(PhotoView::default());
    app.load_photo_page(PageRequest::First, PageTarget::Keep);
    for photo in app.photo_page.clone() {
        app.toggle_selection(&photo);
    }
    app.edit_selection(BulkEdit::Rating(1));
    assert!(
        app.selection_error
            .as_deref()
            .unwrap()
            .contains("not changed")
    );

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
    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let saved: Vec<_> = reopened
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.rating, photo.tagged))
        .collect();
    assert_eq!(
        saved,
        [
            ("000.ARW".to_owned(), 0, false),
            ("001.ARW".to_owned(), 3, true),
            ("002.ARW".to_owned(), 0, false),
            ("003.ARW".to_owned(), 3, true),
        ]
    );
    drop(reopened);
    assert_eq!(fs::read(folder.join("000.ARW")).unwrap(), originals[0]);
    fs::remove_dir_all(root).unwrap();
}
