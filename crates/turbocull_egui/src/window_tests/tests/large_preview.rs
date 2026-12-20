//! The large-preview prompt (design Section 5.5, option 1).

use super::*;
use turbocull_core::settings::viewer::LargePreviewMode;

fn gradient_jpeg(width: usize, height: usize) -> Vec<u8> {
    let pixels: Vec<u8> = (0..width * height * 3)
        .map(|index| (index % 251) as u8)
        .collect();
    turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap()
}

/// [`sony_arw_preview_at`] with a second embedded image in a linked IFD: `medium` follows
/// the IFDs and `full` follows `medium`.
fn sony_arw_two_previews_at(capture_time: &[u8; 20], medium: &[u8], full: &[u8]) -> Vec<u8> {
    let medium_at = 178_u32;
    let full_at = medium_at + medium.len() as u32;
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(6u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x010fu16, 2u16, 5u32, 86u32.to_le_bytes()),
        (0x0110, 2, 7, 91u32.to_le_bytes()),
        (0x8769, 4, 1, 98u32.to_le_bytes()),
        (0x0201, 4, 1, medium_at.to_le_bytes()),
        (0x0202, 4, 1, (medium.len() as u32).to_le_bytes()),
        (0x0112, 3, 1, 1u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(148u32.to_le_bytes());
    bytes.extend(b"SONY\0ILCE-1\0");
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(0x9003u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(128u32.to_le_bytes());
    bytes.extend(0xa001u16.to_le_bytes());
    bytes.extend(3u16.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(capture_time);
    assert_eq!(bytes.len(), 148);
    bytes.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, full_at), (0x0202, full.len() as u32)] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0u32.to_le_bytes());
    assert_eq!(bytes.len() as u32, medium_at);
    bytes.extend(medium);
    bytes.extend(full);
    bytes
}

/// A window over one photo with a 400 x 200 medium and a 3200 x 1600 full preview, with
/// `mode` as the saved setting and its settings file at `settings_path`.
fn open_window(
    mode: LargePreviewMode,
    settings_path: PathBuf,
    context: &eframe::egui::Context,
) -> DesktopApp {
    open_window_with_neighbours(mode, settings_path, context, 0)
}

fn open_window_with_neighbours(
    mode: LargePreviewMode,
    settings_path: PathBuf,
    context: &eframe::egui::Context,
    neighbours: usize,
) -> DesktopApp {
    open_window_with_files(mode, settings_path, context, neighbours, false)
}

fn open_window_with_files(
    mode: LargePreviewMode,
    settings_path: PathBuf,
    context: &eframe::egui::Context,
    neighbours: usize,
    raw_neighbour: bool,
) -> DesktopApp {
    let root = std::env::temp_dir().join(format!(
        "turbocull-large-preview-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("a.ARW"),
        sony_arw_two_previews_at(
            b"2026:10:13 09:00:00\0",
            &gradient_jpeg(400, 200),
            &gradient_jpeg(3200, 1600),
        ),
    )
    .unwrap();
    if raw_neighbour {
        fs::write(
            folder.join("b.ARW"),
            sony_arw_two_previews_at(
                b"2026:10:13 09:00:01\0",
                &gradient_jpeg(400, 200),
                &gradient_jpeg(1600, 800),
            ),
        )
        .unwrap();
    }
    if neighbours > 0 {
        let jpeg = gradient_jpeg(800, 400);
        for letter in (b'b'..).take(neighbours) {
            fs::write(folder.join(format!("{}.jpg", char::from(letter))), &jpeg).unwrap();
        }
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    if neighbours > 0 {
        owner
            .discover_root_photos(&CancellationToken::default(), None, |_| {}, |_| {})
            .unwrap();
    } else {
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
    }
    let mut settings = turbocull_core::settings::Settings::default();
    settings.viewer.large_preview_mode = mode;
    let mut app = DesktopApp::new(settings);
    app.settings_path = Some(settings_path);
    app.folder = Some(owner);
    // A 1000 px fit is more than 25 % beyond the 400 px medium preview.
    app.viewer_viewport = Some(([1000.0, 500.0], 1.0));
    app.refresh_photos(context);
    wait_for_preview(&mut app, context);
    app
}

#[test]
fn skim_preview_and_derived_thumbnail_arrive_as_separate_results() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    let mut app = open_window(LargePreviewMode::MediumOnly, PathBuf::new(), &context);
    let photo = app.selected_photo.clone().unwrap();
    let worker = app.photo_worker.as_mut().unwrap();
    // Report the tile size without asking the pool to read the photo.
    worker.request_thumbnails(&[], [120, 120]);
    let generation = worker.request_visible(photo.clone());
    let start = Instant::now();
    let mut visible = false;
    let mut derived = false;
    while !visible || !derived {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "thumbnail timed out"
        );
        let Ok(result) = worker.try_recv() else {
            std::thread::yield_now();
            continue;
        };
        assert_eq!(result.generation, generation);
        assert_eq!(preview_key(&result.photo), preview_key(&photo));
        match result.kind {
            PreviewKind::Visible => {
                assert!(result.image.is_ok());
                visible = true;
            }
            PreviewKind::DerivedThumbnail => {
                assert!(result.source.is_none(), "the pool reread the photo");
                let image = result.image.unwrap();
                assert_eq!([image.width, image.height], [120, 60]);
                derived = true;
            }
            kind => panic!("unexpected preview result: {kind:?}"),
        }
    }
    super::paths::stop_app(app);
}

