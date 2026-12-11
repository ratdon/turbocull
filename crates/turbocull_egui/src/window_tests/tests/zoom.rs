//! Zoom, pan and inspection upgrades.

use super::*;

#[test]
fn zoom_loads_one_sharper_image_for_the_displayed_photo_only() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-inspection-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let camera_raw = |capture_time: &[u8; 20]| {
        let (width, height) = (3000, 1500);
        let pixels: Vec<u8> = (0..width * height * 3)
            .map(|index| (index % 251) as u8)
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
        sony_arw_preview_at(capture_time, &jpeg)
    };
    let originals = [
        camera_raw(b"2026:09:30 09:00:00\0"),
        camera_raw(b"2026:09:30 09:00:01\0"),
    ];
    fs::write(folder.join("a.ARW"), &originals[0]).unwrap();
    fs::write(folder.join("b.ARW"), &originals[1]).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            max_texture_side: Some(8192),
            ..Default::default()
        },
        |_| {},
    );
    output.textures_delta.clear();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let wait_until = |app: &mut DesktopApp, what: &str, done: &dyn Fn(&DesktopApp) -> bool| {
        let start = Instant::now();
        while !done(app) {
            app.check_previews(&context);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{what} timed out"
            );
            std::thread::yield_now();
        }
    };
    let shown_name = |app: &DesktopApp| {
        app.presented_photo
            .as_ref()
            .map(|shown| shown.photo.relative_path.clone())
    };
    wait_until(&mut app, "first preview", &|app| {
        app.presented_photo.is_some()
    });
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.photo.relative_path, "a.ARW");
    assert_eq!(shown.source_size, [3000, 1500]);
    assert_eq!(shown.texture.size(), [2048, 1024], "skim preview");

    // At fit the skim covers an 800 x 400 viewer, so the dwell asks for nothing more.
    app.viewer_viewport = Some(([800.0, 400.0], 1.0));
    let start = Instant::now();
    let due = app.update_inspection(start, 8192).unwrap();
    assert!(due <= Duration::from_millis(1_000), "the 1 s default dwell");
    let later = start + Duration::from_secs(1);
    assert_eq!(app.update_inspection(later, 8192), None);
    assert!(app.inspection_pending.is_none());

    let view = View::new([800.0, 400.0], [3000, 1500], 1.0).unwrap();
    app.zoom
        .zoom_to(&view, view.actual_pixels_factor(), Some([200.0, 100.0]));
    app.zoom_follow = None;
    let framed = app.zoom;
    app.update_inspection(later, 2048);
    assert!(
        app.inspection_pending.is_none(),
        "the display cannot take a larger texture"
    );
    app.update_inspection(later, 8192);
    assert_eq!(
        app.inspection_pending.as_ref().map(|(_, size)| *size),
        Some([3000, 1500])
    );
    wait_until(&mut app, "inspection image", &|app| {
        app.inspection.is_some() || app.inspection_failed.is_some()
    });
    assert!(
        app.inspection_failed.is_none(),
        "{:?}",
        app.inspection_failed
    );
    assert_eq!(
        app.inspection.as_ref().unwrap().texture.size(),
        [3000, 1500]
    );
    assert_eq!(
        app.zoom, framed,
        "a sharper texture keeps the zoom and framing"
    );
    app.update_inspection(later, 8192);
    assert!(app.inspection_pending.is_none(), "already sharp enough");

    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();
    assert!(app.inspection.is_some() && !app.zoom.is_fit());
    app.edit_presented(PhotoDecision::Rating(2));
    assert_eq!(
        app.photo_page[0].rating, 2,
        "edits still reach the displayed photo"
    );

    // Another photo releases the image and opens in the initial view: zoom never
    // carries over (design Section 5.3 item 4).
    app.move_photo(true);
    assert!(app.zoom.is_fit() && app.zoom_follow == Some(InitialView::BestFit));
    let moved = Instant::now();
    app.update_inspection(moved, 8192);
    assert!(app.inspection.is_none() && app.inspection_pending.is_none());
    wait_until(&mut app, "second preview", &|app| {
        shown_name(app).as_deref() == Some("b.ARW")
    });
    // A zoom right after navigation waits for a quiet moment.
    app.zoom.zoom_to(&view, view.actual_pixels_factor(), None);
    app.zoom_follow = None;
    let moved = Instant::now();
    assert!(app.update_inspection(moved, 8192).is_some());
    assert!(
        app.inspection_pending.is_none(),
        "not during quick navigation"
    );

    // An explicit full-detail request, then leaving before it arrives: the late result
    // never reaches the photo shown instead.
    app.zoom = Zoom::FIT;
    app.inspection_full = true;
    app.update_inspection(moved, 8192);
    assert!(app.inspection_pending.is_some());
    app.move_photo(false);
    wait_until(&mut app, "back to the first photo", &|app| {
        shown_name(app).as_deref() == Some("a.ARW")
    });
    app.update_inspection(Instant::now(), 8192);
    assert!(!app.inspection_full && app.inspection_pending.is_none());
    let settle = Instant::now();
    while settle.elapsed() < Duration::from_millis(1500) {
        app.check_previews(&context);
        std::thread::yield_now();
    }
    assert!(app.inspection.is_none());

    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    drop(app);
    let start = Instant::now();
    while !worker.is_stopped() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    drop(worker);
    assert_eq!(fs::read(folder.join("a.ARW")).unwrap(), originals[0]);
    assert_eq!(fs::read(folder.join("b.ARW")).unwrap(), originals[1]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn step_zoom_pan_keys_and_initial_views_follow_the_displayed_photo() {
    use commands::Command;
    use eframe::egui::{Event, Key, Modifiers};
    use turbocull_core::inspection::zoom_multiplier;
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-step-zoom-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let camera_jpeg = |capture_time: &[u8; 20], width: usize, height: usize| {
        let pixels: Vec<u8> = (0..width * height * 3)
            .map(|index| (index % 251) as u8)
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
        let tiff = synthetic_arw_header_at(capture_time);
        jpeg_with_exif(jpeg, &tiff)
    };
    let originals = [
        camera_jpeg(b"2026:10:01 09:00:00\0", 1200, 800),
        camera_jpeg(b"2026:10:01 09:00:01\0", 800, 1200),
    ];
    fs::write(folder.join("a.jpg"), &originals[0]).unwrap();
    fs::write(folder.join("b.jpg"), &originals[1]).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = super::paths::debug_context();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let mut render = |app: &mut DesktopApp, events: Vec<Event>| {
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
    };
    // A tap: press and release in one frame, with the modifiers egui reports.
    let tap = |key, modifiers| {
        vec![
            Event::ModifiersChanged(modifiers),
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
            Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            },
        ]
    };
    let shown = |app: &DesktopApp| {
        app.presented_photo
            .as_ref()
            .map(|s| s.photo.relative_path.clone())
    };
    let settle =
        |app: &mut DesktopApp, render: &mut dyn FnMut(&mut DesktopApp, Vec<Event>), name: &str| {
            let waiting = Instant::now();
            while shown(app).as_deref() != Some(name) || app.viewer_view().is_none() {
                render(app, vec![Event::ModifiersChanged(Modifiers::NONE)]);
                assert!(
                    waiting.elapsed() < Duration::from_secs(20),
                    "{name} timed out"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            render(app, Vec::new());
        };
    settle(&mut app, &mut render, "a.jpg");
    let view = app.viewer_view().unwrap();
    let percent = |app: &DesktopApp| app.zoom.percent(&app.viewer_view().unwrap());
    assert_eq!(app.zoom_follow, Some(InitialView::BestFit));
    assert_eq!(app.zoom, Zoom::initial(&view, InitialView::BestFit, 100));
    let fitted = percent(&app);

    // `+` (with the Shift it usually needs) and `=` each zoom half a step; two make one.
    render(&mut app, tap(Key::Plus, Modifiers::SHIFT));
    let half = zoom_multiplier(25, 0.5);
    assert!(
        (percent(&app) / fitted - half).abs() < 1e-3,
        "{}",
        percent(&app)
    );
    assert_eq!(app.zoom_follow, None);
    render(&mut app, tap(Key::Equals, Modifiers::NONE));
    assert!((percent(&app) / fitted - 1.25).abs() < 1e-3);
    render(&mut app, tap(Key::Minus, Modifiers::NONE));
    assert!((percent(&app) / fitted - half).abs() < 1e-3);
    // The toolbar step is a full step.
    app.run_command(Command::ZoomIn, &context);
    assert!((percent(&app) / fitted - half * 1.25).abs() < 1e-3);

    // Shift+arrows pan a zoomed photo and never navigate.
    let (before, _) = app.zoom.image_rect(&view);
    render(&mut app, tap(Key::ArrowRight, Modifiers::SHIFT));
    let (after, _) = app.zoom.image_rect(&view);
    assert!(after[0] < before[0], "{before:?} -> {after:?}");
    assert_eq!(shown(&app).as_deref(), Some("a.jpg"));
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");

    // Z: 100 %, then back to the initial view.
    render(&mut app, tap(Key::Z, Modifiers::NONE));
    assert!((percent(&app) - 100.0).abs() < 0.1, "{}", percent(&app));
    render(&mut app, tap(Key::Z, Modifiers::NONE));
    assert_eq!(app.zoom_follow, Some(InitialView::BestFit));
    assert!((percent(&app) - fitted).abs() < 1e-3);
    // At fit, Shift+arrows do not pan: they extend the selection to the next photo, and
    // back again collapses it to the displayed photo.
    let fit = app.zoom;
    assert!(fit.is_fit());
    render(&mut app, tap(Key::ArrowRight, Modifiers::SHIFT));
    assert!(app.zoom.is_fit());
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "b.jpg");
    assert_eq!(app.selection.len(), 2);
    render(&mut app, tap(Key::ArrowLeft, Modifiers::SHIFT));
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");
    assert!(
        app.selection.is_empty(),
        "only the displayed photo is selected"
    );
    settle(&mut app, &mut render, "a.jpg");

    // View > Show This Photo At: Fill window for this photo only.
    app.run_command(Command::InitialView(InitialView::Fill), &context);
    assert_eq!(app.zoom, Zoom::initial(&view, InitialView::Fill, 100));
    assert!(!app.zoom.is_fit());

    // The next photo opens in the saved initial view, here Fit width.
    app.settings.viewer.initial_view = InitialView::FitWidth;
    render(&mut app, tap(Key::ArrowRight, Modifiers::NONE));
    assert_eq!(app.zoom_follow, Some(InitialView::FitWidth));
    settle(&mut app, &mut render, "b.jpg");
    let portrait = app.viewer_view().unwrap();
    assert_eq!(
        app.zoom,
        Zoom::initial(&portrait, InitialView::FitWidth, 100)
    );
    let (_, size) = app.zoom.image_rect(&portrait);
    assert!((size[0] - app.viewer_viewport.unwrap().0[0]).abs() < 0.01);

    // Zoom keys are configurable: Z rebound to X.
    let binding = app
        .settings
        .shortcuts
        .iter_mut()
        .find(|binding| binding.action == ShortcutAction::ZoomToggle)
        .unwrap();
    binding.key = turbocull_core::settings::shortcuts::Key::Character('X');
    render(&mut app, tap(Key::Z, Modifiers::NONE));
    assert_eq!(app.zoom_follow, Some(InitialView::FitWidth));
    render(&mut app, tap(Key::X, Modifiers::NONE));
    assert_eq!(app.zoom_follow, Some(InitialView::Actual));

    // The checkbox is only in the fullscreen photo menu. Drive both toggles by clicking it.
    let open_photo_menu =
        |app: &mut DesktopApp, render: &mut dyn FnMut(&mut DesktopApp, Vec<Event>), x| {
            let pos = eframe::egui::pos2(x, 170.0);
            let button = |pressed| Event::PointerButton {
                pos,
                button: eframe::egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            render(app, vec![Event::PointerMoved(pos)]);
            render(app, vec![button(true)]);
            render(app, vec![button(false)]);
            render(app, Vec::new());
        };
    let pin_label = "Pin Zoom and Pan";
    open_photo_menu(&mut app, &mut render, 1100.0);
    assert!(!super::paths::widgets(&context, "Full Preview Detail").is_empty());
    assert!(super::paths::widgets(&context, pin_label).is_empty());
    render(&mut app, tap(Key::Escape, Modifiers::NONE));
    app.run_command(Command::ToggleFullscreen, &context);
    render(&mut app, tap(Key::ArrowLeft, Modifiers::NONE));
    settle(&mut app, &mut render, "a.jpg");
    let view = app.viewer_view().unwrap();
    app.change_zoom(&view, |zoom| zoom.zoom_to(&view, 2.0, None));
    render(&mut app, tap(Key::ArrowRight, Modifiers::SHIFT));
    let framing = app.zoom;
    assert!(framing.center()[0] > 0.5);
    open_photo_menu(&mut app, &mut render, 460.0);
    super::paths::click(&mut app, &context, pin_label);
    assert_eq!(app.pinned_zoom, None);
    super::paths::click(&mut app, &context, "Cancel");
    assert_eq!(app.pinned_zoom, None);
    assert!(!app.pinned_preview_prompt);
    open_photo_menu(&mut app, &mut render, 460.0);
    super::paths::click(&mut app, &context, pin_label);
    super::paths::click(&mut app, &context, "Enable Pin");
    assert_eq!(app.pinned_zoom, Some(framing));
    settle(&mut app, &mut render, "a.jpg");
    let landscape = app
        .presented_photo
        .as_ref()
        .unwrap()
        .pixels
        .clone()
        .unwrap();
    let a = app.selected_photo.clone().unwrap();
    let b = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "b.jpg")
        .unwrap()
        .clone();
    // Evict offscreen entries but keep the displayed backing to exercise a real cache miss.
    app.pinned_previews.trim(None);
    let b_key = preview_key(&b);
    app.select_photo(b);
    assert!(
        app.presented_photo.is_none(),
        "a pinned cache miss must not show a regular preview"
    );
    app.select_photo(a);
    app.present_pinned_ram(&context);
    assert!(std::sync::Arc::ptr_eq(
        app.presented_photo
            .as_ref()
            .unwrap()
            .pixels
            .as_ref()
            .unwrap(),
        &landscape
    ));
    settle(&mut app, &mut render, "a.jpg");

    // A portrait cannot use the same horizontal pan at this zoom. Returning to the
    // landscape restores the pin, not the portrait's clamped display.
    render(&mut app, tap(Key::ArrowRight, Modifiers::NONE));
    settle(&mut app, &mut render, "b.jpg");
    let mut portrait_framing = framing;
    portrait_framing.clamp(&app.viewer_view().unwrap());
    assert_ne!(portrait_framing.center(), framing.center());
    assert_eq!(app.zoom, portrait_framing);
    render(&mut app, tap(Key::ArrowLeft, Modifiers::NONE));
    settle(&mut app, &mut render, "a.jpg");
    assert_eq!(app.zoom, framing);

    render(&mut app, tap(Key::ArrowRight, Modifiers::NONE));
    settle(&mut app, &mut render, "b.jpg");
    render(&mut app, tap(Key::Equals, Modifiers::NONE));
    render(&mut app, tap(Key::ArrowDown, Modifiers::SHIFT));
    let updated = app.zoom;
    assert!(updated.factor() > framing.factor());
    assert!(updated.center()[1] > 0.5);
    render(&mut app, tap(Key::ArrowLeft, Modifiers::NONE));
    settle(&mut app, &mut render, "a.jpg");
    assert_eq!(app.zoom, updated);

    open_photo_menu(&mut app, &mut render, 460.0);
    super::paths::click(&mut app, &context, pin_label);
    assert_eq!(app.pinned_zoom, None);
    assert!(
        app.pinned_previews.ready_ram(&b_key).is_some(),
        "unpinning retains the JPEG backing"
    );
    assert_eq!(
        app.zoom, updated,
        "unpinning leaves the current photo alone"
    );
    render(&mut app, tap(Key::ArrowRight, Modifiers::NONE));
    settle(&mut app, &mut render, "b.jpg");
    assert_eq!(app.zoom_follow, Some(InitialView::FitWidth));
    assert_eq!(
        app.zoom,
        Zoom::initial(&app.viewer_view().unwrap(), InitialView::FitWidth, 100)
    );

    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    drop(app);
    let start = Instant::now();
    while !worker.is_stopped() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    drop(worker);
    assert_eq!(fs::read(folder.join("a.jpg")).unwrap(), originals[0]);
    assert_eq!(fs::read(folder.join("b.jpg")).unwrap(), originals[1]);
    fs::remove_dir_all(root).unwrap();
}
