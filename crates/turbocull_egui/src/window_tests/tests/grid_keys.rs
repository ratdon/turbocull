//! Grid row keys and the grid following the displayed photo after a view change (owner
//! decision 2026-10-26, new_bugs.txt item 7).

use super::*;
use eframe::egui::{Event, Key, Modifiers};

const PHOTOS: usize = 118;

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
fn fullscreen_filmstrip_follows_the_current_photo_across_a_wide_strip() {
    use crate::panes::FullscreenPanel;
    use eframe::egui;
    use turbocull_core::settings::layout::PanelMode;

    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, owner) = grid_folder();
    let photos = owner.reviewable_root_photos(None).unwrap();
    let context = super::paths::debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.photo_page = photos;
    app.settings.neighbor_previews = 10;
    app.set_fullscreen(true, &context);
    let panel = FullscreenPanel::Filmstrip;
    app.layout.set_panel(panel, PanelMode::Pinned);
    let remaining = app.photo_page.split_off(1);
    app.selected_photo = Some(app.photo_page[0].clone());
    for _ in 0..3 {
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                app.fullscreen_ui(ui, None);
            },
        );
        output.textures_delta.clear();
    }
    let single_width = context
        .memory(|memory| memory.area_rect(app.layout.panel_area_id(panel)))
        .unwrap()
        .width();
    assert!(single_width > 600.0);
    app.photo_page.extend(remaining);
    for index in [60, 0, PHOTOS - 1] {
        app.selected_photo = Some(app.photo_page[index].clone());
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        for _ in 0..4 {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    app.fullscreen_ui(ui, None);
                },
            );
            output.textures_delta.clear();
        }
        let strip = context
            .memory(|memory| memory.area_rect(app.layout.panel_area_id(panel)))
            .unwrap();
        let tiles = super::paths::widgets(&context, "...");
        assert!((strip.width() - single_width).abs() < 1.0);
        let selected = tiles[index.min(10)];
        assert!(
            strip.intersect(screen).contains_rect(selected),
            "{index}: {selected:?} outside {strip:?}"
        );
    }
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

fn grid_folder() -> (std::path::PathBuf, FolderSession) {
    grid_folder_with_count(PHOTOS)
}

fn grid_folder_with_count(count: usize) -> (std::path::PathBuf, FolderSession) {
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
    for index in 0..count {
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
    (root, owner)
}

#[test]
fn disclosure_keeps_the_scrolled_rows_beyond_the_first_index_page() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, mut owner) = grid_folder_with_count(610);
    let child = owner
        .reviewable_root_photo_range(&PhotoView::default(), 561, 1)
        .unwrap()
        .remove(0);
    let locator = RelativeLocator::new(vec![child.relative_path]).unwrap();
    owner
        .edit_photo(&child.metadata_hash, &locator, PhotoDecision::Rating(5))
        .unwrap();
    owner
        .edit_photo(&child.metadata_hash, &locator, PhotoDecision::Tagged(true))
        .unwrap();
    let context = super::paths::debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    app.apply_view(PhotoView {
        stacks: true,
        ..PhotoView::default()
    });
    for index in [560, 561] {
        app.toggle_selection(&photo_at(&app, index));
    }
    app.change_groups(GroupAction::Group);
    let id = app.selected_groups.iter().next().unwrap().clone();
    for _ in 0..5 {
        frame_with(&mut app, &context, Vec::new());
    }
    app.show_from_grid(photo_at(&app, 559));
    frame_with(&mut app, &context, Vec::new());
    let rows = app.grid.visible_rows();
    assert!(rows.contains(&(560 / app.grid.columns().unwrap())));
    for collapsed in [false, true] {
        let old_covers = super::paths::widgets(&context, "+").len();
        let old_members = super::paths::widgets(&context, "-").len();
        app.set_group_collapsed(&id, collapsed);
        frame_with(&mut app, &context, Vec::new());
        // The group is past the first index page, so this frame still paints the old rows.
        assert_eq!(super::paths::widgets(&context, "+").len(), old_covers);
        assert_eq!(super::paths::widgets(&context, "-").len(), old_members);
        for _ in 0..5 {
            frame_with(&mut app, &context, Vec::new());
            assert_eq!(app.grid.visible_rows(), rows);
        }
        assert_eq!(app.grid.count(), Some(if collapsed { 609 } else { 610 }));
        let new_covers = super::paths::widgets(&context, "+").len();
        let new_members = super::paths::widgets(&context, "-").len();
        if collapsed {
            assert_eq!(new_covers, old_covers + 1);
            assert_eq!(new_members + 2, old_members);
        } else {
            assert_eq!(new_covers + 1, old_covers);
            assert_eq!(new_members, old_members + 2);
        }
    }
    drop(app);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn up_and_down_move_one_grid_row_and_the_grid_follows_the_photo_after_a_view_change() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, mut owner) = grid_folder();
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

    // At the end, a five-row viewport must not count the extra virtualized row above it.
    let grid_context = eframe::egui::Context::default();
    app.show_from_grid(photo_at(&app, PHOTOS - 1));
    for step in 0..=5 {
        if step > 0 {
            app.move_row(false);
        }
        let input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(680.0, 790.0),
            )),
            ..Default::default()
        };
        let mut output = grid_context.run_ui(input, |ui| {
            let tiles = app.photo_grid(ui).tiles;
            assert_eq!(app.grid.columns(), Some(5));
            let selected = tiles
                .iter()
                .find(|(path, _)| *path == displayed(&app))
                .unwrap()
                .1;
            assert!(
                ui.clip_rect().contains_rect(selected),
                "Up {step}: {selected:?}"
            );
            assert_eq!(app.grid.visible_rows().len(), 5);
        });
        output.textures_delta.clear();
    }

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