#[test]
fn jpeg_neighbours_use_full_detail_ram_with_pin_off_and_on() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    context
        .run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(4096),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    let mut app =
        open_window_with_neighbours(LargePreviewMode::MediumOnly, PathBuf::new(), &context, 2);
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.grid.apply_budget(&app.settings);
    assert!(app.pinned_zoom.is_none());
    let first = app.selected_photo.clone().unwrap();
    let second = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "b.jpg")
        .unwrap()
        .clone();
    app.presented_photo = None;
    app.request_visible_preview(first);
    app.refresh_nearby();
    wait_for_preview(&mut app, &context);
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.source_size, [3200, 1600]);
    assert!(
        shown.viewport.is_none(),
        "unpinned RAW still uses the skim path"
    );
    let start = Instant::now();
    let second_key = preview_key(&second);
    let (cached, source) = loop {
        app.check_previews(&context);
        if let Some(preview) = app.pinned_previews.ready_ram(&second_key) {
            break preview;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "prefetch timed out"
        );
        std::thread::yield_now();
    };
    assert_eq!(source, [800, 400]);
    assert_eq!([cached.width, cached.height], source);
    assert!(app.pinned_previews.ready(&second_key).is_none());
    let first = app.selected_photo.clone().unwrap();
    for pinned in [false, true, false] {
        if pinned {
            app.pinned_zoom = Some(app.zoom);
            app.refresh_nearby();
        } else if app.pinned_zoom.is_some() {
            app.toggle_pinned_preview();
        }
        app.select_photo(second.clone());
        app.present_pinned_ram(&context);
        let shown = app.presented_photo.as_ref().unwrap();
        assert_eq!(preview_key(&shown.photo), second_key);
        assert!(std::sync::Arc::ptr_eq(
            shown.pixels.as_ref().unwrap(),
            &cached.pixels
        ));
        app.select_photo(first.clone());
        wait_for_preview(&mut app, &context);
    }
    assert!(app.image_error.is_none());
}

#[test]
fn pinned_foreground_miss_keeps_a_useful_neighbour_result() {
    use turbocull_egui::preview_worker::PreviewKind;

    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    let mut app = open_window_with_files(
        LargePreviewMode::MediumOnly,
        PathBuf::new(),
        &context,
        2,
        true,
    );
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    app.pinned_zoom = Some(app.zoom);
    let photo = |path| {
        app.photo_page
            .iter()
            .find(|photo| photo.relative_path == path)
            .unwrap()
            .clone()
    };
    let neighbour = photo("b.ARW");
    let miss = photo("c.jpg");
    let key = preview_key(&neighbour);
    app.refresh_nearby();

    let start = Instant::now();
    let result = loop {
        if let Ok(result) = app.photo_worker.as_ref().unwrap().try_recv()
            && result.kind == PreviewKind::PinnedNearby
            && preview_key(&result.photo) == key
        {
            break result;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no prefetch result"
        );
        std::thread::yield_now();
    };
    assert!(result.image.is_ok());
    assert!(app.pinned_previews.accepts(&key, result.generation));

    app.select_photo(miss.clone());
    assert!(app.presented_photo.is_none());
    assert!(app.pinned_previews.accepts(&key, result.generation));
    app.accept_pinned_nearby(&context, result);
    assert!(app.pinned_previews.ready_ram(&key).is_some());
    wait_for_preview(&mut app, &context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        preview_key(&miss)
    );
    super::paths::stop_app(app);
}

