//! The database worker's own start (plan B5f-4): the worker checks the folder identity and
//! opens its connection on its own thread, so a slow open does not hold the window, and a
//! failed open is reported once and retried at the next request.

use super::page_worker::scanned_session;
use super::paths::{debug_context, frame_with, scratch, stop_app};
use super::*;
use turbocull_egui::constants::DRIVE_NOT_RESPONDING_AFTER;

fn listed_first(app: &DesktopApp) -> &str {
    app.photo_page[0].relative_path.as_str()
}

#[test]
fn the_worker_opens_its_connection_off_the_window_thread_and_a_failed_open_is_reported() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("worker-start");
    let session = scanned_session(&root, 150);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    assert_eq!(listed_first(&app), "P000.ARW");
    let later = || Instant::now() + DRIVE_NOT_RESPONDING_AFTER + Duration::from_secs(1);

    // The next worker's open stalls: the page move returns at once and the shown page stays.
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    app.page_load.wait = Duration::from_millis(50);
    let start = Instant::now();
    app.next_photo_page();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited for the open"
    );
    assert!(app.page_load.pending.is_some());
    assert!(
        app.drive_not_responding(later()).is_some(),
        "a stalled open counts as an unanswered request"
    );
    for _ in 0..3 {
        let start = Instant::now();
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(2), "the frame waited");
    }
    assert_eq!(listed_first(&app), "P000.ARW");

    // The open ends: the page is adopted.
    drop(gate);
    let start = Instant::now();
    while app.page_load.pending.is_some() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late page");
        std::thread::yield_now();
    }
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(listed_first(&app), "P128.ARW");

    // Draw only the grid so a folder-bar status refresh cannot take the one-shot failure.
    let draw_grid = |app: &mut DesktopApp| {
        let mut output = context.run_ui(Default::default(), |ui| {
            app.photo_grid(ui);
        });
        output.textures_delta.clear();
    };
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    app.grid.invalidate();
    draw_grid(&mut app);
    assert!(app.grid_busy(), "the grid did not request a listing");
    gate.fail();

    // The grid shows the reason once, and no frame sends again.
    let start = Instant::now();
    while app.grid.error().is_none() {
        draw_grid(&mut app);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no listing error"
        );
        std::thread::yield_now();
    }
    let error = app.grid.error().unwrap().to_owned();
    assert!(
        error.contains("could not be opened") && error.contains("injected open failure"),
        "{error}"
    );
    for _ in 0..3 {
        draw_grid(&mut app);
        assert!(!app.grid_busy(), "the grid sent again");
        assert_eq!(app.grid.error(), Some(error.as_str()));
    }
    assert!(app.drive_not_responding(later()).is_none());
    assert_eq!(listed_first(&app), "P128.ARW", "the shown page stays");

    // The next request starts a worker again, and its open succeeds.
    app.page_load.wait = Duration::from_secs(10);
    assert!(app.load_photo_page(PageRequest::First, PageTarget::First));
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(listed_first(&app), "P000.ARW");

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
