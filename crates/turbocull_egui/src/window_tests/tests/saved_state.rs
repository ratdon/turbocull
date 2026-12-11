//! Saved decisions of the same folder (owner decision 2026-10-19 (c), item 5): the folder
//! resumes them without a question, and **Discard Saved State...** in the status bar asks
//! before it deletes them and reopens the folder from its `.turbocull.db`.

use super::paths::{click, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use eframe::egui::Context;

/// Draws frames until the folder is open and its scan is done.
fn wait_for_folder(app: &mut DesktopApp, context: &Context) {
    let start = Instant::now();
    while app.folder.is_none() || app.pending_folder.is_some() || app.pending_scan.is_some() {
        frame_with(app, context, Vec::new());
        assert!(
            app.folder_error.is_none(),
            "{:?}",
            app.folder_error.as_deref()
        );
        assert!(start.elapsed() < Duration::from_secs(20), "open timed out");
        std::thread::yield_now();
    }
    app.convert_dialog = false;
    for _ in 0..4 {
        frame_with(app, context, Vec::new());
    }
}

fn rating(app: &DesktopApp) -> u8 {
    app.folder
        .as_ref()
        .unwrap()
        .reviewable_root_photos(None)
        .unwrap()[0]
        .rating
}

#[test]
fn discarding_saved_state_asks_first_then_reopens_from_the_folder_database() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("discard-saved");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("one.ARW"), &original).unwrap();

    // An earlier session rated the photo and closed without publishing.
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    owner
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(3))
        .unwrap();
    let state = owner.local_state_path();
    drop(owner);
    assert!(state.exists() && !folder.join(".turbocull.db").exists());

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    // Saved state resumes only in local-copy mode (design Section 14.0).
    app.settings.read_only_source = true;
    app.lock_directory = Some(locks);
    app.folder_path = folder.display().to_string();
    app.open_folder();
    wait_for_folder(&mut app, &context);
    assert!(
        app.earlier_prompt.is_none(),
        "no question for the same folder"
    );
    assert!(app.folder.as_ref().unwrap().resumed_saved_state());
    assert_eq!(rating(&app), 3);
    assert_eq!(widgets(&context, "Resumed saved decisions").len(), 1);

    // Cancel keeps everything.
    click(&mut app, &context, "Discard Saved State...");
    assert!(app.discard_prompt);
    assert_eq!(
        widgets(
            &context,
            "Some decisions are not in the folder's .turbocull.db yet; they will be lost."
        )
        .len(),
        1,
        "the unpublished rating is named before it is lost"
    );
    click(&mut app, &context, "Cancel");
    assert!(!app.discard_prompt);
    assert!(state.exists());
    assert_eq!(rating(&app), 3);

    // Discard deletes the saved state and reopens the folder from its (missing) database.
    click(&mut app, &context, "Discard Saved State...");
    click(&mut app, &context, "Discard and Reopen");
    wait_for_folder(&mut app, &context);
    assert!(!app.folder.as_ref().unwrap().resumed_saved_state());
    assert_eq!(rating(&app), 0);
    assert!(widgets(&context, "Discard Saved State...").is_empty());

    stop_app(app);
    assert_eq!(fs::read(folder.join("one.ARW")).unwrap(), original);
    fs::remove_dir_all(&root).unwrap();
}
