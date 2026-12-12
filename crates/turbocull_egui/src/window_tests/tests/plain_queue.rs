//! TASK_146: one plain file operation runs at a time; up to 100 more wait in the job strip
//! with **Cancel** and start in order, each asking its questions when it starts. A waiting
//! Move waits for the conversion of its source. An app close offers **Wait and Close** for
//! the whole queue and **Close After Current Job** (PLF-14, PLF-18).

use super::paths::{click, debug_context, frame_with, scratch, stop_app};
use super::plain_jobs::{folders, names, plain_app, settle, wait_for_plain_jobs};
use super::*;
use crate::app::plain_jobs::PlainChoice;
use crate::app::plain_queue::{MAX_WAITING, queue_full};
use std::path::Path;

fn ask(app: &mut DesktopApp, target: &Path) {
    app.plain.target = target.display().to_string();
    app.plain.dialog = true;
    app.start_plain_job();
    assert!(app.plain.error.is_none(), "{:?}", app.plain.error);
}

fn assert_no_plain_failure(app: &DesktopApp) {
    let problems: Vec<_> = app
        .problems
        .entries()
        .map(|(_, problem)| problem)
        .filter(|problem| {
            matches!(
                problem.kind,
                ProblemKind::TransferRefused | ProblemKind::DatabaseFailed
            )
        })
        .collect();
    assert!(
        problems.is_empty(),
        "file operations reported: {problems:?}"
    );
    assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
    assert!(
        app.plain.interrupted.is_empty(),
        "unexpected recovery prompt"
    );
}

/// Frames until no plain job runs, asks or waits.
fn drain(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = std::time::Instant::now();
    while app.plain_busy() || app.plain_queued() {
        wait_for_plain_jobs(app, context);
        assert_no_plain_failure(app);
        assert!(
            app.plain.collision_question.is_none(),
            "unexpected question"
        );
        assert!(start.elapsed() < Duration::from_secs(10), "queue timed out");
    }
}

