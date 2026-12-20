//! Grouping, drag and drop between groups, and collapse.

use super::*;

#[test]
fn dropped_tiles_move_between_groups_and_expansion_restores_the_displayed_child() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-drop-{}-{}-{}",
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
    for (index, time) in [
        b"2026:09:30 12:00:00\0",
        b"2026:09:30 12:00:01\0",
        b"2026:09:30 12:00:02\0",
        b"2026:09:30 12:00:03\0",
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(
            folder.join(format!("{index:03}.ARW")),
            synthetic_arw_header_at(time),
        )
        .unwrap();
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
    app.apply_view(PhotoView::default());
    let photo = |app: &DesktopApp, index: usize| Box::new(app.photo_page[index].clone());
    let groups = |app: &DesktopApp| {
        app.photo_page
            .iter()
            .map(|photo| photo.stack_id.clone())
            .collect::<Vec<_>>()
    };

    // Onto an ungrouped photo: a new group; then another photo joins it.
    app.drop_on_group(grid::GroupDrop::Onto {
        dragged: photo(&app, 1),
        target: photo(&app, 0),
    });
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    let group = groups(&app)[0].clone().unwrap();
    assert_eq!(groups(&app)[1].as_deref(), Some(group.as_str()));
    app.drop_on_group(grid::GroupDrop::Onto {
        dragged: photo(&app, 2),
        target: photo(&app, 1),
    });
    assert_eq!(
        groups(&app),
        [
            Some(group.clone()),
            Some(group.clone()),
            Some(group.clone()),
            None
        ]
    );

    // A selected dragged photo carries the selection out of the group.
    let (second, last) = (photo(&app, 1), photo(&app, 3));
    app.toggle_selection(&second);
    app.toggle_selection(&last);
    app.drop_on_group(grid::GroupDrop::Out(second.clone()));
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(
        groups(&app),
        [Some(group.clone()), None, Some(group.clone()), None]
    );
    // Dropping an unselected photo onto a member of a different group moves only it.
    app.clear_selection();
    app.drop_on_group(grid::GroupDrop::Onto {
        dragged: photo(&app, 3),
        target: photo(&app, 1),
    });
    let other = groups(&app)[1].clone().unwrap();
    assert_ne!(other, group);
    app.drop_on_group(grid::GroupDrop::Onto {
        dragged: photo(&app, 2),
        target: photo(&app, 3),
    });
    assert!(
        app.selection_status
            .as_deref()
            .unwrap()
            .contains("Moved 1 photo(s)"),
        "{:?}",
        app.selection_status
    );
    // The old group kept one photo, so it was dissolved.
    assert_eq!(
        groups(&app),
        [
            None,
            Some(other.clone()),
            Some(other.clone()),
            Some(other.clone())
        ]
    );

    // A real pointer drag of one tile onto another goes through egui's drag and drop.
    let grid_frame = |app: &mut DesktopApp, events: Vec<eframe::egui::Event>| {
        let mut input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(800.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        input
            .viewports
            .entry(eframe::egui::ViewportId::ROOT)
            .or_default()
            .monitor_size = Some(eframe::egui::vec2(800.0, 800.0));
        let mut actions = None;
        let mut output = context.run_ui(input, |ui| actions = Some(app.photo_grid(ui)));
        output.textures_delta.clear();
        actions.unwrap()
    };
    let tiles = grid_frame(&mut app, Vec::new()).tiles;
    let centre = |name: &str| {
        tiles
            .iter()
            .find(|(tile, _)| tile == name)
            .map(|(_, rect)| rect.center())
            .unwrap()
    };
    let (from, to) = (centre("000.ARW"), centre("003.ARW"));
    let pointer = |pos, pressed: Option<bool>| {
        let mut events = vec![eframe::egui::Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(eframe::egui::Event::PointerButton {
                pos,
                button: eframe::egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        events
    };
    grid_frame(&mut app, pointer(from, None));
    grid_frame(&mut app, pointer(from, Some(true)));
    let mut released = None;
    for step in 1..=8 {
        let pos = from + (to - from) * (step as f32 / 8.0);
        released = released.or(grid_frame(&mut app, pointer(pos, None)).group_drop);
    }
    released = released.or(grid_frame(&mut app, pointer(to, Some(false))).group_drop);
    released = released.or(grid_frame(&mut app, pointer(to, None)).group_drop);
    let Some(released) = released else {
        panic!("no drop reported");
    };
    assert!(matches!(
        &released,
        grid::GroupDrop::Onto { dragged, target }
            if dragged.relative_path == "000.ARW" && target.relative_path == "003.ARW"
    ));
    app.drop_on_group(released);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(
        groups(&app),
        [
            Some(other.clone()),
            Some(other.clone()),
            Some(other.clone()),
            Some(other.clone())
        ]
    );
    // Back out through the ungroup strip.
    app.drop_on_group(grid::GroupDrop::Out(photo(&app, 0)));
    assert_eq!(groups(&app)[0], None);

    // Collapse while a member is displayed, look elsewhere, expand: it is shown again.
    app.apply_view(PhotoView {
        stacks: true,
        ..PhotoView::default()
    });
    app.set_group_collapsed(&other, false);
    let child = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "002.ARW")
        .cloned()
        .unwrap();
    app.select_photo(child.clone());
    app.set_group_collapsed(&other, true);
    assert!(app.group_children.contains_key(&other));
    let first = photo(&app, 0);
    assert_eq!(first.relative_path, "000.ARW");
    app.select_photo(*first);
    app.set_group_collapsed(&other, false);
    assert!(app.group_children.is_empty());
    assert!(same_record(app.selected_photo.as_ref().unwrap(), &child));
    // Expanding without a remembered child keeps the displayed photo.
    app.set_group_collapsed(&other, true);
    app.set_group_collapsed(&other, false);
    assert!(same_record(app.selected_photo.as_ref().unwrap(), &child));

    // The drop strip is drawn with the grid.
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();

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
    let stored: Vec<_> = reopened
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| photo.stack_id.is_some())
        .collect();
    assert_eq!(stored, [false, true, true, true]);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn groups_are_made_collapsed_selected_and_edited_whole_from_the_window() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-groups-{}-{}-{}",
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
    for (index, time) in [
        b"2026:09:30 12:00:00\0",
        b"2026:09:30 12:00:01\0",
        b"2026:09:30 12:00:02\0",
        b"2026:09:30 12:05:00\0",
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(
            folder.join(format!("{index:03}.ARW")),
            synthetic_arw_header_at(time),
        )
        .unwrap();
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
    let listed = |app: &DesktopApp| {
        app.photo_page
            .iter()
            .map(|photo| photo.relative_path.clone())
            .collect::<Vec<_>>()
    };
    assert!(app.photo_view.stacks);

    app.group_gap = "soon".into();
    app.change_groups(GroupAction::Bursts);
    assert!(
        app.selection_error
            .as_deref()
            .unwrap()
            .contains("milliseconds")
    );
    app.group_gap = "2000".into();
    app.change_groups(GroupAction::Bursts);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert!(
        app.selection_status
            .as_deref()
            .unwrap()
            .contains("Grouped 3 photo(s) into 1 group(s)")
    );
    assert_eq!(listed(&app), ["000.ARW", "003.ARW"]);
    app.group_gap = "not used".into();
    app.change_groups(GroupAction::UngroupBursts);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(listed(&app), ["000.ARW", "001.ARW", "002.ARW", "003.ARW"]);
    app.group_gap = "2000".into();
    app.change_groups(GroupAction::Bursts);
    let burst = app.photo_page[0].stack_id.clone().unwrap();
    let summary = &app.group_summaries[&burst];
    assert!(summary.automatic && summary.collapsed && summary.members.found == 3);

    use turbocull_core::settings::status_bar::StatusElement;
    let list_grid = |app: &mut DesktopApp| {
        for _ in 0..3 {
            let mut output = context.run_ui(Default::default(), |ui| {
                app.photo_grid(ui);
            });
            output.textures_delta.clear();
        }
    };
    list_grid(&mut app);
    assert_eq!(app.grid.count(), Some(2));
    assert_eq!(app.grid.photo_count(), Some(4));
    assert_eq!(app.grid.photo_position("003.ARW"), Some(3));
    assert_eq!(
        app.group_position_text(StatusElement::MemberPosition)
            .as_deref(),
        Some("In group 0 of 3")
    );
    assert_eq!(
        app.group_position_text(StatusElement::GroupPosition)
            .as_deref(),
        Some("Group 1 of 1")
    );
    app.set_fullscreen(true, &context);
    assert_eq!(listed(&app), ["000.ARW", "001.ARW", "002.ARW", "003.ARW"]);
    app.move_photo(true);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "001.ARW"
    );
    assert!(app.filmstrip_photos().len() > 1);
    app.set_fullscreen(false, &context);
    list_grid(&mut app);
    assert_eq!(app.grid.count(), Some(2));
    assert_eq!(app.position_text(4), "Photo 2 of 4");
    assert_eq!(
        app.group_position_text(StatusElement::MemberPosition)
            .as_deref(),
        Some("In group 1 of 3")
    );
    app.move_photo(false);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "000.ARW"
    );

    let cover = app.photo_page[0].clone();
    app.select_in_grid(cover.clone(), grid::SelectMode::Only);
    assert!(app.tile_selected(&cover));
    assert_eq!(app.job_targets().unwrap().len(), 3);
    // Stale group IDs sort before the real group, putting its members in the next batch.
    app.selected_groups
        .extend((0..MAX_STACK_REQUEST).map(|index| format!("!stale-{index}")));
    assert_eq!(app.job_targets().unwrap().len(), 3);
    app.refresh_group_summaries();
    assert_eq!(app.selected_groups, BTreeSet::from([burst.clone()]));
    assert_eq!(app.group_summaries[&burst].members.found, 3);
    let child = app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photos(None)
        .unwrap()[1]
        .clone();
    app.clear_selection();
    app.toggle_selection(&child);
    app.edit_selection(BulkEdit::Rating(4));
    app.select_in_grid(cover.clone(), grid::SelectMode::Only);

    // Ratings do not block a Keep edit, and uniform Keep flags do not prompt.
    app.edit_selection(BulkEdit::ToggleKeep);
    assert!(app.group_decision_prompt.is_none());
    assert_eq!(app.group_summaries[&burst].members.tagged, 3);
    app.edit_selection(BulkEdit::ToggleKeep);
    assert!(app.group_decision_prompt.is_none());
    assert_eq!(app.group_summaries[&burst].members.tagged, 0);
    app.clear_selection();
    app.toggle_selection(&child);
    app.edit_selection(BulkEdit::ToggleKeep);
    app.select_in_grid(cover.clone(), grid::SelectMode::Only);
    app.edit_selection(BulkEdit::ToggleKeep);
    assert!(app.group_decision_prompt.is_some());
    app.resolve_group_decision(false);
    assert_eq!(app.group_summaries[&burst].members.tagged, 1);
    app.edit_selection(BulkEdit::ToggleKeep);
    app.resolve_group_decision(true);
    assert_eq!(app.group_summaries[&burst].members.tagged, 3);
    let saved = app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photos(None)
        .unwrap();
    assert!(!saved[3].tagged);
    app.select_in_grid(saved[3].clone(), grid::SelectMode::Range);
    assert_eq!(app.job_targets().unwrap().len(), 4);
    app.select_in_grid(cover, grid::SelectMode::Only);

    // A whole-group edit reaches members the filter hides.
    let five = PhotoView {
        filter: turbocull_core::review::PhotoFilter {
            rating: Some(RatingRange::exactly(5).unwrap()),
            ..Default::default()
        },
        ..app.photo_view
    };
    app.apply_view(five);
    assert!(app.selected_groups.contains(&burst));
    assert!(app.photo_page.is_empty());
    // The already-rated child is hidden and already has the requested rating.
    app.edit_selection(BulkEdit::Rating(4));
    assert!(app.group_decision_prompt.is_some());
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            events: vec![eframe::egui::Event::Key {
                key: eframe::egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        },
        |ui| eframe::App::ui(&mut app, ui, &mut frame),
    );
    output.textures_delta.clear();
    assert!(app.group_decision_prompt.is_none());
    assert!(app.selected_groups.contains(&burst));
    assert_eq!(app.group_summaries[&burst].members.rating_counts[4], 1);
    app.edit_selection(BulkEdit::Rating(0));
    assert!(app.group_decision_prompt.is_some());
    app.resolve_group_decision(false);
    assert_eq!(app.group_summaries[&burst].members.rating_counts[4], 1);
    app.edit_selection(BulkEdit::Rating(4));
    app.resolve_group_decision(true);
    assert_eq!(
        app.group_summaries[&burst].members.uniform_rating(),
        Some(4)
    );
    app.edit_selection(BulkEdit::Rating(3));
    assert!(app.group_decision_prompt.is_none());
    assert_eq!(
        app.group_summaries[&burst].members.uniform_rating(),
        Some(3)
    );
    app.edit_selection(BulkEdit::Rating(0));
    assert!(app.group_decision_prompt.is_none());
    assert_eq!(
        app.group_summaries[&burst].members.uniform_rating(),
        Some(0)
    );
    // Keep flags alone do not block a rating edit.
    app.edit_selection(BulkEdit::Rating(4));
    assert!(app.group_decision_prompt.is_none());
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(
        app.group_summaries[&burst].members.uniform_rating(),
        Some(4)
    );
    app.apply_view(PhotoView {
        stacks: true,
        ..PhotoView::default()
    });
    app.set_group_collapsed(&burst, false);
    assert_eq!(listed(&app), ["000.ARW", "001.ARW", "002.ARW", "003.ARW"]);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "001.ARW"
    );
    app.move_photo(false);
    list_grid(&mut app);
    assert_eq!(
        app.grid.group_position(&app.photo_page[2]),
        Some((2, 3, 1, 1))
    );
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();

    // Extract one member, then group it with the standalone photo by hand.
    app.selected_groups.clear();
    let third = app.photo_page[2].clone();
    app.toggle_selection(&third);
    app.change_groups(GroupAction::Ungroup);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(app.group_summaries[&burst].members.found, 2);
    assert_eq!(app.photo_page[2].stack_id, None);
    let last = app.photo_page[3].clone();
    app.toggle_selection(&last);
    app.change_groups(GroupAction::Group);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert!(app.selection.is_empty());
    let manual = app.selected_groups.iter().next().cloned().unwrap();
    assert!(!app.group_summaries[&manual].automatic);
    assert_eq!(listed(&app), ["000.ARW", "001.ARW", "002.ARW"]);

    // A selected collapsed group copies every member and arrives as a group.
    let expanded_member = app.photo_page[0].clone();
    app.clear_selection();
    app.select_in_grid(app.photo_page[2].clone(), grid::SelectMode::Only);
    let copies = root.join("copies");
    app.destination_path = copies.display().to_string();
    app.collision_policy = CollisionPolicy::Stop;
    assert!(app.selection.is_empty() && app.has_targets());
    app.start_transfer_in(copies.clone(), true, locks.clone());
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "copy timed out");
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    let copied =
        FolderSession::open_in(&copies, &locks.join("elsewhere")).and_then(|mut session| {
            session.open_local_database(SqliteDurability::Full, LocalStateAccess::Open)?;
            session.reviewable_root_photos(None)
        });
    let copied: Vec<_> = copied
        .unwrap()
        .into_iter()
        .map(|photo| (photo.relative_path, photo.stack_id))
        .collect();
    assert_eq!(
        copied,
        [
            ("002.ARW".to_owned(), Some(manual.clone())),
            ("003.ARW".to_owned(), Some(manual.clone())),
        ]
    );

    // S turns stack presentation off without changing the stored groups.
    app.select_in_grid(expanded_member, grid::SelectMode::Only);
    assert_eq!(app.job_targets().unwrap().len(), 1);
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            events: vec![eframe::egui::Event::Key {
                key: eframe::egui::Key::S,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        },
        |ui| eframe::App::ui(&mut app, ui, &mut frame),
    );
    output.textures_delta.clear();
    assert!(!app.photo_view.stacks);
    assert_eq!(listed(&app).len(), 4);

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
        .map(|photo| (photo.rating, photo.stack_id))
        .collect();
    assert_eq!(
        saved,
        [
            (4, Some(burst.clone())),
            (4, Some(burst)),
            (4, Some(manual.clone())),
            (0, Some(manual)),
        ]
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}
