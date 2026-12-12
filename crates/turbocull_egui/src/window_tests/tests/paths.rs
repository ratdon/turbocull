//! Shared path entry (owner decision 2026-10-15 (f)): one recent-paths list for every path
//! field, and the create-folder question for a missing job target.

use super::*;
use crate::app::create_folder::CreateFor;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
use std::path::Path;

const SCREEN: [f32; 2] = [1400.0, 900.0];

pub(super) fn frame_with(
    app: &mut DesktopApp,
    context: &eframe::egui::Context,
    events: Vec<Event>,
) {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                eframe::egui::vec2(SCREEN[0], SCREEN[1]),
            )),
            events,
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
}

/// Rects of the last frame's interactive widgets whose label or hint is `name`.
pub(super) fn widgets(context: &eframe::egui::Context, name: &str) -> Vec<Rect> {
    context.viewport(|viewport| {
        // After run_ui, egui swaps the completed pass into prev_pass.
        let widgets = &viewport.prev_pass.widgets;
        widgets
            .layers()
            .flat_map(|(_, rects)| rects.iter())
            .filter(|widget| {
                widgets.info(widget.id).is_some_and(|info| {
                    info.label.as_deref() == Some(name) || info.hint_text.as_deref() == Some(name)
                })
            })
            .map(|widget| widget.rect)
            .collect()
    })
}

#[test]
fn widget_lookup_uses_the_latest_completed_frame() {
    let context = debug_context();
    let draw = |label| {
        let mut output = context.run_ui(Default::default(), |ui| {
            let _ = ui.button(label);
        });
        output.textures_delta.clear();
    };
    draw("Old control");
    assert_eq!(widgets(&context, "Old control").len(), 1);

    draw("New control");
    assert!(widgets(&context, "Old control").is_empty());
    assert_eq!(widgets(&context, "New control").len(), 1);
}

pub(super) fn click(app: &mut DesktopApp, context: &eframe::egui::Context, name: &str) {
    let found = widgets(context, name);
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    click_at(app, context, found[0].center());
}

pub(super) fn click_at(app: &mut DesktopApp, context: &eframe::egui::Context, pos: Pos2) {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_with(app, context, vec![Event::PointerMoved(pos), button(true)]);
    frame_with(app, context, vec![button(false)]);
    frame_with(app, context, Vec::new());
    frame_with(app, context, Vec::new());
}

pub(super) fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "turbocull-{name}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

pub(super) fn debug_context() -> eframe::egui::Context {
    let context = eframe::egui::Context::default();
    // `Style::debug` exists only with debug assertions (not in a release test build).
    #[cfg(debug_assertions)]
    context.all_styles_mut(|style| style.debug.show_interactive_widgets = true);
    context
}

#[test]
fn every_path_field_offers_the_shared_recent_paths_of_its_kind() {
    let root = scratch("recent-paths");
    let mut app = DesktopApp::new(Default::default());
    let file = root.join("recent-paths.json");
    app.recent_paths_file = Some(file.clone());
    let (photos, target, settings) = (
        root.join("photos"),
        root.join("copies"),
        root.join("mine.json"),
    );
    app.remember_path(&crate::pickers::OPEN_FOLDER, &photos);
    app.remember_path(&crate::pickers::TRANSFER_TARGET, &target);
    app.remember_path(&crate::pickers::SETTINGS_FILE, &settings);
    app.remember_path(&crate::pickers::OPEN_FOLDER, &photos);
    let listed: Vec<_> = app
        .recent_paths
        .entries()
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    let text = |path: &Path| path.display().to_string();
    assert_eq!(listed, [text(&photos), text(&settings), text(&target)]);
    // One file holds the list for every field, and it survives a restart.
    assert_eq!(
        turbocull_egui::platform::load_recent_paths(&file).unwrap(),
        app.recent_paths
    );

    // A click in the Open Folder box lists recent folders, newest first, never files.
    let context = debug_context();
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    click(&mut app, &context, "folder to cull");
    assert_eq!(widgets(&context, &text(&photos)).len(), 1);
    assert_eq!(widgets(&context, &text(&target)).len(), 1);
    assert!(widgets(&context, &text(&settings)).is_empty());
    let order: Vec<f32> = [&photos, &target]
        .iter()
        .map(|path| widgets(&context, &text(path))[0].top())
        .collect();
    assert!(order[0] < order[1], "newest first: {order:?}");
    frame_with(
        &mut app,
        &context,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert!(
        widgets(&context, &text(&photos)).is_empty(),
        "Esc closes the list"
    );

    // The settings file box lists only .json files; a click fills the box.
    app.open_settings();
    // The dialog settles its size and place over its first frames.
    for _ in 0..6 {
        frame_with(&mut app, &context, Vec::new());
    }
    // The window settles: a pane must not grow it a little more every frame.
    let rects = |context: &eframe::egui::Context| {
        let mut found = widgets(context, "Settings");
        found.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        found
    };
    let settled = rects(&context);
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(rects(&context), settled);
    click(&mut app, &context, "settings .json file");
    assert!(widgets(&context, &text(&photos)).is_empty());
    click(&mut app, &context, &text(&settings));
    assert_eq!(
        app.settings_dialog.as_ref().unwrap().file_path,
        text(&settings)
    );
    assert!(
        widgets(&context, &text(&settings)).is_empty(),
        "a pick closes the list"
    );
    fs::remove_dir_all(&root).unwrap();
}

/// A window with `root/photos/one.ARW` open and selected, and the Copy dialog open on
/// `target` with its writes allowed.
pub(super) fn copy_dialog_app(
    root: &Path,
    target: &Path,
    context: &eframe::egui::Context,
) -> DesktopApp {
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photos = owner.reviewable_root_photos(None).unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(context);
    app.selection.insert(record_key(&photos[0]));
    app.open_tool(crate::commands::Tool::Copy);
    app.destination_path = target.display().to_string();
    for _ in 0..6 {
        frame_with(&mut app, context, Vec::new());
    }
    app
}

pub(super) fn stop_app(mut app: DesktopApp) {
    app.clear_viewer();
    let workers = std::mem::take(&mut app.stopping_workers);
    drop(app);
    for worker in workers {
        let start = std::time::Instant::now();
        while !worker.is_stopped() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "preview shutdown timed out"
            );
            std::thread::yield_now();
        }
    }
}

