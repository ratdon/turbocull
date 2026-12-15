//! Listing during a scan (design Section 8.2): the window keeps its session, lists the photos
//! the scan confirmed with the displayed photo kept, and commits ratings meanwhile.

use super::paths::{debug_context, frame_with, scratch, stop_app};
use super::*;
use crate::commands::Command;

/// A folder with three RAWs (A, B, C, in capture order) that have previews, scanned once.
fn scanned_folder(name: &str) -> (PathBuf, PathBuf, FolderSession) {
    let root = scratch(name);
    let (folder, locks) = (root.join("photos"), root.join("locks"));
    fs::create_dir_all(&folder).unwrap();
    let pixels = vec![120_u8; 16 * 8 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 16,
            height: 8,
            pitch: 48,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    for (name, time) in [
        ("A.ARW", b"2026:09:28 12:00:00\0"),
        ("B.ARW", b"2026:09:29 12:00:00\0"),
        ("C.ARW", b"2026:09:30 12:00:00\0"),
    ] {
        fs::write(folder.join(name), sony_arw_preview_at(time, &jpeg)).unwrap();
    }
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    (root, locks, session)
}

fn listed(app: &DesktopApp) -> Vec<&str> {
    app.photo_page
        .iter()
        .map(|photo| photo.relative_path.as_str())
        .collect()
}

/// Photos the current view lists (the page starts at the displayed photo).
fn view_count(app: &DesktopApp) -> usize {
    app.folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_count(&app.photo_view)
        .unwrap()
}

fn shown(app: &DesktopApp) -> Option<&str> {
    app.selected_photo
        .as_ref()
        .map(|photo| photo.relative_path.as_str())
}

#[test]
fn opening_scan_describes_supported_photos_without_naming_a_single_raw_format() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    frame_with(&mut app, &context, Vec::new());
    let header_bottom = || {
        eframe::egui::panel::PanelState::load(&context, eframe::egui::Id::new("commands"))
            .unwrap()
            .outer_rect
            .bottom()
    };
    let before_scan = header_bottom();
    app.scanning_path = Some(PathBuf::from("W".repeat(240)));
    let (_sender, receiver) = mpsc::channel();
    app.pending_scan = Some(receiver);

    frame_with(&mut app, &context, Vec::new());

    assert_eq!(
        super::paths::widgets(&context, "Scanning for supported photos...").len(),
        1
    );
    let [cancel] = super::paths::widgets(&context, "Cancel Scan")
        .try_into()
        .unwrap();
    assert!(cancel.bottom() <= before_scan);
    assert_eq!(header_bottom(), before_scan);
}

