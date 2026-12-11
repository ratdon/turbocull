//! Viewer decisions, camera JPEGs, shortcuts and the native-sample reopen check.

use super::*;

#[test]
fn a_camera_jpeg_is_displayed_and_rated_in_the_viewer() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-jpeg-viewer-{}-{}-{}",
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
    let pixels = vec![200_u8; 48 * 24 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 48,
            pitch: 48 * 3,
            height: 24,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let tiff = synthetic_arw_header_at(b"2026:09:30 09:00:00\0");
    let jpeg = jpeg_with_exif(jpeg, &tiff);
    fs::write(folder.join("phone.jpg"), &jpeg).unwrap();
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
    assert_eq!(app.photo_page.len(), 1);
    let start = std::time::Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(&context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "JPEG preview timed out"
        );
        std::thread::yield_now();
    }
    assert_eq!(app.presented_photo.as_ref().unwrap().source_size, [48, 24]);
    app.edit_presented(PhotoDecision::Rating(3));
    assert_eq!(app.photo_page[0].rating, 3);
    assert_eq!(fs::read(folder.join("phone.jpg")).unwrap(), jpeg);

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
fn a_photo_is_presented_even_when_analysis_never_answers() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-analysis-absent-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    for (name, time) in [
        ("a.jpg", b"2026:09:30 09:00:00\0"),
        ("b.jpg", b"2026:09:30 09:00:05\0"),
    ] {
        let pixels = vec![120_u8; 48 * 24 * 3];
        let jpeg = turbojpeg::Compressor::new()
            .unwrap()
            .compress_to_vec(turbojpeg::Image {
                pixels: pixels.as_slice(),
                width: 48,
                pitch: 48 * 3,
                height: 24,
                format: turbojpeg::PixelFormat::RGB,
            })
            .unwrap();
        let tiff = synthetic_arw_header_at(time);
        let jpeg = jpeg_with_exif(jpeg, &tiff);
        fs::write(folder.join(name), &jpeg).unwrap();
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
    // Analysis is stopped before the first request is made, so it can never answer: the
    // photo must still be presented, rated and moved on from (design Section 5.4).
    app.analysis_lane.as_mut().unwrap().stop();
    let start = std::time::Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(&context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "JPEG preview timed out without analysis"
        );
        std::thread::yield_now();
    }
    assert!(app.presented_photo.as_ref().unwrap().histogram.is_none());
    app.edit_presented(PhotoDecision::Rating(3));
    assert_eq!(app.photo_page[0].rating, 3);
    app.move_photo(true);
    let start = std::time::Instant::now();
    while app
        .presented_photo
        .as_ref()
        .is_none_or(|shown| shown.photo.relative_path != "b.jpg")
    {
        app.check_previews(&context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "moving on timed out without analysis"
        );
        std::thread::yield_now();
    }
    // No stale histogram from the previous photo is drawn for the new one.
    assert!(app.presented_photo.as_ref().unwrap().histogram.is_none());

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
fn configured_shortcuts_rate_and_auto_advance_only_the_displayed_photo() {
    use turbocull_core::settings::shortcuts::{Key, ShortcutBinding};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-shortcuts-{}-{}-{}",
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
    let pixels = vec![120_u8; 48 * 24 * 3];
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
    for (name, time) in [
        ("a.jpg", b"2026:09:30 09:00:00\0"),
        ("b.jpg", b"2026:09:30 09:00:05\0"),
        ("c.jpg", b"2026:09:30 09:00:10\0"),
    ] {
        let tiff = synthetic_arw_header_at(time);
        let jpeg = jpeg_with_exif(plain.clone(), &tiff);
        fs::write(folder.join(name), jpeg).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let mut settings = turbocull_core::settings::Settings::default();
    for binding in &mut settings.shortcuts {
        if binding.action == ShortcutAction::Rate(3) {
            binding.key = Key::Character('G');
        }
    }
    settings.shortcuts.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        Key::Character('A'),
    ));
    settings.validate().unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(settings);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let mut frame = eframe::Frame::_new_kittest();
    let mut press = |app: &mut DesktopApp, key: eframe::egui::Key| {
        let start = std::time::Instant::now();
        while app.presented_photo.is_none() {
            app.check_previews(&context);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview timed out"
            );
            std::thread::yield_now();
        }
        // A tap: pressed and released in one frame, so the next press is not a repeat.
        let event = |pressed| eframe::egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        let mut output = context.run_ui(
            eframe::egui::RawInput {
                events: vec![event(true), event(false)],
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        );
        output.textures_delta.clear();
    };
    let shown = |app: &DesktopApp| {
        let photo = app.selected_photo.as_ref().unwrap();
        (photo.relative_path.clone(), photo.rating)
    };
    assert_eq!(shown(&app), ("a.jpg".into(), 0));

    // The default 3 key is unbound now; G rates without moving on.
    press(&mut app, eframe::egui::Key::Num3);
    assert_eq!(shown(&app), ("a.jpg".into(), 0));
    press(&mut app, eframe::egui::Key::G);
    assert_eq!(shown(&app), ("a.jpg".into(), 3));

    // A turns auto-advance on for this session: the next rating shows the next photo.
    press(&mut app, eframe::egui::Key::A);
    assert!(app.settings.auto_advance);
    press(&mut app, eframe::egui::Key::Num5);
    assert_eq!(shown(&app), ("b.jpg".into(), 0));
    assert_eq!(app.photo_page[0].rating, 5);

    // Selected photos are edited in place: auto-advance follows only displayed edits.
    let third = app.photo_page[2].clone();
    app.toggle_selection(&third);
    press(&mut app, eframe::egui::Key::Num2);
    assert_eq!(shown(&app), ("b.jpg".into(), 0));
    assert_eq!(app.photo_page[2].rating, 2);
    app.selection.clear();
    app.refresh_selection_summary();

    // While the settings window is open, culling keys do nothing.
    app.open_settings();
    press(&mut app, eframe::egui::Key::Num4);
    assert_eq!(shown(&app), ("b.jpg".into(), 0));
    press(&mut app, eframe::egui::Key::ArrowRight);
    assert_eq!(shown(&app), ("b.jpg".into(), 0));
    app.settings_command(settings_window::SettingsCommand::Close);
    assert!(
        app.settings.auto_advance,
        "closing the window keeps the session toggle"
    );
    press(&mut app, eframe::egui::Key::ArrowRight);
    assert_eq!(shown(&app).0, "c.jpg");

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
fn viewer_pages_and_commits_only_the_verified_displayed_photo() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-viewer-{}-{}-{}",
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
    let bytes = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    for index in 0..129 {
        fs::write(folder.join(format!("{index:03}.ARW")), &bytes).unwrap();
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
    assert_eq!(app.photo_page.len(), 128);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "000.ARW"
    );
    app.next_photo_page();
    assert_eq!(app.photo_page.len(), 1);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "128.ARW"
    );
    app.previous_photo_page();
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "127.ARW"
    );
    app.move_photo(true);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "128.ARW"
    );
    app.move_photo(false);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "127.ARW"
    );
    let start = std::time::Instant::now();
    while app.image_error.is_none() {
        app.check_previews(&context);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "unavailable preview timed out"
        );
        std::thread::yield_now();
    }
    let message = app.image_error.clone().unwrap();
    assert!(message.contains("no embedded JPEG preview"), "{message}");
    assert!(app.presented_photo.is_none());
    app.move_photo(true);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "128.ARW"
    );
    assert!(app.image_error.is_none());
    app.move_photo(false);

    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    app.select_photo(app.photo_page[0].clone());
    app.edit_presented(PhotoDecision::Rating(5));
    assert_eq!(app.photo_page[0].rating, 0);
    let original = app.photo_page[0].clone();
    let texture = context.load_texture(
        "synthetic-presented-photo",
        eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
        eframe::egui::TextureOptions::LINEAR,
    );
    app.presented_photo = Some(PresentedPhoto {
        photo: original.clone(),
        texture: texture.into(),
        viewport: None,
        source_size: [1, 1],
        histogram: None,
        pixels: None,
        caveats: Default::default(),
    });
    app.edit_presented(PhotoDecision::Rating(4));
    app.edit_presented(PhotoDecision::Tagged(true));
    assert_eq!(
        (app.photo_page[0].rating, app.photo_page[0].tagged),
        (4, true)
    );
    app.select_photo(app.photo_page[1].clone());
    assert!(app.presented_photo.is_none());
    app.edit_presented(PhotoDecision::Rating(5));
    assert_eq!(app.photo_page[1].rating, 0);

    app.selected_photo = Some(original.clone());
    app.presented_photo = Some(PresentedPhoto {
        photo: original,
        viewport: None,
        texture: context
            .load_texture(
                "stale-presented-photo",
                eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
                eframe::egui::TextureOptions::LINEAR,
            )
            .into(),
        source_size: [1, 1],
        histogram: None,
        pixels: None,
        caveats: Default::default(),
    });
    fs::write(
        folder.join("000.ARW"),
        [bytes.as_slice(), b"changed"].concat(),
    )
    .unwrap();
    app.edit_presented(PhotoDecision::Rating(1));
    assert!(app.presented_photo.is_none());
    assert!(
        app.image_error
            .as_deref()
            .unwrap()
            .contains("Decision not saved")
    );
    assert_eq!(app.photo_page[0].rating, 4);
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

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let photos = reopened.reviewable_root_photos(None).unwrap();
    assert_eq!((photos[0].rating, photos[0].tagged), (4, true));
    assert_eq!((photos[1].rating, photos[1].tagged), (0, false));
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn native_viewer_decisions_follow_the_displayed_preview_after_reopen() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-viewer-samples-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&root).unwrap();
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let locks = root.join("locks");
    let first_name = "2026-02-26_14-59-40_DSC08971.ARW";
    let second_name = "2026-02-26_14-59-40_DSC08972.ARW";
    let first_path = folder.join(first_name);
    let before = fs::metadata(&first_path).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap()
            .inserted,
        6
    );
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let wait_for_visible = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app.presented_photo.is_none() {
            let mut output = context.run_ui(Default::default(), |ui| {
                app.check_previews(ui.ctx());
            });
            output.textures_delta.clear();
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "preview timed out"
            );
            std::thread::yield_now();
        }
    };
    wait_for_visible(&mut app);
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.photo.relative_path, first_name);
    assert!(shown.texture.size()[0] > 1000);
    assert!(shown.source_size[0] > shown.texture.size()[0]);
    app.edit_presented(PhotoDecision::Rating(4));
    app.edit_presented(PhotoDecision::Tagged(true));

    app.move_photo(true);
    assert!(app.presented_photo.is_none());
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        second_name
    );
    app.edit_presented(PhotoDecision::Rating(5));
    assert_eq!(app.photo_page[1].rating, 0);
    wait_for_visible(&mut app);
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        second_name
    );
    app.edit_presented(PhotoDecision::Rating(2));
    app.clear_viewer();
    let start = std::time::Instant::now();
    while app
        .stopping_workers
        .iter()
        .any(|worker| !worker.is_stopped())
    {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "worker shutdown timed out"
        );
        std::thread::yield_now();
    }
    drop(app);

    let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let photos = reopened.reviewable_root_photos(None).unwrap();
    assert_eq!((photos[0].rating, photos[0].tagged), (4, true));
    assert_eq!((photos[1].rating, photos[1].tagged), (2, false));
    drop(reopened);
    let after = fs::metadata(&first_path).unwrap();
    assert_eq!(
        (before.len(), before.modified().unwrap()),
        (after.len(), after.modified().unwrap()),
    );
    fs::remove_dir_all(root).unwrap();
}
