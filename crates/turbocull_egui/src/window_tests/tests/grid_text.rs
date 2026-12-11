//! Grid name rows follow the text size (batch FB4, owner decision 2026-10-31 (e)); the tile
//! image keeps the Thumbnail size.

use super::*;

#[test]
fn grid_name_rows_follow_the_text_size_and_the_tile_keeps_its_size() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-grid-text-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    for index in 0..12 {
        let time = format!("2026:09:28 12:00:{index:02}\0");
        let time: [u8; 20] = time.as_bytes().try_into().unwrap();
        fs::write(
            folder.join(format!("{index:03}.ARW")),
            synthetic_arw_header_at(&time),
        )
        .unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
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
    let input = || {
        let mut input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(800.0, 800.0),
            )),
            ..Default::default()
        };
        input
            .viewports
            .entry(eframe::egui::ViewportId::ROOT)
            .or_default()
            .monitor_size = Some(eframe::egui::vec2(800.0, 800.0));
        input
    };

    let mut measured = Vec::new();
    for percent in [75_u16, 100, 150, 200] {
        crate::appearance::apply_text_scale(&context, f32::from(percent) / 100.0);
        let mut tiles = Vec::new();
        let (mut line, mut text_row, mut spacing, mut button) = (0.0, 0.0, 0.0, 0.0);
        for _ in 0..2 {
            let mut output = context.run_ui(input(), |ui| {
                line = grid::line_height(ui);
                text_row = ui.text_style_height(&eframe::egui::TextStyle::Body);
                spacing = ui.spacing().item_spacing.y;
                button = ui.spacing().interact_size.y;
                tiles = app.photo_grid(ui).tiles;
            });
            output.textures_delta.clear();
        }
        let columns = app.grid.columns().unwrap();
        assert!((2..12).contains(&columns), "{percent} %: {columns} columns");
        let tile = tiles[0].1;
        assert_eq!(
            (tile.width(), tile.height()),
            (120.0, 120.0),
            "{percent} %: the tile image keeps the Thumbnail size"
        );
        assert!(
            line >= text_row,
            "{percent} %: name row {line} < text {text_row}"
        );
        let em = crate::appearance::em(&context);
        assert!((line - (1.55 * em).max(button)).abs() < 1e-3, "{percent} %");
        // The next tile row starts below the tile, its name row and their gaps (an
        // ungrouped tile's header row is empty and takes no height): nothing in a row grew
        // past its planned height.
        let pitch = tiles[columns].1.top() - tile.top();
        let planned = line + tile.height() + 3.0 * spacing;
        assert!(
            (pitch - planned).abs() < 0.5,
            "{percent} %: row pitch {pitch}, planned {planned}"
        );
        measured.push((percent, line, app.grid.view_size().unwrap()));
    }
    // 100 % is 20.15 points (was a fixed 20); larger text means taller rows and so fewer
    // tiles in each loaded view, recomputed without a monitor or tile change.
    assert!((measured[1].1 - 20.15).abs() < 1e-3, "{measured:?}");
    assert!(measured[3].1 > measured[2].1 && measured[2].1 > measured[1].1);
    assert!(measured[3].2 < measured[1].2, "{measured:?}");
    crate::appearance::apply_text_scale(&context, 1.0);
    drop(app);
    let _ = fs::remove_dir_all(root);
}
