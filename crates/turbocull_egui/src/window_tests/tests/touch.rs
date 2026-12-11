//! Touchscreen mode (design Section 13.6, owner decision 2026-10-23): touch rating rows,
//! fullscreen side arrows and tap zones, through the window's own frame loop.

use super::paths::{click, click_at, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use eframe::egui::Pos2;

fn camera_jpeg(second: u8) -> Vec<u8> {
    let (width, height) = (600, 400);
    let pixels: Vec<u8> = (0..width * height * 3)
        .map(|index| (index % 241) as u8)
        .collect();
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
    let time = format!("2026:10:23 09:00:{second:02}\0");
    let time: [u8; 20] = time.as_bytes().try_into().unwrap();
    jpeg_with_exif(jpeg, &synthetic_arw_header_at(&time))
}

fn touch_app(root: &std::path::Path, context: &eframe::egui::Context) -> DesktopApp {
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    for (index, name) in ["a.jpg", "b.jpg", "c.jpg"].into_iter().enumerate() {
        fs::write(folder.join(name), camera_jpeg(index as u8)).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(context);
    app.settings.touch.enabled = true;
    app
}

/// Draws frames until `name` is presented in the viewer.
fn wait_for(app: &mut DesktopApp, context: &eframe::egui::Context, name: &str) {
    let start = Instant::now();
    while app
        .presented_photo
        .as_ref()
        .is_none_or(|shown| shown.photo.relative_path != name)
    {
        frame_with(app, context, Vec::new());
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{name} not presented"
        );
        std::thread::yield_now();
    }
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
}

fn shown(app: &DesktopApp) -> (String, u8, bool) {
    let photo = &app.presented_photo.as_ref().unwrap().photo;
    (photo.relative_path.clone(), photo.rating, photo.tagged)
}

fn saved(app: &mut DesktopApp, name: &str) -> (u8, bool) {
    let photos = app
        .folder
        .as_mut()
        .unwrap()
        .reviewable_root_photos(None)
        .unwrap();
    let photo = photos
        .iter()
        .find(|photo| photo.relative_path == name)
        .unwrap();
    (photo.rating, photo.tagged)
}

fn displayed(app: &DesktopApp) -> &str {
    &app.selected_photo.as_ref().unwrap().relative_path
}

#[test]
fn fullscreen_touch_rows_rate_and_keep_and_side_taps_navigate() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("touch-fullscreen");
    let context = debug_context();
    let mut app = touch_app(&root, &context);
    app.layout.fullscreen = true;
    wait_for(&mut app, &context, "a.jpg");
    let star = widgets(&context, "Star 1");
    assert_eq!(star.len(), 1);
    assert!(
        star[0].top() > turbocull_core::layout::REVEAL_DISTANCE,
        "below the band that reveals the filmstrip: {star:?}"
    );
    assert_eq!(star[0].width(), crate::badges::TOUCH_SLOT);
    let keep = widgets(&context, "Keep flag")[0];
    assert!(keep.top() > star[0].bottom(), "Keep is on the second row");

    click(&mut app, &context, "Star 3");
    assert_eq!(shown(&app), ("a.jpg".into(), 3, false));
    assert_eq!(saved(&mut app, "a.jpg"), (3, false), "committed locally");
    // A tap on the current rating clears it.
    click(&mut app, &context, "Star 3");
    assert_eq!(saved(&mut app, "a.jpg"), (0, false));
    click(&mut app, &context, "Star 5");
    click(&mut app, &context, "Keep flag");
    assert_eq!(shown(&app), ("a.jpg".into(), 5, true));
    assert_eq!(saved(&mut app, "a.jpg"), (5, true));
    click(&mut app, &context, "Keep flag");
    assert_eq!(saved(&mut app, "a.jpg"), (5, false));

    // 15 % of each side is a tap zone; the middle is not.
    let zones = [
        widgets(&context, "Previous photo zone")[0],
        widgets(&context, "Next photo zone")[0],
    ];
    assert_eq!(zones[0].width(), 210.0);
    assert_eq!(zones[1].right(), 1400.0);
    click_at(&mut app, &context, Pos2::new(700.0, 450.0));
    assert_eq!(displayed(&app), "a.jpg");
    click(&mut app, &context, "Next photo zone");
    assert_eq!(displayed(&app), "b.jpg");
    wait_for(&mut app, &context, "b.jpg");
    assert_eq!(shown(&app), ("b.jpg".into(), 0, false));
    click(&mut app, &context, "Previous photo zone");
    wait_for(&mut app, &context, "a.jpg");

    // Fully transparent arrows still navigate.
    app.settings.touch.arrow_transparency_percent = 100;
    click(&mut app, &context, "Next photo zone");
    wait_for(&mut app, &context, "b.jpg");
    // Touch taps neither advance nor queue a step while the photo is loading.
    let ready = app.presented_photo.take();
    click(&mut app, &context, "Next photo zone");
    assert_eq!(displayed(&app), "b.jpg");
    app.presented_photo = ready;
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(displayed(&app), "b.jpg");
    click(&mut app, &context, "Next photo zone");
    assert_eq!(displayed(&app), "c.jpg");
    wait_for(&mut app, &context, "c.jpg");
    click(&mut app, &context, "Previous photo zone");
    wait_for(&mut app, &context, "b.jpg");

    let arrow = |pressed| eframe::egui::Event::Key {
        key: eframe::egui::Key::ArrowRight,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: eframe::egui::Modifiers::NONE,
    };
    app.presented_photo = None;
    app.shown_at = None;
    frame_with(&mut app, &context, vec![arrow(true)]);
    assert_eq!(displayed(&app), "b.jpg");
    assert_eq!(app.skimmer.held_direction(), Some(true));
    app.image_error = Some("Preview decode failed".into());
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(displayed(&app), "b.jpg");
    assert_eq!(app.skimmer.held_direction(), None);
    assert!(!app.displayed_editable());
    frame_with(&mut app, &context, vec![arrow(false)]);
    frame_with(&mut app, &context, vec![arrow(true), arrow(false)]);
    assert_eq!(displayed(&app), "c.jpg");
    wait_for(&mut app, &context, "c.jpg");
    click(&mut app, &context, "Previous photo zone");
    wait_for(&mut app, &context, "b.jpg");

    // Touch mode off: no rows and no tap zones.
    app.settings.touch.enabled = false;
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert!(widgets(&context, "Star 1").is_empty());
    assert!(widgets(&context, "Next photo zone").is_empty());
    click_at(&mut app, &context, zones[1].center());
    click_at(&mut app, &context, star[0].center());
    assert_eq!(displayed(&app), "b.jpg");
    assert_eq!(saved(&mut app, "b.jpg"), (0, false));
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn preview_pane_touch_rows_change_the_rating_key_target() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("touch-preview");
    let context = debug_context();
    let mut app = touch_app(&root, &context);
    wait_for(&mut app, &context, "a.jpg");
    assert!(
        widgets(&context, "Previous photo zone").is_empty(),
        "side arrows are fullscreen only"
    );
    // With an explicit selection a tap, like a rating key, changes every selected photo.
    app.select_all_in_view();
    frame_with(&mut app, &context, Vec::new());
    click(&mut app, &context, "Star 4");
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        assert_eq!(saved(&mut app, name), (4, false), "{name}");
    }
    assert_eq!(shown(&app), ("a.jpg".into(), 4, false));
    click(&mut app, &context, "Star 4");
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        assert_eq!(saved(&mut app, name), (0, false), "{name}");
    }
    click(&mut app, &context, "Keep flag");
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        assert_eq!(saved(&mut app, name), (0, true), "{name}");
    }
    assert_eq!(displayed(&app), "a.jpg", "a tap never navigates");
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn touch_mode_keeps_hidden_panels_hidden_and_shows_the_job_strip_only_while_running() {
    use crate::commands::Command;
    use crate::panes::FullscreenPanel;
    use eframe::egui::Event;
    use turbocull_core::settings::layout::PanelMode;
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("touch-panels");
    let context = debug_context();
    let mut app = touch_app(&root, &context);
    // The settings a touch-mode user has: auto-hiding panels hidden (owner decision
    // 2026-10-23 (b)), and larger touch controls.
    let mut settings = app.settings.clone();
    settings.layout.hide_auto_hiding_panels();
    settings.layout.hide_delay_ms = 0;
    settings.touch.control_size_percent = 200;
    app.apply_settings(settings);
    app.layout.fullscreen = true;
    wait_for(&mut app, &context, "a.jpg");
    let star = widgets(&context, "Star 1")[0];
    assert_eq!(star.width(), crate::badges::TOUCH_SLOT * 2.0);
    assert!(star.top() > turbocull_core::layout::REVEAL_DISTANCE);

    // A finished conversion's note does not reveal the job strip near the bottom edge,
    // and no panel appears at any edge.
    app.convert_message = Some("Converted 3 photos".into());
    let at = |x: f32, y: f32| vec![Event::PointerMoved(Pos2::new(x, y))];
    for point in [(700.0, 895.0), (1395.0, 5.0), (5.0, 450.0), (700.0, 5.0)] {
        frame_with(&mut app, &context, at(point.0, point.1));
        frame_with(&mut app, &context, at(point.0, point.1));
        assert_eq!(app.layout.shown, [false; 4], "{point:?}");
        assert!(!app.layout.jobs_visible, "{point:?}");
    }
    // A tap in a side zone navigates without revealing anything at that edge.
    click(&mut app, &context, "Next photo zone");
    assert_eq!(displayed(&app), "b.jpg");
    assert_eq!(app.layout.shown, [false; 4]);

    // A running job shows the strip wherever the pointer is; it hides when the job ends.
    let (sender, receiver) = std::sync::mpsc::channel();
    app.add_conversion(
        receiver,
        PathBuf::new(),
        &PathBuf::new(),
        Default::default(),
    );
    frame_with(&mut app, &context, at(700.0, 450.0));
    assert!(app.layout.jobs_visible);
    app.conversions.clear();
    drop(sender);
    frame_with(&mut app, &context, at(700.0, 450.0));
    frame_with(&mut app, &context, at(700.0, 895.0));
    assert!(!app.layout.jobs_visible);

    // The user's own choices still hold: a pinned panel shows, an auto-hiding one reveals.
    app.run_command(
        Command::SetPanel(FullscreenPanel::Exif, PanelMode::Pinned),
        &context,
    );
    app.run_command(
        Command::SetPanel(FullscreenPanel::Filmstrip, PanelMode::AutoHide),
        &context,
    );
    frame_with(&mut app, &context, at(700.0, 450.0));
    frame_with(&mut app, &context, at(700.0, 450.0));
    assert!(app.layout.shown[FullscreenPanel::Exif as usize]);
    assert!(!app.layout.shown[FullscreenPanel::Filmstrip as usize]);
    frame_with(&mut app, &context, at(700.0, 5.0));
    frame_with(&mut app, &context, at(700.0, 5.0));
    assert!(app.layout.shown[FullscreenPanel::Filmstrip as usize]);
    app.convert_message = None;
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Two touches, plus the pointer events egui-winit makes from the first finger.
fn touches(points: [(u64, Pos2); 2], phase: eframe::egui::TouchPhase) -> Vec<eframe::egui::Event> {
    use eframe::egui::{Event, Modifiers, PointerButton, TouchPhase};
    let first = points[0].1;
    let button = |pressed| Event::PointerButton {
        pos: first,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut events = vec![Event::PointerMoved(first)];
    match phase {
        TouchPhase::Start => events.push(button(true)),
        TouchPhase::End | TouchPhase::Cancel => events.push(button(false)),
        TouchPhase::Move => {}
    }
    events.extend(points.into_iter().map(|(id, pos)| Event::Touch {
        device_id: eframe::egui::TouchDeviceId(1),
        id: eframe::egui::TouchId(id),
        phase,
        pos,
        force: None,
    }));
    events
}

/// Share of the shown image, per axis, under `point` (window coordinates).
fn image_fraction(app: &DesktopApp, point: Pos2) -> [f32; 2] {
    let view = app.viewer_view().unwrap();
    let (min, size) = app.zoom.image_rect(&view);
    [(point.x - min[0]) / size[0], (point.y - min[1]) / size[1]]
}

#[test]
fn pinch_zooms_around_the_fingers_and_two_fingers_pan() {
    use eframe::egui::TouchPhase::{End, Move, Start};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("touch-pinch");
    let context = debug_context();
    let mut app = touch_app(&root, &context);
    app.layout.fullscreen = true;
    wait_for(&mut app, &context, "a.jpg");
    assert!(app.zoom.is_fit());
    let centre = Pos2::new(600.0, 400.0);
    let before = image_fraction(&app, centre);
    let at = |spread: f32, shift: f32| {
        [
            (1, Pos2::new(centre.x - spread + shift, centre.y)),
            (2, Pos2::new(centre.x + spread + shift, centre.y)),
        ]
    };
    frame_with(&mut app, &context, touches(at(50.0, 0.0), Start));
    frame_with(&mut app, &context, touches(at(50.0, 0.0), Move));
    frame_with(&mut app, &context, touches(at(200.0, 0.0), Move));
    assert!(!app.zoom.is_fit(), "the pinch zoomed in: {:?}", app.zoom);
    assert_eq!(app.zoom_follow, None);
    let after = image_fraction(&app, centre);
    for axis in 0..2 {
        assert!(
            (after[axis] - before[axis]).abs() < 0.01,
            "the point between the fingers stays put: {before:?} {after:?}"
        );
    }
    // Both fingers move right: the photo follows them, once (no extra one-finger drag).
    let view = app.viewer_view().unwrap();
    let left_before = app.zoom.image_rect(&view).0[0];
    frame_with(&mut app, &context, touches(at(200.0, 40.0), Move));
    let left_after = app.zoom.image_rect(&view).0[0];
    assert!(
        (left_after - left_before - 40.0).abs() < 1.0,
        "{left_before} -> {left_after}"
    );
    frame_with(&mut app, &context, touches(at(200.0, 40.0), End));
    assert_eq!(displayed(&app), "a.jpg", "a gesture never navigates");
    assert_eq!(saved(&mut app, "a.jpg"), (0, false), "nor rates");
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
