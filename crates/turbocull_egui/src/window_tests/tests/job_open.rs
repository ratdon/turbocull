//! A sync, scan or file job opens its own session on its own thread (TASK_135, design
//! SYN-25): a slow open does not hold the window, and a failed open is reported once.

use super::page_worker::scanned_session;
use super::paths::{debug_context, scratch, stop_app};
use super::*;

/// Far below a stalled open, which waits until the gate is released.
const QUICK: Duration = Duration::from_secs(2);

/// Runs `step` in frames until `done`.
fn until(
    app: &mut DesktopApp,
    context: &eframe::egui::Context,
    done: impl Fn(&DesktopApp) -> bool,
    step: impl Fn(&mut DesktopApp, &eframe::egui::Ui),
) {
    let start = Instant::now();
    while !done(app) {
        let mut output = context.run_ui(Default::default(), |ui| step(app, ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "no result");
        std::thread::yield_now();
    }
}

#[test]
fn job_sessions_open_off_the_window_thread_and_a_failed_open_is_reported() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("job-open");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(scanned_session(&root, 3));
    app.folder_write_enabled = true;
    app.refresh_photos(&context);
    assert_eq!(app.photo_page.len(), 3);

    // Sync: a stalled open does not hold the window; released, the sync runs.
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    let start = Instant::now();
    app.begin_sync();
    assert!(
        start.elapsed() < QUICK,
        "the window waited for the sync's open"
    );
    for _ in 0..3 {
        let mut output = context.run_ui(Default::default(), |ui| app.check_sync(ui));
        output.textures_delta.clear();
    }
    assert!(app.pending_sync.is_some(), "the sync is still opening");
    drop(gate);
    until(
        &mut app,
        &context,
        |app| app.pending_sync.is_none(),
        |app, ui| app.check_sync(ui),
    );
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);

    // Sync: a failed open is reported, and nothing is held.
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    app.begin_sync();
    gate.fail_every_open();
    until(
        &mut app,
        &context,
        |app| app.pending_sync.is_none(),
        |app, ui| app.check_sync(ui),
    );
    let error = app.sync_error.clone().unwrap();
    assert!(
        error.contains("Cannot start database sync") && error.contains("injected open failure"),
        "{error}"
    );
    assert!(app.syncing_path.is_none() && app.sync_cancellation.is_none());

    // File job: the same, and its targets are no longer busy.
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    let targets: Vec<PhotoRecordKey> = app.photo_page.iter().map(record_key).collect();
    let start = Instant::now();
    app.start_job_for(
        FileJob::Xmp {
            action: XmpAction::Export,
            writes_allowed: false,
        },
        "XMP export",
        true,
        targets,
    );
    assert!(
        start.elapsed() < QUICK,
        "the window waited for the job's open"
    );
    assert!(app.pending_job.is_some() && !app.job_busy.is_empty());
    gate.fail_every_open();
    until(
        &mut app,
        &context,
        |app| app.pending_job.is_none(),
        |app, ui| app.check_job(ui),
    );
    let error = app.job_error.clone().unwrap();
    assert!(
        error.contains("Cannot start xmp export") && error.contains("injected open failure"),
        "{error}"
    );
    assert!(app.job_busy.is_empty() && app.job_cancellation.is_none());

    // Scan: a failed open ends the scan listing, so every photo is listed again.
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    let setup_wait = app.page_load.wait;
    app.page_load.wait = Duration::from_millis(50);
    let start = Instant::now();
    app.begin_scan(&context);
    app.page_load.wait = setup_wait;
    assert!(
        start.elapsed() < QUICK,
        "the window waited for the scan's open"
    );
    assert!(app.pending_scan.is_some());
    gate.fail_every_open();
    until(
        &mut app,
        &context,
        |app| app.pending_scan.is_none(),
        |app, ui| app.check_scan(ui),
    );
    let error = app.folder_error.clone().unwrap();
    assert!(
        error.contains("Cannot start source scan") && error.contains("injected open failure"),
        "{error}"
    );
    drop(app.folder.as_ref().unwrap().stall_worker_open());
    assert!(app.load_photo_page(PageRequest::First, PageTarget::First));
    assert_eq!(app.photo_page.len(), 3);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
