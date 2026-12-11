//! The virtualized thumbnail grid.

use super::*;

fn preview_result_fixture(name: &str) -> (std::path::PathBuf, FolderSession, Vec<ReviewablePhoto>) {
    let root = super::paths::scratch(name);
    let folder = root.join("photos");
    fs::create_dir(&folder).unwrap();
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &[96_u8; 4 * 2 * 3][..],
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    for index in 0..5 {
        let time = format!("2026:09:30 10:00:0{index}\0");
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
    let photos = owner
        .reviewable_root_photo_page(&PhotoView::default(), PageRequest::First)
        .unwrap()
        .photos;
    assert_eq!(photos.len(), 5);
    (root, owner, photos)
}

fn queue_preview_result(context: &eframe::egui::Context, request: impl FnOnce()) {
    for _ in 0..3 {
        context
            .run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
    }
    assert!(!context.has_requested_repaint());
    request();
    let start = Instant::now();
    while !context.has_requested_repaint() {
        assert!(start.elapsed() < Duration::from_secs(10), "missing result");
        std::thread::yield_now();
    }
}

#[test]
fn a_full_result_batch_requests_another_frame_for_queued_thumbnails() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, owner, photos) = preview_result_fixture("thumbnail-repaint");
    // Isolate worker wakes from the UI repaint under test. Each wake follows a send.
    let worker_context = eframe::egui::Context::default();
    let mut worker =
        PreviewWorker::spawn(owner.preview_reader().unwrap(), worker_context.clone()).unwrap();
    for photo in &photos {
        queue_preview_result(&worker_context, || {
            worker.request_thumbnails(std::slice::from_ref(photo), [120, 120]);
        });
    }

    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.photo_worker = Some(worker);
    let context = eframe::egui::Context::default();
    for _ in 0..3 {
        context
            .run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
    }
    let mut continued = false;
    context
        .run_ui(Default::default(), |ui| {
            assert!(!ui.ctx().has_requested_repaint());
            app.check_previews(ui.ctx());
            continued = ui.ctx().has_requested_repaint();
        })
        .textures_delta
        .clear();
    let first_batch = app.grid.cache.len();
    context
        .run_ui(Default::default(), |ui| app.check_previews(ui.ctx()))
        .textures_delta
        .clear();
    let all_results = app.grid.cache.len();
    drop(app);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(first_batch, 4);
    assert!(continued, "the queued fifth result needs another frame");
    assert_eq!(all_results, 5);
}

#[test]
fn one_nearby_result_per_pass_leaves_room_for_the_grid_and_selected_photo() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, owner, photos) = preview_result_fixture("nearby-repaint");
    let worker_context = eframe::egui::Context::default();
    let mut worker =
        PreviewWorker::spawn(owner.preview_reader().unwrap(), worker_context.clone()).unwrap();

    let selected = preview_key(&photos[0]);
    let first = preview_key(&photos[1]);
    let second = preview_key(&photos[2]);
    let tile = preview_key(&photos[3]);
    let mut app = DesktopApp::new(Default::default());
    app.nearby
        .retain(&selected, &[first.clone(), second.clone()]);
    for photo in &photos[1..3] {
        queue_preview_result(&worker_context, || {
            worker.request_nearby(std::slice::from_ref(photo));
        });
    }
    queue_preview_result(&worker_context, || {
        app.visible_generation = worker.request_visible(photos[0].clone());
    });
    queue_preview_result(&worker_context, || {
        worker.request_thumbnails(&photos[3..4], [120, 120]);
    });
    app.selected_photo = Some(photos[0].clone());
    app.folder = Some(owner);
    app.photo_worker = Some(worker);

    let context = eframe::egui::Context::default();
    for _ in 0..3 {
        context
            .run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
    }
    let mut continued = false;
    context
        .run_ui(Default::default(), |ui| {
            assert!(!ui.ctx().has_requested_repaint());
            app.check_previews(ui.ctx());
            continued = ui.ctx().has_requested_repaint();
        })
        .textures_delta
        .clear();
    let first_pass = (
        app.presented_photo
            .as_ref()
            .map(|photo| preview_key(&photo.photo)),
        app.nearby.ready(&first).is_some(),
        app.nearby.ready(&second).is_some(),
        app.grid.cache.contains(&tile),
    );
    context
        .run_ui(Default::default(), |ui| app.check_previews(ui.ctx()))
        .textures_delta
        .clear();
    let second_ready = app.nearby.ready(&second).is_some();
    drop(app);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(first_pass, (Some(selected), true, false, true));
    assert!(continued, "the deferred neighbour needs another frame");
    assert!(second_ready, "the deferred neighbour must not be dropped");
}