#[test]
fn pinned_burst_prefetch_fills_ten_slots_and_a_tap_moves_once_across_layout_passes() {
    use eframe::egui::{Event, Key, Modifiers, RawInput};

    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    context
        .run_ui(
            RawInput {
                max_texture_side: Some(4096),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    let mut app =
        open_window_with_neighbours(LargePreviewMode::MediumOnly, PathBuf::new(), &context, 10);
    app.pinned_upload.trace_enabled = std::env::var_os("TURBOCULL_TRACE_PINNED").is_some();
    app.pinned_previews.trace = app.pinned_upload.trace_enabled.then(Default::default);
    let mut settings = app.settings.clone();
    settings.neighbor_previews = 1;
    settings.viewer.pinned_cache_slots = 10;
    settings.navigation.skim_start_delay_ms = 100;
    app.apply_settings(settings);
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    app.layout.fullscreen = true;
    app.pinned_zoom = Some(app.zoom);
    let first = app.selected_photo.clone().unwrap();
    app.presented_photo = None;
    app.request_visible_preview(first);
    app.refresh_nearby();
    wait_for_preview(&mut app, &context);

    let keys: Vec<_> = app.photo_page.iter().skip(1).map(preview_key).collect();
    assert_eq!(keys.len(), 10);
    let start = Instant::now();
    loop {
        app.check_previews(&context);
        if keys[..9]
            .iter()
            .all(|key| app.pinned_previews.ready_ram(key).is_some())
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the next nine photos were not cached"
        );
        std::thread::yield_now();
    }
    assert!(app.pinned_previews.ready_ram(&keys[9]).is_none());

    let mut frame = eframe::Frame::_new_kittest();
    let mut passes = 0;
    let arrow = |key, pressed, repeat| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    };
    let first = preview_key(app.selected_photo.as_ref().unwrap());
    let ready = app.presented_photo.take();
    let mut tap_next = |app: &mut DesktopApp| {
        context
            .run_ui(
                RawInput {
                    events: vec![
                        arrow(Key::ArrowRight, true, false),
                        arrow(Key::ArrowRight, false, false),
                    ],
                    ..Default::default()
                },
                |ui| eframe::App::ui(app, ui, &mut frame),
            )
            .textures_delta
            .clear();
        assert_eq!(preview_key(app.selected_photo.as_ref().unwrap()), first);
    };
    tap_next(&mut app);
    tap_next(&mut app);
    app.presented_photo = ready;
    tap_next(&mut app);
    context
        .run_ui(
            RawInput {
                events: vec![arrow(Key::ArrowRight, true, false)],
                ..Default::default()
            },
            |ui| {
                eframe::App::ui(&mut app, ui, &mut frame);
                passes += 1;
                if passes == 1 {
                    ui.ctx().request_discard("test a slow layout pass");
                    std::thread::sleep(Duration::from_millis(110));
                }
            },
        )
        .textures_delta
        .clear();
    assert!(passes >= 2);
    context
        .run_ui(
            RawInput {
                events: vec![
                    arrow(Key::ArrowRight, true, true),
                    arrow(Key::ArrowRight, false, false),
                ],
                ..Default::default()
            },
            |ui| {
                eframe::App::ui(&mut app, ui, &mut frame);
            },
        )
        .textures_delta
        .clear();
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        keys[0]
    );
    context
        .run_ui(
            RawInput {
                events: vec![
                    arrow(Key::ArrowLeft, true, false),
                    arrow(Key::ArrowLeft, false, false),
                ],
                ..Default::default()
            },
            |ui| eframe::App::ui(&mut app, ui, &mut frame),
        )
        .textures_delta
        .clear();
    app.present_pinned_ram(&context);
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        "a.ARW"
    );
    // Present RAM hits without polling the worker between moves.
    for key in &keys[..9] {
        app.move_photo(true);
        app.present_pinned_ram(&context);
        assert_eq!(
            &preview_key(&app.presented_photo.as_ref().unwrap().photo),
            key
        );
    }
    app.move_photo(false);
    app.present_pinned_ram(&context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        keys[7]
    );
    app.move_photo(true);
    app.present_pinned_ram(&context);
    let start = Instant::now();
    while app.pinned_previews.ready_ram(&keys[9]).is_none() {
        app.check_previews(&context);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the cache did not warm the next unseen photo after navigation"
        );
        std::thread::yield_now();
    }
    app.move_photo(true);
    app.present_pinned_ram(&context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        keys[9]
    );

    let bytes = app
        .presented_photo
        .as_ref()
        .unwrap()
        .pixels
        .as_ref()
        .unwrap()
        .len() as u64;
    let reserve = (8 << 30) - app.grid.spare_memory().unwrap();
    for slots in [5, 4, 3, 1] {
        app.grid
            .set_available_memory(Some(reserve + 4 * bytes * (slots - 1)));
        app.check_low_memory();
        assert_eq!(u64::from(app.pinned_previews.effective_slots()), slots);
        assert_eq!(app.settings.viewer.pinned_cache_slots, 10);
        assert_eq!(
            preview_key(&app.presented_photo.as_ref().unwrap().photo),
            keys[9]
        );
    }

    app.move_photo(false);
    assert!(app.presented_photo.is_none());
    wait_for_preview(&mut app, &context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        keys[8]
    );
    app.grid.set_available_memory(Some(8 << 30));
    app.check_low_memory();
    assert_eq!(app.pinned_previews.effective_slots(), 10);
    let start = Instant::now();
    while app.pinned_previews.ready_ram(&keys[7]).is_none() {
        app.check_previews(&context);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "prefetch did not recover"
        );
        std::thread::yield_now();
    }
}