#[test]
fn plain_jobs_wait_in_order_and_each_asks_when_it_starts() {
    let root = scratch("window-plain-queue");
    let (source, target) = folders(&root);
    let (second, third) = (root.join("second"), root.join("third"));
    fs::create_dir_all(&second).unwrap();
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    app.plain.source = source.display().to_string();
    ask(&mut app, &target);
    assert_eq!(app.plain.jobs.len(), 1);
    // Copying into `target` again will ask about taken names when it starts.
    ask(&mut app, &target);
    ask(&mut app, &second);
    ask(&mut app, &third);
    assert_eq!(app.plain.jobs.len(), 1, "one plain job runs at a time");
    assert_eq!(app.plain.queue.len(), 3);
    assert!(!app.plain.dialog, "a waiting job closes the dialog");
    let rows = app.queued_plain_rows();
    assert!(rows[0].1.starts_with("Copy of source: waits"), "{rows:?}");
    // Cancel removes only that job.
    app.cancel_queued_plain(rows[2].0);
    assert_eq!(app.plain.queue.len(), 2);
    assert!(
        app.plain
            .message
            .as_deref()
            .is_some_and(|text| text.contains("removed from the queue")),
        "{:?}",
        app.plain.message
    );
    // The dialog's fields change; the waiting jobs keep the ones they were asked with.
    app.plain.target = root.join("elsewhere").display().to_string();

    let start = std::time::Instant::now();
    while app.plain.collision_question.is_none() {
        frame_with(&mut app, &context, Vec::new());
        assert_no_plain_failure(&app);
        assert!(
            app.plain.collision_question.is_some() || app.plain_running() || app.plain_queued(),
            "queue went idle without a collision question: {:?}",
            app.plain.message,
        );
        assert!(start.elapsed() < Duration::from_secs(10), "queue timed out");
        std::thread::yield_now();
    }
    assert_eq!(names(&target), ["A.ARW", "A.JPG", "B.ARW"]);
    // The job after the asking one waits for the answer.
    settle(&mut app, &context);
    assert_eq!(app.plain.queue.len(), 1);
    assert!(
        names(&second).is_empty(),
        "nothing started while the question waits"
    );
    click(&mut app, &context, "Rename");
    drain(&mut app, &context);
    assert_no_plain_failure(&app);
    assert_eq!(
        names(&target),
        ["A-1.ARW", "A-1.JPG", "A.ARW", "A.JPG", "B-1.ARW", "B.ARW"]
    );
    assert_eq!(names(&second), ["A.ARW", "A.JPG", "B.ARW"]);
    assert!(!third.exists() && !root.join("elsewhere").exists());

    // At most 100 jobs wait; the next one is refused in the dialog with nothing changed.
    let fourth = root.join("fourth");
    fs::create_dir_all(&fourth).unwrap();
    ask(&mut app, &fourth);
    for _ in 0..MAX_WAITING {
        ask(&mut app, &fourth);
    }
    app.plain.dialog = true;
    app.start_plain_job();
    assert_eq!(app.plain.error, Some(queue_full()));
    assert!(app.plain.dialog);
    assert_eq!(app.plain.queue.len(), MAX_WAITING);
    app.drop_plain_queue();
    wait_for_plain_jobs(&mut app, &context);
    assert_no_plain_failure(&app);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_waiting_move_starts_when_the_conversion_of_its_source_ends() {
    let root = scratch("window-plain-queue-conversion");
    let (source, target) = folders(&root);
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    let (sender, receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    let resolved = fs::canonicalize(&source).unwrap();
    app.add_conversion(
        receiver,
        resolved,
        &root.join("jpegs"),
        CancellationToken::default(),
    );
    app.plain.source = source.display().to_string();
    app.plain.form.choice = PlainChoice::Move;
    ask(&mut app, &target);
    assert!(!app.plain_running() && app.plain.queue.len() == 1);
    assert!(
        app.queued_plain_rows()[0].1.contains("JPEG conversion"),
        "{:?}",
        app.queued_plain_rows()
    );
    settle(&mut app, &context);
    assert_eq!(app.plain.queue.len(), 1, "the move waits");
    assert!(names(&target).is_empty());
    sender
        .send(ConvertEvent::Finished(Box::new(
            Ok(ExportReport::default()),
        )))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    drain(&mut app, &context);
    assert_no_plain_failure(&app);
    assert_eq!(names(&target), ["A.ARW", "A.JPG", "B.ARW"]);
    assert_eq!(names(&source), ["notes.txt"]);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn quitting_with_waiting_jobs_waits_for_all_or_only_the_current_job() {
    let root = scratch("window-plain-queue-quit");
    let (source, target) = folders(&root);
    let context = debug_context();
    for (answer, second) in [
        ("Close After Current Job", root.join("dropped")),
        ("Wait and Close", root.join("waited")),
    ] {
        let other = root.join(format!("other {answer}"));
        for folder in [&target.join(answer), &second, &other] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(other.join("C.ARW"), b"third raw").unwrap();
        let mut app = plain_app(&root, &context);
        // The waiting Move stays in the queue until this conversion of its source ends.
        let (sender, receiver) = mpsc::sync_channel::<ConvertEvent>(4);
        let resolved = fs::canonicalize(&other).unwrap();
        app.add_conversion(
            receiver,
            resolved,
            &root.join("jpegs"),
            CancellationToken::default(),
        );
        app.plain.source = source.display().to_string();
        ask(&mut app, &target.join(answer));
        app.plain.source = other.display().to_string();
        app.plain.form.choice = PlainChoice::Move;
        ask(&mut app, &second);
        assert!(!app.request_close(CloseTarget::App), "quitting asks");
        settle(&mut app, &context);
        click(&mut app, &context, answer);
        assert_eq!(app.close_after_jobs, Some(CloseTarget::App));
        settle(&mut app, &context);
        let waits = answer == "Wait and Close";
        assert_eq!(app.plain.queue.len(), usize::from(waits));
        assert_eq!(app.close_after_jobs, Some(CloseTarget::App));
        sender
            .send(ConvertEvent::Finished(Box::new(
                Ok(ExportReport::default()),
            )))
            .unwrap();
        let start = std::time::Instant::now();
        while app.close_after_jobs.is_some() {
            frame_with(&mut app, &context, Vec::new());
            assert!(start.elapsed() < Duration::from_secs(10), "close timed out");
            std::thread::yield_now();
        }
        assert!(!app.plain_busy() && !app.plain_queued());
        assert_no_plain_failure(&app);
        assert_eq!(names(&target.join(answer)), ["A.ARW", "A.JPG", "B.ARW"]);
        if waits {
            assert_eq!(names(&second), ["C.ARW"]);
            assert!(names(&other).is_empty());
        } else {
            assert!(names(&second).is_empty(), "the waiting job was removed");
            assert_eq!(names(&other), ["C.ARW"]);
        }
        stop_app(app);
    }
    fs::remove_dir_all(root).unwrap();
}
