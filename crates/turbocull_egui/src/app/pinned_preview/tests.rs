use super::*;

#[test]
fn heif_revisits_have_full_detail_cache_priority_in_both_pin_modes() {
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    let photo = |path: &str| ReviewablePhoto {
        metadata_hash: path.into(),
        relative_path: path.into(),
        rating: 0,
        tagged: false,
        file_version: vec![],
        capture_time: None,
        capture_subsec: None,
        capture_offset: None,
        camera_model: None,
        exposure: Default::default(),
        stack_id: None,
        original_filename: None,
    };
    let selected = photo("current.jpg");
    let neighbours = [photo("a.HEIC"), photo("b.jpg"), photo("c.HIF")];
    for pinned in [false, true] {
        app.pinned_zoom = pinned.then_some(app.zoom);
        assert!(neighbours.iter().all(|photo| app.uses_full_preview(photo)));
        app.refresh_pinned_nearby(&selected, &neighbours);
        assert_eq!(
            app.pinned_previews.neighbours,
            neighbours.each_ref().map(preview_key)
        );
    }
}

#[test]
fn pinned_texture_conversion_preserves_pixels_and_rejects_invalid_sizes() {
    let mut image = turbocull_egui::preview_decode::DecodedPreview {
        pixels: vec![20, 40, 60, 128, 10, 30, 50, 255].into(),
        width: 2,
        height: 1,
        source_width: 2,
        source_height: 1,
        rotated: false,
        caveats: Default::default(),
    };
    assert_eq!(
        pinned_color_image(&image, 2).unwrap(),
        eframe::egui::ColorImage::from_rgba_unmultiplied([2, 1], &image.pixels)
    );
    assert_eq!(
        pinned_color_image(&image, 1).unwrap_err(),
        "Full preview exceeds this display's texture limit."
    );
    assert_eq!(validate_pinned_pixels(&image).unwrap(), 2);
    image.width = 1;
    image.height = 2;
    assert_eq!(
        pinned_color_image(&image, 1).unwrap_err(),
        "Full preview exceeds this display's texture limit."
    );
    image.width = usize::MAX;
    image.height = 2;
    assert_eq!(
        pinned_color_image(&image, usize::MAX).unwrap_err(),
        "Invalid full-preview dimensions."
    );
    image.width = 3;
    image.height = 1;
    assert_eq!(
        pinned_color_image(&image, usize::MAX).unwrap_err(),
        "Invalid full-preview pixels."
    );
    assert_eq!(
        validate_pinned_pixels(&image).unwrap_err(),
        "Invalid full-preview pixels."
    );
}

#[test]
fn pinned_prefetch_with_invalid_pixels_is_reported_not_cached() {
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(Some(8 * 1024 * 1024 * 1024));
    app.grid.apply_budget(&app.settings);
    let photo = ReviewablePhoto {
        metadata_hash: "hash".into(),
        relative_path: "bad.jpg".into(),
        rating: 0,
        tagged: false,
        file_version: vec![],
        capture_time: None,
        capture_subsec: None,
        capture_offset: None,
        camera_model: None,
        exposure: Default::default(),
        stack_id: None,
        original_filename: None,
    };
    let key = preview_key(&photo);
    let result = turbocull_egui::preview_worker::PreviewResult {
        kind: PreviewKind::PinnedNearby,
        generation: 1,
        photo,
        image: Ok(turbocull_egui::preview_decode::DecodedPreview {
            pixels: vec![0; 4].into(),
            width: 2049,
            height: 1,
            source_width: 2049,
            source_height: 1,
            rotated: false,
            caveats: Default::default(),
        }),
        metadata: None,
        source: None,
        source_use: turbocull_core::preview_sources::SourceUse::Display,
        skipped: None,
        medium: None,
        largest: None,
        tile_trace: None,
    };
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
    app.accept_pinned_nearby(&context, result);
    assert!(app.pinned_previews.ready_ram(&key).is_none());
    assert!(app.problems.entries().any(|(_, problem)| {
        problem.kind == ProblemKind::DecodeRefused
            && problem.summary == "Invalid full-preview pixels."
            && problem.subject.as_deref() == Some("bad.jpg")
    }));
}