#[test]
fn pinned_neighbour_reuses_ram_alongside_a_cached_texture() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    context
        .run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(4096),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    let mut app =
        open_window_with_neighbours(LargePreviewMode::MediumOnly, PathBuf::new(), &context, 2);
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.grid.apply_budget(&app.settings);
    app.pinned_zoom = Some(app.zoom);
    let first = app.selected_photo.clone().unwrap();
    app.presented_photo = None;
    app.request_visible_preview(first.clone());
    wait_for_preview(&mut app, &context);
    let shown = app.presented_photo.as_ref().unwrap();
    let cached = CachedPreview {
        texture: shown.texture.clone(),
        source_size: shown.source_size,
        histogram: shown.histogram.clone(),
        caveats: shown.caveats,
    };
    // Keep outstanding neighbour reservations associated with their worker requests.
    app.pinned_previews.discard_active();
    let spare = app.grid.spare_memory();
    app.pinned_previews
        .insert(preview_key(&first), cached, spare.unwrap() / 8, spare);
    app.refresh_nearby();
    let second = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "b.jpg")
        .unwrap()
        .clone();
    let key = preview_key(&second);
    let start = Instant::now();
    let (cached, source_size) = loop {
        // Inserting the texture can cancel in-flight reservations. Poll as a frame does
        // so the prefetch can be retried after those decodes release their reservations.
        app.check_low_memory();
        app.check_previews(&context);
        if let Some(cached) = app.pinned_previews.ready_ram(&key) {
            break cached;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "RAM prefetch timed out"
        );
        std::thread::yield_now();
    };
    assert_eq!(source_size, [800, 400]);
    assert!(app.pinned_previews.ready(&preview_key(&first)).is_some());
    assert!(app.pinned_previews.ready(&key).is_none());
    app.select_photo(second.clone());
    assert!(app.presented_photo.is_none());
    app.select_photo(first.clone());
    app.check_previews(&context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        preview_key(&first)
    );
    app.select_photo(second.clone());
    app.check_previews(&context);
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(preview_key(&shown.photo), key);
    assert_eq!(shown.texture.size(), [800, 400]);
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &cached.pixels
    ));
    assert!(app.image_error.is_none());

    app.select_photo(first);
    app.select_photo(second);
    app.pinned_previews.trim(None);
    app.check_previews(&context);
    wait_for_preview(&mut app, &context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        key
    );
    super::paths::stop_app(app);
}

