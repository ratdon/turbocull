use super::*;

#[test]
fn pinned_workers_borrow_only_available_preview_capacity() {
    for (cores, cap) in [(1, 1), (3, 1), (4, 2), (5, 3), (6, 4), (7, 5), (64, 5)] {
        let plan = BackgroundPlan::for_cores(cores);
        assert_eq!(pinned_workers(&plan), cap);
    }
}

#[test]
fn the_thumbnail_pool_takes_the_cores_the_foreground_reservation_leaves() {
    // A machine with two or fewer logical cores still decodes one thumbnail at a time,
    // and one with four gives the sliding window its worker before the grid's tiles.
    assert_eq!(thumbnail_workers(1), 1);
    assert_eq!(thumbnail_workers(2), 1);
    assert_eq!(thumbnail_workers(3), 1);
    assert_eq!(thumbnail_workers(4), 1);
    assert_eq!(thumbnail_workers(6), 3);
    // The hard cap bounds the decoded tiles in flight on a many-core machine.
    assert_eq!(thumbnail_workers(16), THUMBNAIL_WORKER_CAP);
    assert_eq!(thumbnail_workers(64), THUMBNAIL_WORKER_CAP);
}

#[test]
fn only_the_foreground_lane_holds_the_device_while_it_reads() {
    // The photo the user is waiting for, its changed-key candidate and its inspection
    // image are the foreground; neighbours, grid tiles and whole-folder warming are
    // background work that throttles behind them on the same device (design Section 2.1).
    for kind in [
        PreviewKind::Visible,
        PreviewKind::Review,
        PreviewKind::Inspection,
    ] {
        assert_eq!(kind.read_class(), ReadClass::Foreground, "{kind:?}");
    }
    for kind in [
        PreviewKind::Nearby,
        PreviewKind::PinnedNearby,
        PreviewKind::Thumbnail,
        PreviewKind::DerivedThumbnail,
        PreviewKind::Warming,
    ] {
        assert_eq!(kind.read_class(), ReadClass::Background, "{kind:?}");
    }
}

#[test]
fn this_machine_gets_at_least_one_bounded_thumbnail_worker() {
    let workers = thumbnail_workers_here();
    assert!((1..=THUMBNAIL_WORKER_CAP).contains(&workers), "{workers}");
    // Every background class reads the same plan, so the preview lanes and a conversion
    // can never each claim the same cores (design Section 2.1).
    assert_eq!(
        workers,
        BackgroundPlan::here().workers(BackgroundClass::ThumbnailView)
    );
}

