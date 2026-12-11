//! B3c: Rename and Move asked for during a JPEG conversion of the open folder queue behind it.

use super::paths::{debug_context, finish_job, frame_with, scratch, stop_app};
use super::*;
use crate::app::job_queue::{CONVERSION_FAILED, FOLDER_CLOSED};
use crate::commands::Command;

/// A conversion of the open folder: it holds the folder lock through its own reader.
fn fake_conversion(
    app: &mut DesktopApp,
) -> (
    mpsc::SyncSender<ConvertEvent>,
    turbocull_egui::platform::PreviewReader,
) {
    let reader = app.folder.as_ref().unwrap().preview_reader().unwrap();
    let (sender, receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    app.add_conversion(
        receiver,
        app.folder.as_ref().unwrap().folder().to_path_buf(),
        &PathBuf::new(),
        Default::default(),
    );
    assert!(app.converting_open_folder());
    (sender, reader)
}

#[test]
fn rename_and_move_queue_behind_a_conversion_and_start_only_when_it_ends() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("window-job-queue");
    let folder = root.join("photos");
    let destination = root.join("moved");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&destination).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = true;
    app.lock_directory = Some(locks.clone());
    app.refresh_photos(&context);
    let photo = app.selected_photo.clone().unwrap();
    app.selection.insert(record_key(&photo));
    app.destination_path = destination.display().to_string();
    app.collision_policy = CollisionPolicy::Stop;
    app.name_template = "trip_{seq:3}".into();

    // A move waits for the conversion; nothing else may start meanwhile; Cancel drops it.
    let (sender, reader) = fake_conversion(&mut app);
    app.transfer_kind = TransferKind::Move;
    assert_eq!(app.command_state(Command::TransferSelected), Ok(()));
    app.begin_transfer();
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(app.pending_job.is_none() && app.job_queued.is_some());
    assert_eq!(
        app.queued_job_text().as_deref(),
        Some("Moving queued (starts when the JPEG conversion of this folder ends)")
    );
    frame_with(&mut app, &context, Vec::new());
    assert!(app.pending_job.is_none(), "the conversion still runs");
    assert!(app.command_state(Command::RenameSelected).is_err());
    app.begin_rename();
    assert!(
        app.job_error
            .as_deref()
            .is_some_and(|error| error.contains("cancel it first")),
        "{:?}",
        app.job_error
    );
    app.drop_queued_job("you cancelled it.");
    assert!(app.job_queued.is_none());
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.starts_with("Moving did not start"))
    );

    // A rename queued with its choices starts when the conversion ends.
    app.job_error = None;
    app.begin_rename();
    assert!(app.pending_job.is_none() && app.job_queued.is_some());
    app.name_template = "changed_{seq:3}".into();
    sender
        .send(ConvertEvent::Finished(Box::new(
            Ok(ExportReport::default()),
        )))
        .unwrap();
    drop(reader);
    frame_with(&mut app, &context, Vec::new());
    assert!(!app.converting() && app.job_queued.is_none());
    assert!(app.pending_job.is_some(), "the queued rename started");
    finish_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(!folder.join("photo.ARW").exists());
    assert_eq!(fs::read(folder.join("trip_001.ARW")).unwrap(), original);

    // A failed conversion drops the queued move; the folder is unchanged.
    let photo = app.selected_photo.clone().unwrap();
    app.selection.clear();
    app.selection.insert(record_key(&photo));
    let (sender, reader) = fake_conversion(&mut app);
    app.begin_transfer();
    assert!(app.job_queued.is_some());
    drop(sender);
    drop(reader);
    frame_with(&mut app, &context, Vec::new());
    assert!(app.job_queued.is_none() && app.pending_job.is_none());
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.ends_with(CONVERSION_FAILED)),
        "{:?}",
        app.job_message
    );
    assert!(folder.join("trip_001.ARW").exists());

    // A folder close drops the queued job.
    let (sender, reader) = fake_conversion(&mut app);
    app.begin_rename();
    assert!(app.job_queued.is_some());
    app.close_folder(false);
    assert!(app.job_queued.is_none());
    assert!(
        app.job_message
            .as_deref()
            .is_some_and(|message| message.ends_with(FOLDER_CLOSED))
    );
    assert!(folder.join("trip_001.ARW").exists());
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);

    drop(sender);
    drop(reader);
    app.conversions.clear();
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
