//! TASK_144, TASK_145: **Tools > File operations...** copies, moves or renames another folder
//! in a status window; the open folder routes to the culling commands (PLF-01, PLF-02); an
//! interrupted job asks **Finish** / **Roll Back** at the next start (PLF-16).

use super::paths::{click, copy_dialog_app, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use crate::app::plain_jobs::{INTERRUPTED_TITLE, PlainChoice};
use crate::commands::{Command, Tool};
use std::path::Path;
use turbocull_egui::platform::{fault, plain};

/// `source` with two photo bundles and a text file; `target` empty.
pub(super) fn folders(root: &Path) -> (PathBuf, PathBuf) {
    let (source, target) = (root.join("source"), root.join("target"));
    for folder in [&source, &target] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(source.join("A.ARW"), b"raw bytes, never read as a header").unwrap();
    fs::write(source.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(source.join("B.ARW"), b"second raw").unwrap();
    fs::write(source.join("notes.txt"), b"text").unwrap();
    (source, target)
}

pub(super) fn plain_app(root: &Path, context: &eframe::egui::Context) -> DesktopApp {
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.plain.journal = Some(root.join("plain-jobs.sqlite"));
    // Finish the startup recovery check before a test can start a worker directly.
    frame_with(&mut app, context, Vec::new());
    app
}

pub(super) fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Embedded windows settle their size over a few frames before a click lands.
pub(super) fn settle(app: &mut DesktopApp, context: &eframe::egui::Context) {
    for _ in 0..6 {
        frame_with(app, context, Vec::new());
    }
}

pub(super) fn wait_for_plain_jobs(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = std::time::Instant::now();
    while app.plain_running() {
        frame_with(app, context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "plain job timed out"
        );
        std::thread::yield_now();
    }
    frame_with(app, context, Vec::new());
}

#[test]
fn file_operations_copies_another_folder_and_routes_the_open_folder() {
    let root = scratch("window-plain-copy");
    let (source, target) = folders(&root);
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    app.run_command(Command::FileOperations, &context);
    app.plain.source = source.display().to_string();
    app.plain.target = target.display().to_string();
    settle(&mut app, &context);
    click(&mut app, &context, "Start");
    assert!(app.plain.error.is_none(), "{:?}", app.plain.error);
    assert!(!app.plain.dialog, "a started job closes the dialog");
    wait_for_plain_jobs(&mut app, &context);
    assert_eq!(names(&target), ["A.ARW", "A.JPG", "B.ARW"]);
    let message = app.plain.message.clone().unwrap_or_default();
    assert!(
        message.starts_with("Copied 2 photo(s), 3 file(s)") && message.contains("notes.txt"),
        "{message}"
    );
    assert_eq!(
        app.conversion_reports.len(),
        1,
        "the status window shows the report"
    );
    assert_eq!(app.conversion_reports[0].title, "Copy of source");
    let journal = root.join("plain-jobs.sqlite");
    assert!(plain::interrupted_jobs(&journal).unwrap().is_empty());

    // TASK_180: copying again asks once for every taken name. Cancel changes nothing;
    // Rename copies with `-n` names.
    for answer in ["Cancel", "Rename"] {
        app.start_plain_job();
        wait_for_plain_jobs(&mut app, &context);
        settle(&mut app, &context);
        assert_eq!(app.plain.collision_question.as_ref().map(Vec::len), Some(2));
        assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
        assert_eq!(names(&target), ["A.ARW", "A.JPG", "B.ARW"]);
        click(&mut app, &context, answer);
        wait_for_plain_jobs(&mut app, &context);
        assert!(app.plain.collision_question.is_none());
    }
    assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
    assert_eq!(
        names(&target),
        ["A-1.ARW", "A-1.JPG", "A.ARW", "A.JPG", "B-1.ARW", "B.ARW"]
    );
    let reports = app.conversion_reports.len();
    app.conversion_reports.clear();
    assert_eq!(reports, 2, "the question is no report");

    // A job stays listed until a frame sees its end, so quitting asks while it runs.
    let second = root.join("second");
    fs::create_dir_all(&second).unwrap();
    app.plain.target = second.display().to_string();
    app.start_plain_job();
    assert!(app.plain_running(), "{:?}", app.plain.error);
    assert!(
        !app.request_close(CloseTarget::App),
        "quitting asks while it runs"
    );
    app.resolve_close(false, false);
    wait_for_plain_jobs(&mut app, &context);
    assert_eq!(names(&second), ["A.ARW", "A.JPG", "B.ARW"]);
    stop_app(app);

    // The open folder goes to the culling Copy dialog with the chosen target.
    let mut culling = copy_dialog_app(&root, &target, &context);
    culling.tool_dialog = None;
    culling.plain.journal = Some(journal);
    culling.plain.source = root.join("photos").display().to_string();
    culling.plain.target = target.display().to_string();
    culling.start_plain_job();
    assert_eq!(culling.tool_dialog, Some(Tool::Copy));
    assert_eq!(culling.destination_path, target.display().to_string());
    assert!(!culling.plain_running() && !culling.plain.dialog);
    stop_app(culling);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupted_copy_asks_finish_or_roll_back_at_the_next_start() {
    let root = scratch("window-plain-interrupted");
    let (source, target) = folders(&root);
    let journal = root.join("plain-jobs.sqlite");
    let copy = plain::lock_folders(&source, &target, &root.join("locks")).unwrap();
    fault::arm(fault::PLAIN_STAGED, 2);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let operation = plain::PlainOperation {
            kind: TransferKind::Copy,
            naming: None,
            sequence_start: 1,
            read_only_source: false,
            source_decisions: None,
            collisions: None,
            same_photos: None,
            decisions: None,
        };
        plain::run_plain(
            copy,
            &operation,
            &journal,
            &CancellationToken::default(),
            &mut |_| {},
        )
    }));
    fault::disarm();
    assert!(crashed.is_err());
    let context = debug_context();

    // Later changes nothing; the next start asks again.
    let mut app = plain_app(&root, &context);
    settle(&mut app, &context);
    assert_eq!(app.plain.interrupted.len(), 1);
    assert_eq!(
        widgets(&context, "Finish").len(),
        1,
        "{INTERRUPTED_TITLE} is shown"
    );
    click(&mut app, &context, "Later");
    assert!(app.plain.interrupted.is_empty());
    assert_eq!(plain::interrupted_jobs(&journal).unwrap().len(), 1);
    stop_app(app);

    let mut app = plain_app(&root, &context);
    settle(&mut app, &context);
    click(&mut app, &context, "Finish");
    wait_for_plain_jobs(&mut app, &context);
    assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
    assert_eq!(names(&target), ["A.ARW", "A.JPG", "B.ARW"]);
    assert!(plain::interrupted_jobs(&journal).unwrap().is_empty());
    assert!(app.plain.interrupted.is_empty());
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn file_operations_renames_another_folder_and_routes_the_open_folder() {
    let root = scratch("window-plain-rename");
    let (source, target) = folders(&root);
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    app.run_command(Command::FileOperations, &context);
    app.plain.form.choice = PlainChoice::Rename;
    app.plain.form.template = "{seq:2}_{name}".into();
    app.plain.source = source.display().to_string();
    settle(&mut app, &context);
    assert!(
        widgets(&context, "Target folder").is_empty(),
        "a rename has no target"
    );
    click(&mut app, &context, "Start");
    assert!(app.plain.error.is_none(), "{:?}", app.plain.error);
    wait_for_plain_jobs(&mut app, &context);
    assert_eq!(
        names(&source),
        ["01_A.ARW", "01_A.JPG", "02_B.ARW", "notes.txt"]
    );
    let message = app.plain.message.clone().unwrap_or_default();
    assert!(
        message.starts_with("Renamed 2 photo(s), 3 file(s)"),
        "{message}"
    );
    assert_eq!(app.conversion_reports[0].title, "Rename of source");
    assert!(names(&target).is_empty());

    // A broken template is refused in the dialog with nothing changed.
    app.plain.form.template = "{nope}".into();
    app.start_plain_job();
    assert!(app.plain.error.is_some() && !app.plain_running());
    stop_app(app);

    // Move + Rename of the open folder opens the culling Move with the same name fields.
    let mut culling = copy_dialog_app(&root, &target, &context);
    culling.tool_dialog = None;
    culling.plain.journal = Some(root.join("plain-jobs.sqlite"));
    culling.plain.source = root.join("photos").display().to_string();
    culling.plain.target = target.display().to_string();
    culling.plain.form.choice = PlainChoice::MoveRename;
    culling.plain.form.template = "{date}_x".into();
    culling.plain.form.sequence_start = 7;
    culling.start_plain_job();
    assert_eq!(culling.tool_dialog, Some(Tool::Move));
    assert!(culling.rename_during_transfer);
    assert_eq!(culling.name_template, "{date}_x");
    assert_eq!(culling.sequence_start, 7);
    assert!(!culling.plain_running());
    stop_app(culling);
    fs::remove_dir_all(root).unwrap();
}

/// The rating of `one.ARW` in `folder`'s `.turbocull.db`.
fn folder_rating(folder: &Path) -> i64 {
    rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .query_row("SELECT rating FROM photos", [], |row| row.get(0))
        .unwrap()
}

/// TASK_182: with **Read-only source folder** on, newer edits on this computer ask before
/// any change (PLF-10). **Cancel** changes nothing; **Use Edits on This Computer** copies
/// with those decisions.
#[test]
fn a_read_only_source_with_newer_local_edits_asks_which_decisions_travel() {
    let root = scratch("window-plain-read-only");
    let (source, target, locks) = (root.join("source"), root.join("target"), root.join("locks"));
    for folder in [&source, &target] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(
        source.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    for read_only in [false, true] {
        let mut session =
            turbocull_egui::platform::FolderSession::open_in(&source, &locks).unwrap();
        session
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, read_only)
            .unwrap();
        session
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let photo = session.reviewable_root_photos(None).unwrap().remove(0);
        let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
        let rating = if read_only { 1 } else { 3 };
        session
            .edit_photo(
                &photo.metadata_hash,
                &locator,
                PhotoDecision::Rating(rating),
            )
            .unwrap();
        session.close_and_clean_up(SqliteDurability::Full).unwrap();
    }
    let before = fs::read(source.join(".turbocull.db")).unwrap();
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    app.settings.read_only_source = true;
    app.plain.source = source.display().to_string();
    app.plain.target = target.display().to_string();
    for answer in ["Cancel", "Use Edits on This Computer"] {
        app.start_plain_job();
        wait_for_plain_jobs(&mut app, &context);
        settle(&mut app, &context);
        assert!(
            app.plain.edits_question.is_some(),
            "{:?}",
            app.plain.failure
        );
        assert!(
            app.conversion_reports.is_empty(),
            "the question is no report"
        );
        assert!(names(&target).is_empty());
        click(&mut app, &context, answer);
        wait_for_plain_jobs(&mut app, &context);
        assert!(app.plain.edits_question.is_none());
    }
    assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
    assert_eq!(names(&target), [".turbocull.db", "one.ARW"]);
    assert_eq!(folder_rating(&target), 1);
    assert_eq!(fs::read(source.join(".turbocull.db")).unwrap(), before);
    assert_eq!(folder_rating(&source), 3);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

/// TASK_183: copying the same photo again asks **Skip** / **Replace**; with Replace, a
/// different decision saved at the same time asks **Different decisions found** (PLF-13,
/// WC-6). Cancel changes nothing; each answer is kept for the next question.
#[test]
fn the_same_photo_asks_replace_then_different_decisions() {
    let root = scratch("window-plain-same-photo");
    let (source, target, locks) = (root.join("source"), root.join("target"), root.join("locks"));
    for folder in [&source, &target] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(
        source.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    let mut session = turbocull_egui::platform::FolderSession::open_in(&source, &locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = session.reviewable_root_photos(None).unwrap().remove(0);
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    session
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(3))
        .unwrap();
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    let context = debug_context();
    let mut app = plain_app(&root, &context);
    app.plain.source = source.display().to_string();
    app.plain.target = target.display().to_string();
    app.start_plain_job();
    wait_for_plain_jobs(&mut app, &context);
    assert_eq!(folder_rating(&target), 3, "{:?}", app.plain.failure);
    // The same edit time with another rating: a tie.
    rusqlite::Connection::open(target.join(".turbocull.db"))
        .unwrap()
        .execute("UPDATE photos SET rating = 5", [])
        .unwrap();
    let before = fs::read(target.join("one.ARW")).unwrap();
    for answer in ["Cancel", "Keep Destination"] {
        app.start_plain_job();
        wait_for_plain_jobs(&mut app, &context);
        settle(&mut app, &context);
        let asked = app.plain.collision_question.clone().unwrap_or_default();
        assert!(
            asked.len() == 1 && asked[0].same_photo,
            "{asked:?} {:?}",
            app.plain.failure
        );
        click(&mut app, &context, "Replace");
        wait_for_plain_jobs(&mut app, &context);
        settle(&mut app, &context);
        assert!(app.plain.collision_question.is_none());
        assert_eq!(
            app.plain.tie_question.as_ref().map(Vec::len),
            Some(1),
            "{:?}",
            app.plain.failure
        );
        assert_eq!(names(&target), [".turbocull.db", "one.ARW"]);
        click(&mut app, &context, answer);
        wait_for_plain_jobs(&mut app, &context);
        assert!(app.plain.tie_question.is_none() && app.plain.collision_question.is_none());
    }
    assert!(app.plain.failure.is_none(), "{:?}", app.plain.failure);
    assert_eq!(names(&target), [".turbocull.db", "one.ARW"]);
    assert_eq!(fs::read(target.join("one.ARW")).unwrap(), before);
    assert_eq!(folder_rating(&target), 5, "Keep Destination");
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