#[test]
fn pinned_cache_evicts_old_entries_at_the_count_and_memory_limits() {
    let context = eframe::egui::Context::default();
    let key = |index: u8| {
        (
            PhotoRecordKey {
                metadata_hash: "hash".into(),
                relative_path: format!("{index}.jpg"),
            },
            vec![index],
        )
    };
    let preview = CachedPreview {
        texture: context
            .load_texture(
                "pinned-cache-test",
                eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
                Default::default(),
            )
            .into(),
        source_size: [1, 1],
        histogram: None,
        caveats: Default::default(),
    };
    let mut cache = PinnedPreviews::new(5);
    for index in 0..5 {
        cache.insert(key(index), preview.clone(), 4, Some(100));
    }
    assert!(cache.ready(&key(0)).is_some());
    cache.insert(key(5), preview, 4, Some(100));
    assert!(cache.ready(&key(1)).is_none());
    cache.trim(Some(32));
    assert!(cache.ready(&key(4)).is_none());
    assert!(cache.ready(&key(0)).is_some());
    assert!(cache.ready(&key(5)).is_some());
    cache.trim(None);
    assert!(cache.ready(&key(5)).is_none());
}

#[test]
fn pinned_ram_cache_is_bounded_and_shrinks_with_memory() {
    let key = |index: u8| {
        (
            PhotoRecordKey {
                metadata_hash: "hash".into(),
                relative_path: format!("{index}.jpg"),
            },
            vec![index],
        )
    };
    let image = || turbocull_egui::preview_decode::DecodedPreview {
        pixels: vec![1, 2, 3, 255].into(),
        width: 1,
        height: 1,
        source_width: 1,
        source_height: 1,
        rotated: false,
        caveats: Default::default(),
    };
    let mut cache = PinnedPreviews::new(5);
    cache.insert_ram(key(1), image().into(), [1, 1], 4, Some(32));
    cache.insert_ram(key(2), image().into(), [1, 1], 4, Some(32));
    assert!(cache.ready_ram(&key(1)).is_some());
    cache.insert_ram(key(3), image().into(), [1, 1], 4, Some(32));
    assert!(cache.ready_ram(&key(2)).is_none());
    assert!(cache.ready_ram(&key(1)).is_some());
    assert!(cache.ready_ram(&key(3)).is_some());
    cache.trim(None);
    assert!(cache.ready_ram(&key(1)).is_none());
    assert!(cache.ready_ram(&key(3)).is_none());

    // At this budget only two full previews fit. The displayed photo owns its pixels.
    cache.neighbours = vec![key(2), key(0), key(3)];
    cache.insert_ram(key(1), image().into(), [1, 1], 4, Some(32));
    for index in [2, 0] {
        assert!(cache.make_prefetch_room(&key(index), 4, 8, false));
        cache.insert_ram(key(index), image().into(), [1, 1], 4, Some(32));
    }
    assert!(!cache.make_prefetch_room(&key(3), 4, 8, false));
    assert!(cache.ready_ram(&key(1)).is_none());
    assert!(cache.ready_ram(&key(0)).is_some());
    assert!(cache.ready_ram(&key(2)).is_some());

    cache.neighbours = vec![key(3), key(1), key(0)];
    assert!(cache.make_prefetch_room(&key(3), 4, 8, false));
    cache.insert_ram(key(3), image().into(), [1, 1], 4, Some(32));
    assert!(cache.ready_ram(&key(2)).is_none());
    assert!(cache.ready_ram(&key(0)).is_some());
    assert!(cache.ready_ram(&key(3)).is_some());

    cache.clear();
    let gpu = CachedPreview {
        texture: eframe::egui::Context::default()
            .load_texture(
                "pinned-cache-test",
                eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
                Default::default(),
            )
            .into(),
        source_size: [1, 1],
        histogram: None,
        caveats: Default::default(),
    };
    // Account for large previews without allocating large textures in the test.
    let bytes = 220 << 20;
    let spare = Some(8 << 30);
    cache.set_slot_limit(10, spare);
    for index in 0..5 {
        cache.insert(key(index), gpu.clone(), bytes, spare);
        cache.insert_ram(key(index + 5), image().into(), [1, 1], bytes, spare);
    }
    assert!(cache.select(&key(0), spare).is_some());
    assert_eq!(cache.entries.len(), 9);
    cache.set_slot_limit(5, spare);
    assert_eq!(cache.entries.len(), 4);
    cache.trim(Some(1 << 30));
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.ready_ram(&key(9)).is_some());
    assert!(cache.ready(&key(4)).is_some());
    cache.trim(None);
    assert!(cache.entries.is_empty());
    assert!(cache.select(&key(0), None).is_some());
}

