//! Folder switches while a conversion, a file job or a scan runs, and Filter/Sort before a
//! folder opens (2026-11-24 (b) plan, B0).

use super::paths::{click, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use crate::app::switch::{AfterJob, CONVERSION_READS_FOLDER};
use std::path::Path;
use turbocull_egui::platform::locations::same_folder;

/// Two photo folders (`first` with two RAWs, `second` with one) and a lock directory.
pub(super) fn folders(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let root = scratch(name);
    let (first, second, locks) = (root.join("first"), root.join("second"), root.join("locks"));
    for path in [&first, &second] {
        fs::create_dir_all(path).unwrap();
    }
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
    fs::write(
        first.join("A.ARW"),
        sony_arw_preview_at(b"2026:09:28 12:00:00\0", &jpeg),
    )
    .unwrap();
    fs::write(
        first.join("B.ARW"),
        sony_arw_preview_at(b"2026:09:29 12:00:00\0", &jpeg),
    )
    .unwrap();
    fs::write(
        second.join("C.ARW"),
        sony_arw_preview_at(b"2026:09:30 12:00:00\0", &jpeg),
    )
    .unwrap();
    (root, first, second, locks)
}

pub(super) fn session(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
}

pub(super) fn wait_until(
    app: &mut DesktopApp,
    context: &eframe::egui::Context,
    what: &str,
    done: impl Fn(&DesktopApp) -> bool,
) {
    let start = std::time::Instant::now();
    while !done(app) {
        frame_with(app, context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{what} timed out"
        );
        std::thread::yield_now();
    }
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
}

pub(super) fn open_is(app: &DesktopApp, folder: &Path) -> bool {
    app.pending_scan.is_none()
        && app
            .folder
            .as_ref()
            .is_some_and(|open| same_folder(open.folder(), &folder.canonicalize().unwrap()))
}

pub(super) fn open_scanned(
    app: &mut DesktopApp,
    context: &eframe::egui::Context,
    folder: &Path,
    locks: &Path,
) {
    let (sender, receiver) = mpsc::sync_channel(1);
    sender.send(Ok(session(folder, locks))).unwrap();
    app.pending_folder = Some(receiver);
    wait_until(app, context, "open", |app| open_is(app, folder));
}

/// Clicks a button of a window or bar that appeared this frame: a new window is laid out
/// unseen in its first frame.
pub(super) fn click_new(app: &mut DesktopApp, context: &eframe::egui::Context, name: &str) {
    for _ in 0..3 {
        frame_with(app, context, Vec::new());
    }
    click(app, context, name);
}

#[test]
#[ignore = "needs libheif and owner HEIF samples: set TURBOCULL_LIBHEIF and TURBOCULL_HEIF_SAMPLES"]
fn mixed_heif_and_jpeg_share_the_viewport_and_keep_revisits_across_pin_changes() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("heif-revisit");
    let samples = PathBuf::from(std::env::var_os("TURBOCULL_HEIF_SAMPLES").unwrap());
    let source = fs::read_dir(samples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension().is_some_and(|extension| {
                ["heic", "heif", "hif"]
                    .iter()
                    .any(|ext| extension.eq_ignore_ascii_case(ext))
            })
        })
        .min()
        .expect("no HEIF samples");
    let heif_bytes = fs::copy(source, first.join("C.heic")).unwrap();
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &[120_u8; 16 * 8 * 3],
            width: 16,
            height: 8,
            pitch: 48,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    fs::write(first.join("D.jpg"), jpeg).unwrap();
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.grid.set_available_memory(Some(8 << 30));
    open_scanned(&mut app, &context, &first, &locks);
    let photo = |app: &DesktopApp, name: &str| {
        app.photo_page
            .iter()
            .find(|photo| photo.relative_path == name)
            .unwrap()
            .clone()
    };
    let heif = photo(&app, "C.heic");
    let jpeg = photo(&app, "D.jpg");
    let heif_key = preview_key(&heif);
    let reader = app.folder.as_ref().unwrap().preview_reader().unwrap();
    assert!(matches!(
        reader.load_with_metadata(
            &heif,
            turbocull_core::preview::PreviewPurpose::LargestOnly,
            &turbocull_core::jobs::CancellationToken::default(),
            Some(heif_bytes + 5),
        ),
        Err(turbocull_egui::platform::FolderSessionError::Preview(
            turbocull_core::preview::PreviewError::TooLarge,
        ))
    ));
    drop(reader);
    let shown = |app: &DesktopApp, path: &str| {
        app.presented_photo
            .as_ref()
            .is_some_and(|shown| shown.photo.relative_path == path && shown.viewport.is_some())
    };
    app.select_photo(jpeg.clone());
    wait_until(&mut app, &context, "JPEG viewport", |app| {
        shown(app, "D.jpg")
    });
    let start = std::time::Instant::now();
    while app.pinned_previews.ready_ram(&heif_key).is_none() {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "HEIF prefetch timed out"
        );
        std::thread::yield_now();
    }
    assert!(shown(&app, "D.jpg"));

    app.select_photo(heif.clone());
    app.present_pinned_ram(&context);
    assert!(shown(&app, "C.heic"));
    wait_until(&mut app, &context, "HEIF viewport", |app| {
        shown(app, "C.heic") || app.image_error.is_some()
    });
    assert!(shown(&app, "C.heic"), "{:?}", app.image_error);
    let pixels = app
        .presented_photo
        .as_ref()
        .unwrap()
        .pixels
        .clone()
        .unwrap();
    app.pinned_zoom = Some(app.zoom);
    app.select_photo(jpeg.clone());
    app.toggle_pinned_preview();
    app.select_photo(heif.clone());
    assert!(app.presented_photo.is_none());
    app.present_pinned_ram(&context);
    assert!(shown(&app, "C.heic"));
    assert!(std::sync::Arc::ptr_eq(
        &pixels,
        app.presented_photo
            .as_ref()
            .unwrap()
            .pixels
            .as_ref()
            .unwrap()
    ));

    app.grid.set_available_memory(Some(0));
    frame_with(&mut app, &context, Vec::new());
    assert!(shown(&app, "C.heic"));
    app.select_photo(jpeg.clone());
    wait_until(&mut app, &context, "JPEG at zero headroom", |app| {
        shown(app, "D.jpg")
    });
    app.select_photo(heif.clone());
    assert!(app.presented_photo.is_none());
    app.edit_presented(PhotoDecision::Rating(5));
    app.select_photo(jpeg);
    wait_until(&mut app, &context, "JPEG after reversal", |app| {
        shown(app, "D.jpg")
    });
    assert_eq!(photo(&app, "C.heic").rating, 0);
    assert_eq!(photo(&app, "D.jpg").rating, 0);

    app.select_photo(heif);
    assert!(app.presented_photo.is_none());
    app.open_from_browser(second.clone(), &context);
    wait_until(&mut app, &context, "second folder", |app| {
        open_is(app, &second)
    });
    wait_until(&mut app, &context, "second photo", |app| {
        app.viewer_view().is_some()
    });
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        "C.ARW"
    );
    assert!(app.pinned_previews.ready_ram(&heif_key).is_none());
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_folder_switch_clears_pinned_zoom_and_pan_but_a_refresh_keeps_it() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("switch-pinned-zoom");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.settings.viewer.initial_view = InitialView::FitWidth;
    open_scanned(&mut app, &context, &first, &locks);
    let view = turbocull_core::inspection::View::new([800.0, 400.0], [1600, 800], 1.0).unwrap();
    app.change_zoom(&view, |zoom| {
        zoom.zoom_to(&view, 2.0, None);
        zoom.pan(&view, [-100.0, 0.0]);
    });
    let framing = app.zoom;
    assert!(framing.center()[0] > 0.5);
    app.pinned_zoom = Some(framing);

    app.refresh_photos(&context);
    assert_eq!(app.pinned_zoom, Some(framing));
    assert_eq!(app.zoom, framing);
    app.open_from_browser(first.clone(), &context);
    assert_eq!(app.pinned_zoom, Some(framing));

    app.open_from_browser(second.clone(), &context);
    wait_until(&mut app, &context, "second folder", |app| {
        open_is(app, &second)
    });
    wait_until(&mut app, &context, "second photo", |app| {
        app.viewer_view().is_some()
    });
    assert_eq!(app.pinned_zoom, None);
    assert_eq!(app.zoom_follow, Some(InitialView::FitWidth));
    assert_eq!(
        app.zoom,
        Zoom::initial(&app.viewer_view().unwrap(), InitialView::FitWidth, 100)
    );
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_conversion_never_blocks_a_folder_switch_and_its_folder_stays_closed_until_it_ends() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("switch-convert");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    open_scanned(&mut app, &context, &first, &locks);
    // A conversion of the open folder holds the folder lock through its own reader.
    let reader = app.folder.as_ref().unwrap().preview_reader().unwrap();
    let (sender, receiver) = mpsc::sync_channel(4);
    app.add_conversion(
        receiver,
        app.folder.as_ref().unwrap().folder().to_path_buf(),
        &PathBuf::new(),
        Default::default(),
    );
    assert!(app.converting_open_folder());
    app.layout.fullscreen = true;

    app.open_from_browser(second.clone(), &context);
    assert!(
        app.close_request.is_none(),
        "no close prompt for a conversion"
    );
    wait_until(&mut app, &context, "switch", |app| open_is(app, &second));
    assert!(
        !app.layout.fullscreen,
        "the closed folder's viewer leaves fullscreen"
    );
    assert!(app.converting() && !app.converting_open_folder());
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    assert!(
        !widgets(&context, "Cancel").is_empty(),
        "the job strip still offers Cancel"
    );

    // The folder being converted cannot be opened while the conversion reads it.
    app.open_from_browser(first.clone(), &context);
    assert_eq!(app.browser.status.as_deref(), Some(CONVERSION_READS_FOLDER));
    assert!(app.close_request.is_none() && open_is(&app, &second));
    app.open_folder_at(first.clone(), LocalStateAccess::Open);
    assert_eq!(app.folder_error.as_deref(), Some(CONVERSION_READS_FOLDER));
    assert!(app.pending_folder.is_none());
    app.folder_error = None;
    // Quitting still asks.
    assert!(!app.request_close(CloseTarget::App));
    app.resolve_close(false, false);

    sender
        .send(ConvertEvent::Finished(Box::new(
            Ok(ExportReport::default()),
        )))
        .unwrap();
    drop(reader);
    wait_until(&mut app, &context, "conversion end", |app| {
        !app.converting()
    });
    app.open_from_browser(first.clone(), &context);
    wait_until(&mut app, &context, "reopen", |app| open_is(app, &first));
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wait_and_close_keeps_the_folder_open_until_the_job_ends_and_the_user_chooses() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("switch-job");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    open_scanned(&mut app, &context, &first, &locks);
    let wait_for_job = |app: &mut DesktopApp| {
        let (sender, receiver) = mpsc::sync_channel::<JobEvent>(1);
        app.pending_job = Some(receiver);
        app.job_label = "Copying";
        app.open_from_browser(second.clone(), &context);
        assert_eq!(app.close_request, Some(CloseTarget::Folder));
        click_new(app, &context, "Wait and Close");
        assert!(app.close_request.is_none() && app.close_after_jobs.is_none());
        assert_eq!(
            app.switch.after_job,
            Some(AfterJob {
                open: Some(second.clone()),
                label: "Copying"
            })
        );
        sender
    };

    // Don't Close while the job runs drops the switch.
    let sender = wait_for_job(&mut app);
    click_new(&mut app, &context, "Don't Close");
    assert!(app.switch.after_job.is_none() && open_is(&app, &first));
    drop(sender);
    wait_until(&mut app, &context, "job end", |app| {
        app.pending_job.is_none()
    });
    app.blocking_failures.clear();

    // The folder never closes under the user; Stay keeps it.
    let sender = wait_for_job(&mut app);
    drop(sender);
    wait_until(&mut app, &context, "job end", |app| {
        app.pending_job.is_none()
    });
    app.blocking_failures.clear();
    for _ in 0..4 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(open_is(&app, &first) && app.switch.after_job.is_some());
    click_new(&mut app, &context, "Stay");
    assert!(app.switch.after_job.is_none() && open_is(&app, &first));

    // Open Now switches.
    let sender = wait_for_job(&mut app);
    drop(sender);
    wait_until(&mut app, &context, "job end", |app| {
        app.pending_job.is_none()
    });
    app.blocking_failures.clear();
    click_new(&mut app, &context, "Open second Now");
    wait_until(&mut app, &context, "switch", |app| open_is(app, &second));
    assert!(app.switch.after_job.is_none());
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn opening_another_folder_during_a_scan_asks_before_cancelling_it() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("switch-scan");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    let (sender, receiver) = mpsc::sync_channel(1);
    let token = CancellationToken::default();
    app.pending_scan = Some(receiver);
    app.scanning_path = Some(first.canonicalize().unwrap());
    app.scan_cancellation = Some(token.clone());
    assert!(
        app.command_state(crate::commands::Command::OpenFolder)
            .is_ok()
    );

    #[cfg(unix)]
    {
        let alias = root.join("first-alias");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        app.open_from_browser(alias, &context);
        assert_eq!(
            app.browser.status.as_deref(),
            Some("This folder is already open.")
        );
        assert!(app.switch.scan_prompt.is_none() && !token.is_cancelled());
    }

    app.open_from_browser(first.canonicalize().unwrap(), &context);
    assert_eq!(
        app.browser.status.as_deref(),
        Some("This folder is already open.")
    );
    app.open_from_browser(first.clone(), &context);
    assert_eq!(
        app.browser.status.as_deref(),
        Some("This folder is already open.")
    );
    app.open_from_browser(second.clone(), &context);
    assert_eq!(app.switch.scan_prompt.as_deref(), Some(second.as_path()));
    click_new(&mut app, &context, "Keep Scanning");
    assert!(app.switch.scan_prompt.is_none() && !token.is_cancelled());

    app.open_from_browser(second.clone(), &context);
    click_new(&mut app, &context, "Cancel Scan and Open");
    assert!(token.is_cancelled() && app.switch.after_scan == Some(CloseTarget::Folder));
    sender
        .send(ScanEvent::Finished(
            session(&first, &locks),
            Err(FolderSessionError::Provider(
                turbocull_core::filesystem::ProviderError::Cancelled,
            )),
        ))
        .unwrap();
    wait_until(&mut app, &context, "switch", |app| open_is(app, &second));
    assert!(app.switch.after_scan.is_none());
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn filter_and_sort_show_before_a_folder_opens_and_the_first_listing_uses_them() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, _, locks) = folders("switch-filter");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(widgets(&context, "Filter").len(), 1);
    assert_eq!(widgets(&context, "Sort").len(), 1);
    app.apply_view(PhotoView {
        filter: turbocull_core::review::PhotoFilter {
            tag: TagFilter::Tagged,
            ..Default::default()
        },
        ..Default::default()
    });
    open_scanned(&mut app, &context, &first, &locks);
    assert!(app.photo_page.is_empty(), "no photo is kept yet");
    assert_eq!(app.filter_hidden_photos, Some(2));
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
