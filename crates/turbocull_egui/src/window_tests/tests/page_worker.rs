//! Page loads through the database worker (plan B5a): a stalled database leaves the window
//! responsive with the shown page, the latest load's answer is adopted in a later frame, and
//! an older load's answer is never adopted.

use super::paths::{debug_context, frame_with, scratch, stop_app, widgets};
use super::*;

fn listed_first(app: &DesktopApp) -> &str {
    app.photo_page[0].relative_path.as_str()
}

/// A folder of `count` ARWs P000.. in capture order, scanned into a local-copy session.
pub(super) fn scanned_session(root: &std::path::Path, count: usize) -> FolderSession {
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
    for index in 0..count {
        let time = format!("2026:09:28 12:{:02}:{:02}\0", index / 60, index % 60);
        let bytes = sony_arw_preview_at(time.as_bytes().try_into().unwrap(), &jpeg);
        fs::write(folder.join(format!("P{index:03}.ARW")), bytes).unwrap();
    }
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

#[test]
fn a_stalled_database_keeps_the_shown_page_and_only_the_latest_page_load_is_adopted() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("page-worker");
    let session = scanned_session(&root, 150);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    assert_eq!(listed_first(&app), "P000.ARW");
    assert_eq!(app.photo_page.len(), REVIEW_PAGE_LIMIT);

    // The drive stalls: a page move returns at once and the shown page stays.
    app.folder.as_mut().unwrap().hold_page_worker(true).unwrap();
    app.page_load.wait = Duration::from_millis(50);
    let start = Instant::now();
    app.next_photo_page();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    assert_eq!(listed_first(&app), "P000.ARW");
    assert!(app.page_load.pending.is_some());
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert_eq!(
        listed_first(&app),
        "P000.ARW",
        "nothing arrives while stalled"
    );

    // A later load replaces it: only the later answer is adopted.
    let key = record_key(&app.photo_page[10]);
    let cursor = app
        .folder
        .as_ref()
        .unwrap()
        .photo_cursor(&app.photo_view.order, &key)
        .unwrap()
        .unwrap();
    app.load_photo_page(PageRequest::StartingAt(&cursor), PageTarget::First);
    assert_eq!(listed_first(&app), "P000.ARW");
    app.folder
        .as_mut()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    let start = Instant::now();
    while app.page_load.pending.is_some() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late page");
        std::thread::yield_now();
    }
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(
        listed_first(&app),
        "P010.ARW",
        "the later load, not the page after P127"
    );
    assert_eq!(app.photo_page.len(), REVIEW_PAGE_LIMIT);
    assert!(app.photo_page_has_next);
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "P010.ARW"
    );

    // A responsive drive answers within the wait: the page is in place when the load returns.
    app.page_load.wait = Duration::from_secs(10);
    app.next_photo_page();
    assert!(app.page_load.pending.is_none());
    assert_eq!(listed_first(&app), "P138.ARW");
    assert_eq!(
        app.selected_photo.as_ref().unwrap().relative_path,
        "P138.ARW"
    );

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5b: state reads go through the database worker. They see what the window's
/// connection committed; a read the worker does not answer in time refuses the action and
/// keeps the view, the selection and the shown page.
#[test]
fn a_stalled_state_read_refuses_the_action_and_keeps_the_view_and_selection() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("state-reads");
    let session = scanned_session(&root, 4);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    let keys: Vec<_> = app.photo_page.iter().map(record_key).collect();
    assert_eq!(keys.len(), 4);
    assert!(app.selected_photo.is_some());

    // A commit on the window's connection is visible to the worker's read.
    let rated = app.photo_page[1].clone();
    let locator = RelativeLocator::new(vec![rated.relative_path.clone()]).unwrap();
    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&rated.metadata_hash, &locator, PhotoDecision::Rating(3))
        .unwrap();
    let ratings: Vec<u8> = app
        .read_states(&keys)
        .unwrap()
        .iter()
        .map(|state| state.rating)
        .collect();
    assert_eq!(ratings, [0, 3, 0, 0]);
    app.selection.insert(keys[0].clone());
    app.selection.insert(keys[1].clone());
    app.refresh_selection_summary();
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);

    // The drive stalls: each read gives up after the wait and changes nothing.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    let before = app.photo_view;
    let rated_view = PhotoView {
        filter: PhotoFilter {
            rating: Some(RatingRange::new(1, 5).unwrap()),
            ..PhotoFilter::default()
        },
        ..before
    };
    let start = Instant::now();
    app.apply_view(rated_view);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    assert_eq!(app.photo_view, before, "the view did not change");
    assert_eq!(app.selection.len(), 2, "the selection is kept");
    let error = app.selection_error.take().unwrap();
    assert!(
        error.starts_with("View not changed") && error.contains("did not answer"),
        "{error}"
    );
    app.refresh_selection_summary();
    assert_eq!(app.selection.len(), 2);
    assert!(
        app.selection_error
            .take()
            .unwrap()
            .contains("did not answer")
    );
    app.reload_around_displayed();
    assert!(app.image_error.take().unwrap().contains("did not answer"));
    assert_eq!(app.photo_page.len(), 4, "the shown page stays");

    // The drive answers again: the same change applies and filters the selection.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.read_wait = Duration::from_secs(10);
    app.apply_view(rated_view);
    assert_eq!(app.photo_view, rated_view);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert_eq!(app.selection.len(), 1);
    assert!(app.selection.contains(&keys[1]));

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5d: a database request unanswered for 2 s shows "Drive not responding" in the folder
/// bar while the window keeps drawing frames; the note goes when the drive answers.
#[test]
fn an_unanswered_database_request_shows_drive_not_responding_until_it_answers() {
    use turbocull_egui::constants::{DRIVE_NOT_RESPONDING, DRIVE_NOT_RESPONDING_AFTER};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("drive-not-responding");
    let session = scanned_session(&root, 3);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    let later = || Instant::now() + DRIVE_NOT_RESPONDING_AFTER + Duration::from_secs(1);
    assert!(app.drive_not_responding(later()).is_none(), "all answered");

    // The drive stalls: a page load waits, but the note shows only after 2 s.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.wait = Duration::from_millis(50);
    app.load_photo_page(PageRequest::First, PageTarget::Keep);
    assert!(app.page_load.pending.is_some());
    assert!(app.drive_not_responding(Instant::now()).is_none());
    assert!(app.drive_not_responding(later()).is_some());
    frame_with(&mut app, &context, Vec::new());
    assert!(widgets(&context, DRIVE_NOT_RESPONDING).is_empty());

    // After 2 s the folder bar shows it, and frames do not wait on the drive.
    std::thread::sleep(DRIVE_NOT_RESPONDING_AFTER + Duration::from_millis(100));
    let start = Instant::now();
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "frames waited on the drive"
    );
    assert_eq!(widgets(&context, DRIVE_NOT_RESPONDING).len(), 1);
    assert_eq!(listed_first(&app), "P000.ARW", "the shown page stays");

    // The drive answers: the page is adopted and the note goes.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    let start = Instant::now();
    while app.page_load.pending.is_some() || app.drive_not_responding(later()).is_some() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late answer");
        std::thread::yield_now();
    }
    frame_with(&mut app, &context, Vec::new());
    assert!(widgets(&context, DRIVE_NOT_RESPONDING).is_empty());
    assert!(app.image_error.is_none(), "{:?}", app.image_error);

    // A read the window gave up on still waits in the worker: the note shows until the
    // worker answers it, although the window holds nothing pending.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(100);
    let key = record_key(&app.photo_page[0]);
    assert!(app.read_states(std::slice::from_ref(&key)).is_err());
    assert!(app.page_load.pending.is_none() && !app.commit_pending());
    assert!(app.drive_not_responding(later()).is_some());
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    let start = Instant::now();
    while app.drive_not_responding(later()).is_some() {
        assert!(start.elapsed() < Duration::from_secs(10), "late read");
        std::thread::yield_now();
    }

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

