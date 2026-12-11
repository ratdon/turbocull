//! Rotate (owner decision 2026-10-22; design Section 13.5): an untagged plain JPEG is turned
//! losslessly and saved in place with its decisions kept; tagged JPEGs, RAWs, partial-block
//! JPEGs and read-only folders turn on screen only, and the turn ends with the photo.

use super::*;
use crate::platform::rotate::RotateOutcome;
use turbocull_core::rotation::{DisplayOnlyReason, QuarterTurns};

fn gradient_jpeg(width: usize, height: usize) -> Vec<u8> {
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|index| {
            let (x, y) = (index % width, index / width);
            [(x * 5) as u8, (y * 7) as u8, ((x + y) * 3) as u8]
        })
        .collect();
    let mut compressor = turbojpeg::Compressor::new().unwrap();
    compressor.set_subsamp(turbojpeg::Subsamp::Sub2x2).unwrap();
    compressor
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap()
}

/// A camera EXIF block with an Orientation tag in IFD0 before the Exif IFD.
fn header_with_orientation(capture_time: &[u8; 20], orientation: u16) -> Vec<u8> {
    // IFD0 at 8: 2 count + 3 entries + 4 next = 42, so the Exif IFD starts at 50 and its
    // capture time at 68.
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(3u16.to_le_bytes());
    let mut short = [0u8; 4];
    short[..2].copy_from_slice(&orientation.to_le_bytes());
    for (tag, format, count, value) in [
        (0x0110u16, 2u16, 4u32, *b"cam\0"),
        (0x0112, 3, 1, short),
        (0x8769, 4, 1, 50u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(0x9003u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(68u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    assert_eq!(bytes.len(), 68);
    bytes.extend(capture_time);
    bytes
}

fn test_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "turbocull-rotate-{name}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ))
}

fn scanned(folder: &std::path::Path, locks: &std::path::Path) -> FolderSession {
    let mut owner = FolderSession::open_in(folder, locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    owner
}

fn wait_presented(app: &mut DesktopApp, context: &eframe::egui::Context, name: &str) {
    let start = std::time::Instant::now();
    while app
        .presented_photo
        .as_ref()
        .is_none_or(|shown| shown.photo.relative_path != name)
    {
        app.check_previews(context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{name} preview timed out"
        );
        std::thread::yield_now();
    }
}

fn finish_job(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "rotate timed out"
        );
        std::thread::yield_now();
    }
}

fn shut_down(mut app: DesktopApp, root: &std::path::Path) {
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown timed out"
            );
            std::thread::yield_now();
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_untagged_jpeg_is_turned_losslessly_in_place_and_keeps_its_decision() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = test_root("saved");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let original = jpeg_with_exif(
        gradient_jpeg(48, 32),
        &synthetic_arw_header_at(b"2026:09:30 09:00:00\0"),
    );
    fs::write(folder.join("P.jpg"), &original).unwrap();
    // A staged result an interrupted Rotate left behind is removed by the next one.
    fs::write(folder.join(".turbocull-rotate-1-2.tmp"), b"partial").unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(scanned(&folder, &locks));
    app.folder_write_enabled = true;
    app.refresh_photos(&context);
    wait_presented(&mut app, &context, "P.jpg");
    assert!(app.edit_presented(PhotoDecision::Rating(4)));
    let version_before = app.photo_page[0].file_version.clone();

    app.run_command(commands::Command::RotateClockwise, &context);
    assert!(app.pending_job.is_some(), "{:?}", app.job_error);
    finish_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.contains("saved")),
        "{:?}",
        app.job_message
    );
    let saved = fs::read(folder.join("P.jpg")).unwrap();
    let header = turbojpeg::read_header(&saved).unwrap();
    assert_eq!((header.width, header.height), (32, 48));
    // Lossless: three more quarter turns give back exactly the original pixels.
    let mut transformer = turbojpeg::Transformer::new().unwrap();
    let back = transformer
        .transform_to_vec(
            &turbojpeg::Transform::op(turbojpeg::TransformOp::Rot270),
            &saved,
        )
        .unwrap();
    assert_eq!(
        turbojpeg::decompress(&back, turbojpeg::PixelFormat::RGB)
            .unwrap()
            .pixels,
        turbojpeg::decompress(&original, turbojpeg::PixelFormat::RGB)
            .unwrap()
            .pixels
    );
    // The same record, with its decision and a new file version; no staged file is left.
    assert_eq!(app.photo_page.len(), 1);
    assert_eq!(app.photo_page[0].relative_path, "P.jpg");
    assert_eq!(app.photo_page[0].rating, 4);
    assert_ne!(app.photo_page[0].file_version, version_before);
    let leftovers: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".turbocull-rotate-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    wait_presented(&mut app, &context, "P.jpg");
    assert_eq!(app.presented_photo.as_ref().unwrap().source_size, [32, 48]);
    assert_eq!(app.display_turns(), QuarterTurns::NONE);
    shut_down(app, &root);
}