/// Draws frames until the running file job has returned.
pub(super) fn finish_job(app: &mut DesktopApp, context: &eframe::egui::Context) {
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        frame_with(app, context, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(20), "job timed out");
        std::thread::yield_now();
    }
    for _ in 0..4 {
        frame_with(app, context, Vec::new());
    }
}

#[test]
fn the_copy_dialog_button_asks_to_create_a_missing_target() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("tool-button");
    let target = root.join("culled");
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    app.leaf_template = "{date:yyyy-MM-dd}".into();
    app.rename_during_transfer = true;
    app.name_template = "{datetime:yyyy-MM-dd_HH-mm-ss}_{name}".into();
    for _ in 0..2 {
        frame_with(&mut app, &context, Vec::new());
    }

    // The click must reach the job even though the menu bar is drawn after the dialog.
    click(&mut app, &context, "Copy & Rename");
    let prompt = app.create_folder_prompt.clone();
    assert_eq!(
        prompt.map(|prompt| (prompt.job, prompt.target)),
        Some((CreateFor::Transfer, target.clone())),
        "{:?}",
        app.job_error
    );
    assert!(app.pending_job.is_none() && !target.exists());
    app.create_folder_prompt = None;
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// An earlier job left state for the folder at `target`, which was then replaced. Returns the
/// state file.
fn reused_target(root: &Path, target: &Path) -> PathBuf {
    fs::create_dir_all(target).unwrap();
    let mut earlier = FolderSession::open_in(target, &root.join("locks")).unwrap();
    earlier
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let state = earlier.local_state_path();
    drop(earlier);
    fs::rename(target, target.with_extension("earlier")).unwrap();
    fs::create_dir(target).unwrap();
    state
}

