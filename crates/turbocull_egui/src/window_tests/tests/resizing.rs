//! Pane and dialog resizing by pointer drag.

use super::*;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect};

const SCREEN: [f32; 2] = [1400.0, 900.0];

fn frame_with(app: &mut DesktopApp, context: &eframe::egui::Context, events: Vec<Event>) {
    frame_sized(app, context, SCREEN, events);
}

fn frame_sized(
    app: &mut DesktopApp,
    context: &eframe::egui::Context,
    screen: [f32; 2],
    events: Vec<Event>,
) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                eframe::egui::vec2(screen[0], screen[1]),
            )),
            events,
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
}

/// Presses at `from`, moves to `to` in steps, releases and settles.
fn drag(app: &mut DesktopApp, context: &eframe::egui::Context, from: Pos2, to: Pos2) {
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_with(app, context, vec![Event::PointerMoved(from)]);
    frame_with(app, context, vec![button(from, true)]);
    for step in 1..=6 {
        let at = from + (to - from) * (step as f32 / 6.0);
        frame_with(app, context, vec![Event::PointerMoved(at)]);
    }
    frame_with(app, context, vec![button(to, false)]);
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
}

fn click(app: &mut DesktopApp, context: &eframe::egui::Context, pos: Pos2) {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_with(app, context, vec![Event::PointerMoved(pos), button(true)]);
    frame_with(app, context, vec![button(false)]);
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
}

/// Rects of the last frame's image widgets (grid tiles) left of `right`.
fn tiles(context: &eframe::egui::Context, right: f32) -> Vec<Rect> {
    context.viewport(|viewport| {
        [&viewport.this_pass.widgets, &viewport.prev_pass.widgets]
            .into_iter()
            .find(|widgets| widgets.layers().next().is_some())
            .map(|widgets| {
                widgets
                    .layers()
                    .flat_map(|(_, rects)| rects.iter())
                    .filter(|widget| {
                        widget.rect.max.x < right
                            && widgets
                                .info(widget.id)
                                .is_some_and(|info| info.typ == eframe::egui::WidgetType::Image)
                    })
                    .map(|widget| widget.rect)
                    .collect()
            })
            .unwrap_or_default()
    })
}

#[test]
fn a_dragged_preview_pane_width_survives_choosing_another_photo() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-resizing-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    for second in 0..3u8 {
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
    let context = eframe::egui::Context::default();
    // `Style::debug` exists only with debug assertions (not in a release test build).
    #[cfg(debug_assertions)]
    context.all_styles_mut(|style| style.debug.show_interactive_widgets = true);
    let mut app = DesktopApp::new(Default::default());
    // A narrow first frame (a window still opening) does not cost the panes their widths.
    frame_sized(&mut app, &context, [320.0, 240.0], Vec::new());
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let start = std::time::Instant::now();
    while !app.displayed_editable() {
        app.check_previews(&context);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview timed out"
        );
        std::thread::yield_now();
    }
    // Thumbnails load in the background; wait until the grid draws them.
    let start = std::time::Instant::now();
    loop {
        frame_with(&mut app, &context, Vec::new());
        let edge = SCREEN[0] - app.layout.width(crate::panes::Pane::Preview);
        if tiles(&context, edge).len() >= 3 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "tiles timed out");
        std::thread::yield_now();
    }

    let before = app.layout.width(crate::panes::Pane::Preview);
    assert_eq!(
        before,
        turbocull_core::layout::DEFAULT_PREVIEW_WIDTH * crate::appearance::em(&context)
    );
    let edge = SCREEN[0] - before;
    let y = SCREEN[1] / 2.0;
    drag(
        &mut app,
        &context,
        eframe::egui::pos2(edge, y),
        eframe::egui::pos2(edge - 120.0, y),
    );
    let widened = app.layout.width(crate::panes::Pane::Preview);
    assert!(
        (widened - (before + 120.0)).abs() < 3.0,
        "{before} -> {widened}"
    );

    let first = app.selected_photo.clone().unwrap().relative_path;
    let grid = tiles(&context, SCREEN[0] - widened);
    for tile in grid {
        click(&mut app, &context, tile.center());
        frame_with(&mut app, &context, Vec::new());
        let width = app.layout.width(crate::panes::Pane::Preview);
        assert!((width - widened).abs() < 1.0, "{widened} -> {width}");
    }
    assert_ne!(app.selected_photo.clone().unwrap().relative_path, first);

    let edge = SCREEN[0] - widened;
    drag(
        &mut app,
        &context,
        eframe::egui::pos2(edge, y),
        eframe::egui::pos2(edge + 300.0, y),
    );
    let narrowed = app.layout.width(crate::panes::Pane::Preview);
    assert!(narrowed < before - 100.0, "{widened} -> {narrowed}");
    let grid = tiles(&context, SCREEN[0] - narrowed);
    for tile in grid {
        click(&mut app, &context, tile.center());
        frame_with(&mut app, &context, Vec::new());
        let width = app.layout.width(crate::panes::Pane::Preview);
        assert!((width - narrowed).abs() < 1.0, "{narrowed} -> {width}");
    }

    // The help pane of the Convert and Tools windows widens and narrows with its splitter.
    for open in [
        (|app: &mut DesktopApp| app.convert_dialog = true) as fn(&mut DesktopApp),
        |app| app.tool_dialog = Some(crate::commands::Tool::Copy),
    ] {
        open(&mut app);
        for _ in 0..6 {
            frame_with(&mut app, &context, Vec::new());
        }
        let start = splitter(&context);
        drag(
            &mut app,
            &context,
            start.center(),
            start.center() - eframe::egui::vec2(100.0, 0.0),
        );
        let wider = splitter(&context);
        assert!(
            (start.center().x - wider.center().x - 100.0).abs() < 3.0,
            "{start:?} -> {wider:?}"
        );
        // The form keeps its minimum width however far the help is dragged.
        drag(
            &mut app,
            &context,
            wider.center(),
            wider.center() - eframe::egui::vec2(900.0, 0.0),
        );
        let widest = splitter(&context);
        assert!(widest.center().x > 300.0, "{widest:?}");
        drag(
            &mut app,
            &context,
            widest.center(),
            widest.center() + eframe::egui::vec2(100.0, 0.0),
        );
        // A form wider than its minimum widens the window, so the handle may move less.
        let back = splitter(&context);
        assert!(
            back.center().x - widest.center().x > 30.0,
            "{widest:?} -> {back:?}"
        );
        app.convert_dialog = false;
        app.tool_dialog = None;
        frame_with(&mut app, &context, Vec::new());
    }
    let _ = fs::remove_dir_all(&root);
}

fn splitter(context: &eframe::egui::Context) -> Rect {
    let found: Vec<Rect> = context.viewport(|viewport| {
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
                            == Some("Resize help pane")
                    })
                    .map(|widget| widget.rect)
                    .collect()
            })
            .unwrap_or_default()
    });
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}