#[test]
fn photos_are_listed_as_the_scan_confirms_them_and_a_rating_meanwhile_commits() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, locks, mut session) = scanned_folder("scan-listing");
    let context = debug_context();
    session.begin_scan_listing().unwrap();
    let job = session.job_session(SqliteDurability::Full).unwrap();
    let folder_path = session.folder().to_path_buf();
    let (sender, receiver) = mpsc::channel();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder = Some(session);
    app.pending_scan = Some(receiver);
    app.scanning_path = Some(folder_path);
    app.scan_cancellation = Some(CancellationToken::default());
    app.scan_progress = Some(DiscoveryProgress {
        photos: 3,
        ..Default::default()
    });
    app.refresh_photos(&context);
    frame_with(&mut app, &context, Vec::new());
    assert!(listed(&app).is_empty(), "nothing is checked yet");
    assert!(
        super::paths::widgets(&context, "Cancel Scan").len() == 1,
        "the folder bar offers Cancel Scan beside the note"
    );

    sender
        .send(ScanEvent::Listed(vec!["B.ARW".into()]))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(listed(&app), ["B.ARW"]);
    assert_eq!(shown(&app), Some("B.ARW"));
    let start = std::time::Instant::now();
    while app.presented_photo.is_none() {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview timed out"
        );
        std::thread::yield_now();
    }
    app.run_command(Command::RateDisplayed(4), &context);
    assert!(
        app.command_state(Command::RenameSelected).is_err(),
        "file jobs wait for the scan"
    );
    app.begin_sync();
    assert_eq!(
        app.job_error.as_deref(),
        Some(crate::app::scan::SCAN_RUNNING)
    );

    // An earlier photo arrives: it is listed before the displayed one, which stays shown.
    sender
        .send(ScanEvent::Listed(vec!["A.ARW".into()]))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(view_count(&app), 2);
    assert_eq!(listed(&app), ["B.ARW"]);
    assert!(app.photo_page_has_previous, "A.ARW is listed before it");
    assert_eq!(shown(&app), Some("B.ARW"));

    sender
        .send(ScanEvent::Finished(
            job,
            Ok(DiscoveryProgress {
                photos: 3,
                checked: 3,
                existing: 3,
                complete: true,
                ..Default::default()
            }),
        ))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert!(app.pending_scan.is_none());
    assert!(!app.folder.as_ref().unwrap().scan_listing_limited());
    assert_eq!(view_count(&app), 3);
    assert_eq!(listed(&app), ["B.ARW", "C.ARW"]);
    assert_eq!(shown(&app), Some("B.ARW"));
    let rating = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "B.ARW")
        .unwrap()
        .rating;
    assert_eq!(rating, 4, "the rating made during the scan was committed");
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_rescan_keeps_the_window_session_and_a_cancel_lists_only_checked_photos() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, locks, session) = scanned_folder("scan-rescan");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder = Some(session);
    app.refresh_photos(&context);
    assert_eq!(listed(&app).len(), 3);

    app.run_command(Command::ScanPhotos, &context);
    assert!(app.folder.is_some() && app.pending_scan.is_some());
    let start = std::time::Instant::now();
    while app.pending_scan.is_some() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(20), "scan timed out");
        std::thread::yield_now();
    }
    assert_eq!(listed(&app), ["A.ARW", "B.ARW", "C.ARW"]);
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);

    // A cancelled scan keeps the listing limited to the photos it checked, and whole-folder
    // actions refuse until a complete scan.
    let folder = app.folder.as_mut().unwrap();
    folder.begin_scan_listing().unwrap();
    let job = folder.job_session(SqliteDurability::Full).unwrap();
    let (sender, receiver) = mpsc::channel();
    app.pending_scan = Some(receiver);
    app.scanning_path = Some(folder.folder().to_path_buf());
    app.scan_cancellation = Some(CancellationToken::default());
    sender
        .send(ScanEvent::Listed(vec!["C.ARW".into()]))
        .unwrap();
    sender
        .send(ScanEvent::Finished(
            job,
            Err(FolderSessionError::Provider(
                turbocull_core::filesystem::ProviderError::Cancelled,
            )),
        ))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert!(app.pending_scan.is_none());
    assert!(
        app.folder_error
            .as_deref()
            .unwrap()
            .contains("Scan cancelled")
    );
    assert!(app.folder.as_ref().unwrap().scan_listing_limited());
    assert_eq!(listed(&app), ["C.ARW"]);
    app.xmp_whole_folder = true;
    app.begin_xmp(XmpAction::Import);
    assert_eq!(
        app.job_error.as_deref(),
        Some(crate::app::scan::SCAN_INCOMPLETE)
    );
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

/// Starts a manual scan of the window's folder whose events the test sends.
fn manual_scan(app: &mut DesktopApp) -> mpsc::Sender<ScanEvent> {
    let folder = app.folder.as_mut().unwrap();
    folder.begin_scan_listing().unwrap();
    let (sender, receiver) = mpsc::channel();
    app.pending_scan = Some(receiver);
    app.scanning_path = Some(folder.folder().to_path_buf());
    app.scan_cancellation = Some(CancellationToken::default());
    sender
}

