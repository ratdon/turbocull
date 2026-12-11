//! Plan B5f-3: group summaries and members and grouping changes go through the database
//! worker. A stalled drive refuses a read or a change the worker did not take, with nothing
//! changed; a change the worker took stays pending, refuses other changes, and is adopted in a
//! later frame.

use super::page_worker::{saved, scanned_session, wait_presented};
use super::paths::{debug_context, frame_with, scratch, stop_app};
use super::*;
use crate::app::decision_commit::{CHANGE_PENDING, COMMIT_STILL_PENDING};

fn collapsed(app: &DesktopApp, id: &str) -> bool {
    app.folder
        .as_ref()
        .unwrap()
        .stack_summaries(&[id.to_owned()])
        .unwrap()[0]
        .collapsed
}

fn refused(app: &mut DesktopApp, prefix: &str) {
    let error = app.selection_error.take().unwrap_or_default();
    assert!(
        error.starts_with(prefix) && error.contains("did not answer"),
        "{error}"
    );
}

#[test]
fn grouping_goes_through_the_worker_and_a_stalled_drive_changes_nothing_until_it_answers() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("group-worker");
    let session = scanned_session(&root, 4);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.folder = Some(session);
    app.refresh_photos(&context);
    wait_presented(&mut app, &context);
    let first = record_key(&app.photo_page[0]);
    let since = Instant::now();

    // A responsive drive: the worker makes the group and reads its summary.
    app.selection.insert(first.clone());
    app.selection.insert(record_key(&app.photo_page[1]));
    app.change_groups(GroupAction::Group);
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    let id = app.selected_groups.iter().next().cloned().expect("group");
    assert_eq!(app.group_summaries[&id].members.found, 2);
    assert!(
        app.folder
            .as_ref()
            .unwrap()
            .database_unused_for(Instant::now())
            >= since.elapsed(),
        "a grouping change used the window's database"
    );
    // A group made by hand starts collapsed; the test expands it.
    assert!(collapsed(&app, &id));

    // The worker takes nothing: reads and changes are refused and nothing changes.
    app.folder.as_ref().unwrap().hold_page_worker(true).unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    let start = Instant::now();
    app.refresh_group_summaries();
    refused(&mut app, "Cannot read groups");
    assert!(app.group_summaries.contains_key(&id), "summaries stay");
    app.change_groups(GroupAction::Ungroup);
    refused(&mut app, "Groups not changed");
    app.set_group_collapsed(&id, false);
    refused(&mut app, "Group not changed");
    assert!(!app.commit_pending());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the window waited"
    );
    app.folder
        .as_ref()
        .unwrap()
        .hold_page_worker(false)
        .unwrap();
    app.page_load.read_wait = Duration::from_secs(10);
    assert!(collapsed(&app, &id), "the withdrawn change never ran");
    assert_eq!(
        app.selected_groups.len(),
        1,
        "the group was not taken apart"
    );

    // The worker takes the expand and stalls: it stays pending and refuses other changes.
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(true)
        .unwrap();
    app.page_load.read_wait = Duration::from_millis(200);
    app.set_group_collapsed(&id, false);
    assert!(app.commit_pending());
    assert_eq!(app.selection_error.as_deref(), Some(CHANGE_PENDING));
    app.change_groups(GroupAction::Bursts);
    assert_eq!(app.selection_error.as_deref(), Some(COMMIT_STILL_PENDING));
    assert!(!app.edit_presented(PhotoDecision::Rating(3)));
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(app.commit_pending());

    // The drive answers: a later frame adopts the change.
    app.page_load.read_wait = Duration::from_secs(10);
    app.folder
        .as_ref()
        .unwrap()
        .stall_worker_commits(false)
        .unwrap();
    let start = Instant::now();
    while app.commit_pending() {
        frame_with(&mut app, &context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(10), "late change");
        std::thread::yield_now();
    }
    assert!(app.selection_error.is_none(), "{:?}", app.selection_error);
    assert!(!collapsed(&app, &id));
    assert!(!app.group_summaries[&id].collapsed);
    assert_eq!(
        saved(&app, &first),
        (0, false),
        "the refused rating never ran"
    );

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
