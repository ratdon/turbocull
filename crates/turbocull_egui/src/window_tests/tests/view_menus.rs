//! Toolbar Filter/Sort/Group dropdowns, the status bar and the image-only preview pane
//! (owner items 8, 9 and 14, 2026-10-14 (c)).

use super::*;
use crate::grid::SelectMode;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};

const SCREEN: [f32; 2] = [1400.0, 900.0];

fn frame_with(app: &mut DesktopApp, context: &eframe::egui::Context, events: Vec<Event>) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                eframe::egui::vec2(SCREEN[0], SCREEN[1]),
            )),
            events,
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
}

/// Rects of the interactive widgets named `label` in the last frame (debug builds record
/// widget names while `show_interactive_widgets` is on).
fn widgets(context: &eframe::egui::Context, label: &str) -> Vec<Rect> {
    context.viewport(|viewport| {
        [&viewport.this_pass.widgets, &viewport.prev_pass.widgets]
            .into_iter()
            .find(|widgets| widgets.layers().next().is_some())
            .map(|widgets| {
                widgets
                    .layers()
                    .flat_map(|(_, rects)| rects.iter())
                    .filter(|widget| {
                        widgets
                            .info(widget.id)
                            .and_then(|info| info.label.as_deref())
                            == Some(label)
                    })
                    .map(|widget| widget.rect)
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn widget(context: &eframe::egui::Context, label: &str) -> Rect {
    let found = widgets(context, label);
    assert_eq!(found.len(), 1, "{label}: {found:?}");
    found[0]
}

fn click(app: &mut DesktopApp, context: &eframe::egui::Context, label: &str) {
    let pos = widget(context, label).center();
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_with(app, context, vec![Event::PointerMoved(pos), button(true)]);
    frame_with(app, context, vec![button(false)]);
    // Widget rects are read from the previous pass: two more frames show the result.
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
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

#[test]
fn toolbar_dropdowns_filter_and_sort_and_the_status_bar_holds_photo_details() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-view-menus-{}-{}-{}",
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
    for second in 0..4u8 {
        let mut time = *b"2026:09:28 12:00:00\0";
        time[18] = b'0' + second;
        let (width, height) = (96, 64);
        let pixels = vec![120u8; width * height * 3];
        let jpeg = turbojpeg::Compressor::new()
            .unwrap()
            .compress_to_vec(turbojpeg::Image {
                pixels: pixels.as_slice(),
                width,
                pitch: width * 3,
                height,
                format: turbojpeg::PixelFormat::RGB,
            })
            .unwrap();
        fs::write(
            folder.join(format!("{second:03}.jpg")),
            jpeg_with_exif(jpeg, &synthetic_arw_header_at(&time)),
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
    let photos = owner.reviewable_root_photos(None).unwrap();
    for (name, rating) in [("000.jpg", 3), ("001.jpg", 5), ("003.jpg", 1)] {
        let photo = photos
            .iter()
            .find(|photo| photo.relative_path == name)
            .unwrap();
        owner
            .edit_photo(
                &photo.metadata_hash,
                &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
                PhotoDecision::Rating(rating),
            )
            .unwrap();
    }
    let context = eframe::egui::Context::default();
    // `Style::debug` exists only with debug assertions (not in a release test build).
    #[cfg(debug_assertions)]
    context.all_styles_mut(|style| style.debug.show_interactive_widgets = true);
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    frame_with(&mut app, &context, Vec::new());
    let photos = app.photo_page.clone();
    assert_eq!(photos.len(), 4);
    // The photos the view lists, checked against the grid's own count.
    let listed = |app: &DesktopApp| {
        let names: Vec<String> = app
            .folder
            .as_ref()
            .unwrap()
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .filter(|photo| app.photo_view.filter.matches(photo.rating, photo.tagged))
            .map(|photo| photo.relative_path)
            .collect();
        assert_eq!(app.grid.count(), Some(names.len()));
        names
    };

    // The grid pane holds thumbnails only: no review panel, and the selection summary sits
    // in the status bar at the bottom, where selecting never moves it.
    // Panels settle their size over the first frames.
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(!app.review_panel_open());
    let select_all = widget(&context, "Select all matching");
    let status =
        eframe::egui::panel::PanelState::load(&context, eframe::egui::Id::new("status-bar"))
            .unwrap()
            .outer_rect;
    assert!(
        status.contains_rect(select_all),
        "{select_all:?} {status:?}"
    );
    app.select_in_grid(photos[1].clone(), SelectMode::Toggle);
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(app.selection.len(), 2);
    assert_eq!(widget(&context, "Select all matching"), select_all);
    frame_with(&mut app, &context, tap(Key::Escape));

    // Filter: a star swatch filters at once (= by default); >= widens it. The dropdown stays
    // open for the next choice.
    click(&mut app, &context, "Filter");
    click(&mut app, &context, "5 stars");
    assert_eq!(listed(&app), ["001.jpg"]);
    click(&mut app, &context, "3 stars");
    click(&mut app, &context, ">=");
    assert_eq!(listed(&app), ["000.jpg", "001.jpg"]);
    click(&mut app, &context, "<=");
    assert_eq!(listed(&app), ["000.jpg", "002.jpg", "003.jpg"]);
    click(&mut app, &context, "Any");
    assert_eq!(listed(&app).len(), 4);
    assert!(widgets(&context, "AND").is_empty() && widgets(&context, "OR").is_empty());

    // A filter that matches no photo: the grid pane says so and offers to show all photos.
    click(&mut app, &context, "4 stars");
    assert!(app.photo_page.is_empty());
    assert_eq!(app.filter_hidden_photos, Some(4));
    frame_with(&mut app, &context, tap(Key::Escape));
    frame_with(&mut app, &context, Vec::new());
    click(&mut app, &context, "Show All Photos");
    assert!(!app.photo_view.filter.is_active());
    assert_eq!(app.rating_mode, RatingMode::Any);
    assert_eq!(app.filter_hidden_photos, None);
    assert_eq!(listed(&app).len(), 4);
    assert!(widgets(&context, "Show All Photos").is_empty());

    // Sort: the field list and the direction arrow at the top right of the dropdown.
    click(&mut app, &context, "Sort");
    assert!(
        widgets(&context, "5 stars").is_empty(),
        "a click outside closes Filter"
    );
    click(&mut app, &context, "Capture time");
    click(&mut app, &context, "Ascending");
    assert_eq!(app.photo_view.order.field, SortField::CaptureTime);
    assert_eq!(app.photo_view.order.direction, SortDirection::Descending);
    let names: Vec<&str> = app
        .photo_page
        .iter()
        .map(|photo| photo.relative_path.as_str())
        .collect();
    assert!(
        names.len() > 1 && names.windows(2).all(|pair| pair[0] > pair[1]),
        "{names:?}"
    );
    let arrow = widget(&context, "Descending");
    let field = widget(&context, "Capture time");
    assert!(arrow.left() > field.center().x && arrow.top() < field.top());

    // Group: the dropdown holds the group commands and the burst gap.
    click(&mut app, &context, "Group \u{23f7}");
    assert_eq!(widgets(&context, "Group Selected").len(), 1);
    assert_eq!(widgets(&context, "Group Bursts").len(), 1);
    assert_eq!(widgets(&context, "Ungroup Bursts").len(), 1);

    // The preview pane shows only the photo: no file name or previous/next buttons; the
    // zoom controls float over its top left and the details are in the status bar.
    frame_with(&mut app, &context, tap(Key::Escape));
    assert!(app.layout.preview_open);
    let start = Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(&context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "preview timed out"
        );
        std::thread::yield_now();
    }
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    let full = widget(&context, "Full detail");
    let (viewport, _) = app.viewer_viewport.unwrap();
    assert!(
        full.left() > SCREEN[0] - viewport[0] - 1.0,
        "{full:?} {viewport:?}"
    );
    assert!(widgets(&context, "<").is_empty() && widgets(&context, ">").is_empty());
    let (summary, _) = app.photo_summary().unwrap();
    assert!(summary.contains("2026:09:28"), "{summary}");
    assert!(app.displayed_marks().is_some());

    app.job_message = Some("Copied 2 photos".into());
    app.selection_error = Some("Groups not changed".into());
    let messages = app.status_messages();
    assert!(messages.contains(&("Copied 2 photos", false)));
    assert!(messages.contains(&("Groups not changed", true)));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