#[cfg(feature = "fault-injection")]
#[test]
fn confirmed_thumbnails_stay_drawn_until_the_next_scan_listing_is_ready() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, locks, session) = scanned_folder("scan-grid");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder = Some(session);
    let sender = manual_scan(&mut app);
    app.refresh_photos(&context);
    let grid_frame = |app: &mut DesktopApp| {
        let mut tiles = Vec::new();
        let mut output = context.run_ui(Default::default(), |ui| {
            tiles = app.photo_grid(ui).tiles;
        });
        output.textures_delta.clear();
        tiles.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
    };
    sender
        .send(ScanEvent::Listed(vec!["B.ARW".into()]))
        .unwrap();
    let start = Instant::now();
    while app.grid.textures.is_empty() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "no thumbnail");
        std::thread::yield_now();
    }
    let texture = app.grid.textures.values().next().unwrap().id();

    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.wait = Duration::ZERO;
    app.page_load.read_wait = Duration::ZERO;
    for path in ["A.ARW", "C.ARW"] {
        sender.send(ScanEvent::Listed(vec![path.into()])).unwrap();
        frame_with(&mut app, &context, Vec::new());
        assert_eq!(grid_frame(&mut app), ["B.ARW"]);
        assert_eq!(app.grid.textures.values().next().unwrap().id(), texture);
    }

    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.wait = Duration::from_secs(2);
    let start = Instant::now();
    loop {
        let tiles = grid_frame(&mut app);
        if tiles == ["A.ARW", "B.ARW", "C.ARW"] {
            break;
        }
        assert_eq!(tiles, ["B.ARW"], "the grid exposed a partial replacement");
        assert!(start.elapsed() < Duration::from_secs(10), "no new listing");
        std::thread::yield_now();
    }
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

fn finish_scan(app: &DesktopApp, sender: &mpsc::Sender<ScanEvent>, complete: bool) {
    let job = app
        .folder
        .as_ref()
        .unwrap()
        .job_session(SqliteDurability::Full)
        .unwrap();
    let result = if complete {
        sender
            .send(ScanEvent::Listed(vec![
                "A.ARW".into(),
                "B.ARW".into(),
                "C.ARW".into(),
            ]))
            .unwrap();
        Ok(DiscoveryProgress {
            photos: 3,
            checked: 3,
            existing: 3,
            complete: true,
            ..Default::default()
        })
    } else {
        Err(FolderSessionError::Provider(
            turbocull_core::filesystem::ProviderError::Cancelled,
        ))
    };
    sender.send(ScanEvent::Finished(job, result)).unwrap();
}

fn files_under(path: &std::path::Path) -> usize {
    fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| {
                let path = entry.path();
                if path.is_dir() { files_under(&path) } else { 1 }
            })
            .sum()
    })
}

#[test]
fn convert_during_a_scan_queues_and_starts_only_after_a_complete_scan() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, locks, session) = scanned_folder("scan-convert-queue");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.folder = Some(session);
    app.convert.root = root.join("out").display().to_string();
    app.convert.source.clear();

    // Queue, then Cancel: nothing starts.
    let sender = manual_scan(&mut app);
    app.convert_create_root = true;
    app.convert_dialog = true;
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(app.convert_queued.is_some() && !app.converting());
    assert!(!app.convert_dialog);
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(
        super::paths::widgets(&context, crate::app::conversion::QUEUED_LABEL).len(),
        1,
        "the job strip shows the queued conversion"
    );
    app.drop_queued_conversion("Queued JPEG conversion cancelled.");
    assert!(app.convert_queued.is_none() && !app.convert_create_root);

    // A cancelled scan leaves photos unchecked, so the queued conversion is dropped.
    app.convert_create_root = true;
    app.start_conversion_in(locks.clone());
    assert!(app.convert_queued.is_some());
    finish_scan(&app, &sender, false);
    frame_with(&mut app, &context, Vec::new());
    assert!(app.convert_queued.is_none() && !app.converting());
    assert!(
        app.convert_message
            .as_deref()
            .unwrap()
            .contains("did not start")
    );

    // After a complete scan the queued conversion starts with the same choices.
    let sender = manual_scan(&mut app);
    app.convert_create_root = true;
    app.start_conversion_in(locks.clone());
    assert!(app.convert_queued.is_some());
    finish_scan(&app, &sender, true);
    frame_with(&mut app, &context, Vec::new());
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(app.convert_queued.is_none() && app.converting());
    let start = std::time::Instant::now();
    while app.converting() {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "conversion timed out"
        );
        std::thread::yield_now();
    }
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert_eq!(files_under(&root.join("out")), 3, "every photo converted");
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