#[test]
fn tagged_partial_block_and_read_only_jpegs_turn_on_screen_until_another_photo_is_shown() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = test_root("display");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let tagged = jpeg_with_exif(
        gradient_jpeg(48, 32),
        &header_with_orientation(b"2026:09:30 09:00:00\0", 1),
    );
    let partial = jpeg_with_exif(
        gradient_jpeg(48, 24),
        &synthetic_arw_header_at(b"2026:09:30 09:00:05\0"),
    );
    fs::write(folder.join("A.jpg"), &tagged).unwrap();
    fs::write(folder.join("B.jpg"), &partial).unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(scanned(&folder, &locks));
    app.folder_write_enabled = true;
    app.refresh_photos(&context);
    wait_presented(&mut app, &context, "A.jpg");

    for expected in [1, 2] {
        app.run_command(commands::Command::RotateClockwise, &context);
        finish_job(&mut app, &context);
        assert!(app.job_error.is_none(), "{:?}", app.job_error);
        assert_eq!(app.display_turns().count(), expected);
    }
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.contains("orientation tag")),
        "{:?}",
        app.job_message
    );
    app.run_command(commands::Command::RotateClockwise, &context);
    finish_job(&mut app, &context);
    assert_eq!(app.turned_source_size(), Some([32, 48]));
    assert_eq!(fs::read(folder.join("A.jpg")).unwrap(), tagged);

    app.move_photo(true);
    wait_presented(&mut app, &context, "B.jpg");
    app.check_previews(&context);
    assert!(app.display_turn.is_none(), "the turn ends with its photo");
    app.run_command(commands::Command::RotateClockwise, &context);
    finish_job(&mut app, &context);
    assert_eq!(app.display_turns().count(), 1);
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.contains("edge pixels")),
        "{:?}",
        app.job_message
    );
    assert_eq!(fs::read(folder.join("B.jpg")).unwrap(), partial);

    // A read-only folder turns even a saveable JPEG on screen only, with no file job.
    app.folder_write_enabled = false;
    app.run_command(commands::Command::RotateClockwise, &context);
    assert!(app.pending_job.is_none());
    assert_eq!(app.display_turns().count(), 2);
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.contains("read-only")),
        "{:?}",
        app.job_message
    );
    assert_eq!(fs::read(folder.join("B.jpg")).unwrap(), partial);
    shut_down(app, &root);
}

#[test]
fn a_raw_turns_on_screen_only_without_a_file_job() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = test_root("raw");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let raw = sony_arw_preview_at(b"2026:09:30 09:00:00\0", &gradient_jpeg(48, 32));
    fs::write(folder.join("R.ARW"), &raw).unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(scanned(&folder, &locks));
    app.folder_write_enabled = true;
    app.refresh_photos(&context);
    wait_presented(&mut app, &context, "R.ARW");
    app.run_command(commands::Command::RotateClockwise, &context);
    assert!(app.pending_job.is_none());
    assert_eq!(app.display_turns().count(), 1);
    assert_eq!(app.turned_source_size(), Some([32, 48]));
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.contains("RAW files are never changed")),
        "{:?}",
        app.job_message
    );
    assert_eq!(fs::read(folder.join("R.ARW")).unwrap(), raw);
    shut_down(app, &root);
}

