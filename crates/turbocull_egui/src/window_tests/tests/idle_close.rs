//! Idle close of the direct-mode folder database (design Section 14.0 item 9): after a period
//! without input the window closes `.turbocull.db`, keeps the folder lock, and the next
//! database use reopens the file.

use super::paths::{debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use crate::commands::Command;
use turbocull_egui::constants::IDLE_DATABASE_CLOSE;

fn idle_closed(app: &DesktopApp) -> bool {
    app.folder.as_ref().unwrap().database_idle_closed()
}

/// Every recorded failure, repeats included. The Problems log groups a repeat of one kind
/// and subject into its entry, so a failure per frame raises this sum, not the entry count.
fn all_repeats(app: &DesktopApp) -> u64 {
    app.problems.entries().map(|(_, entry)| entry.count).sum()
}

/// Recorded database failures, repeats included. A listing refused during a stall may add
/// its own entry beside these (one per source).
fn database_failures(app: &DesktopApp) -> u64 {
    app.problems
        .entries()
        .filter(|(_, entry)| entry.kind == ProblemKind::DatabaseFailed)
        .map(|(_, entry)| entry.count)
        .sum()
}

fn rating(app: &DesktopApp, path: &str) -> u8 {
    app.folder
        .as_ref()
        .unwrap()
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == path)
        .unwrap()
        .rating
}

/// Runs the frame's idle check at a time when the user and the database were idle long enough.
fn close_when_idle(app: &mut DesktopApp) {
    let later = Instant::now() + IDLE_DATABASE_CLOSE + Duration::from_secs(1);
    assert_eq!(app.maybe_idle_close(later), None);
}

fn wait_for_grid(app: &mut DesktopApp, context: &eframe::egui::Context, shown: &str) {
    let start = Instant::now();
    while app.grid.index_position(shown).is_none()
        || app.grid_busy()
        || app.page_load.pending.is_some()
    {
        frame_with(app, context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "grid listing");
        std::thread::yield_now();
    }
}

/// An open direct-mode folder of two ARWs, with every thumbnail arrived.
struct Opened {
    app: DesktopApp,
    context: eframe::egui::Context,
    root: PathBuf,
    folder: PathBuf,
    locks: PathBuf,
    originals: Vec<(&'static str, Vec<u8>)>,
    shown: String,
}

fn open_direct_folder(name: &str) -> Opened {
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
    let mut originals = Vec::new();
    for (name, time) in [
        ("A.ARW", b"2026:09:28 12:00:00\0"),
        ("B.ARW", b"2026:09:29 12:00:00\0"),
    ] {
        let bytes = sony_arw_preview_at(time, &jpeg);
        fs::write(folder.join(name), &bytes).unwrap();
        originals.push((name, bytes));
    }
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.folder_path = folder.display().to_string();
    app.open_folder();
    let start = Instant::now();
    while app.folder.is_none()
        || app.pending_folder.is_some()
        || app.pending_scan.is_some()
        || app.presented_photo.is_none()
    {
        frame_with(&mut app, &context, Vec::new());
        assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
        assert!(start.elapsed() < Duration::from_secs(20), "open timed out");
        std::thread::yield_now();
    }
    app.convert_dialog = false;
    assert!(app.folder.as_ref().unwrap().is_direct());
    // A thumbnail that arrives is a database action; let them all arrive first.
    let start = Instant::now();
    while !app
        .photo_page
        .iter()
        .all(|photo| app.grid.cache.contains(&preview_key(photo)))
    {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "thumbnails");
        std::thread::yield_now();
    }
    let shown = app.selected_photo.as_ref().unwrap().relative_path.clone();
    wait_for_grid(&mut app, &context, &shown);
    Opened {
        app,
        context,
        root,
        folder,
        locks,
        originals,
        shown,
    }
}

