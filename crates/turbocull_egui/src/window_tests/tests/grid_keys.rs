//! Grid row keys and the grid following the displayed photo after a view change (owner
//! decision 2026-10-26, new_bugs.txt item 7).

use super::*;
use eframe::egui::{Event, Key, Modifiers};

const PHOTOS: usize = 120;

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

fn tap(key: Key) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        })
        .collect()
}

fn displayed(app: &DesktopApp) -> String {
    app.selected_photo.as_ref().unwrap().relative_path.clone()
}

fn name(index: usize) -> String {
    format!("{index:03}.ARW")
}

fn photo_at(app: &DesktopApp, index: usize) -> ReviewablePhoto {
    app.folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_range(&app.photo_view, index, 1)
        .unwrap()
        .remove(0)
}

#[test]
fn up_and_down_move_one_grid_row_and_the_grid_follows_the_photo_after_a_view_change() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-grid-keys-{}-{}-{}",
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
    for index in 0..PHOTOS {
        let time = format!("2026:09:28 12:{:02}:{:02}\0", index / 60, index % 60);
        let time: [u8; 20] = time.as_bytes().try_into().unwrap();
        fs::write(folder.join(name(index)), synthetic_arw_header_at(&time)).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    let rated = [5, 20, 100];
    for index in rated {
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
    frame_with(&mut app, &context, Vec::new());
    let columns = app.grid.columns().expect("the grid was drawn");
    assert!(
        (2..PHOTOS / 4).contains(&columns),
        "{columns} columns: the test needs several rows of several tiles"
    );
    assert_eq!(displayed(&app), name(0));

    // Down and Up move one row; past the first or last row they stop at the first or last
    // photo.
    frame_with(&mut app, &context, tap(Key::ArrowDown));
    assert_eq!(displayed(&app), name(columns));
    frame_with(&mut app, &context, tap(Key::ArrowDown));
    assert_eq!(displayed(&app), name(2 * columns));
    frame_with(&mut app, &context, tap(Key::ArrowUp));
    assert_eq!(displayed(&app), name(columns));
    frame_with(&mut app, &context, tap(Key::ArrowUp));
    frame_with(&mut app, &context, tap(Key::ArrowUp));
    assert_eq!(displayed(&app), name(0));
    let near_end = photo_at(&app, PHOTOS - 2);
    app.show_from_grid(near_end);
    frame_with(&mut app, &context, tap(Key::ArrowDown));
    assert_eq!(displayed(&app), name(PHOTOS - 1));
    frame_with(&mut app, &context, tap(Key::ArrowDown));
    assert_eq!(displayed(&app), name(PHOTOS - 1));
    // A row key collapses a selection to the photo it shows, as the photo keys do.
    app.select_all_in_view();
    frame_with(&mut app, &context, tap(Key::ArrowUp));
    assert_eq!(displayed(&app), name(PHOTOS - 1 - columns));
    assert!(app.selection.is_empty());

    // Filter, show a filtered photo far down the folder, unfilter: the grid scrolls to it.
    let five = PhotoView {
        filter: turbocull_core::review::PhotoFilter {
            rating: Some(RatingRange::exactly(5).unwrap()),
            ..Default::default()
        },
        ..PhotoView::default()
    };
    app.apply_view(five);
    frame_with(&mut app, &context, Vec::new());
    let target = photo_at(&app, 2);
    assert_eq!(target.relative_path, name(100));
    app.show_from_grid(target);
    frame_with(&mut app, &context, Vec::new());
    assert!(app.grid.visible_rows().contains(&0), "a one-row view");
    app.apply_view(PhotoView::default());
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(displayed(&app), name(100));
    let row = 100 / columns;
    assert!(
        app.grid.visible_rows().contains(&row),
        "row {row} of the displayed photo is visible, not {:?}",
        app.grid.visible_rows()
    );

    // A displayed photo the filter hides moves from where it would be in the view.
    app.show_from_grid(photo_at(&app, 10));
    app.apply_view(five);
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(displayed(&app), name(10));
    frame_with(&mut app, &context, tap(Key::ArrowUp));
    assert_eq!(displayed(&app), name(5));
    app.apply_view(PhotoView::default());
    app.show_from_grid(photo_at(&app, 10));
    app.apply_view(five);
    frame_with(&mut app, &context, tap(Key::ArrowDown));
    // Rated photos 5, 20 and 100 in rows of two or more: one row down from just before
    // 20 is the photo after 20.
    assert_eq!(displayed(&app), name(100));
    drop(app);
    let _ = fs::remove_dir_all(root);
}