#[test]
fn pinned_prefetch_retains_two_return_steps_under_slot_or_byte_pressure() {
    let image = std::sync::Arc::new(turbocull_egui::preview_decode::DecodedPreview {
        pixels: vec![1, 2, 3, 255].into(),
        width: 1,
        height: 1,
        source_width: 1,
        source_height: 1,
        rotated: false,
        caveats: Default::default(),
    });
    let preview = CachedPreview {
        texture: eframe::egui::Context::default()
            .load_texture(
                "pinned-cache-test",
                eframe::egui::ColorImage::filled([1, 1], eframe::egui::Color32::WHITE),
                Default::default(),
            )
            .into(),
        source_size: [1, 1],
        histogram: None,
        caveats: Default::default(),
    };
    for (slots, spare) in [(5, Some(100)), (10, Some(16 * 4))] {
        for gpu in [true, false] {
            let mut app = DesktopApp::new(Default::default());
            app.pinned_previews.trace = Some(RandomState::new());
            app.settings.viewer.pinned_cache_slots = slots;
            app.pinned_previews.set_slot_limit(slots, spare);
            app.grid.set_available_memory(Some(8 << 30));
            app.grid.apply_budget(&app.settings);
            app.pinned_zoom = Some(app.zoom);
            app.navigation_direction = if gpu {
                Direction::Forward
            } else {
                Direction::Backward
            };
            app.photo_page = (0..9)
                .map(|index| ReviewablePhoto {
                    metadata_hash: "hash".into(),
                    relative_path: format!("{index}.jpg"),
                    rating: 0,
                    tagged: false,
                    file_version: vec![],
                    capture_time: None,
                    capture_subsec: None,
                    capture_offset: None,
                    camera_model: None,
                    exposure: Default::default(),
                    stack_id: None,
                    original_filename: None,
                })
                .collect();
            let key =
                |offset: usize| preview_key(&app.photo_page[if gpu { offset } else { 8 - offset }]);
            let [
                return_two,
                return_one,
                current,
                next,
                second_lead,
                third_lead,
            ] = [2, 3, 4, 5, 6, 7].map(key);
            app.selected_photo = Some(app.photo_page[4].clone());
            let cache = &mut app.pinned_previews;
            for key in [&return_two, &return_one, &current, &next, &second_lead] {
                if gpu {
                    cache.insert(key.clone(), preview.clone(), 4, spare);
                } else {
                    cache.insert_ram(key.clone(), image.clone(), [1, 1], 4, spare);
                }
                if *key == current {
                    cache.select(key, spare);
                }
            }
            app.refresh_nearby();
            let cache = &mut app.pinned_previews;
            assert_eq!(cache.neighbours.first(), Some(&next));
            assert!(!cache.make_prefetch_room(&third_lead, 4, cache_budget(spare), gpu));
            let hit = if gpu { "gpu-hit" } else { "ram-hit" };
            for key in [return_one, return_two] {
                cache.select(&key, spare);
                assert_eq!(cache.selection_state(&key), (hit, None));
            }
        }
    }
}