mod pinned_upload;

fn wait_for_preview(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "preview timed out"
        );
        std::thread::yield_now();
    }
}

fn prompt_shown(context: &eframe::egui::Context) -> bool {
    // egui names a window's area by its title text.
    let layer = eframe::egui::LayerId::new(
        eframe::egui::Order::Middle,
        eframe::egui::Id::new(Some("Large preview decoding")),
    );
    context.memory(|memory| memory.areas().visible_last_frame(&layer))
}

fn render(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
    app.viewer_viewport = Some(([1000.0, 500.0], 1.0));
}

#[test]
fn a_fit_beyond_the_medium_preview_asks_once_and_each_answer_sets_the_viewer_edge() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let settings_root = std::env::temp_dir().join(format!(
        "turbocull-large-preview-settings-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let settings_path = settings_root.join("settings.json");

    // Ask (the default): the first photo needs the full image, which teaches the medium size.
    let context = eframe::egui::Context::default();
    let mut app = open_window(LargePreviewMode::Ask, settings_path.clone(), &context);
    assert_eq!(
        app.presented_photo.as_ref().unwrap().source_size,
        [3200, 1600]
    );
    assert_eq!(app.medium_preview_size, Some([400, 200]));
    assert_eq!(app.large_preview_prompt_due(), Some((1000, 400)));
    assert_eq!(app.effective_viewer_edge(), 400, "medium until answered");
    render(&mut app, &context);
    assert!(prompt_shown(&context));

    // Within 25 % of the medium preview nothing is asked and the fit is decoded.
    app.viewer_viewport = Some(([500.0, 250.0], 1.0));
    assert_eq!(app.large_preview_prompt_due(), None);
    assert_eq!(app.effective_viewer_edge(), 500);
    app.viewer_viewport = Some(([1000.0, 500.0], 1.0));

    // Decode full preview, not remembered: this session only.
    app.answer_large_preview(true);
    assert_eq!(app.large_preview_prompt_due(), None);
    assert_eq!(app.effective_viewer_edge(), 1000);
    assert_eq!(
        app.settings.viewer.large_preview_mode,
        LargePreviewMode::Ask
    );
    assert!(!settings_path.exists(), "nothing saved without Remember");
    render(&mut app, &context);
    render(&mut app, &context);
    assert!(!prompt_shown(&context), "asked once");

    // The answer lasts for the folder session: a refresh after a file job keeps it.
    app.refresh_photos(&context);
    assert_eq!(app.medium_preview_size, Some([400, 200]));
    assert_eq!(app.large_preview_prompt_due(), None);
    assert_eq!(app.effective_viewer_edge(), 1000);
    // Opening a folder forgets it.
    app.reset_large_preview_session();
    assert_eq!(app.medium_preview_size, None);
    assert_eq!(
        app.effective_viewer_edge(),
        1000,
        "the fit until a medium size is learned"
    );
    app.medium_preview_size = Some([400, 200]);
    assert_eq!(app.large_preview_prompt_due(), Some((1000, 400)));

    // Continue with medium preview, remembered: the setting is saved.
    let context = eframe::egui::Context::default();
    let mut app = open_window(LargePreviewMode::Ask, settings_path.clone(), &context);
    app.large_preview_remember_choice = true;
    app.answer_large_preview(false);
    assert_eq!(app.effective_viewer_edge(), 400);
    assert_eq!(
        app.settings.viewer.large_preview_mode,
        LargePreviewMode::MediumOnly
    );
    assert_eq!(
        platform::load_settings(&settings_path)
            .unwrap()
            .viewer
            .large_preview_mode,
        LargePreviewMode::MediumOnly
    );

    // A saved choice is applied without asking.
    for (mode, edge) in [
        (LargePreviewMode::MediumOnly, 400),
        (LargePreviewMode::FullPreview, 1000),
    ] {
        let context = eframe::egui::Context::default();
        let mut app = open_window(mode, settings_path.clone(), &context);
        assert_eq!(app.medium_preview_size, Some([400, 200]), "{mode:?}");
        assert_eq!(app.large_preview_prompt_due(), None, "{mode:?}");
        assert_eq!(app.effective_viewer_edge(), edge, "{mode:?}");
        render(&mut app, &context);
        assert!(!prompt_shown(&context), "{mode:?}");
    }

    // A remembered choice that cannot be saved still applies, and the failure is recorded.
    let context = eframe::egui::Context::default();
    fs::write(settings_root.join("not-a-folder"), b"file").unwrap();
    let blocked = settings_root.join("not-a-folder").join("settings.json");
    let mut app = open_window(LargePreviewMode::Ask, blocked, &context);
    app.large_preview_remember_choice = true;
    app.answer_large_preview(true);
    assert_eq!(app.effective_viewer_edge(), 1000);
    assert!(app.problems.contains(
        ProblemKind::SettingsNotSaved,
        Some("Large preview decoding")
    ));
}

#[test]
fn a_medium_preview_still_zooms_into_the_largest_image() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let settings_path = std::env::temp_dir().join(format!(
        "turbocull-large-preview-zoom-{}-{}.json",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let context = eframe::egui::Context::default();
    let mut app = open_window(LargePreviewMode::MediumOnly, settings_path, &context);
    // The first decode taught the medium size; the next one uses the medium preview.
    assert_eq!(app.effective_viewer_edge(), 400);
    app.check_previews(&context);
    let photo = app.selected_photo.take().unwrap();
    app.presented_photo = None;
    app.nearby.clear();
    app.select_photo(photo);
    let start = Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(&context);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "preview timed out"
        );
        std::thread::yield_now();
    }

    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.texture.size(), [400, 200], "medium preview shown");
    assert_eq!(shown.source_size, [3200, 1600], "zoom reaches the largest");

    // Continue with medium preview: a dwell at fit decodes nothing larger.
    let now = Instant::now();
    app.update_inspection(now, 8192);
    let later = now + Duration::from_secs(5);
    assert_eq!(app.update_inspection(later, 8192), None);
    assert!(app.inspection_pending.is_none());

    // A zoom to 100 % asks for the largest image.
    let view = View::new([1000.0, 500.0], [3200, 1600], 1.0).unwrap();
    app.zoom
        .zoom_to(&view, view.actual_pixels_factor(), Some([500.0, 250.0]));
    app.zoom_follow = None;
    app.update_inspection(later, 8192);
    assert_eq!(
        app.inspection_pending.as_ref().map(|(_, size)| *size),
        Some([3200, 1600])
    );
}

