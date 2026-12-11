//! Plan B5f-5b-2: the reads the window draws every frame (name and leaf examples, local-copy
//! sync status) go through the database worker, never hold a frame on a stalled drive and
//! show the latest answer until a new one arrives.

use super::paths::{scratch, stop_app};
use super::*;

#[test]
fn per_frame_reads_go_through_the_worker_and_a_stall_does_not_hold_the_frame() {
    let _guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("frame-reads");
    let folder = root.join("photos");
    fs::create_dir(&folder).unwrap();
    let header = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("a.ARW"), &header).unwrap();
    fs::write(folder.join("b.ARW"), &header).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = true;
    app.name_template = "trip_{seq:3}".into();
    app.leaf_template = "{date}".into();
    app.sequence_start = 7;
    app.selection.insert(record_key(&photos[0]));
    // Starting the worker reads the window's connection once; the reads below do not.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    let since = Instant::now();

    assert_eq!(app.name_examples().unwrap(), ["a.ARW -> trip_007.ARW"]);
    assert_eq!(app.leaf_examples().unwrap(), ["a.ARW -> 2026-09-29/"]);
    let status = app.shown_sync_status().unwrap().unwrap();
    assert!(status.pending, "discovery is not published yet");
    let folder = app.folder.as_ref().unwrap();
    assert!(
        folder.database_unused_for(Instant::now()) >= since.elapsed(),
        "a per-frame read used the window's database"
    );

    // The worker answers nothing: the frame does not wait longer than the page wait.
    folder.hold_page_worker(true).unwrap();
    app.page_load.wait = Duration::from_millis(50);
    app.page_load.read_wait = Duration::from_millis(50);
    app.selection.clear();
    app.selection.insert(record_key(&photos[1]));
    let start = Instant::now();
    assert!(app.name_examples().unwrap().is_empty(), "no answer yet");
    assert!(app.leaf_examples().unwrap().is_empty());
    // The shown sync status stays and is not asked again within the refresh interval; the
    // idle sync starts from it.
    assert_eq!(app.shown_sync_status().unwrap().unwrap(), status);
    let idle = Duration::from_secs(app.settings.idle_sync_secs.into());
    app.last_activity = Instant::now() - idle;
    assert_eq!(app.maybe_idle_sync(Instant::now()), None);
    assert!(app.pending_sync.is_some(), "the idle sync started");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the frame waited for the drive"
    );
    let context = eframe::egui::Context::default();
    let synced = Instant::now();
    while app.pending_sync.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_sync(ui));
        output.textures_delta.clear();
        assert!(synced.elapsed() < Duration::from_secs(10), "sync timed out");
        std::thread::yield_now();
    }
    assert!(app.sync_error.is_none(), "{:?}", app.sync_error);
    // The finished sync dropped the shown status: it is asked again, and the idle sync polls.
    let start = Instant::now();
    assert!(app.shown_sync_status().is_none(), "asked again");
    assert_eq!(
        app.maybe_idle_sync(Instant::now()),
        Some(crate::app::page_load::PAGE_POLL),
        "polls until the status answers"
    );
    assert!(app.folder.as_ref().unwrap().frame_read_waiting());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the frame waited for the drive"
    );

    // The drive answers again: a later frame shows the answers for the new photo.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.wait = Duration::from_secs(10);
    app.page_load.read_wait = Duration::from_secs(10);
    let start = Instant::now();
    while app.folder.as_ref().unwrap().frame_read_waiting() {
        assert!(start.elapsed() < Duration::from_secs(10), "no answer");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.name_examples().unwrap(), ["b.ARW -> trip_007.ARW"]);
    assert!(
        !app.shown_sync_status().unwrap().unwrap().pending,
        "published"
    );

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
