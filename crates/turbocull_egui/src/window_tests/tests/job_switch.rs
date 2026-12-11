//! A copy, move or rename continues on its folder after a folder switch (TASK_138).

use super::folder_switch::{click_new, folders, open_is, open_scanned, session, wait_until};
use super::paths::{debug_context, frame_with, stop_app, widgets};
use super::*;
use crate::app::detached_job::JOB_USES_FOLDER;
use turbocull_egui::platform::transfer::RoutedTransferReport;

fn select_all_shown(app: &mut DesktopApp) {
    for photo in app.photo_page.clone() {
        app.selection.insert(record_key(&photo));
    }
}

#[test]
fn a_copy_continues_on_its_folder_and_its_question_is_answered_from_the_next_folder() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("job-switch-copy");
    let destination = root.join("copies");
    fs::create_dir_all(&destination).unwrap();
    fs::write(destination.join("A.ARW"), b"taken").unwrap();
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    open_scanned(&mut app, &context, &first, &locks);
    select_all_shown(&mut app);
    assert_eq!(app.selection.len(), 2);
    assert_eq!(app.collision_policy, CollisionPolicy::Ask);
    app.start_transfer_in(destination.clone(), false, locks.clone());
    assert!(app.pending_job.is_some(), "{:?}", app.job_error);

    // The running copy's destination cannot be opened; the folder stays open.
    app.open_from_browser(destination.clone(), &context);
    assert_eq!(app.browser.status.as_deref(), Some(JOB_USES_FOLDER));
    assert!(open_is(&app, &first) && app.close_request.is_none());

    // The switch does not ask: the copy continues on `first`, and `second` scans.
    app.open_from_browser(second.clone(), &context);
    assert!(app.close_request.is_none(), "no close prompt for a copy");
    assert!(app.detached_job.is_some() && app.job_busy.is_empty());
    wait_until(&mut app, &context, "switch", |app| open_is(app, &second));
    wait_until(&mut app, &context, "question", |app| {
        app.collision_prompt.is_some()
    });
    assert!(open_is(&app, &second));
    let message = app.job_message.clone().unwrap_or_default();
    assert!(message.starts_with("first: "), "{message}");
    frame_with(&mut app, &context, Vec::new());
    assert!(!widgets(&context, "Skip").is_empty(), "the question shows");
    assert_eq!(fs::read(destination.join("A.ARW")).unwrap(), b"taken");

    // While it waits, its source and destination stay closed and no other file job starts;
    // the open folder still syncs and scans.
    app.open_from_browser(first.clone(), &context);
    assert_eq!(app.browser.status.as_deref(), Some(JOB_USES_FOLDER));
    app.open_folder_at(destination.clone(), LocalStateAccess::Open);
    assert_eq!(app.folder_error.as_deref(), Some(JOB_USES_FOLDER));
    app.folder_error = None;
    assert!(app.refuse_during_file_job());
    assert!(!app.refuse_during_folder_job());
    app.job_error = None;

    // Rename runs the copy again on the closed folder's own session.
    app.collision_prompt
        .as_mut()
        .unwrap()
        .answer_remaining(CollisionPolicy::KeepBoth);
    app.continue_after_collisions();
    assert!(app.pending_job.is_some(), "{:?}", app.job_error);
    wait_until(&mut app, &context, "copy and close", |app| {
        app.pending_job.is_none() && app.detached_job.is_none()
    });
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("first: Copied 2 photo"), "{message}");
    assert!(message.contains("\nfirst: Folder closed."), "{message}");
    assert_eq!(fs::read(destination.join("A.ARW")).unwrap(), b"taken");
    assert_eq!(
        fs::read(destination.join("A-1.ARW")).unwrap(),
        fs::read(first.join("A.ARW")).unwrap()
    );
    assert!(destination.join("B.ARW").exists());
    assert!(open_is(&app, &second));

    // The job released `first`.
    app.open_from_browser(first.clone(), &context);
    wait_until(&mut app, &context, "reopen", |app| open_is(app, &first));
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_closed_folders_copy_still_shows_destination_unavailable_and_closes_its_folder_at_the_end() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("job-switch-unavailable");
    let destination = root.join("copies");
    fs::create_dir_all(&destination).unwrap();
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    open_scanned(&mut app, &context, &first, &locks);
    let job = FileJob::Transfer {
        target: TransferTarget {
            root: destination.clone(),
            leaf: None,
            lock_directory: locks.clone(),
            durability: SqliteDurability::Full,
            earlier_state: LocalStateAccess::Open,
        },
        create_destination: false,
        options: TransferOptions {
            kind: TransferKind::Copy,
            policy: CollisionPolicy::Ask,
            choices: HashMap::new(),
            naming: None,
            sequence_start: 1,
            source_writes_allowed: true,
            destination_writes_allowed: true,
            buffer_bytes: 1 << 20,
            sequence_numbers: None,
            sync_decisions_sidecars_companions: false,
            extension: app.extension_form.change().unwrap(),
            decisions: None,
        },
    };
    app.last_job = Some((job, Vec::new(), "Copying", false));
    let job_session = app
        .folder
        .as_ref()
        .unwrap()
        .job_session(SqliteDurability::Full)
        .unwrap();
    let (sender, receiver) = mpsc::sync_channel(4);
    let token = CancellationToken::default();
    app.pending_job = Some(receiver);
    app.job_label = "Copying";
    app.job_pausable = true;
    app.job_cancellation = Some(token.clone());

    app.open_from_browser(second.clone(), &context);
    wait_until(&mut app, &context, "switch", |app| open_is(app, &second));
    assert!(app.detached_job.is_some() && app.pending_job.is_some());
    frame_with(&mut app, &context, Vec::new());
    assert!(
        !widgets(&context, "Cancel").is_empty(),
        "the job strip still offers Cancel"
    );

    sender
        .send(JobEvent::DestinationUnavailable(destination.clone()))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert!(token.is_paused());
    click_new(&mut app, &context, "Cancel transfer");
    assert!(token.is_cancelled());

    sender
        .send(JobEvent::Finished(Box::new((
            job_session,
            Ok(JobOutcome::Transfer {
                destination: destination.clone(),
                kind: TransferKind::Copy,
                report: Box::new(RoutedTransferReport::default()),
            }),
        ))))
        .unwrap();
    wait_until(&mut app, &context, "close at the job end", |app| {
        app.pending_job.is_none() && app.detached_job.is_none()
    });
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("\nfirst: Folder closed."), "{message}");
    assert!(open_is(&app, &second));
    app.blocking_failures.clear();
    // The window and the job each closed their connection: `first` opens again.
    drop(session(&first, &locks));
    app.open_from_browser(first.clone(), &context);
    wait_until(&mut app, &context, "reopen", |app| open_is(app, &first));
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