#[test]
fn the_grid_lists_the_whole_view_and_keeps_thumbnails_within_capacity() {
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
        "turbocull-grid-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    for index in 0..300 {
        let time = format!(
            "2026:09:30 1{}:{:02}:{:02}\0",
            index / 3600,
            (index / 60) % 60,
            index % 60
        );
        let bytes = sony_arw_preview_at(time.as_bytes().try_into().unwrap(), &jpeg);
        fs::write(folder.join(format!("{index:03}.ARW")), bytes).unwrap();
    }
    let before: Vec<Vec<u8>> = (0..300)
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
        neighbor_previews: 0,
        thumbnail_limit: 50,
        overscan_rows: 1,
        ..Default::default()
    };
    let mut app = DesktopApp::new(settings);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    // A 560 x 800 point monitor: the view size follows it, not the window.
    let raw = |width: f32| {
        let mut input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(width, 800.0),
            )),
            ..Default::default()
        };
        input
            .viewports
            .entry(eframe::egui::ViewportId::ROOT)
            .or_default()
            .monitor_size = Some(eframe::egui::vec2(560.0, 800.0));
        input
    };
    let render = |app: &mut DesktopApp| -> grid::GridActions {
        let mut actions = None;
        let mut output = context.run_ui(raw(560.0), |ui| actions = Some(app.photo_grid(ui)));
        output.textures_delta.clear();
        app.check_previews(&context);
        actions.unwrap()
    };
    // Thumbnails the cache may hold in the current phase; whole-folder loading without
    // the limit override raises it to the whole view.
    let cache_limit = std::cell::Cell::new(50);
    let wait_until = |app: &mut DesktopApp, what: &str, done: &dyn Fn(&DesktopApp) -> bool| {
        let start = Instant::now();
        while !done(app) {
            render(app);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                app.grid.cache.len() <= cache_limit.get(),
                "cache over its limit"
            );
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{what} timed out"
            );
            std::thread::yield_now();
        }
    };
    let names = |app: &DesktopApp| -> Vec<String> {
        app.grid
            .listed()
            .map(|photo| photo.relative_path.clone())
            .collect()
    };
    let all_listed_cached = |app: &DesktopApp| {
        app.grid.listed().next().is_some()
            && app
                .grid
                .listed()
                .all(|photo| app.grid.cache.contains(&preview_key(photo)))
    };

    // The whole view is counted; the current view and the next one are listed and loaded.
    render(&mut app);
    assert_eq!(app.grid.count(), Some(300));
    // At least the tiles drawn now, even when the monitor is unknown (headless).
    let view = app.grid.views()[0].len();
    assert!(view >= app.grid.view_size().unwrap());
    assert!((8..=25).contains(&view), "{view}");
    assert_eq!(app.grid.views(), [0..view, view..2 * view]);
    let listed = names(&app);
    assert_eq!(listed.len(), 2 * view);
    assert_eq!(listed[0], "000.ARW");
    wait_until(&mut app, "view thumbnails", &all_listed_cached);
    // Every thumbnail is counted with the embedded image it came from, so the settings
    // window can show what a tile size really pulls from these photos.
    let thumbnail_sources = app.preview_sources.total(SourceUse::Thumbnail);
    assert!(thumbnail_sources > 0);
    assert_eq!(
        app.preview_sources.most_common(SourceUse::Thumbnail),
        Some(((4, 2), thumbnail_sources)),
        "the only embedded image these files carry"
    );
    assert!(
        app.preview_sources
            .tile_hint(
                app.settings
                    .thumbnail_width
                    .max(app.settings.thumbnail_height) as u32,
            )
            .unwrap()
            .contains("4 x 2")
    );
    render(&mut app);
    assert!(
        app.grid.textures.len() < listed.len(),
        "textures only for drawn rows"
    );
    assert!(
        app.grid
            .textures
            .values()
            .all(|texture| texture.size() == [4, 2])
    );
    // Nothing else of the folder loads by default.
    for _ in 0..20 {
        render(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.grid.cache.len(), 2 * view);

    // A narrower window (a pane shown) keeps the loaded views: no new decodes.
    let narrow = |app: &mut DesktopApp| {
        let mut output = context.run_ui(raw(300.0), |ui| {
            app.photo_grid(ui);
        });
        output.textures_delta.clear();
    };
    narrow(&mut app);
    narrow(&mut app);
    assert_eq!(app.grid.views(), [0..view, view..2 * view]);
    assert_eq!(app.grid.cache.len(), 2 * view);
    render(&mut app);

    // Optional whole-folder loading fills the cache up to its limit, then stops.
    let mut settings = app.settings.clone();
    settings.navigation.load_all_thumbnails = true;
    app.apply_settings(settings);
    wait_until(&mut app, "whole-folder loading", &|app| {
        app.grid.cache.len() == 50
    });
    for _ in 0..20 {
        render(&mut app);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.grid.cache.len(), 50);
    assert!(app.grid.cache.bytes() <= 50 * 4 * 2 * 4);
    assert!(all_listed_cached(&app), "loaded views never evicted");
    let notice = |app: &mut DesktopApp| {
        render(app);
        app.grid.notice.clone().unwrap_or_default()
    };
    assert!(
        notice(&mut app).contains("Stopped at the 50 thumbnail limit"),
        "{:?}",
        app.grid.notice
    );

    // With the limits ignored for this folder the whole folder loads anyway, the saved
    // limits stay, and the progress is reported under the grid.
    let mut settings = app.settings.clone();
    settings.navigation.ignore_thumbnail_limits = true;
    app.apply_settings(settings);
    cache_limit.set(300);
    assert!(all_listed_cached(&app), "loaded views never evicted");
    wait_until(&mut app, "whole-folder loading past the limits", &|app| {
        app.grid.cache.len() == 300
    });
    assert!(
        notice(&mut app).contains("Every thumbnail of the 300 photos"),
        "{:?}",
        app.grid.notice
    );
    assert!(
        !app.grid.notice.as_deref().unwrap().contains("reserved"),
        "a healthy machine keeps loading: {:?}",
        app.grid.notice
    );
    let mut settings = app.settings.clone();
    settings.navigation.load_all_thumbnails = false;
    settings.navigation.ignore_thumbnail_limits = false;
    app.apply_settings(settings);

    // A tile far outside the navigation page is shown, the page moves to it, and the
    // grid scrolls to it; the views there evict older thumbnails instead of growing the
    // cache, the current view first when three views do not fit.
    let far = app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_range(&app.photo_view, 250, 1)
        .unwrap()
        .remove(0);
    assert_eq!(far.relative_path, "250.ARW");
    // The view is listed by now, so the jump resolves the page and its neighbours from
    // the listed index instead of querying the view three times (bugs.md finding 5).
    let before_jump = app.folder.as_ref().unwrap().page_queries();
    app.show_from_grid(far.clone());
    assert_eq!(
        app.folder.as_ref().unwrap().page_queries(),
        before_jump,
        "a jump inside a listed view does not query the view"
    );
    assert_eq!(app.photo_page[0].relative_path, "250.ARW");
    // The listed page runs to the end of the view. None of the neighbouring RAW rows should
    // get a preview slot when ordinary prefetch is off.
    assert_eq!(
        app.photo_page.len(),
        50,
        "page {:?}",
        app.photo_page
            .iter()
            .map(|photo| photo.relative_path.as_str())
            .collect::<Vec<_>>()
    );
    assert!(!app.photo_page_has_next && app.photo_page_has_previous);
    assert!(
        app.neighbours_before
            .iter()
            .chain(&app.neighbours_after)
            .all(|photo| { app.nearby.state(&preview_key(photo)).is_none() })
    );
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "250.ARW"
    );
    render(&mut app);
    render(&mut app);
    assert!(
        names(&app).contains(&"250.ARW".to_owned()),
        "{:?}",
        names(&app)
    );
    let current = app.grid.views()[0].clone();
    assert!(current.contains(&250) || current.end == 300, "{current:?}");
    let current_cached = |app: &DesktopApp| {
        let current = app.grid.views()[0].clone();
        app.folder
            .as_ref()
            .unwrap()
            .reviewable_root_photo_range(&app.photo_view, current.start, current.len())
            .unwrap()
            .iter()
            .all(|photo| app.grid.cache.contains(&preview_key(photo)))
    };
    wait_until(&mut app, "current view after the jump", &current_cached);
    assert!(app.grid.cache.len() <= 50);
    wait_until(&mut app, "displayed photo", &|app| {
        app.presented_photo.is_some()
    });
    app.edit_presented(PhotoDecision::Rating(3));
    let rating = |app: &DesktopApp| {
        app.grid
            .listed()
            .find(|photo| photo.relative_path == "250.ARW")
            .map(|photo| photo.rating)
    };
    assert_eq!(rating(&app), Some(3));
    render(&mut app);
    assert_eq!(rating(&app), Some(3));

    // A thumbnail derived from a viewer image is kept for a listed photo without a
    // decode of its own; an unlisted or larger image is ignored.
    let listed_photo = app
        .grid
        .listed()
        .find(|photo| !app.grid.cache.contains(&preview_key(photo)))
        .cloned();
    if let Some(photo) = listed_photo {
        let image = |width, height| turbocull_egui::preview_decode::DecodedPreview {
            pixels: vec![128; width * height * 4].into(),
            width,
            height,
            source_width: width,
            source_height: height,
            rotated: false,
            caveats: Default::default(),
        };
        app.accept_derived_thumbnail(&photo, image(200, 100), None);
        assert!(
            !app.grid.cache.contains(&preview_key(&photo)),
            "larger than a tile"
        );
        // Full cache: a derived thumbnail never evicts.
        let full = app.grid.cache.len() == 50;
        app.accept_derived_thumbnail(&photo, image(120, 60), None);
        assert_eq!(app.grid.cache.contains(&preview_key(&photo)), !full);
    }

    // Arrow navigation keeps the grid on the displayed photo.
    for _ in 0..30 {
        app.move_photo(true);
    }
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "280.ARW"
    );
    render(&mut app);
    assert!(names(&app).contains(&"280.ARW".to_owned()));

    // A filter change recounts; the thumbnails already decoded stay cached.
    let kept = app.grid.cache.len();
    let mut view = app.photo_view;
    view.filter.rating = Some(RatingRange::exactly(3).unwrap());
    app.apply_view(view);
    render(&mut app);
    assert_eq!(app.grid.count(), Some(1));
    assert_eq!(names(&app), ["250.ARW"]);
    assert_eq!(app.grid.cache.len(), kept);

    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    let start = Instant::now();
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