#[test]
fn a_jpeg_changed_since_it_was_listed_is_refused_unchanged() {
    let root = test_root("changed");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let exif = synthetic_arw_header_at(b"2026:09:30 09:00:00\0");
    fs::write(
        folder.join("P.jpg"),
        jpeg_with_exif(gradient_jpeg(48, 32), &exif),
    )
    .unwrap();
    let mut owner = scanned(&folder, &locks);
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    let edited = jpeg_with_exif(gradient_jpeg(64, 32), &exif);
    fs::write(folder.join("P.jpg"), &edited).unwrap();
    let result = owner.rotate_clockwise(&photo, true, &CancellationToken::default());
    assert!(
        matches!(
            result,
            Err(FolderSessionError::Database(
                DatabaseError::FileVersionMismatch
            ))
        ),
        "{result:?}"
    );
    assert_eq!(fs::read(folder.join("P.jpg")).unwrap(), edited);

    // After a rescan the same file rotates; the record listed before the save is now stale,
    // so a second Rotate from it is refused rather than turning the file twice.
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    assert_eq!(
        owner
            .rotate_clockwise(&photo, true, &CancellationToken::default())
            .unwrap(),
        RotateOutcome::Saved
    );
    let saved = fs::read(folder.join("P.jpg")).unwrap();
    assert!(matches!(
        owner.rotate_clockwise(&photo, true, &CancellationToken::default()),
        Err(FolderSessionError::Database(
            DatabaseError::FileVersionMismatch
        ))
    ));
    assert_eq!(fs::read(folder.join("P.jpg")).unwrap(), saved);
    let current = owner.reviewable_root_photos(None).unwrap().remove(0);
    assert_eq!(current.metadata_hash, photo.metadata_hash);
    assert_ne!(current.file_version, photo.file_version);
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_read_only_rotation_reports_display_only_before_any_write() {
    let root = test_root("read-only");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let bytes = jpeg_with_exif(
        gradient_jpeg(48, 32),
        &synthetic_arw_header_at(b"2026:09:30 09:00:00\0"),
    );
    fs::write(folder.join("P.jpg"), &bytes).unwrap();
    let mut owner = scanned(&folder, &locks);
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    assert_eq!(
        owner
            .rotate_clockwise(&photo, false, &CancellationToken::default())
            .unwrap(),
        RotateOutcome::DisplayOnly(DisplayOnlyReason::ReadOnlyFolder)
    );
    assert_eq!(fs::read(folder.join("P.jpg")).unwrap(), bytes);
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

/// Camera EXIF with a ColorSpace tag in the Exif IFD and no ICC profile.
fn header_with_colour_space(
    capture_time: &[u8; 20],
    colour_space: u16,
    orientation: u16,
) -> Vec<u8> {
    // IFD0 at 8 ends at 50; the Exif IFD (2 entries) ends at 80, where the capture time is.
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(3u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x0110u16, 2u16, 4u32, *b"cam\0"),
        (0x0112, 3, 1, u32::from(orientation).to_le_bytes()),
        (0x8769, 4, 1, 50u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x9003u16, 2u16, 20u32, 80u32),
        (0xa001, 3, 1, u32::from(colour_space)),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0u32.to_le_bytes());
    assert_eq!(bytes.len(), 80);
    bytes.extend(capture_time);
    bytes
}

/// Owner decision 2026-11-24 (b) (3), plan B6a: an out-of-range orientation shows unrotated
/// and an unverified colour space shows as sRGB, each with a badge and one Problems entry,
/// however often the photo is shown.
#[test]
fn an_invalid_orientation_and_an_unverified_colour_space_show_marked_with_one_problem_each() {
    let _guard = PREVIEW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = test_root("caveats");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let sideways = jpeg_with_exif(
        gradient_jpeg(48, 32),
        &header_with_orientation(b"2026:09:30 09:00:00\0", 9),
    );
    let adobe = jpeg_with_exif(
        gradient_jpeg(48, 32),
        &header_with_colour_space(b"2026:09:30 09:00:05\0", 2, 6),
    );
    fs::write(folder.join("A.jpg"), &sideways).unwrap();
    fs::write(folder.join("B.jpg"), &adobe).unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(Some(8 << 30));
    app.grid.apply_budget(&app.settings);
    app.folder = Some(scanned(&folder, &locks));
    app.refresh_photos(&context);
    let entries = |app: &DesktopApp, kind: ProblemKind| -> Vec<(String, u64)> {
        app.problems
            .entries()
            .filter(|(_, entry)| entry.kind == kind)
            .map(|(_, entry)| (entry.subject.clone().unwrap_or_default(), entry.count))
            .collect()
    };

    wait_presented(&mut app, &context, "A.jpg");
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.source_size, [48, 32], "shown unrotated");
    assert!(shown.caveats.orientation_ignored && !shown.caveats.colour_unverified);
    let key = preview_key(
        app.photo_page
            .iter()
            .find(|photo| photo.relative_path == "B.jpg")
            .unwrap(),
    );
    let start = Instant::now();
    let (cached, source) = loop {
        app.check_previews(&context);
        if let Some(cached) = app.pinned_previews.ready_ram(&key) {
            break cached;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "JPEG did not prefetch"
        );
        std::thread::yield_now();
    };
    assert_eq!(source, [32, 48]);
    app.move_photo(true);
    wait_presented(&mut app, &context, "B.jpg");
    let shown = app.presented_photo.as_ref().unwrap();
    assert_eq!(shown.source_size, source);
    assert!(std::sync::Arc::ptr_eq(
        shown.pixels.as_ref().unwrap(),
        &cached.pixels
    ));
    assert!(shown.caveats.colour_unverified && !shown.caveats.orientation_ignored);
    for _ in 0..2 {
        app.move_photo(false);
        wait_presented(&mut app, &context, "A.jpg");
        app.move_photo(true);
        wait_presented(&mut app, &context, "B.jpg");
    }
    assert_eq!(
        entries(&app, ProblemKind::OrientationIgnored),
        [("A.jpg".to_owned(), 1)]
    );
    assert_eq!(
        entries(&app, ProblemKind::ColourUnverified),
        [("B.jpg".to_owned(), 1)]
    );
    assert_eq!(fs::read(folder.join("A.jpg")).unwrap(), sideways);
    assert_eq!(fs::read(folder.join("B.jpg")).unwrap(), adobe);
    shut_down(app, &root);
}
