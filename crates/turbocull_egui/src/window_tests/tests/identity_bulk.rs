//! Both bulk identity choices require confirmation and ignore filter/selection scope.

use super::paths::{click, debug_context, finish_job, scratch, stop_app};
use super::text_fit::{TEXT_SIZES, assert_dialog_fits, settle};
use super::*;

fn pending_app(root: &std::path::Path) -> DesktopApp {
    let folder = root.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:28 12:00:00\0");
    for index in 0..130 {
        fs::write(folder.join(format!("photo{index:03}.ARW")), &original).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path]).unwrap(),
            PhotoDecision::Rating(5),
        )
        .unwrap();
    let replacement = synthetic_arw_header_at(b"2026:09:28 16:29:34\0");
    for index in 0..130 {
        fs::write(folder.join(format!("photo{index:03}.ARW")), &replacement).unwrap();
    }
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.photo_view.filter.rating = Some(RatingRange::exactly(5).unwrap());
    app.refresh_review();
    app
}

#[test]
fn bulk_identity_confirmation_cancel_and_both_choices_reach_every_page() {
    let _guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (button, expected) in [
        ("Apply to all: Same Photo...", 5),
        ("Apply to all: New Occupant...", 0),
    ] {
        let root = scratch("bulk-identity-window");
        let mut app = pending_app(&root);
        assert_eq!(app.pending_review.len(), 128);
        let context = debug_context();
        settle(&mut app, &context);
        click(&mut app, &context, button);
        assert_eq!(app.bulk_identity_prompt.as_ref().unwrap().1.len(), 130);
        assert!(app.pending_job.is_none());
        click(&mut app, &context, "Cancel");
        assert!(app.bulk_identity_prompt.is_none());
        assert_eq!(
            app.folder
                .as_ref()
                .unwrap()
                .pending_identity_snapshot()
                .unwrap()
                .len(),
            130
        );
        click(&mut app, &context, button);
        click(&mut app, &context, "Confirm Apply to all");
        finish_job(&mut app, &context);
        assert!(app.job_error.is_none(), "{:?}", app.job_error);
        assert!(app.pending_review.is_empty());
        assert!(app.job_message.as_deref().unwrap().contains("130 of 130"));
        let photos = app
            .folder
            .as_ref()
            .unwrap()
            .reviewable_root_photos(None)
            .unwrap();
        assert_eq!(photos[0].rating, expected);
        let archived: i64 =
            rusqlite::Connection::open(app.folder.as_ref().unwrap().local_state_path())
                .unwrap()
                .query_row("SELECT count(*) FROM local_displaced_photos", [], |r| {
                    r.get(0)
                })
                .unwrap();
        assert_eq!(archived, 130);
        stop_app(app);
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn bulk_identity_prompt_fits_at_each_text_size_and_stale_confirmation_fails_closed() {
    let _guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("bulk-identity-prompt");
    let mut app = pending_app(&root);
    for size in TEXT_SIZES {
        app.settings.appearance.text_size_percent = size;
        for choice in [
            PhotoRecoveryChoice::SamePhoto,
            PhotoRecoveryChoice::NewOccupant,
        ] {
            app.ask_bulk_identity(choice);
            let context = debug_context();
            settle(&mut app, &context);
            assert_dialog_fits(
                &context,
                "Apply photo identity to all?",
                &format!("{size}%"),
            );
        }
    }
    let changed = app.folder.as_ref().unwrap().folder().join("photo000.ARW");
    fs::write(changed, synthetic_arw_header_at(b"2026:09:28 16:29:35\0")).unwrap();
    app.continue_bulk_identity();
    let context = debug_context();
    finish_job(&mut app, &context);
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("remaining conflicts are still pending")
    );
    assert!(app.job_message.as_deref().unwrap().contains("0 of 130"));
    assert_eq!(
        app.folder
            .as_ref()
            .unwrap()
            .pending_identity_snapshot()
            .unwrap()
            .len(),
        130
    );
    assert!(!app.blocking_failures.is_empty());
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Plan B5f-5b-1: Select All, the identity review pages, the bulk snapshot and the conflict
/// list read through the database worker. A drive that does not answer in time keeps the shown
/// lists and selection, shows the error in place and opens no dialog.
#[cfg(feature = "fault-injection")]
#[test]
fn review_lists_and_select_all_read_through_the_worker_and_a_stall_keeps_them() {
    let _guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("identity-worker");
    let mut app = pending_app(&root);
    app.photo_view.filter = PhotoFilter::default();
    // Starting the worker reads the window's connection once; the reads below do not.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    let since = Instant::now();

    app.refresh_review();
    assert_eq!(app.pending_review.len(), 128);
    app.next_review_page();
    assert_eq!(app.pending_review.len(), 2);
    app.previous_review_page();
    assert_eq!(app.pending_review.len(), 128);
    app.ask_bulk_identity(PhotoRecoveryChoice::SamePhoto);
    assert_eq!(app.bulk_identity_prompt.take().unwrap().1.len(), 130);
    app.select_all_in_view();
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    app.refresh_conflicts(None);
    assert!(app.conflict_error.is_none(), "{:?}", app.conflict_error);
    let folder = app.folder.as_ref().unwrap();
    assert!(
        folder.database_unused_for(Instant::now()) >= since.elapsed(),
        "a list read used the window's database"
    );
    let expected = folder
        .reviewable_root_photo_keys(&PhotoFilter::default())
        .unwrap();
    assert_eq!(app.selection.len(), expected.len());

    // The worker answers nothing: every request is refused in place and nothing changes.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    let selected = app.selection.clone();
    let first = app.pending_review[0].clone();
    let start = Instant::now();
    app.refresh_review();
    app.next_review_page();
    app.ask_bulk_identity(PhotoRecoveryChoice::NewOccupant);
    app.selection.clear();
    app.select_all_in_view();
    app.refresh_conflicts(None);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the window waited"
    );
    for (field, error) in [
        ("pending review", app.pending_review_error.as_deref()),
        ("review", app.review_error.as_deref()),
        ("selection", app.selection_error.as_deref()),
        ("conflicts", app.conflict_error.as_deref()),
    ] {
        assert!(
            error.is_some_and(|text| text.contains("did not answer")),
            "{field}: {error:?}"
        );
    }
    assert_eq!(app.pending_review.len(), 128, "the shown page stays");
    assert_eq!(app.pending_review[0], first);
    assert!(app.review_history.is_empty(), "no page was turned");
    assert!(app.bulk_identity_prompt.is_none());
    assert!(app.selection.is_empty(), "Select All did not run");
    assert!(
        app.blocking_failures.is_empty(),
        "a stalled drive opens no dialog"
    );

    // The drive answers again: the same requests succeed.
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.read_wait = Duration::from_secs(10);
    app.select_all_in_view();
    assert_eq!(app.selection, selected);
    app.refresh_review();
    assert!(app.pending_review_error.is_none());
    assert!(app.conflict_error.is_none());

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