#[test]
fn subsecond_and_zero_dwell_request_detail_at_the_set_time() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = eframe::egui::Context::default();
    let mut app = open_window(LargePreviewMode::FullPreview, PathBuf::new(), &context);
    app.settings.inspection_sizing = turbocull_core::settings::sizing::SizingPolicy::FullPreview;
    app.settings.inspection_dwell_ms = 250;
    let now = Instant::now();
    assert_eq!(
        app.update_inspection(now, 8192),
        Some(Duration::from_millis(250))
    );
    assert_eq!(
        app.update_inspection(now + Duration::from_millis(249), 8192),
        Some(Duration::from_millis(1))
    );
    assert!(app.inspection_pending.is_none());
    app.update_inspection(now + Duration::from_millis(250), 8192);
    assert_eq!(
        app.inspection_pending.as_ref().map(|(_, size)| *size),
        Some([3200, 1600])
    );

    app.drop_inspection();
    app.inspected_key = None;
    app.settings.inspection_dwell_ms = 0;
    assert_eq!(app.update_inspection(now, 8192), None);
    assert!(app.inspection_pending.is_some());
}

#[test]
fn pinned_preview_uses_full_pixels_even_above_the_display_limit() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    let set_limit = |limit| {
        let input = eframe::egui::RawInput {
            max_texture_side: Some(limit),
            ..Default::default()
        };
        context.run_ui(input, |_| {}).textures_delta.clear();
    };
    set_limit(4096);
    let mut app = open_window(LargePreviewMode::MediumOnly, PathBuf::new(), &context);
    let photo = app.selected_photo.clone().unwrap();
    // The first decode identifies the medium tier. Load that tier into the regular cache.
    app.check_previews(&context);
    app.presented_photo = None;
    app.nearby.clear();
    app.select_photo(photo.clone());
    wait_for_preview(&mut app, &context);
    let key = preview_key(&photo);
    let medium = app.nearby.ready(&key).unwrap().texture.id();
    assert_eq!(app.nearby.ready(&key).unwrap().texture.size(), [400, 200]);
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.grid.apply_budget(&app.settings);
    app.set_fullscreen(true, &context);
    app.toggle_pinned_preview();
    render(&mut app, &context);
    render(&mut app, &context);
    super::paths::click(&mut app, &context, "Enable Pin");
    assert!(app.pinned_zoom.is_some());
    wait_for_preview(&mut app, &context);
    let full = app.presented_photo.as_ref().unwrap();
    assert_eq!(full.source_size, [3200, 1600]);
    assert!(full.viewport.is_some());
    assert_ne!(full.texture.id(), medium);
    let expected =
        turbojpeg::decompress(&gradient_jpeg(3200, 1600), turbojpeg::PixelFormat::RGBA).unwrap();
    assert!(
        full.pixels.as_deref().unwrap().as_slice() == expected.pixels,
        "the pinned viewer must receive the same pixels as a full decode"
    );
    let pixels = full.pixels.as_ref().unwrap().clone();
    assert_eq!(app.nearby.ready(&key).unwrap().texture.id(), medium);

    // Revisit without polling the worker: rebuild the viewport from the same pixels.
    app.presented_photo = None;
    app.select_photo(photo.clone());
    app.present_pinned_ram(&context);
    let shown = app.presented_photo.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &pixels
    ));

    // The full decode still supplies the viewport when the whole texture no longer fits.
    app.pinned_previews.clear();
    set_limit(2048);
    app.presented_photo = None;
    app.select_photo(photo);
    assert!(app.presented_photo.is_none());
    wait_for_preview(&mut app, &context);
    render(&mut app, &context);
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(preview_key(&shown.photo), key);
    assert_eq!(shown.source_size, [3200, 1600]);
    assert!(shown.viewport.is_some());
    assert!(shown.texture.size().into_iter().all(|edge| edge <= 2048));
    assert_ne!(shown.texture.id(), medium);
    assert_eq!(shown.pixels.as_deref().unwrap().as_slice(), expected.pixels);
    let fit_region = shown.viewport;
    app.run_command(
        crate::commands::Command::SetPanel(
            crate::panes::FullscreenPanel::Status,
            turbocull_core::settings::layout::PanelMode::Pinned,
        ),
        &context,
    );
    let label = "Full preview: 3200 x 1600 px";
    render(&mut app, &context);
    let mut output = context.run_ui(Default::default(), |ui| {
        app.fullscreen_ui(ui, None);
    });
    let found = output.shapes.iter().any(|shape| {
        matches!(
            &shape.shape,
            eframe::egui::Shape::Text(text) if text.galley.text() == label
        )
    });
    output.textures_delta.clear();
    assert!(found);
    let view = app.viewer_view().unwrap();
    app.change_zoom(&view, |zoom| zoom.zoom_to(&view, 3.0, None));
    render(&mut app, &context);
    let zoomed = app.presented_photo.as_ref().unwrap();
    assert_ne!(zoomed.viewport, fit_region);
    let zoomed_region = zoomed.viewport;
    let view = app.viewer_view().unwrap();
    app.change_zoom(&view, |zoom| zoom.pan_step(&view, [1.0, 0.0], 20));
    render(&mut app, &context);
    let panned = app.presented_photo.as_ref().unwrap();
    assert_ne!(panned.viewport, zoomed_region);
    assert!(panned.texture.size().into_iter().all(|edge| edge <= 2048));
    let adaptive_id = panned.texture.id();
    app.toggle_pinned_preview();
    assert_eq!(
        app.presented_photo.as_ref().unwrap().texture.id(),
        adaptive_id
    );
    assert!(
        app.command_state(crate::commands::Command::FullDetail)
            .is_err()
    );
    app.presented_photo = None;
    app.select_photo(app.selected_photo.clone().unwrap());
    wait_for_preview(&mut app, &context);
    assert_eq!(
        app.presented_photo.as_ref().unwrap().texture.size(),
        [400, 200]
    );
}