#[test]
fn pinned_cache_trace_distinguishes_ram_revisit_eviction_and_pending_prefetch() {
    let mut cache = PinnedPreviews::new(5);
    cache.trace = Some(RandomState::new());
    cache.clear();
    let key = (
        PhotoRecordKey {
            metadata_hash: "private-metadata".into(),
            relative_path: "private-photo.raw".into(),
        },
        vec![1],
    );
    let next = (key.0.clone(), vec![2]);
    let budget = Some(16);
    let image = turbocull_egui::preview_decode::DecodedPreview {
        pixels: vec![1, 2, 3, 255].into(),
        width: 1,
        height: 1,
        source_width: 1,
        source_height: 1,
        rotated: false,
        caveats: Default::default(),
    };
    cache.insert_ram(key.clone(), image.into(), [1, 1], 4, budget);
    cache.select(&key, budget);
    assert_eq!(cache.selection_state(&key), ("ram-hit", None));

    cache.pending.push((next.clone(), 7, 4));
    cache.select(&next, budget);
    assert_eq!(cache.selection_state(&next), ("prefetch-pending", Some(7)));

    cache.trim(None);
    cache.select(&key, budget);
    assert_eq!(cache.selection_state(&key), ("miss", None));
}

#[test]
fn pending_prefetch_survives_reordering_and_smaller_positive_budget() {
    let photo = |path: &str| ReviewablePhoto {
        metadata_hash: "hash".into(),
        relative_path: path.into(),
        rating: 0,
        tagged: false,
        file_version: vec![1],
        capture_time: None,
        capture_subsec: None,
        capture_offset: None,
        camera_model: None,
        exposure: Default::default(),
        stack_id: None,
        original_filename: None,
    };
    let mut app = DesktopApp::new(Default::default());
    let selected = photo("a.jpg");
    let nearer = photo("b.jpg");
    let pending = photo("c.jpg");
    let key = preview_key(&pending);
    app.pinned_zoom = Some(app.zoom);
    app.selected_photo = Some(selected.clone());
    app.photo_page = vec![selected.clone(), nearer.clone(), pending.clone()];
    let nearer_key = preview_key(&nearer);
    // Both reservations must fit regardless of the host's available CPUs.
    let plan = turbocull_core::jobs::BackgroundPlan::for_cores(4);
    app.pinned_previews.cpu.update(Some((0, 100)), &plan);
    app.pinned_previews.cpu.update(Some((100, 200)), &plan);
    app.pinned_previews.pending = vec![(key.clone(), 7, 1), (nearer_key.clone(), 9, 1)];
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    app.grid.set_available_memory(Some(6 << 30));
    app.check_low_memory();
    assert!(app.pinned_previews.accepts(&key, 7));

    app.refresh_pinned_nearby(&selected, &[nearer.clone(), pending.clone()]);
    assert!(app.pinned_previews.accepts(&key, 7));
    assert!(!app.pinned_previews.accepts(&key, 6));
    let mut changed_version = pending.clone();
    changed_version.file_version.push(2);
    app.refresh_pinned_nearby(&selected, &[nearer.clone(), changed_version]);
    assert!(!app.pinned_previews.accepts(&key, 7));
    assert!(app.pinned_previews.accepts(&nearer_key, 9));

    app.pinned_previews.pending.push((key.clone(), 8, 1));
    app.grid.set_available_memory(None);
    app.check_low_memory();
    assert!(!app.pinned_previews.accepts(&key, 8));
    assert!(!app.pinned_previews.accepts(&nearer_key, 9));
}

#[test]
fn live_memory_limits_shrink_and_recover_without_changing_the_request() {
    const BYTES: u64 = 400_000_000;
    let mut cache = PinnedPreviews::new(10);
    cache.slot_bytes = Some(BYTES);
    for (spare, expected) in [
        (Some(4 * 9 * BYTES), 10),
        (Some(4 * 4 * BYTES), 5),
        (Some(4 * 3 * BYTES), 4),
        (Some(4 * 2 * BYTES), 3),
        (None, 1),
        (Some(4 * 9 * BYTES), 10),
    ] {
        assert!(cache.poll_budget(spare));
        assert_eq!(cache.effective_slots(), expected);
        assert_eq!(cache.requested_slots, 10);
    }
}
