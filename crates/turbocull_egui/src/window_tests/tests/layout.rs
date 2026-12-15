//! Panes, browser, detached preview and fullscreen.

use super::*;

#[test]
fn folder_browser_status_does_not_move_the_tree() {
    use super::paths::{debug_context, widgets};
    use eframe::egui;

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let render_tree = |app: &mut DesktopApp, width| {
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.set_max_width(width);
            app.folder_browser(ui);
        });
        output.textures_delta.clear();
        let [tree] = widgets(&context, "Finding drives...").try_into().unwrap();
        tree
    };

    let width = 300.0;
    let idle = render_tree(&mut app, width);
    let (_sender, receiver) = std::sync::mpsc::channel();
    app.pending_folder = Some(receiver);
    app.open_from_browser(PathBuf::from("photos"), &context);
    let message = "Another folder is still opening.";
    assert_eq!(render_tree(&mut app, width), idle);
    let [status] = widgets(&context, message).try_into().unwrap();
    assert!(status.bottom() < idle.top());

    app.browser.status = None;
    let narrow = 130.0;
    let idle = render_tree(&mut app, narrow);
    assert!(widgets(&context, message).is_empty());
    app.browser.status = Some(crate::app::switch::CONVERSION_READS_FOLDER.into());
    assert_eq!(render_tree(&mut app, narrow), idle);
}

#[test]
fn fullscreen_status_error_does_not_move_the_exit_control() {
    use super::paths::{debug_context, frame_with, widgets};
    use panes::FullscreenPanel;
    use turbocull_core::settings::layout::PanelMode;

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.layout.fullscreen = true;
    app.layout
        .set_panel(FullscreenPanel::Status, PanelMode::Pinned);
    let render_exit = |app: &mut DesktopApp| {
        for _ in 0..3 {
            frame_with(app, &context, Vec::new());
        }
        let [exit] = widgets(&context, "Exit Fullscreen").try_into().unwrap();
        exit
    };
    let idle = render_exit(&mut app);
    let error = "Cannot display this photo. ".repeat(50);
    app.image_error = Some(error.clone());
    assert_eq!(render_exit(&mut app), idle);
    assert!(!widgets(&context, &error).is_empty());
}