pub(super) fn wait_presented(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview timed out"
        );
        std::thread::yield_now();
    }
}

pub(super) fn saved(app: &DesktopApp, key: &PhotoRecordKey) -> (u8, bool) {
    let states = app
        .folder
        .as_ref()
        .unwrap()
        .selected_photo_states(std::slice::from_ref(key))
        .unwrap();
    (states[0].rating, states[0].tagged)
}

/// Plan B5c: decision commits go through the database worker. A commit the worker does not
/// take in time is withdrawn (nothing saved, the old value stays shown); a commit it took and
/// has not finished stays pending, refuses other edits, and shows its value only once saved.
#[test]
fn a_decision_shows_as_saved_only_after_the_worker_commits_it() {
    use crate::app::decision_commit::{COMMIT_PENDING, COMMIT_STILL_PENDING};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("worker-commits");
    let session = scanned_session(&root, 3);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    wait_presented(&mut app, &context);
    let key = record_key(&app.photo_page[0]);

    // A responsive drive: the commit returns before the value shows.
    assert!(app.edit_presented(PhotoDecision::Rating(2)));
    assert_eq!(app.photo_page[0].rating, 2);
    assert_eq!(saved(&app, &key), (2, false));

    // The worker does not take the commit in time: it is withdrawn and nothing is saved.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    let start = Instant::now();
    assert!(!app.edit_presented(PhotoDecision::Rating(4)));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    let error = app.image_error.take().unwrap();
    assert!(error.contains("did not answer"), "{error}");
    assert!(!app.commit_pending());
    assert!(app.presented_photo.is_some(), "the photo stays shown");
    assert_eq!(app.photo_page[0].rating, 2);
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.read_wait = Duration::from_secs(10);
    let states = app.read_states(std::slice::from_ref(&key)).unwrap();
    assert_eq!(states[0].rating, 2, "the withdrawn commit never ran");

    // The worker takes the commit and stalls: it stays pending and other edits are refused.
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(true)
        .unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    assert!(!app.edit_presented(PhotoDecision::Rating(5)));
    assert!(app.commit_pending());
    assert_eq!(app.image_error.as_deref(), Some(COMMIT_PENDING));
    assert_eq!(app.photo_page[0].rating, 2, "not shown before it is saved");
    assert!(!app.edit_presented(PhotoDecision::Tagged(true)));
    assert_eq!(app.image_error.as_deref(), Some(COMMIT_STILL_PENDING));
    app.selection.insert(record_key(&app.photo_page[1]));
    app.edit_selection(BulkEdit::Rating(1));
    assert_eq!(app.selection_error.as_deref(), Some(COMMIT_STILL_PENDING));
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(app.commit_pending());
    assert_eq!(app.photo_page[0].rating, 2);

    // The drive answers: the saved value shows, and only the first commit ran.
    app.page_load.read_wait = Duration::from_secs(10);
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(false)
        .unwrap();
    let start = Instant::now();
    while app.commit_pending() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late commit");
        std::thread::yield_now();
    }
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(app.photo_page[0].rating, 5);
    assert!(!app.photo_page[0].tagged);
    assert_eq!(app.presented_photo.as_ref().unwrap().photo.rating, 5);
    assert_eq!(saved(&app, &key), (5, false));
    assert_eq!(saved(&app, &record_key(&app.photo_page[1])), (0, false));

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5f-1: an arriving preview is checked against the listing in memory. The shown
/// photo, a neighbour, and a move onto a cached neighbour make no call on the window's
/// database connection.
#[test]
fn arriving_previews_are_checked_without_the_window_database() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("preview-checks");
    let session = scanned_session(&root, 3);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    let since = Instant::now();
    let unused = |app: &DesktopApp| {
        app.folder
            .as_ref()
            .unwrap()
            .database_unused_for(Instant::now())
    };

    wait_presented(&mut app, &context);
    let next = preview_key(&app.photo_page[1]);
    let start = Instant::now();
    while app.nearby.ready(&next).is_none() {
        app.check_previews(&context);
        assert!(start.elapsed() < Duration::from_secs(10), "late neighbour");
        std::thread::yield_now();
    }
    let second = app.photo_page[1].clone();
    app.select_photo(second.clone());
    assert_eq!(
        app.presented_photo.as_ref().unwrap().photo.relative_path,
        second.relative_path,
        "shown from the cached neighbour"
    );
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert!(
        unused(&app) >= since.elapsed(),
        "a preview check used the window's database"
    );

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5f-2: the window's one-shot view lookups (the neighbour previews after a settings
/// change, the shown-photo check at the scan end, a grid row move from a photo the view does
/// not list, a restored group member) go through the database worker. A stalled drive
/// refuses them after the wait and changes nothing.
#[test]
fn one_shot_view_lookups_go_through_the_worker_and_a_stall_changes_nothing() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("view-lookups");
    let session = scanned_session(&root, 150);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    frame_with(&mut app, &context, Vec::new());
    assert!(app.grid.columns().is_some(), "the grid was drawn");
    let first = app.selected_photo.clone().unwrap();
    assert_eq!(first.relative_path, "P000.ARW");
    let member = record_key(&app.photo_page[3]);
    let hold = |app: &DesktopApp, held: bool| {
        app.folder.as_ref().unwrap().hold_page_worker(held).unwrap();
    };
    let displayed = |app: &DesktopApp| app.selected_photo.as_ref().unwrap().relative_path.clone();

    app.load_neighbour_pages();
    assert_eq!(
        app.neighbours_after
            .first()
            .map(|photo| photo.relative_path.as_str()),
        Some("P128.ARW")
    );
    assert!(app.read_is_listed(&first).unwrap());

    // The drive stalls: the neighbour list stays empty and the check does not answer.
    hold(&app, true);
    app.page_load.read_wait = Duration::from_millis(200);
    let start = Instant::now();
    app.load_neighbour_pages();
    assert!(app.neighbours_after.is_empty());
    assert!(matches!(
        app.read_is_listed(&first),
        Err(FolderSessionError::DatabaseNotResponding(_))
    ));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    hold(&app, false);
    app.page_load.read_wait = Duration::from_secs(10);

    // A view that hides the displayed photo: a row move starts from where it would be.
    let rated = app.photo_page[100].clone();
    let locator = RelativeLocator::new(vec![rated.relative_path.clone()]).unwrap();
    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&rated.metadata_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    let rated_view = PhotoView {
        filter: PhotoFilter {
            rating: Some(RatingRange::new(1, 5).unwrap()),
            ..PhotoFilter::default()
        },
        ..app.photo_view
    };
    app.apply_view(rated_view);
    assert_eq!(displayed(&app), "P000.ARW");
    hold(&app, true);
    app.page_load.read_wait = Duration::from_millis(200);
    app.move_row(true);
    assert_eq!(
        displayed(&app),
        "P000.ARW",
        "the stalled move changed nothing"
    );
    let error = app.image_error.take().unwrap();
    assert!(
        error.starts_with("Cannot navigate") && error.contains("did not answer"),
        "{error}"
    );
    hold(&app, false);
    app.page_load.read_wait = Duration::from_secs(10);
    app.move_row(true);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(displayed(&app), "P100.ARW");

    // A collapsed group member is shown again through the worker.
    app.apply_view(PhotoView::default());
    app.restore_group_child(&member);
    assert_eq!(displayed(&app), "P003.ARW");

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
/// Plan B5f-2b: the grid lists the view through the database worker without blocking the
/// frame. A stalled drive leaves the grid unlisted and the frames fast; the answer is adopted
/// in a later frame; an answer for a view the window left is never adopted.
#[test]
fn the_grid_lists_through_the_worker_and_a_stall_does_not_hold_the_frame() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("grid-listing");
    let session = scanned_session(&root, 150);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(
        app.grid.count(),
        Some(150),
        "a fast drive lists in the frame"
    );
    assert!(app.grid.listed().count() > 0);
    let hold = |app: &DesktopApp, held: bool| {
        app.folder.as_ref().unwrap().hold_page_worker(held).unwrap();
    };

    // The drive stalls: the grid is listed again, and no frame waits for it.
    app.page_load.wait = Duration::from_millis(50);
    hold(&app, true);
    app.grid.invalidate();
    for _ in 0..3 {
        let start = Instant::now();
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(2), "the frame waited");
    }
    assert!(
        app.grid.listed().next().is_none(),
        "nothing listed while stalled"
    );
    assert!(app.grid_busy());

    // The drive answers, then the view changes before a frame adopts the answer.
    let rated = app.photo_page[100].clone();
    hold(&app, false);
    let start = Instant::now();
    while app
        .folder
        .as_ref()
        .unwrap()
        .database_waiting(Instant::now())
        .is_some()
    {
        assert!(start.elapsed() < Duration::from_secs(10), "late answer");
        std::thread::yield_now();
    }
    let locator = RelativeLocator::new(vec![rated.relative_path.clone()]).unwrap();
    app.folder
        .as_mut()
        .unwrap()
        .edit_photo(&rated.metadata_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    app.photo_view = PhotoView {
        filter: PhotoFilter {
            rating: Some(RatingRange::new(1, 5).unwrap()),
            ..PhotoFilter::default()
        },
        ..app.photo_view
    };
    app.grid.invalidate();
    let start = Instant::now();
    while app.grid_busy() || app.grid.listed().next().is_none() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late listing");
        std::thread::yield_now();
    }
    assert_eq!(
        app.grid.count(),
        Some(1),
        "the old view's answer was adopted"
    );
    assert_eq!(
        app.grid.listed().next().unwrap().relative_path,
        rated.relative_path
    );

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