#[test]
fn an_idle_direct_mode_database_closes_keeps_the_lock_and_reopens_at_the_next_action() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Opened {
        mut app,
        context,
        root,
        folder,
        locks,
        originals,
        shown,
    } = open_direct_folder("idle-close");
    app.run_command(Command::RateDisplayed(2), &context);

    // Recent input: not due yet.
    let now = Instant::now();
    app.last_activity = now;
    assert!(
        app.maybe_idle_close(now)
            .is_some_and(|due| due <= IDLE_DATABASE_CLOSE)
    );
    // No input, but the rating above used the database just now: not due either.
    app.last_activity = now - IDLE_DATABASE_CLOSE - Duration::from_secs(1);
    assert!(app.maybe_idle_close(now).is_some());
    assert!(!idle_closed(&app));
    // An unfinished scan's listing limit lives on the connection: it is never closed then.
    #[cfg(feature = "fault-injection")]
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    let session = app.folder.as_mut().unwrap();
    session.begin_scan_listing().unwrap();
    assert!(!session.close_idle_database(SqliteDurability::Full).unwrap());
    session.end_scan_listing().unwrap();
    #[cfg(feature = "fault-injection")]
    {
        assert!(session.database_waiting(Instant::now()).is_some());
        assert!(!session.close_idle_database(SqliteDurability::Full).unwrap());
        session.hold_page_worker(false).unwrap();
    }
    // The scan controls are asynchronous, even after the window's listing limit ends.
    let start = Instant::now();
    while app
        .folder
        .as_ref()
        .unwrap()
        .database_waiting(Instant::now())
        .is_some()
    {
        assert!(start.elapsed() < Duration::from_secs(10), "scan controls");
        std::thread::yield_now();
    }

    // Plan B5d: a worker with an unanswered request may be stalled on the drive; idle close
    // does not join it and keeps the database open.
    #[cfg(feature = "fault-injection")]
    {
        app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
        app.page_load.wait = Duration::from_millis(50);
        app.load_photo_page(PageRequest::First, PageTarget::Keep);
        assert!(app.page_load.pending.is_some());
        let start = Instant::now();
        close_when_idle(&mut app);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "idle close waited on the worker"
        );
        assert!(!idle_closed(&app));
        app.folder
            .as_ref()
            .unwrap()
            .hold_page_worker(false)
            .unwrap();
        let start = Instant::now();
        while app.page_load.pending.is_some() {
            frame_with(&mut app, &context, Vec::new());
            assert!(start.elapsed() < Duration::from_secs(10), "late page");
            std::thread::yield_now();
        }
        app.page_load.wait = Duration::from_secs(10);
    }

    // A cached thumbnail can exist before a newly invalidated listing finishes.
    app.grid.invalidate();
    wait_for_grid(&mut app, &context, &shown);
    close_when_idle(&mut app);
    assert!(idle_closed(&app), "closed after the idle time");
    for side in [".turbocull.db-wal", ".turbocull.db-shm"] {
        assert!(!folder.join(side).exists(), "{side} checkpointed away");
    }
    assert!(
        matches!(
            FolderSession::open_in(&folder, &locks),
            Err(FolderSessionError::Lock(_))
        ),
        "the folder lock stays held"
    );
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(idle_closed(&app), "frames without input keep it closed");

    // The next action reopens the file: the earlier rating is there, a new one commits.
    assert_eq!(rating(&app, &shown), 2);
    assert!(!idle_closed(&app));
    close_when_idle(&mut app);
    assert!(idle_closed(&app));
    app.run_command(Command::RateDisplayed(4), &context);
    assert!(!idle_closed(&app));
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(rating(&app, &shown), 4);

    // A folder closed while idle-closed keeps the committed decision.
    close_when_idle(&mut app);
    assert!(idle_closed(&app));
    stop_app(app);
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    let stored = session.reviewable_root_photos(None).unwrap();
    assert_eq!(
        stored
            .iter()
            .find(|photo| photo.relative_path == shown)
            .unwrap()
            .rating,
        4
    );
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    for (name, bytes) in originals {
        assert_eq!(fs::read(folder.join(name)).unwrap(), bytes);
    }
    fs::remove_dir_all(&root).unwrap();
}

