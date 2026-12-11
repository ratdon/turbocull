//! Folder close off the window thread (plan B5e): a close that waits on a stalled database
//! worker leaves the window responsive with "Closing the folder...", a folder open waits for
//! it, and an app quit closes the window only when the close ends.

use super::folder_switch::{folders, session, wait_until};
use super::paths::{debug_context, frame_with, stop_app, widgets};
use super::*;
use crate::app::closing::{FOLDER_CLOSING, QUIT_WITHOUT_WAITING};
use turbocull_egui::platform::locations::same_folder;

#[test]
fn a_close_stalled_on_the_drive_keeps_the_window_usable_and_open_and_quit_wait_for_it() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("closing");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.folder = Some(session(&first, &locks));
    app.refresh_photos(&context);

    // The worker hangs on the drive: the close cannot finish, but the window does not wait.
    let gate = app.folder.as_ref().unwrap().stall_worker_stop().unwrap();
    app.switch.closing.wait = Duration::from_millis(100);
    app.clear_viewer();
    let start = Instant::now();
    app.close_folder(false);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the window waited"
    );
    assert!(app.folder.is_none() && app.closing());
    assert!(
        app.sync_message.is_none(),
        "no notice before the close ends"
    );
    let start = Instant::now();
    for _ in 0..3 {
        frame_with(&mut app, &context, Vec::new());
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "frames waited on the close"
    );
    assert_eq!(widgets(&context, FOLDER_CLOSING).len(), 1);

    // An open waits for the close; nothing is opened meanwhile.
    app.folder_path = second.display().to_string();
    app.open_folder();
    assert!(app.pending_folder.is_none() && app.folder_error.is_none());
    frame_with(&mut app, &context, Vec::new());
    assert!(app.closing() && app.pending_folder.is_none());

    // The drive answers: the notice shows, then the waiting open runs.
    drop(gate);
    let second_open = |app: &DesktopApp| {
        app.pending_scan.is_none()
            && app
                .folder
                .as_ref()
                .is_some_and(|open| same_folder(open.folder(), &second.canonicalize().unwrap()))
    };
    wait_until(&mut app, &context, "close then open", second_open);
    assert!(!app.closing());
    assert!(widgets(&context, FOLDER_CLOSING).is_empty());

    // An app quit while the close hangs keeps the window until the close ends.
    let gate = app.folder.as_ref().unwrap().stall_worker_stop().unwrap();
    app.clear_viewer();
    app.finish_close(CloseTarget::App, false, &context);
    assert!(app.closing() && !app.app_closing);
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(widgets(&context, QUIT_WITHOUT_WAITING).len(), 1);
    assert!(!app.app_closing);
    drop(gate);
    wait_until(&mut app, &context, "close before quit", |app| {
        app.app_closing
    });
    assert!(!app.closing());
    let notice = app.sync_message.clone().unwrap_or_default();
    assert!(notice.starts_with("Folder closed."), "{notice}");

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
