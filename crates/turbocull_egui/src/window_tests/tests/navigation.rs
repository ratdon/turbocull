//! Paced skimming, the sliding preview window and its budget.

use super::*;

#[test]
fn held_navigation_keys_skim_in_order_and_allow_ratings() {
    use eframe::egui::{Event, Key, Modifiers};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pixels = vec![96_u8; 4 * 2 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let root = std::env::temp_dir().join(format!(
        "turbocull-rapid-{}-{}-{}",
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
        let time = format!("2026:09:29 12:00:{index:02}\0");
        let bytes = sony_arw_preview_at(time.as_bytes().try_into().unwrap(), &jpeg);
        fs::write(folder.join(format!("{index:02}.ARW")), bytes).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut settings = turbocull_core::settings::Settings::default();
    settings.navigation.skim_start_delay_ms = 400;
    settings.navigation.skim_interval_ms = 100;
    settings.navigation.show_every_photo = false;
    settings
        .shortcuts
        .push(turbocull_core::settings::shortcuts::ShortcutBinding::new(
            ShortcutAction::SkimFaster,
            turbocull_core::settings::shortcuts::Key::Character('F'),
        ));
    let mut app = DesktopApp::new(settings);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let quiet = app.navigation_quiet();
    let paused = |app: &DesktopApp| app.photo_worker.as_ref().unwrap().background_paused_until();
    let small_machine = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        <= turbocull_core::jobs::FOREGROUND_RESERVED_CORES;

    // Use past inputs so any pauses have ended before the skimming below.
    let start = Instant::now() - Duration::from_secs(10);
    for step in 0..4u32 {
        app.pace.record(start + Duration::from_millis(100) * step);
    }
    app.pause_during_rapid_navigation(app.pace.last().unwrap());
    assert_eq!(
        paused(&app),
        None,
        "steady skimming at ten photos per second does not pause background work"
    );
    // Navigating at 12 photos/s only pauses background work on small machines.
    app.pace = NavigationPace::default();
    for step in 0..4u32 {
        app.pace.record(start + Duration::from_secs(1) / 12 * step);
    }
    let last = app.pace.last().unwrap();
    app.pause_during_rapid_navigation(last);
    assert_eq!(paused(&app).is_some(), small_machine);
    // Thirty per second pauses them until the quiet interval after the last input.
    for step in 1..=4u32 {
        app.pace.record(last + Duration::from_secs(1) / 30 * step);
    }
    let last = app.pace.last().unwrap();
    app.pause_during_rapid_navigation(last);
    assert_eq!(paused(&app), Some(last + quiet));
    app.pause_during_rapid_navigation(last + quiet);
    assert_eq!(
        paused(&app),
        Some(last + quiet),
        "no pause after it settles"
    );
    app.pace = NavigationPace::default();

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
    let key = |key, pressed, repeat| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::default(),
    };
    let index = |app: &DesktopApp| {
        app.selected_photo.as_ref().unwrap().relative_path[..2]
            .parse::<usize>()
            .unwrap()
    };
    let settle = |app: &mut DesktopApp, render: &mut dyn FnMut(&mut DesktopApp, Vec<Event>)| {
        let waiting = Instant::now();
        while app.shown_at.is_none() || !app.displayed_editable() {
            render(app, Vec::new());
            assert!(
                waiting.elapsed() < Duration::from_secs(10),
                "preview timed out"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    settle(&mut app, &mut render);
    assert_eq!(index(&app), 0);

    // A tap moves one photo; operating-system repeats while held are ignored.
    render(&mut app, vec![key(Key::ArrowRight, true, false)]);
    assert_eq!(index(&app), 1);
    render(
        &mut app,
        vec![
            key(Key::ArrowRight, true, true),
            key(Key::ArrowRight, false, false),
        ],
    );
    assert_eq!(index(&app), 1, "a repeat event is not a step");
    assert!(!app.skimming);

    // Exact interval boundaries are covered by the core Skimmer tests with explicit times.
    // Here the worker and frames may take arbitrarily long to present the next photo.
    settle(&mut app, &mut render);
    render(&mut app, vec![key(Key::ArrowRight, true, false)]);
    assert_eq!(index(&app), 2);
    let start = Instant::now();
    let mut last = 2;
    let mut rated = None;
    while last < 4 || rated.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10), "skim timed out");
        if rated.is_none() && app.skimming && app.displayed_editable() {
            // A rating key while skimming rates the photo displayed when it is processed.
            let displayed = app.selected_photo.clone().unwrap();
            render(
                &mut app,
                vec![key(Key::Num3, true, false), key(Key::Num3, false, false)],
            );
            rated = Some(displayed);
        } else {
            render(&mut app, Vec::new());
        }
        if app.skimming {
            app.inspection_full = true;
            assert!(
                app.inspection_pending.is_none(),
                "no detail decoding while skimming"
            );
        }
        let now = index(&app);
        assert!(
            now == last || now == last + 1,
            "skipped from {last} to {now}"
        );
        last = now;
        std::thread::yield_now();
    }
    assert!(app.skimming);
    let rated = rated.expect("a rating while skimming");
    let stored = app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_range(&app.photo_view, 0, 12)
        .unwrap();
    for photo in &stored {
        let expected = if photo.relative_path == rated.relative_path {
            3
        } else {
            0
        };
        assert_eq!(photo.rating, expected, "{}", photo.relative_path);
    }

    // Releasing stops skimming; the inspection dwell counts from the release.
    let released_at = Instant::now();
    render(&mut app, vec![key(Key::ArrowRight, false, false)]);
    let stopped = index(&app);
    assert!(!app.skimming);
    assert!(app.skimmer.held_direction().is_none());
    assert!(app.presented_since >= released_at);
    render(&mut app, Vec::new());
    assert_eq!(index(&app), stopped);

    // Skim faster changes only this session's interval.
    render(&mut app, vec![key(Key::F, true, false)]);
    assert_eq!(app.skim_interval_ms, 75);
    assert_eq!(app.settings.navigation.skim_interval_ms, 100);

    app.clear_viewer();
    let stopping = Instant::now();
    while app
        .stopping_workers
        .iter()
        .any(|worker| !worker.is_stopped())
    {
        assert!(stopping.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sliding_window_prefetches_neighbours_across_pages_and_presents_them_at_once() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pixels = vec![96_u8; 4 * 2 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let root = std::env::temp_dir().join(format!(
        "turbocull-sliding-window-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    for index in 0..131 {
        let time = format!("2026:09:29 12:{:02}:{:02}\0", index / 60, index % 60);
        let bytes = sony_arw_preview_at(time.as_bytes().try_into().unwrap(), &jpeg);
        fs::write(folder.join(format!("{index:03}.ARW")), bytes).unwrap();
    }
    let before: Vec<Vec<u8>> = (0..131)
        .map(|index| fs::read(folder.join(format!("{index:03}.ARW"))).unwrap())
        .collect();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = eframe::egui::Context::default();
    let settings = turbocull_core::settings::Settings {
        neighbor_previews: 3,
        ..Default::default()
    };
    let mut app = DesktopApp::new(settings);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let wait_until = |app: &mut DesktopApp, what: &str, done: &dyn Fn(&DesktopApp) -> bool| {
        let start = std::time::Instant::now();
        while !done(app) {
            app.check_previews(&context);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what} timed out"
            );
            std::thread::yield_now();
        }
    };
    let slot = |app: &DesktopApp, index: usize| -> &'static str {
        let photo = app
            .neighbours_before
            .iter()
            .chain(&app.photo_page)
            .chain(&app.neighbours_after)
            .find(|photo| photo.relative_path == format!("{index:03}.ARW"));
        match photo.and_then(|photo| app.nearby.state(&preview_key(photo))) {
            None => "none",
            Some(SlotState::Ready(_)) => "ready",
            Some(SlotState::Failed(_)) => "failed",
            Some(SlotState::OverBudget) => "over",
            Some(_) => "waiting",
        }
    };

    // At the first photo the clipped window is the current photo plus three next.
    wait_until(&mut app, "first window", &|app| {
        app.nearby.counts().ready == 4
    });
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        "000.ARW"
    );
    assert_eq!(
        (0..5).map(|index| slot(&app, index)).collect::<Vec<_>>(),
        ["ready", "ready", "ready", "ready", "none"]
    );
    app.move_photo(true);
    let shown = app
        .presented_photo
        .as_ref()
        .expect("cached neighbour shown at once");
    assert_eq!(shown.photo.relative_path, "001.ARW");
    app.edit_presented(PhotoDecision::Rating(4));
    assert_eq!(app.photo_page[1].rating, 4);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);

    // A page edge: neighbours come from the adjacent page, and the next page's first
    // photo is shown from the window without a new visible decode.
    app.select_photo(app.photo_page[127].clone());
    assert!(app.neighbours_after.len() >= 3);
    assert_eq!(slot(&app, 1), "none", "left the window and was evicted");
    wait_until(&mut app, "page-edge window", &|app| {
        app.nearby.counts().ready == 7
    });
    app.move_photo(true);
    assert_eq!(app.photo_page.len(), 3);
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        "128.ARW"
    );
    assert!(app.neighbours_before.len() >= 3);
    assert_eq!(slot(&app, 127), "ready");
    assert_eq!(slot(&app, 124), "none");

    // A cached image of a file that changed since prefetch never receives the edit.
    app.select_photo(app.photo_page[1].clone());
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        "129.ARW"
    );
    fs::write(
        folder.join("129.ARW"),
        [before[129].as_slice(), b"x"].concat(),
    )
    .unwrap();
    app.edit_presented(PhotoDecision::Rating(5));
    assert!(app.presented_photo.is_none());
    assert!(
        app.image_error
            .as_deref()
            .unwrap()
            .contains("Decision not saved")
    );
    fs::write(folder.join("129.ARW"), &before[129]).unwrap();

    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    let start = std::time::Instant::now();
    while !worker.is_stopped() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "worker shutdown timed out"
        );
        std::thread::yield_now();
    }
    drop(worker);
    drop(app);
    for (index, bytes) in before.iter().enumerate() {
        assert_eq!(
            &fs::read(folder.join(format!("{index:03}.ARW"))).unwrap(),
            bytes
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_small_preview_budget_keeps_the_nearest_slots() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let pixels = vec![96_u8; 4 * 2 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-budget-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    for index in 0..6 {
        let time = format!("2026:09:29 12:00:{index:02}\0");
        let bytes = sony_arw_preview_at(time.as_bytes().try_into().unwrap(), &jpeg);
        fs::write(folder.join(format!("{index}.ARW")), bytes).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut settings = turbocull_core::settings::Settings::default();
    // Two 4 x 2 RGBA previews (32 bytes each) fit.
    settings.profiled.preview_cache_bytes = Some(64);
    let mut app = DesktopApp::new(settings);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let start = std::time::Instant::now();
    loop {
        app.check_previews(&context);
        let counts = app.nearby.counts();
        if counts.ready + counts.over_budget + counts.failed == 6 {
            assert_eq!((counts.ready, counts.over_budget, counts.failed), (2, 4, 0));
            assert_eq!(counts.bytes, 64);
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "budget window timed out"
        );
        std::thread::yield_now();
    }
    let current = app.selected_photo.clone().unwrap();
    assert!(app.nearby.ready(&preview_key(&current)).is_some());
    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    let start = std::time::Instant::now();
    while !worker.is_stopped() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "worker shutdown timed out"
        );
        std::thread::yield_now();
    }
    drop(worker);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