#[test]
fn a_reused_target_path_asks_about_earlier_state_only_on_the_local_copy_path_and_a_failed_job_asks_for_ok()
 {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("separate-state");
    let target = root.join("culled");
    let state = reused_target(&root, &target);
    let state_bytes = fs::read(&state).unwrap();
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    app.rename_during_transfer = true;
    app.name_template = "{name}".into();
    for _ in 0..2 {
        frame_with(&mut app, &context, Vec::new());
    }

    // A writable target works in its own database (direct mode): no question, and the
    // earlier folder's state stays unchanged and unused.
    click(&mut app, &context, "Copy & Rename");
    finish_job(&mut app, &context);
    assert!(app.earlier_prompt.is_none());
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("Decisions saved in the destination folder's .turbocull.db."),
        "{:?}",
        app.job_message
    );
    assert!(target.join("one.ARW").is_file() && target.join(".turbocull.db").is_file());
    assert_eq!(fs::read(&state).unwrap(), state_bytes);

    // A target whose database cannot be written takes the local-copy path, which asks.
    let refusing = root.join("refusing");
    reused_target(&root, &refusing);
    let mut empty = FolderSession::open_in(&refusing, &root.join("locks")).unwrap();
    empty
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    empty.close_and_clean_up(SqliteDurability::Full).unwrap();
    let database = refusing.join(".turbocull.db");
    let mut permissions = fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&database, permissions.clone()).unwrap();
    app.open_tool(crate::commands::Tool::Copy);
    app.destination_path = refusing.display().to_string();
    for _ in 0..6 {
        frame_with(&mut app, &context, Vec::new());
    }
    click(&mut app, &context, "Copy & Rename");
    finish_job(&mut app, &context);
    assert!(app.earlier_prompt.is_some(), "{:?}", app.job_error);
    assert!(
        app.blocking_failures.is_empty(),
        "a question, not a failure"
    );
    assert!(names(&refusing).is_empty());
    click(&mut app, &context, "Keep Aside and Continue");
    finish_job(&mut app, &context);
    assert!(app.earlier_prompt.is_none());
    assert!(app.blocking_failures.is_empty());
    assert!(refusing.join("one.ARW").is_file());
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&database, permissions).unwrap();

    // A job that returns a failure is shown with OK until the user closes it.
    let job_session = app
        .folder
        .as_ref()
        .unwrap()
        .job_session(SqliteDurability::Full)
        .unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    sender
        .send(JobEvent::Finished(Box::new((
            job_session,
            Err(JobFailure::Session(FolderSessionError::DestinationReadOnly)),
        ))))
        .unwrap();
    app.pending_job = Some(receiver);
    app.job_label = "Copying";
    finish_job(&mut app, &context);
    assert_eq!(app.blocking_failures.len(), 1);
    assert_eq!(app.blocking_failures[0].0, "Copy failed");
    assert!(app.job_error.is_some());
    click(&mut app, &context, "OK");
    assert!(app.blocking_failures.is_empty());
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with(".turbocull"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_missing_conversion_target_is_created_whole_only_after_the_user_agrees() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("create-target");
    let source = root.join("jpegs");
    fs::create_dir_all(&source).unwrap();
    let pixels = vec![120_u8; 16 * 8 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 16,
            height: 8,
            pitch: 48,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    fs::write(source.join("plain.jpg"), &jpeg).unwrap();
    let target = root.join("new").join("deeper");
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(root.join("locks"));
    app.convert.source = source.display().to_string();
    app.convert.root = target.display().to_string();
    app.convert.leaf = "out".into();
    app.convert.naming = "{name}".into();

    // Nothing is created before the answer; the question lists the whole missing path.
    app.begin_conversion();
    let prompt = app.create_folder_prompt.clone().unwrap();
    assert_eq!(prompt.job, CreateFor::Conversion);
    assert_eq!(prompt.missing, [root.join("new"), target.clone()]);
    assert!(!prompt.declined && !app.converting());
    assert!(!root.join("new").exists());

    // Don't Create asks again; Cancel Job then changes nothing.
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    click(&mut app, &context, "Don't Create");
    assert!(app.create_folder_prompt.as_ref().unwrap().declined);
    click(&mut app, &context, "Cancel Job");
    assert!(app.create_folder_prompt.is_none() && !app.converting());
    assert!(
        app.convert_message
            .as_deref()
            .unwrap()
            .contains("Cancelled")
    );
    assert!(!root.join("new").exists());

    // Asked again, Create Folders and Continue makes the whole path and runs the job.
    app.begin_conversion();
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    click(&mut app, &context, "Don't Create");
    click(&mut app, &context, "Create Folders and Continue");
    assert!(app.create_folder_prompt.is_none());
    let start = std::time::Instant::now();
    while app.converting() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_conversion(ui));
        output.textures_delta.clear();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "conversion timed out"
        );
        std::thread::yield_now();
    }
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(target.join("out").join("plain.jpg").is_file());
    assert!(!app.convert_create_root, "consent holds for that job only");
    let remembered: Vec<_> = app
        .recent_paths
        .entries()
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    assert_eq!(
        remembered,
        [target.display().to_string(), source.display().to_string()]
    );

    // An existing target asks nothing.
    app.convert_message = None;
    app.convert.naming = "{name}_again".into();
    app.begin_conversion();
    assert!(app.create_folder_prompt.is_none() && app.converting());
    while app.converting() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_conversion(ui));
        output.textures_delta.clear();
        std::thread::yield_now();
    }
    fs::remove_dir_all(&root).unwrap();
}