/// Renames `from` to `to`, retrying while a preview read still holds a file in it.
fn rename_folder(from: &std::path::Path, to: &std::path::Path) {
    let start = Instant::now();
    while let Err(error) = fs::rename(from, to) {
        assert!(start.elapsed() < Duration::from_secs(10), "rename: {error}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_failed_reopen_shows_the_drive_unavailable_bar_refuses_edits_and_retry_reopens() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Opened {
        mut app,
        context,
        root,
        folder,
        locks,
        originals,
        shown,
    } = open_direct_folder("idle-unavailable");
    app.run_command(Command::RateDisplayed(2), &context);
    close_when_idle(&mut app);
    assert!(idle_closed(&app));

    // The drive goes away while the database is closed for idleness.
    let gone = root.join("photos-gone");
    rename_folder(&folder, &gone);
    let problems = database_failures(&app);
    app.run_command(Command::RateDisplayed(5), &context);
    let error = app.image_error.clone().unwrap_or_default();
    assert!(
        error.starts_with("Decision not saved: Folder drive not available"),
        "{error}"
    );
    let presented = app.presented_photo.as_ref().expect("the photo stays shown");
    assert_eq!(presented.photo.rating, 2, "the shown rating is not changed");
    assert_eq!(app.selected_photo.as_ref().unwrap().rating, 2);
    let session = app.folder.as_ref().unwrap();
    assert!(session.database_unavailable().is_some());
    assert!(matches!(
        session.reviewable_root_photos(None),
        Err(FolderSessionError::FolderDriveUnavailable(_))
    ));
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    let reported = all_repeats(&app);
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert_eq!(
        widgets(&context, "Retry").len(),
        1,
        "Retry is shown in the folder bar"
    );
    assert_eq!(
        database_failures(&app),
        problems + 1,
        "one Problems entry for the failure"
    );
    assert_eq!(all_repeats(&app), reported, "no Problems entry per frame");
    assert!(app.folder.is_some(), "the folder stays open");

    // Retry while the drive is still gone keeps the bar.
    app.retry_folder_database();
    assert!(
        app.folder
            .as_ref()
            .unwrap()
            .database_unavailable()
            .is_some()
    );
    assert!(
        app.folder_error
            .as_deref()
            .is_some_and(|text| text.contains("Folder drive not available"))
    );

    // The drive is back: Retry reopens. The refused rating was not saved; a new one commits.
    rename_folder(&gone, &folder);
    app.retry_folder_database();
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert!(
        app.folder
            .as_ref()
            .unwrap()
            .database_unavailable()
            .is_none()
    );
    assert!(!idle_closed(&app));
    assert_eq!(rating(&app, &shown), 2);
    assert_eq!(app.selected_photo.as_ref().unwrap().relative_path, shown);
    app.run_command(Command::RateDisplayed(5), &context);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(rating(&app, &shown), 5);

    // A folder close while the drive is gone again touches no file and succeeds.
    close_when_idle(&mut app);
    rename_folder(&folder, &gone);
    app.run_command(Command::CloseFolder, &context);
    let start = Instant::now();
    while app.folder.is_some() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "close timed out");
        std::thread::yield_now();
    }
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    stop_app(app);
    rename_folder(&gone, &folder);
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert_eq!(
        session
            .reviewable_root_photos(None)
            .unwrap()
            .iter()
            .find(|photo| photo.relative_path == shown)
            .unwrap()
            .rating,
        5
    );
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    for (name, bytes) in originals {
        assert_eq!(fs::read(folder.join(name)).unwrap(), bytes);
    }
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5f-5a: the reopen after an idle close runs on its own thread. An action waits for it
/// only up to the read wait, then is refused with nothing changed; a frame adopts the reopen
/// when the drive answers. A reopen that fails shows the drive-unavailable bar (plan B4b).
#[cfg(feature = "fault-injection")]
#[test]
fn the_reopen_after_an_idle_close_does_not_hold_the_window() {
    use turbocull_egui::constants::DRIVE_NOT_RESPONDING_AFTER;

    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Opened {
        mut app,
        context,
        root,
        folder,
        originals,
        shown,
        ..
    } = open_direct_folder("idle-reopen-stall");
    app.run_command(Command::RateDisplayed(2), &context);
    let later = || Instant::now() + DRIVE_NOT_RESPONDING_AFTER + Duration::from_secs(1);
    // What a frame does (`check_database_reopen`), without a frame that could use the
    // database and so reopen it at once.
    let short_wait = |app: &mut DesktopApp| {
        app.page_load.read_wait = Duration::from_millis(200);
        let wait = app.page_load.read_wait;
        app.folder.as_ref().unwrap().set_reopen_wait(wait);
    };

    // The drive is slow to wake: the rating is refused after the wait, nothing changes.
    close_when_idle(&mut app);
    assert!(idle_closed(&app));
    short_wait(&mut app);
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    let start = Instant::now();
    app.run_command(Command::RateDisplayed(5), &context);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited for the reopen"
    );
    let error = app.image_error.clone().unwrap_or_default();
    assert!(
        error.starts_with("Decision not saved:") && error.contains("did not answer"),
        "{error}"
    );
    assert_eq!(app.presented_photo.as_ref().unwrap().photo.rating, 2);
    assert!(idle_closed(&app));
    assert!(
        app.drive_not_responding(later()).is_some(),
        "a reopen in flight counts as an unanswered request"
    );
    for _ in 0..3 {
        let start = Instant::now();
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(1), "the frame waited");
    }
    assert!(idle_closed(&app));

    // The drive answers: a frame adopts the reopen; the next rating commits.
    drop(gate);
    let start = Instant::now();
    while idle_closed(&app) {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late reopen");
        std::thread::yield_now();
    }
    assert!(
        app.folder
            .as_ref()
            .unwrap()
            .database_unavailable()
            .is_none()
    );
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(rating(&app, &shown), 2, "the refused rating was not saved");
    app.page_load.read_wait = Duration::from_secs(10);
    app.run_command(Command::RateDisplayed(5), &context);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(rating(&app, &shown), 5);

    // A reopen that fails after the wait: the bar and one Problems entry; Retry reopens.
    close_when_idle(&mut app);
    assert!(idle_closed(&app), "second idle close");
    short_wait(&mut app);
    let gate = app.folder.as_ref().unwrap().stall_worker_open();
    app.run_command(Command::RateDisplayed(3), &context);
    assert!(
        app.image_error
            .as_deref()
            .is_some_and(|text| text.contains("did not answer"))
    );
    let problems = database_failures(&app);
    gate.fail();
    let start = Instant::now();
    while app
        .folder
        .as_ref()
        .unwrap()
        .database_unavailable()
        .is_none()
    {
        frame_with(&mut app, &context, Vec::new());

        assert!(start.elapsed() < Duration::from_secs(10), "failed reopen");
        std::thread::yield_now();
    }
    frame_with(&mut app, &context, Vec::new());
    let reported = all_repeats(&app);
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert_eq!(widgets(&context, "Retry").len(), 1);
    assert_eq!(
        all_repeats(&app),
        reported,
        "no drive access or entry per frame"
    );
    assert_eq!(
        database_failures(&app) - problems,
        1,
        "one entry for the failed reopen"
    );
    app.page_load.read_wait = Duration::from_secs(10);
    frame_with(&mut app, &context, Vec::new());
    app.retry_folder_database();
    assert!(app.folder_error.is_none(), "{:?}", app.folder_error);
    assert!(!idle_closed(&app));
    assert_eq!(rating(&app, &shown), 5);
    app.run_command(Command::RateDisplayed(3), &context);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(rating(&app, &shown), 3);

    stop_app(app);
    for (name, bytes) in originals {
        assert_eq!(fs::read(folder.join(name)).unwrap(), bytes);
    }
    fs::remove_dir_all(&root).unwrap();
}