#[test]
fn pinned_decode_honours_cancellation_after_the_photo_was_read() {
    let pixels = vec![120_u8; 8 * 4 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &pixels,
            width: 8,
            height: 4,
            pitch: 8 * 3,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let preview = turbocull_core::preview::EmbeddedPreview {
        jpeg,
        width: 8,
        height: 4,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    for kind in [PreviewKind::Visible, PreviewKind::PinnedNearby] {
        let cancellation = CancellationToken::default();
        let mut request = PreviewRequest {
            kind,
            generation: 1,
            photo: ReviewablePhoto {
                metadata_hash: "hash".into(),
                relative_path: "photo.jpg".into(),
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
            },
            cancellation: cancellation.clone(),
            size: [0; 2],
            visible_mode: VisibleMode::Pinned,
            pinned_byte_limit: 1024,
        };
        assert!(lanes::load_pinned(&preview, &request, [8, 4]).is_ok());
        cancellation.cancel();
        assert_eq!(
            lanes::load_pinned(&preview, &request, [8, 4]).unwrap_err(),
            "Allocation"
        );
        if kind == PreviewKind::PinnedNearby {
            // Exercise the admission boundary without decoding a large image.
            request.pinned_byte_limit = 1 << 30;
            assert_eq!(
                lanes::load_pinned(&preview, &request, [16_384, 16_384]).unwrap_err(),
                "Allocation"
            );
            request.pinned_byte_limit -= 1;
            assert_eq!(
                lanes::load_pinned(&preview, &request, [16_384, 16_384]).unwrap_err(),
                "Full preview exceeds the pinned prefetch memory limit."
            );
        }
    }
}

fn pinned_delivery_request(kind: PreviewKind, cancellation: CancellationToken) -> PreviewRequest {
    PreviewRequest {
        kind,
        generation: 1,
        photo: ReviewablePhoto {
            metadata_hash: "hash".into(),
            relative_path: "photo.jpg".into(),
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
        },
        cancellation,
        size: [0; 2],
        visible_mode: VisibleMode::Pinned,
        pinned_byte_limit: 0,
    }
}

#[test]
fn skim_delivers_visible_and_nearby_previews_before_thumbnail_work() {
    let queue: Shared = Arc::new((Mutex::new(RequestQueue::default()), Condvar::new()));
    queue.0.lock().unwrap().thumbnail_tile = Some([4, 4]);
    let (sender, receiver) = mpsc::sync_channel(1);
    for (kind, mode, generation) in [
        (PreviewKind::Visible, VisibleMode::Skim, 1),
        (PreviewKind::Nearby, VisibleMode::Skim, 2),
        (PreviewKind::Nearby, VisibleMode::Skim, 3),
        (PreviewKind::Visible, VisibleMode::Pinned, 4),
    ] {
        let mut request = pinned_delivery_request(kind, CancellationToken::default());
        request.visible_mode = mode;
        request.generation = generation;
        let image = DecodedPreview {
            width: 8,
            height: 4,
            pixels: vec![255; 8 * 4 * 4].into(),
            source_width: 8,
            source_height: 4,
            rotated: false,
            caveats: Default::default(),
        };
        assert!(lanes::deliver(
            &sender,
            &eframe::egui::Context::default(),
            request,
            (Ok(image), None, None, None, (None, None)),
            Some(&queue),
            None,
        ));
        let result = receiver.recv().unwrap();
        assert_eq!(result.kind, kind);
        assert_eq!(result.image.unwrap().width, 8);
    }
    // No thumbnail worker ran: previews still arrived, and the queue kept only the two
    // most recent skim images. The pinned preview did not queue any work.
    let mut jobs = std::mem::take(&mut queue.0.lock().unwrap().derivations);
    for generation in [2, 3] {
        let result = lanes::finish_derivation(jobs.pop_front().unwrap()).unwrap();
        assert_eq!(result.kind, PreviewKind::DerivedThumbnail);
        assert_eq!(result.generation, generation);
        let image = result.image.unwrap();
        assert_eq!([image.width, image.height], [4, 2]);
    }
    assert!(jobs.is_empty());
}

#[test]
fn cancelled_pinned_delivery_does_not_wait_for_a_full_result_queue() {
    use std::time::Duration;

    for kind in [PreviewKind::Visible, PreviewKind::PinnedNearby] {
        let cancellation = CancellationToken::default();
        let request = pinned_delivery_request(kind, cancellation.clone());
        let (sender, receiver) = mpsc::sync_channel(0);
        let (finished, completion) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let delivered = lanes::deliver(
                &sender,
                &eframe::egui::Context::default(),
                request,
                (Err("test".into()), None, None, None, (None, None)),
                None,
                None,
            );
            finished.send(delivered).unwrap();
        });
        assert!(matches!(
            completion.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        cancellation.cancel();
        let result = completion.recv_timeout(Duration::from_secs(2));
        drop(receiver);
        thread.join().unwrap();
        assert!(result.unwrap());
    }
}

#[test]
fn pinned_delivery_waits_for_room_and_reports_a_disconnected_viewer() {
    use std::time::Duration;

    let (sender, receiver) = mpsc::sync_channel(0);
    let thread = std::thread::spawn(move || {
        lanes::deliver(
            &sender,
            &eframe::egui::Context::default(),
            pinned_delivery_request(PreviewKind::Visible, CancellationToken::default()),
            (Err("decode failed".into()), None, None, None, (None, None)),
            None,
            None,
        )
    });
    let result = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(result.photo.relative_path, "photo.jpg");
    assert_eq!(result.image.unwrap_err(), "decode failed");
    assert!(thread.join().unwrap());

    let (sender, receiver) = mpsc::sync_channel(1);
    drop(receiver);
    assert!(!lanes::deliver(
        &sender,
        &eframe::egui::Context::default(),
        pinned_delivery_request(PreviewKind::PinnedNearby, CancellationToken::default()),
        (Err("decode failed".into()), None, None, None, (None, None)),
        None,
        None,
    ));
}
