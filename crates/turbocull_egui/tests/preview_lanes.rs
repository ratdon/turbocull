//! Foreground/background preview lanes (design Sections 2.1 and 5.1).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use turbocull_core::jobs::{CancellationToken, NavigationGate};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::{FolderSession, LocalStateAccess};
use turbocull_egui::preview_worker::{PreviewKind, PreviewResult, PreviewWorker};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

#[test]
fn visible_lane_decodes_a_jpeg_larger_than_the_fixed_limit() {
    let root = scratch();
    let folder = root.join("photos");
    let mut jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &[120_u8; 8 * 4 * 3],
            width: 8,
            pitch: 24,
            height: 4,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    // JPEG files may carry a trailer after the image. Cross the file-size bound
    // without depending on a large camera fixture.
    jpeg.resize(
        turbocull_core::decode_memory::DecodeLimits::FIXED.jpeg_bytes as usize + 1,
        0,
    );
    fs::write(folder.join("large.jpg"), jpeg).unwrap();
    let mut session = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_photos(&CancellationToken::default(), None, |_| {}, |_| {})
        .unwrap();
    let mut photos = session.reviewable_root_photos(None).unwrap();
    assert_eq!(photos.len(), 1);
    let mut worker = PreviewWorker::spawn(
        session.preview_reader().unwrap(),
        eframe::egui::Context::default(),
    )
    .unwrap();
    worker.request_visible(photos.pop().unwrap());
    let visible = next_viewer_result(&worker);
    drop(worker);
    drop(session);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(visible.kind, PreviewKind::Visible);
    let image = visible.image.unwrap();
    assert_eq!((image.source_width, image.source_height), (8, 4));
}

fn scratch() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "turbocull-lanes-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(path.join("photos")).unwrap();
    path
}