#[test]
fn panes_browser_detached_preview_and_fullscreen_keep_the_displayed_photo() {
    use commands::Command;
    use panes::{FullscreenPanel, Pane};
    use turbocull_core::layout::{DEFAULT_BROWSER_WIDTH, DEFAULT_PREVIEW_WIDTH, PANE_STEP};
    use turbocull_core::settings::layout::PanelMode;
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-panes-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let other = root.join("other");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&other).unwrap();
    let pixels = vec![90_u8; 48 * 24 * 3];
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
    let camera_jpeg = |time: &[u8; 20]| {
        let tiff = synthetic_arw_header_at(time);
        jpeg_with_exif(plain.clone(), &tiff)
    };
    let mut originals = Vec::new();
    for (name, time) in [
        ("a.jpg", b"2026:09:30 09:00:00\0"),
        ("b.jpg", b"2026:09:30 09:00:05\0"),
        ("c.jpg", b"2026:09:30 09:00:10\0"),
    ] {
        let jpeg = camera_jpeg(time);
        fs::write(folder.join(name), &jpeg).unwrap();
        originals.push((folder.join(name), jpeg));
    }
    let jpeg = camera_jpeg(b"2026:09:30 10:00:00\0");
    fs::write(other.join("z.jpg"), &jpeg).unwrap();
    originals.push((other.join("z.jpg"), jpeg));

    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    let screen = eframe::egui::Rect::from_min_size(
        eframe::egui::Pos2::ZERO,
        eframe::egui::vec2(1400.0, 900.0),
    );
    let mut render = |app: &mut DesktopApp, mut events: Vec<eframe::egui::Event>| {
        let modifiers = match events.first() {
            Some(eframe::egui::Event::Key { modifiers, .. }) => *modifiers,
            _ => Default::default(),
        };
        events.insert(0, eframe::egui::Event::ModifiersChanged(modifiers));
        let mut output = context.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        );
        output.textures_delta.clear();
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
    let rating = |app: &DesktopApp, name: &str| {
        let key = app
            .photo_page
            .iter()
            .find(|photo| photo.relative_path == name)
            .map(record_key)
            .unwrap();
        app.folder
            .as_ref()
            .unwrap()
            .selected_photo_states(&[key])
            .unwrap()[0]
            .rating
    };
    let displayed = |app: &DesktopApp| app.selected_photo.as_ref().unwrap().relative_path.clone();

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

    // The docked preview sits right of the grid, and the browser left of it.
    assert!(app.layout.browser_open && app.layout.preview_open);
    render(&mut app, Vec::new());
    let (viewport, _) = app.viewer_viewport.unwrap();
    // Pane sizes are text units; 13 points each at 100 % text.
    let unit = crate::appearance::em(&context);
    assert!(viewport[0] < DEFAULT_PREVIEW_WIDTH * unit, "{viewport:?}");
    assert!((app.layout.width(Pane::Preview) - DEFAULT_PREVIEW_WIDTH * unit).abs() < 1.0);

    // Keyboard resizing changes only the named pane (and the grid between them).
    app.run_command(Command::ResizePane(Pane::Preview, 2), &context);
    render(&mut app, Vec::new());
    let preview = app.layout.width(Pane::Preview);
    assert!(
        (preview - (DEFAULT_PREVIEW_WIDTH + 2.0 * PANE_STEP) * unit).abs() < 1.0,
        "{preview}"
    );
    let command = eframe::egui::Modifiers::COMMAND;
    let key = |key, modifiers| eframe::egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    render(
        &mut app,
        vec![key(
            eframe::egui::Key::OpenBracket,
            command | eframe::egui::Modifiers::SHIFT,
        )],
    );
    render(&mut app, Vec::new());
    let browser = app.layout.width(Pane::Browser);
    assert!(
        (browser - (DEFAULT_BROWSER_WIDTH - PANE_STEP) * unit).abs() < 1.0,
        "{browser}"
    );
    assert!((app.layout.width(Pane::Preview) - preview).abs() < 1.0);

    // Hiding and showing the preview keeps its width, the displayed photo and the edit target.
    app.run_command(Command::TogglePreview, &context);
    render(&mut app, Vec::new());
    assert_eq!(displayed(&app), "a.jpg");
    app.run_command(Command::RateDisplayed(3), &context);
    assert_eq!(rating(&app, "a.jpg"), 3);
    app.run_command(Command::TogglePreview, &context);
    render(&mut app, Vec::new());
    render(&mut app, Vec::new());
    assert!((app.layout.width(Pane::Preview) - preview).abs() < 1.0);

    // A detached preview (embedded here: tests have no second native window) shows the same
    // photo; closing its window docks it again.
    app.run_command(Command::DetachPreview, &context);
    app.viewer_viewport = None;
    render(&mut app, Vec::new());
    assert!(app.layout.preview_detached);
    assert!(app.viewer_viewport.is_some());
    assert_eq!(
        app.command_state(Command::ResizePane(Pane::Preview, 1)),
        Err("The preview is in its own window")
    );
    app.run_command(Command::RateDisplayed(4), &context);
    assert_eq!(rating(&app, "a.jpg"), 4);
    app.run_command(Command::DetachPreview, &context);
    assert!(!app.layout.preview_detached && app.layout.preview_open);

    // Fullscreen gives the photo the whole window, with arrow navigation, the filmstrip
    // and panel modes; Esc leaves it without changing the displayed photo.
    app.run_command(Command::ToggleFullscreen, &context);
    render(&mut app, Vec::new());
    let (viewport, _) = app.viewer_viewport.unwrap();
    assert!(viewport[0] > 1300.0 && viewport[1] > 800.0, "{viewport:?}");
    let strip: Vec<String> = app
        .filmstrip_photos()
        .iter()
        .map(|photo| photo.relative_path.clone())
        .collect();
    assert_eq!(strip, ["a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(
        app.command_state(Command::ResizePane(Pane::Browser, 1)),
        Err("Leave fullscreen first")
    );
    // Fullscreen keeps only the stars and Keep visible: no file name, and every panel,
    // the file-job strip and the histogram float over the photo only while revealed.
    assert_eq!(app.displayed_marks(), Some((4, false)));
    app.run_command(Command::ToggleKeep, &context);
    assert_eq!(app.displayed_marks(), Some((4, true)));
    app.layout.hide_delay = Duration::ZERO;
    app.convert_message = Some("Converted 3 photos".into());
    for panel in FullscreenPanel::ALL {
        assert_eq!(app.layout.panel(panel), PanelMode::AutoHide);
    }
    let pointer =
        |x: f32, y: f32| vec![eframe::egui::Event::PointerMoved(eframe::egui::pos2(x, y))];
    for _ in 0..2 {
        render(&mut app, pointer(700.0, 450.0));
    }
    assert_eq!(app.layout.shown, [false; 4]);
    assert!(!app.layout.jobs_visible);
    assert_eq!(app.viewer_viewport.unwrap().0, viewport);
    render(&mut app, pointer(700.0, 895.0));
    assert_eq!(app.layout.shown, [false, false, true, false]);
    assert!(app.layout.jobs_visible);
    assert_eq!(app.viewer_viewport.unwrap().0, viewport);
    render(&mut app, pointer(1395.0, 5.0));
    assert!(app.layout.shown[0] && app.layout.shown[1]);
    assert_eq!(app.viewer_viewport.unwrap().0, viewport);
    app.run_command(Command::ToggleHistogram, &context);
    // The histogram stays shown in fullscreen while it is on (owner decision 2026-10-14).
    for _ in 0..2 {
        render(&mut app, pointer(700.0, 450.0));
    }
    assert!(app.histogram_wanted() && app.analysis.histogram_on);
    app.run_command(Command::ToggleHistogram, &context);
    assert!(!app.histogram_wanted());
    app.run_command(
        Command::SetPanel(FullscreenPanel::Status, PanelMode::Hidden),
        &context,
    );
    render(&mut app, pointer(700.0, 895.0));
    assert!(!app.layout.shown[FullscreenPanel::Status as usize]);
    assert!(app.layout.jobs_visible);
    app.convert_message = None;

    // The info bar appears from the left edge; pinned it stays, still floating over the
    // photo; it can be dragged by its title and put back with Reset Panel Positions.
    let info = FullscreenPanel::InfoBar;
    render(&mut app, pointer(5.0, 450.0));
    assert!(app.layout.shown[info.index()]);
    app.layout.toggle_pin(info);
    assert_eq!(app.layout.panel(info), PanelMode::Pinned);
    for _ in 0..2 {
        render(&mut app, pointer(700.0, 450.0));
    }
    assert!(app.layout.shown[info.index()]);
    assert_eq!(app.viewer_viewport.unwrap().0, viewport);
    let area = |app: &DesktopApp| {
        context
            .memory(|memory| memory.area_rect(app.layout.panel_area_id(info)))
            .unwrap()
    };
    let before = area(&app);
    assert!(before.min.x < 1.0 && before.min.y < 1.0, "{before:?}");
    let grab = before.min + eframe::egui::vec2(16.0, 12.0);
    let button = |pos, pressed| eframe::egui::Event::PointerButton {
        pos,
        button: eframe::egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let target = grab + eframe::egui::vec2(300.0, 200.0);
    render(
        &mut app,
        vec![eframe::egui::Event::PointerMoved(grab), button(grab, true)],
    );
    for step in 1..=4 {
        let at = grab + (target - grab) * (step as f32 / 4.0);
        render(&mut app, vec![eframe::egui::Event::PointerMoved(at)]);
    }
    render(&mut app, vec![button(target, false)]);
    render(&mut app, pointer(700.0, 450.0));
    let moved = area(&app);
    assert!(
        (moved.min.x - before.min.x - 300.0).abs() < 2.0
            && (moved.min.y - before.min.y - 200.0).abs() < 2.0,
        "{before:?} -> {moved:?}"
    );
    assert_eq!(app.layout.panel(info), PanelMode::Pinned);
    assert_eq!(displayed(&app), "a.jpg");
    app.run_command(Command::ResetPanelPositions, &context);
    render(&mut app, pointer(700.0, 450.0));
    let home = area(&app);
    assert!(home.min.x < 1.0 && home.min.y < 1.0, "{home:?}");
    app.layout.toggle_pin(info);
    assert_eq!(app.layout.panel(info), PanelMode::AutoHide);
    for _ in 0..2 {
        render(&mut app, pointer(700.0, 450.0));
    }
    assert!(!app.layout.shown[info.index()]);
    app.run_command(Command::ToggleKeep, &context);
    render(
        &mut app,
        vec![key(eframe::egui::Key::ArrowRight, Default::default())],
    );
    wait_presented(&mut app);
    assert_eq!(displayed(&app), "b.jpg");
    render(
        &mut app,
        vec![key(eframe::egui::Key::Num5, Default::default())],
    );
    assert_eq!(rating(&app, "b.jpg"), 5);
    render(
        &mut app,
        vec![key(eframe::egui::Key::Escape, Default::default())],
    );
    assert!(!app.layout.fullscreen);
    assert_eq!(displayed(&app), "b.jpg");

    // The tree lists subfolders, keeps an unreadable folder as its own error, and opens
    // another folder only through the close-then-open flow.
    app.browser.expand(&root);
    app.browser.expand(&root.join("missing"));
    let start = std::time::Instant::now();
    while app.browser.is_listing() {
        render(&mut app, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "listing timed out"
        );
    }
    let listed: Vec<PathBuf> = app
        .browser
        .listing(&root)
        .unwrap()
        .as_ref()
        .unwrap()
        .folders
        .clone();
    let canonical = |path: &std::path::Path| path.canonicalize().unwrap();
    assert!(listed.contains(&folder) && listed.contains(&other));
    assert!(
        app.browser
            .listing(&root.join("missing"))
            .unwrap()
            .as_ref()
            .is_err_and(|error| error.contains("missing"))
    );

    app.open_from_browser(folder.clone(), &context);
    assert_eq!(
        app.browser.status.as_deref(),
        Some("This folder is already open.")
    );
    app.open_from_browser(other.clone(), &context);
    assert!(app.folder.is_none());
    let start = std::time::Instant::now();
    while app
        .selected_photo
        .as_ref()
        .is_none_or(|photo| photo.relative_path != "z.jpg")
    {
        render(&mut app, Vec::new());
        assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "browser open timed out"
        );
        std::thread::yield_now();
    }
    assert_eq!(app.folder.as_ref().unwrap().folder(), canonical(&other));
    assert!(app.open_after_close.is_none());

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
fn fullscreen_hides_an_idle_pointer_after_the_set_time_and_any_pointer_input_shows_it() {
    use eframe::egui::{CursorIcon, Event, Pos2, RawInput, Rect, vec2};
    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    assert_eq!(app.settings.viewer.hide_pointer_secs, 3, "owner default");
    let mut run = |app: &mut DesktopApp, time: f64, events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        output.textures_delta.clear();
        output.platform_output.cursor_icon == CursorIcon::None
    };
    let moved = || vec![Event::PointerMoved(Pos2::new(700.0, 450.0))];
    let wheel = || {
        vec![Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            modifiers: eframe::egui::Modifiers::NONE,
            phase: eframe::egui::TouchPhase::Move,
        }]
    };

    assert!(!run(&mut app, 0.0, moved()));
    assert!(
        !run(&mut app, 30.0, Vec::new()),
        "never hidden outside fullscreen"
    );

    app.layout.fullscreen = true;
    assert!(
        !run(&mut app, 40.0, Vec::new()),
        "the idle time starts in fullscreen"
    );
    assert!(!run(&mut app, 42.9, Vec::new()));
    assert!(run(&mut app, 43.0, Vec::new()), "hidden after 3 s");
    assert!(run(&mut app, 50.0, Vec::new()), "stays hidden");
    assert!(!run(&mut app, 51.0, moved()), "a move shows it");
    assert!(!run(&mut app, 53.5, Vec::new()));
    assert!(run(&mut app, 54.0, Vec::new()));
    assert!(!run(&mut app, 55.0, wheel()), "a wheel turn shows it");
    assert!(run(&mut app, 58.0, Vec::new()));

    app.settings.viewer.hide_pointer_secs = 0;
    assert!(!run(&mut app, 100.0, Vec::new()), "0 never hides it");

    app.settings.viewer.hide_pointer_secs = 3;
    assert!(run(&mut app, 110.0, Vec::new()));
    app.layout.fullscreen = false;
    assert!(
        !run(&mut app, 111.0, Vec::new()),
        "leaving fullscreen shows it"
    );
}
