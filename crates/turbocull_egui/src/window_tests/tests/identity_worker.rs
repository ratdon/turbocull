//! Plan B5f-5b-3: a photo identity choice (Same Photo / New Occupant) is a commit through the
//! database worker. A choice the worker did not take changes nothing and keeps the selection;
//! one it took stays pending, refuses other changes, and is adopted in a later frame.

use super::paths::{debug_context, frame_with, scratch, stop_app};
use super::*;
use crate::app::decision_commit::{CHANGE_PENDING, COMMIT_STILL_PENDING};

fn preview_jpeg() -> Vec<u8> {
    let pixels = vec![96_u8; 4 * 2 * 3];
    turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap()
}

/// A folder of two rated ARWs, each replaced on disk by a different photo, so both wait for
/// an identity choice.
fn changed_folder(root: &std::path::Path) -> FolderSession {
    let jpeg = preview_jpeg();
    let folder = root.join("photos");
    fs::create_dir_all(&folder).unwrap();
    let files = [
        ("a.ARW", b"2026:09:28 12:00:00\0", b"2026:09:28 12:00:01\0"),
        ("b.ARW", b"2026:09:28 12:00:02\0", b"2026:09:28 12:00:03\0"),
    ];
    for (name, original, _) in &files {
        fs::write(folder.join(name), sony_arw_preview_at(original, &jpeg)).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    for photo in owner.reviewable_root_photos(None).unwrap() {
        let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
        owner
            .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(5))
            .unwrap();
    }
    for (name, _, candidate) in &files {
        fs::write(folder.join(name), sony_arw_preview_at(candidate, &jpeg)).unwrap();
    }
    let found = owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(found.conflicts, 2);
    owner
}

#[test]
fn an_identity_choice_goes_through_the_worker_and_a_stalled_drive_changes_nothing_until_it_answers()
{
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("identity-worker");
    let session = changed_folder(&root);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    app.refresh_review();
    assert_eq!(app.pending_review.len(), 2);
    let pending = app.pending_review[0].clone();
    assert_eq!(pending.relative_path, "a.ARW");
    app.select_review(pending.clone());
    let start = Instant::now();
    while app.presented_review.is_none() {
        app.check_previews(&context);
        assert!(app.review_error.is_none(), "{:?}", app.review_error);
        assert!(start.elapsed() < Duration::from_secs(10), "late review");
        std::thread::yield_now();
    }

    // The worker takes nothing: the choice is refused, nothing changes, the selection stays.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    app.review_choice = Some(PhotoRecoveryChoice::SamePhoto);
    let start = Instant::now();
    app.confirm_review();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    let error = app.review_error.take().unwrap_or_default();
    assert!(
        error.starts_with("Photo identity choice not saved") && error.contains("did not answer"),
        "{error}"
    );
    assert!(!app.commit_pending());
    assert_eq!(app.selected_review.as_ref(), Some(&pending));
    assert!(app.presented_review.is_some());
    assert_eq!(app.pending_review.len(), 2);
    assert!(app.blocking_failures.is_empty(), "no dialog for a timeout");
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();

    // The worker takes the choice and stalls: it stays pending and refuses other changes.
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(true)
        .unwrap();
    app.confirm_review();
    assert!(app.commit_pending());
    assert_eq!(app.review_error.as_deref(), Some(CHANGE_PENDING));
    app.confirm_review();
    assert_eq!(app.review_error.as_deref(), Some(COMMIT_STILL_PENDING));
    frame_with(&mut app, &context, Vec::new());
    for _ in 0..3 {
        app.check_commits(&context);
    }
    assert!(app.commit_pending());
    assert_eq!(app.pending_review.len(), 2, "not shown before it is saved");

    // The drive answers: a later frame adopts the choice and reads the lists again through the
    // worker. Whole frames would also draw the grid, whose listing requests count as database
    // use, so only the adopting step runs.
    app.page_load.read_wait = Duration::from_secs(10);
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(false)
        .unwrap();
    let since = Instant::now();
    let start = Instant::now();
    while app.commit_pending() {
        app.check_commits(&context);
        assert!(start.elapsed() < Duration::from_secs(10), "late choice");
        std::thread::yield_now();
    }
    assert!(app.review_error.is_none(), "{:?}", app.review_error);
    assert_eq!(
        app.review_status.as_deref(),
        Some("Photo identity choice saved for a.ARW.")
    );
    assert!(app.selected_review.is_none());
    assert_eq!(app.pending_review.len(), 1);
    assert_eq!(app.pending_review[0].relative_path, "b.ARW");
    assert!(
        app.folder
            .as_ref()
            .unwrap()
            .database_unused_for(Instant::now())
            >= since.elapsed(),
        "an identity choice used the window's database"
    );
    frame_with(&mut app, &context, Vec::new());
    let saved = app
        .photo_page
        .iter()
        .find(|photo| photo.relative_path == "a.ARW")
        .expect("a.ARW is listed again");
    assert_eq!(saved.rating, 5, "Same Photo kept the decision");

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