/// Minimal Sony ILCE-1 ARW header with an sRGB-tagged embedded JPEG at offset 148.
fn sony_arw(capture_time: &str) -> Vec<u8> {
    let pixels = vec![120_u8; 8 * 4 * 3];
    let preview = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 8,
            pitch: 24,
            height: 4,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(6u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x010fu16, 2u16, 5u32, 86u32.to_le_bytes()),
        (0x0110, 2, 7, 91u32.to_le_bytes()),
        (0x8769, 4, 1, 98u32.to_le_bytes()),
        (0x0201, 4, 1, 148u32.to_le_bytes()),
        (0x0202, 4, 1, (preview.len() as u32).to_le_bytes()),
        (0x0112, 3, 1, 1u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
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
    bytes.extend(capture_time.as_bytes());
    bytes.push(0);
    assert_eq!(bytes.len(), 148);
    bytes.extend(preview);
    bytes
}

fn next_result(worker: &PreviewWorker) -> PreviewResult {
    let start = Instant::now();
    loop {
        if let Ok(result) = worker.try_recv() {
            return result;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview timed out"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The next viewer result, ignoring independent thumbnail deliveries.
fn next_viewer_result(worker: &PreviewWorker) -> PreviewResult {
    loop {
        let result = next_result(worker);
        if !matches!(
            result.kind,
            PreviewKind::Thumbnail | PreviewKind::DerivedThumbnail | PreviewKind::Warming
        ) {
            return result;
        }
    }
}

#[test]
fn viewer_neighbour_queues_route_heif_only_to_full_detail() {
    let root = scratch();
    let folder = root.join("photos");
    fs::write(folder.join("a.ARW"), sony_arw("2026:09:29 12:00:00")).unwrap();
    let mut session = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let raw = session.reviewable_root_photos(None).unwrap().pop().unwrap();
    let mut heif = raw.clone();
    heif.relative_path = "not-read.HEIC".into();
    let mut worker = PreviewWorker::spawn(
        session.preview_reader().unwrap(),
        eframe::egui::Context::default(),
    )
    .unwrap();

    worker.request_nearby(&[heif.clone(), raw.clone()]);
    let skim = next_viewer_result(&worker);
    let pinned = worker.request_pinned_nearby(heif.clone(), u64::MAX);
    let pinned_result = pinned.map(|generation| {
        loop {
            let result = next_viewer_result(&worker);
            if result.kind == PreviewKind::PinnedNearby {
                assert_eq!(result.generation, generation);
                break result;
            }
        }
    });
    drop(worker);
    drop(session);
    fs::remove_dir_all(root).unwrap();

    assert_eq!(skim.kind, PreviewKind::Nearby);
    assert_eq!(skim.photo.relative_path, raw.relative_path);
    assert!(skim.image.is_ok());
    let result = pinned_result.expect("HEIF should queue through the full-detail lane");
    assert_eq!(result.photo.relative_path, heif.relative_path);
    assert!(result.image.is_err());
}

#[test]
fn pinned_neighbours_yield_to_visible_work_and_replace_obsolete_requests() {
    let root = scratch();
    let folder = root.join("photos");
    for (name, time) in [
        ("a.ARW", "2026:09:29 12:00:00"),
        ("b.ARW", "2026:09:29 12:00:01"),
        ("c.ARW", "2026:09:29 12:00:02"),
    ] {
        fs::write(folder.join(name), sony_arw(time)).unwrap();
    }
    let mut session = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = session.reviewable_root_photos(None).unwrap();
    let mut worker = PreviewWorker::spawn(
        session.preview_reader().unwrap(),
        eframe::egui::Context::default(),
    )
    .unwrap();
    worker.pause_background(Instant::now() + Duration::from_millis(300));
    let obsolete = worker
        .request_pinned_nearby(photos[1].clone(), 1024)
        .unwrap();
    worker.cancel_pinned_nearby(obsolete);
    let current = worker.request_pinned_nearby(photos[2].clone(), 4).unwrap();
    let queued = if worker.pinned_worker_count() > 1 {
        Some(
            worker
                .request_pinned_nearby(photos[1].clone(), 1024)
                .unwrap(),
        )
    } else {
        assert!(
            worker
                .request_pinned_nearby(photos[1].clone(), 1024)
                .is_none()
        );
        None
    };
    worker.request_visible_pinned(photos[0].clone());
    let visible = next_viewer_result(&worker);
    assert_eq!(visible.kind, PreviewKind::Visible);
    assert!(visible.image.is_ok());
    let first = next_viewer_result(&worker);
    let (refused, accepted) = match queued {
        Some(generation) => {
            let second = next_viewer_result(&worker);
            let (refused, accepted) = if first.generation == current {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(accepted.generation, generation);
            (refused, accepted)
        }
        None => {
            let generation = worker
                .request_pinned_nearby(photos[1].clone(), 1024)
                .unwrap();
            let accepted = next_viewer_result(&worker);
            assert_eq!(accepted.generation, generation);
            (first, accepted)
        }
    };
    assert_eq!(refused.kind, PreviewKind::PinnedNearby);
    assert_eq!(refused.generation, current);
    assert_ne!(refused.generation, obsolete);
    assert_eq!(refused.photo.relative_path, "c.ARW");
    assert!(refused.image.unwrap_err().contains("memory limit"));
    assert_eq!(accepted.kind, PreviewKind::PinnedNearby);
    let image = accepted.image.unwrap();
    assert_eq!((image.width, image.height), (8, 4));
    let source = sony_arw("2026:09:29 12:00:01");
    let expected = turbojpeg::decompress(&source[148..], turbojpeg::PixelFormat::RGBA).unwrap();
    assert_eq!(image.pixels.as_slice(), expected.pixels.as_slice());
    worker.request_thumbnails(&photos[..1], [4, 4]);
    let thumbnail = next_result(&worker);
    assert_eq!(thumbnail.kind, PreviewKind::Thumbnail);
    assert_eq!(thumbnail.image.unwrap().width, 4);
    worker.stop();
    let start = Instant::now();
    while !worker.is_stopped() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "lanes did not stop"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(worker);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_neighbours_wait_for_the_visible_photo_and_a_rapid_navigation_pause() {
    let root = scratch();
    let folder = root.join("photos");
    for (name, time) in [
        ("a.ARW", "2026:09:29 12:00:00"),
        ("b.ARW", "2026:09:29 12:00:01"),
        ("c.ARW", "2026:09:29 12:00:02"),
    ] {
        fs::write(folder.join(name), sony_arw(time)).unwrap();
    }
    let mut session = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = session.reviewable_root_photos(None).unwrap();
    let quiet = Duration::from_millis(400);
    let mut worker = PreviewWorker::spawn(
        session.preview_reader().unwrap(),
        eframe::egui::Context::default(),
    )
    .unwrap();

    let started = Instant::now();
    worker.pause_background(started + quiet);
    worker.request_visible(photos[0].clone());
    worker.request_nearby(&photos[1..]);
    let visible = next_result(&worker);
    assert_eq!(visible.kind, PreviewKind::Visible);
    assert!(visible.image.is_ok());
    // Rapid navigation extends the pause; an earlier deadline never shortens it.
    std::thread::sleep(Duration::from_millis(200));
    let renavigated = Instant::now();
    worker.pause_background(renavigated + quiet);
    worker.pause_background(renavigated);
    worker.cancel_visible();
    let first = next_result(&worker);
    assert_eq!(first.kind, PreviewKind::Nearby);
    assert_eq!(first.photo.relative_path, "b.ARW");
    assert!(first.image.is_ok());
    assert!(
        renavigated.elapsed() >= quiet,
        "{:?}",
        renavigated.elapsed()
    );
    assert!(started.elapsed() >= quiet + Duration::from_millis(200));
    let second = next_result(&worker);
    assert_eq!(
        (second.kind, second.photo.relative_path.as_str()),
        (PreviewKind::Nearby, "c.ARW")
    );

    // Without a pause, neighbours follow the visible photo at once.
    worker.request_visible(photos[1].clone());
    worker.request_nearby(&photos[2..]);
    let unpaused = Instant::now();
    assert_eq!(next_result(&worker).kind, PreviewKind::Visible);
    assert_eq!(next_result(&worker).kind, PreviewKind::Nearby);
    assert!(unpaused.elapsed() < quiet, "{:?}", unpaused.elapsed());

    // A replaced neighbour list drops queued work; stop releases both lanes.
    worker.request_nearby(&[]);
    worker.stop();
    let start = Instant::now();
    while !worker.is_stopped() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "lanes did not stop"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(worker);
    drop(session);
    let reopened = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_conversion_waits_while_the_lanes_load_the_visible_photo_and_neighbours_but_not_thumbnails() {
    let root = scratch();
    let folder = root.join("photos");
    for (name, time) in [
        ("a.ARW", "2026:09:29 12:00:00"),
        ("b.ARW", "2026:09:29 12:00:01"),
    ] {
        fs::write(folder.join(name), sony_arw(time)).unwrap();
    }
    let mut session = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = session.reviewable_root_photos(None).unwrap();
    let gate = NavigationGate::default();
    let job = CancellationToken::with_navigation(gate.clone(), None);
    let mut worker = PreviewWorker::spawn(
        session.preview_reader().unwrap(),
        eframe::egui::Context::default(),
    )
    .unwrap();
    worker.join_navigation_gate(&gate);
    assert_eq!(
        gate.hold(Instant::now()),
        None,
        "an idle viewer holds nothing"
    );
    // Grid thumbnails, queued or decoding, never hold a conversion (owner decision
    // 2026-10-26 (c)).
    worker.request_thumbnails(&photos, [160, 120]);
    assert_eq!(gate.hold(Instant::now()), None, "thumbnails hold nothing");

    // Queued neighbours behind a rapid-navigation pause hold a job until both are done.
    let paused = Instant::now() + Duration::from_millis(300);
    worker.pause_background(paused);
    worker.request_visible(photos[0].clone());
    worker.request_nearby(&photos[1..]);
    assert!(gate.hold(Instant::now()).is_some());
    let waiter = std::thread::spawn(move || job.yield_to_navigation());
    assert_eq!(next_viewer_result(&worker).kind, PreviewKind::Visible);
    assert_eq!(next_viewer_result(&worker).kind, PreviewKind::Nearby);
    let waited = waiter.join().unwrap();
    assert!(
        waited >= Duration::from_millis(250) && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    let start = Instant::now();
    while gate.hold(Instant::now()).is_some() {
        assert!(start.elapsed() < Duration::from_secs(5), "gate stayed busy");
        std::thread::sleep(Duration::from_millis(2));
    }

    // A stopped worker no longer holds a conversion, even with work queued.
    worker.request_nearby(&photos[..1]);
    worker.pause_background(Instant::now() + Duration::from_secs(60));
    worker.stop();
    assert_eq!(gate.hold(Instant::now()), None);
    let start = Instant::now();
    while !worker.is_stopped() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "lanes did not stop"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(worker);
    drop(session);
    fs::remove_dir_all(root).unwrap();
}
