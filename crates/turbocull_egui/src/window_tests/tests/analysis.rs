//! Focus peaking, the histogram and analysis-lane retries.

use super::*;

#[test]
fn peaking_and_histogram_follow_the_displayed_photo_and_never_block_culling() {
    use commands::Command;
    use eframe::egui::{Event, Key, Modifiers};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-analysis-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let mut originals = Vec::new();
    for (name, grey, time) in [
        ("a.jpg", 60_u8, b"2026:09:30 09:00:00\0"),
        ("b.jpg", 200_u8, b"2026:09:30 09:00:05\0"),
    ] {
        let pixels = vec![grey; 48 * 24 * 3];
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
        let tiff = synthetic_arw_header_at(time);
        let jpeg = jpeg_with_exif(plain, &tiff);
        fs::write(folder.join(name), &jpeg).unwrap();
        originals.push((folder.join(name), jpeg));
    }

    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    // A real GPU renderer when this machine has one; frames upload their textures to it.
    let block_on = |future: std::pin::Pin<&mut dyn std::future::Future<Output = _>>| {
        let mut future = future;
        let mut poll = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut poll) {
                break output;
            }
            std::thread::yield_now();
        }
    };
    let instance =
        eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor::new_without_display_handle());
    let gpu = block_on(std::pin::pin!(eframe::egui_wgpu::RenderState::create(
        &Default::default(),
        &instance,
        None,
        Default::default(),
    )))
    .inspect_err(|error| eprintln!("SKIPPED GPU window path: {error}"))
    .ok();
    let mut render = |app: &mut DesktopApp, events: Vec<Event>| {
        let modifiers = match events.first() {
            Some(Event::Key { modifiers, .. }) => *modifiers,
            _ => Modifiers::default(),
        };
        let mut all = vec![Event::ModifiersChanged(modifiers)];
        all.extend(events);
        let mut output = context.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(1400.0, 900.0),
                )),
                events: all,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        );
        if let Some(state) = &gpu {
            let mut renderer = state.renderer.write();
            for (id, deltas) in &output.textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&state.device, &state.queue, *id, delta);
                }
            }
            for id in &output.textures_delta.free {
                renderer.free_texture(id);
            }
        }
        output.textures_delta.clear();
    };
    let key = |key, pressed, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let wait_presented = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while !app.displayed_editable() {
            app.check_previews(&context);
            assert!(app.image_error.is_none(), "{:?}", app.image_error);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview timed out"
            );
            std::thread::yield_now();
        }
    };
    let peak_bin = |app: &DesktopApp| {
        let shown = app.presented_photo.as_ref().unwrap();
        let histogram = shown
            .histogram
            .as_ref()
            .expect("histogram with the preview");
        let size = shown.texture.size();
        assert_eq!(histogram.total(), (size[0] * size[1]) as u64);
        (0..256).max_by_key(|&bin| histogram.bins()[bin]).unwrap()
    };
    // Analysis answers on its own lane, after the photo is already displayed, so the
    // histogram is waited for separately from the photo (design Section 5.4).
    let wait_histogram = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app
            .presented_photo
            .as_ref()
            .is_none_or(|shown| shown.histogram.is_none())
        {
            app.check_previews(&context);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "analysis timed out"
            );
            std::thread::yield_now();
        }
    };

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.folder = Some(owner);
    app.refresh_photos(&context);
    wait_presented(&mut app);
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");
    let texture = app.displayed_texture().unwrap().0;

    // While the overlay is off nothing is analysed at all (owner decision 2026-10-04): the
    // pass is measured at 5.5 ms per viewer-sized decode and nobody is looking at it.
    assert!(!app.analysis.histogram_on);
    assert!(app.presented_photo.as_ref().unwrap().histogram.is_none());
    assert_eq!(app.analysis_lane.as_ref().unwrap().decoded(), 0);
    assert!(app.pending_analysis.is_empty());

    // Switching it on analyses the displayed photo's own pixels, with no second decode.
    app.run_command(Command::ToggleHistogram, &context);
    assert!(app.analysis.histogram_on);
    wait_histogram(&mut app);
    assert!(peak_bin(&app).abs_diff(60) <= 2, "{}", peak_bin(&app));
    assert_eq!(app.displayed_texture().unwrap().0, texture);
    assert!(app.analysis_lane.as_ref().unwrap().decoded() >= 1);

    // H and Shift+Space toggle; without the GPU renderer peaking says so and does nothing else.
    render(&mut app, vec![key(Key::H, true, Modifiers::default())]);
    assert!(!app.analysis.histogram_on);
    render(&mut app, vec![key(Key::H, false, Modifiers::default())]);
    render(&mut app, vec![key(Key::H, true, Modifiers::default())]);
    assert!(app.analysis.histogram_on);
    render(&mut app, vec![key(Key::H, false, Modifiers::default())]);
    render(&mut app, vec![key(Key::Space, true, Modifiers::SHIFT)]);
    render(&mut app, vec![key(Key::Space, false, Modifiers::SHIFT)]);
    assert!(app.analysis.peaking_on && !app.analysis.peaking_held);
    assert!(
        app.peaking_status(texture)
            .is_some_and(|status| status.contains("GPU renderer"))
    );
    render(&mut app, vec![key(Key::Num3, true, Modifiers::default())]);
    assert_eq!(app.selected_photo.as_ref().unwrap().rating, 3);

    // Holding Space shows peaking only while held; the toggle is unchanged.
    app.run_command(Command::TogglePeaking, &context);
    assert!(!app.analysis.peaking_on);
    assert_eq!(app.peaking_status(texture), None);
    render(&mut app, vec![key(Key::Space, true, Modifiers::default())]);
    assert!(app.analysis.peaking_held && app.analysis.peaking_shown());
    render(&mut app, vec![key(Key::Space, false, Modifiers::default())]);
    assert!(!app.analysis.peaking_held && !app.analysis.peaking_on);

    // Moving on shows the next photo's histogram, never the previous one's.
    render(
        &mut app,
        vec![key(Key::ArrowRight, true, Modifiers::default())],
    );
    render(
        &mut app,
        vec![key(Key::ArrowRight, false, Modifiers::default())],
    );
    wait_presented(&mut app);
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "b.jpg");
    wait_histogram(&mut app);
    assert!(peak_bin(&app).abs_diff(200) <= 2, "{}", peak_bin(&app));
    assert_ne!(app.displayed_texture().unwrap().0, texture);
    app.run_command(Command::ToggleHistogram, &context);
    assert!(!app.analysis.histogram_on);
    assert_eq!(app.command_state(Command::TogglePeaking), Ok(()));

    // A photo shown from the preview cache keeps no pixels; switching the histogram on decodes
    // it once more, so its histogram still appears (owner report 2026-10-14).
    app.histograms.clear();
    if let Some(shown) = app.presented_photo.as_mut() {
        shown.pixels = None;
        shown.histogram = None;
    }
    app.run_command(Command::ToggleHistogram, &context);
    app.retry_analysis();
    assert!(app.histogram_redecode.is_some());
    wait_histogram(&mut app);
    assert!(peak_bin(&app).abs_diff(200) <= 2, "{}", peak_bin(&app));
    app.run_command(Command::ToggleHistogram, &context);

    // With a real GPU renderer, the settled displayed image gets an overlay of its own, and
    // moving on releases it until the next image settles.
    if let Some(state) = gpu.clone() {
        app.analysis.peaking_on = true;
        render(&mut app, Vec::new());
        let texture = app.displayed_texture().unwrap().0;
        let settled = Instant::now() + Duration::from_secs(5);
        assert_eq!(app.prepare_analysis(&context, Some(&state), settled), None);
        assert_eq!(app.peaking_status(texture), None, "overlay ready");
        app.move_photo(false);
        wait_presented(&mut app);
        render(&mut app, Vec::new());
        let now = Instant::now();
        assert!(app.prepare_analysis(&context, Some(&state), now).is_some());
        let other = app.displayed_texture().unwrap().0;
        assert_ne!(other, texture);
        assert!(
            app.peaking_status(other)
                .is_some_and(|status| status.contains("settle"))
        );
        app.prepare_analysis(&context, Some(&state), now + Duration::from_secs(5));
        assert_eq!(app.peaking_status(other), None);
        assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, "a.jpg");
    }

    for (path, bytes) in &originals {
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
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
fn an_image_the_analysis_lane_could_not_take_is_asked_for_again() {
    use turbocull_egui::analysis_lane::AnalysisRequest;
    let context = eframe::egui::Context::default();
    let request = |name: &str, priority| {
        AnalysisRequest::new(
            AnalysisKey::new(name, b"v1"),
            priority,
            std::sync::Arc::from([9u8, 9, 9, 255].repeat(16)),
        )
    };
    let mut app = DesktopApp::new(Default::default());
    app.analysis_lane = Some(AnalysisLane::spawn(context.clone()).unwrap());
    app.analysis.histogram_on = true;
    // Paused, so the queue fills deterministically instead of draining behind the worker.
    app.analysis_lane
        .as_ref()
        .unwrap()
        .pause_until(Instant::now() + Duration::from_secs(60));
    for index in 0..12 {
        app.post_analysis(request(
            &format!("{index}.ARW"),
            AnalysisPriority::Neighbour,
        ));
    }
    // The lane holds eight; the four it refused are remembered rather than lost, and the
    // bound keeps a burst of skipped neighbours from holding viewer-sized buffers.
    assert_eq!(app.analysis_lane.as_ref().unwrap().queued(), 8);
    assert_eq!(app.pending_analysis.len(), 4);
    assert!(
        app.pending_analysis
            .iter()
            .any(|pending| pending.request.key.relative_path == "11.ARW")
    );
    assert_eq!(app.analysis_lane.as_ref().unwrap().decoded(), 0);

    // Switching the overlay off drops the lane's queued work too, not only the window's.
    app.analysis.histogram_on = false;
    app.check_analysis();
    assert!(app.pending_analysis.is_empty());
    assert_eq!(app.analysis_lane.as_ref().unwrap().queued(), 0);
    app.analysis.histogram_on = true;

    // A stopped lane keeps nothing: its images go with it, and nothing is presented as
    // analysed.
    app.analysis_lane.as_mut().unwrap().stop();
    app.check_analysis();
    assert!(app.pending_analysis.is_empty());
    assert!(app.histograms.is_empty());

    // With the overlay off, nothing is asked for at all.
    let mut app = DesktopApp::new(Default::default());
    app.analysis_lane = Some(AnalysisLane::spawn(context.clone()).unwrap());
    app.pending_analysis.push_back(PendingAnalysis {
        request: request("off.ARW", AnalysisPriority::Neighbour),
        attempts: 0,
    });
    app.check_analysis();
    assert!(app.pending_analysis.is_empty());
    assert_eq!(app.analysis_lane.as_ref().unwrap().decoded(), 0);

    // With it on, an image that was skipped is asked for again as soon as the lane drains.
    app.analysis.histogram_on = true;
    app.pending_analysis.push_back(PendingAnalysis {
        request: request("later.ARW", AnalysisPriority::Neighbour),
        attempts: 0,
    });
    let start = std::time::Instant::now();
    while !app
        .histograms
        .contains_key(&AnalysisKey::new("later.ARW", b"v1"))
    {
        app.check_analysis();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the skipped image was never asked for again"
        );
        std::thread::yield_now();
    }
    assert!(app.pending_analysis.is_empty());

    // An image asked as often as it is allowed keeps no histogram rather than queueing
    // behind the user's navigation for ever.
    app.pending_analysis.push_back(PendingAnalysis {
        request: request("busy.ARW", AnalysisPriority::Neighbour),
        attempts: ANALYSIS_ATTEMPTS,
    });
    app.check_analysis();
    assert!(app.pending_analysis.is_empty());
    assert!(
        !app.histograms
            .contains_key(&AnalysisKey::new("busy.ARW", b"v1"))
    );
}
