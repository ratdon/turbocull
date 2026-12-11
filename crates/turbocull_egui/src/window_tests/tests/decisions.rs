//! The decision question of a copy into a folder that already holds the photo with another
//! decision saved at the same time (design Section 10.3, owner decision 2026-10-21 (f)).

use super::paths::{
    click, copy_dialog_app, debug_context, finish_job, frame_with, scratch, stop_app,
};
use super::*;

fn destination_decision(target: &std::path::Path) -> (u8, bool) {
    rusqlite::Connection::open(target.join(".turbocull.db"))
        .unwrap()
        .query_row(
            "SELECT rating, tagged FROM photos WHERE relative_path = 'one.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn start_copy(app: &mut DesktopApp, context: &eframe::egui::Context, target: &std::path::Path) {
    app.open_tool(crate::commands::Tool::Copy);
    app.destination_path = target.display().to_string();
    app.rename_during_transfer = true;
    app.name_template = "{name}".into();
    app.collision_policy = CollisionPolicy::Replace;
    for _ in 0..6 {
        frame_with(app, context, Vec::new());
    }
    click(app, context, "Copy & Rename");
    finish_job(app, context);
}

#[test]
fn an_equal_time_difference_asks_once_and_keep_newest_combines_both_decisions() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("decision-question");
    let target = root.join("culled");
    fs::create_dir_all(&target).unwrap();
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    let photo = app.selection.iter().next().unwrap().clone();
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    let folder = app.folder.as_mut().unwrap();
    for decision in [PhotoDecision::Rating(3), PhotoDecision::Tagged(true)] {
        folder
            .edit_photo(&photo.metadata_hash, &locator, decision)
            .unwrap();
    }
    start_copy(&mut app, &context, &target);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(app.decision_prompt.is_none());
    assert_eq!(destination_decision(&target), (3, true));

    // Another computer saved 5 stars without Keep at the same time.
    let time: i64 = rusqlite::Connection::open(app.folder.as_ref().unwrap().local_state_path())
        .unwrap()
        .query_row(
            "SELECT updated_at FROM photos WHERE relative_path = 'one.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    rusqlite::Connection::open(target.join(".turbocull.db"))
        .unwrap()
        .execute(
            "UPDATE photos SET rating = 5, tagged = 0, updated_at = ?1
             WHERE relative_path = 'one.ARW'",
            [time],
        )
        .unwrap();
    start_copy(&mut app, &context, &target);
    let prompt = app.decision_prompt.as_ref().expect("the job asks first");
    assert_eq!(prompt.ties.len(), 1);
    assert!(
        app.blocking_failures.is_empty(),
        "a question, not a failure"
    );
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("different decision at the destination"),
        "{:?}",
        app.job_message
    );
    assert_eq!(destination_decision(&target), (5, false), "nothing changed");

    click(&mut app, &context, "Keep Newest");
    finish_job(&mut app, &context);
    assert!(app.decision_prompt.is_none());
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert_eq!(
        destination_decision(&target),
        (5, true),
        "the higher rating and Keep from either side"
    );
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
