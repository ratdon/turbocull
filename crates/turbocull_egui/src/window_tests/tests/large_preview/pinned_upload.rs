use super::*;

#[test]
fn pinned_raw_uses_a_bounded_viewport_even_when_the_largest_preview_fits_the_gpu() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::super::paths::debug_context();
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
    let mut app = open_window_with_files(
        LargePreviewMode::MediumOnly,
        PathBuf::new(),
        &context,
        0,
        true,
    );
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    app.pinned_zoom = Some(app.zoom);
    let first = app.selected_photo.clone().unwrap();
    let second = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "b.ARW")
        .unwrap()
        .clone();
    let key = preview_key(&second);
    assert_ne!(preview_key(&first), key);
    app.presented_photo = None;
    app.request_visible_preview(first);
    app.refresh_nearby();
    wait_for_preview(&mut app, &context);

    let start = Instant::now();
    let (cached, source_size) = loop {
        app.check_previews(&context);
        assert!(
            app.pinned_previews.ready(&key).is_none(),
            "a pinned RAW neighbour was uploaded before selection"
        );
        if let Some(cached) = app.pinned_previews.ready_ram(&key) {
            break cached;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "RAM prefetch timed out"
        );
        std::thread::yield_now();
    };
    assert_eq!(source_size, [1600, 800]);
    app.select_photo(second);
    assert!(app.presented_photo.is_none());
    app.check_previews(&context);
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(preview_key(&shown.photo), key);
    assert_eq!(shown.source_size, [1600, 800]);
    assert_eq!(shown.texture.size(), [1024, 512]);
    assert!(shown.viewport.is_some());
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &cached.pixels
    ));
    let clip = eframe::egui::Rect::from_min_size(
        eframe::egui::Pos2::ZERO,
        eframe::egui::vec2(800.0, 400.0),
    );
    let image = eframe::egui::Rect::from_min_size(
        eframe::egui::pos2(-400.0, -200.0),
        eframe::egui::vec2(1600.0, 800.0),
    );
    let drawn = app
        .update_pinned_viewport(
            &context,
            image,
            clip,
            turbocull_core::rotation::QuarterTurns::NONE,
        )
        .unwrap()
        .unwrap();
    assert!(drawn.contains_rect(clip));
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.texture.size(), [802, 402]);
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &cached.pixels
    ));
}

#[test]
fn pinned_prefetch_keeps_pixels_when_the_texture_limit_changes() {
    pinned_prefetch_ram_retry(false);
}

#[test]
fn pinned_gpu_allocation_failure_reuses_ram_and_reduces_viewport_size() {
    pinned_prefetch_ram_retry(true);
}

#[test]
fn pinned_adaptive_navigation_reuses_the_photo_just_left_under_cache_pressure() {
    use std::sync::Arc;
    use turbocull_egui::preview_decode::DecodedPreview;

    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    let mut app =
        open_window_with_neighbours(LargePreviewMode::MediumOnly, PathBuf::new(), &context, 2);
    app.photo_worker = None;
    let [before, current, after] = app.photo_page.clone().try_into().unwrap();
    let image = |pixel: u8| DecodedPreview {
        pixels: vec![pixel; 2049 * 4 * 4].into(),
        width: 2049,
        height: 4,
        source_width: 2049,
        source_height: 4,
        rotated: false,
        caveats: Default::default(),
    };
    let current_image = image(255);
    let current_pixels = current_image.pixels.clone();
    let available = 8 << 30;
    app.grid.set_available_memory(Some(available));
    app.grid.apply_budget(&app.settings);
    let reserved = available - app.grid.spare_memory().unwrap();
    app.grid
        .set_available_memory(Some(reserved + 8 * texture_bytes(&current_image)));
    app.grid.apply_budget(&app.settings);
    context
        .run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(2048),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    app.pinned_zoom = Some(app.zoom);
    let accept = |app: &mut DesktopApp, photo, image| {
        let key = preview_key(&photo);
        app.accept_pinned_nearby(
            &context,
            turbocull_egui::preview_worker::PreviewResult {
                kind: PreviewKind::PinnedNearby,
                generation: 1,
                photo,
                image: Ok(image),
                metadata: None,
                source: None,
                source_use: turbocull_core::preview_sources::SourceUse::Display,
                skipped: None,
                medium: None,
                largest: None,
                tile_trace: None,
            },
        );
        assert!(app.pinned_previews.ready_ram(&key).is_some(), "{key:?}");
    };
    app.select_photo(before.clone());
    app.refresh_nearby();
    accept(&mut app, current.clone(), current_image);
    app.select_photo(current.clone());
    app.check_previews(&context);
    accept(&mut app, after.clone(), image(192));
    accept(&mut app, before, image(128));
    app.select_photo(after.clone());
    app.check_previews(&context);
    assert_eq!(
        preview_key(&app.presented_photo.as_ref().unwrap().photo),
        preview_key(&after)
    );
    app.select_photo(current.clone());
    app.check_previews(&context);
    let shown = app.presented_photo.as_ref().expect("reverse cache hit");
    assert_eq!(preview_key(&shown.photo), preview_key(&current));
    assert!(Arc::ptr_eq(shown.pixels.as_ref().unwrap(), &current_pixels));
}

fn pinned_prefetch_ram_retry(simulate_oom: bool) {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = super::paths::debug_context();
    let mut app =
        open_window_with_neighbours(LargePreviewMode::MediumOnly, PathBuf::new(), &context, 2);
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.grid.apply_budget(&app.settings);
    app.pinned_zoom = Some(app.zoom);
    app.refresh_nearby();
    let photo = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "b.jpg")
        .unwrap()
        .clone();
    let key = preview_key(&photo);
    let pixels = std::sync::Arc::new(vec![255; 2049 * 4 * 4]);
    let result = turbocull_egui::preview_worker::PreviewResult {
        kind: PreviewKind::PinnedNearby,
        generation: 1,
        photo: photo.clone(),
        image: Ok(turbocull_egui::preview_decode::DecodedPreview {
            pixels: pixels.clone(),
            width: 2049,
            height: 4,
            source_width: 2049,
            source_height: 4,
            rotated: false,
            caveats: Default::default(),
        }),
        metadata: None,
        source: Some((2049, 4)),
        source_use: turbocull_core::preview_sources::SourceUse::Display,
        skipped: None,
        medium: None,
        largest: None,
        tile_trace: None,
    };
    context
        .run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(if simulate_oom { 4096 } else { 2048 }),
                ..Default::default()
            },
            |_| {},
        )
        .textures_delta
        .clear();
    if simulate_oom {
        app.pinned_upload.fail_above = Some(600);
    }
    app.accept_pinned_nearby(&context, result);
    assert!(app.pinned_previews.ready(&key).is_none());
    let (cached, _) = app.pinned_previews.ready_ram(&key).unwrap();
    assert!(std::sync::Arc::ptr_eq(&cached.pixels, &pixels));
    app.presented_photo = None;
    app.select_photo(photo.clone());
    assert!(app.presented_photo.is_none());
    context
        .run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(4096),
                ..Default::default()
            },
            |_| app.check_previews(&context),
        )
        .textures_delta
        .clear();
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(preview_key(&shown.photo), key);
    assert_eq!(shown.source_size, [2049, 4]);
    if simulate_oom {
        assert!(shown.viewport.is_some());
        assert_eq!(shown.texture.size(), [512, 1]);
        assert!(app.problems.entries().any(|(_, problem)| {
            problem.kind == ProblemKind::PinnedGpuMemory
                && problem.summary.contains("smaller viewport texture")
                && problem.subject.as_deref() == Some(photo.relative_path.as_str())
                && problem.count == 1
        }));
    } else {
        assert!(shown.viewport.is_some());
        assert_eq!(shown.texture.size(), [1024, 1]);
    }
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &pixels
    ));
    assert!(app.image_error.is_none());

    if simulate_oom {
        use eframe::egui::{Pos2, Rect, vec2};
        app.pinned_upload.fail_above = Some(200);
        let image = Rect::from_min_size(Pos2::ZERO, vec2(2049.0, 4.0));
        let clip = Rect::from_min_size(Pos2::new(500.0, 0.0), vec2(600.0, 4.0));
        let paint = app
            .update_pinned_viewport(&context, image, clip, Default::default())
            .unwrap()
            .unwrap();
        assert!(paint.contains_rect(clip));
        assert_ne!(paint, image);
        let shown = app.presented_photo.as_ref().unwrap();
        assert_eq!(shown.texture.size(), [128, 1]);
        assert!(std::sync::Arc::ptr_eq(
            shown.pixels.as_ref().unwrap(),
            &pixels
        ));

        app.pinned_upload.fail_above = Some(0);
        app.presented_photo = None;
        app.select_photo(photo);
        app.check_previews(&context);
        assert!(app.presented_photo.is_none());
        assert!(
            app.image_error.as_deref().is_some_and(|error| {
                error.contains("Cannot allocate a pinned viewport texture")
            })
        );
    }
}

#[test]
#[ignore = "requires a native wgpu adapter"]
fn pinned_native_upload_scopes_validation_and_retires_after_the_frame() {
    use crate::app::pinned_upload::{PinnedUpload, UploadError};
    use eframe::{egui, egui_wgpu::RenderState, wgpu};
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    let mut upload = PinnedUpload::default();
    upload.trace_enabled = true;
    let context = egui::Context::default();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let config = Default::default();
    let mut state = std::pin::pin!(RenderState::create(
        &config,
        &instance,
        None,
        Default::default()
    ));
    let state = loop {
        if let Poll::Ready(result) = state.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            break result.expect("native viewer renderer");
        }
        std::thread::yield_now();
    };

    let mut retired = None;
    let mut output = context.run_ui(Default::default(), |ui| {
        upload.begin_trace_pass(ui.ctx(), Instant::now());
        upload.begin_frame(ui.ctx(), Some(&state));
        let white = |size| egui::ColorImage::filled(size, egui::Color32::WHITE);
        let oversized = state.device.limits().max_texture_dimension_2d as usize + 1;
        assert!(matches!(
            upload.upload(ui.ctx(), "over device limit", white([oversized, 1])),
            Err(UploadError::Other(_))
        ));
        let texture = match upload.upload(ui.ctx(), "valid pinned texture", white([31, 19])) {
            Ok(texture) => texture,
            Err(UploadError::Other(error) | UploadError::OutOfMemory(error)) => panic!("{error}"),
        };
        assert_eq!(texture.size(), [31, 19]);
        upload.trace_view(
            ui.ctx(),
            None,
            format_args!("state=draw texture={:?}", texture.id()),
        );
        upload.trace_view(
            ui.ctx(),
            None,
            format_args!("state=draw texture={:?}", texture.id()),
        );
        state.queue.submit([]);
        let id = texture.id();
        drop(texture);
        upload.begin_frame(ui.ctx(), Some(&state));
        assert!(state.renderer.read().texture(&id).is_some());
        retired = Some(id);
    });
    output.textures_delta.clear();
    upload.begin_frame(&context, Some(&state));
    assert!(state.renderer.read().texture(&retired.unwrap()).is_none());
}
