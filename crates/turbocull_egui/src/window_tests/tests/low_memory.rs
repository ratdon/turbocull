//! Low memory (design PRV-126): below the reserve the thumbnail cache falls to its floor, the
//! sliding window keeps only the current photo, and the message shows once per folder.

use std::path::Path;

use super::folder_switch::{folders, session, wait_until};
use super::paths::{debug_context, frame_with, stop_app, widgets};
use super::*;
use crate::app::low_memory::LOW_MEMORY_MESSAGE;
use turbocull_core::thumbnails::MIN_THUMBNAIL_BUDGET_BYTES;

fn open(app: &mut DesktopApp, context: &eframe::egui::Context, folder: &Path, locks: &Path) {
    let mut owner = session(folder, locks);
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.folder = Some(owner);
    app.refresh_photos(context);
}

#[test]
fn an_unavailable_memory_probe_is_reported_and_resolved() {
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(None);
    app.check_low_memory();
    app.check_low_memory();
    assert_eq!(app.problems.unresolved(), 1);
    let (_, problem) = app.problems.entries().next().unwrap();
    assert_eq!(problem.kind, ProblemKind::MemoryProbeFailed);
    assert_eq!(problem.count, 1);

    app.grid.set_available_memory(Some(1_000_000_000));
    app.check_low_memory();
    assert_eq!(app.problems.unresolved(), 0);
    app.grid.set_available_memory(None);
    app.check_low_memory();
    assert_eq!(app.problems.unresolved(), 1);
    assert_eq!(app.problems.entries().next().unwrap().1.count, 2);
}

#[test]
fn a_worker_probe_failure_requests_a_fresh_memory_read() {
    let mut app = DesktopApp::new(Default::default());
    app.grid.set_available_memory(Some(u64::MAX / 2));
    app.check_memory_probe(true);
    assert_eq!(app.problems.unresolved(), 1);
    assert!(app.grid.memory_probe_due());

    app.grid.set_available_memory(Some(u64::MAX / 2));
    app.check_memory_probe(false);
    assert_eq!(app.problems.unresolved(), 0);
}

#[test]
fn low_memory_shrinks_the_caches_and_shows_the_message_once_per_folder() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (root, first, second, locks) = folders("low-memory");
    let context = debug_context();
    let settings = turbocull_core::settings::Settings {
        neighbor_previews: 2,
        ..Default::default()
    };
    let ceiling = settings.thumbnail_memory_bytes;
    let mut app = DesktopApp::new(settings);
    app.lock_directory = Some(locks.clone());
    app.grid.set_available_memory(Some(u64::MAX / 2));
    open(&mut app, &context, &first, &locks);
    wait_until(&mut app, &context, "both previews", |app| {
        app.nearby.counts().ready == 2
    });
    assert!(widgets(&context, LOW_MEMORY_MESSAGE).is_empty());
    assert_eq!(app.grid.cache.byte_limit(), ceiling);

    // Free memory falls below the reserve: caches shrink, the message shows, nothing fails.
    app.grid.set_available_memory(Some(0));
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(app.low_memory_message.as_deref(), Some(LOW_MEMORY_MESSAGE));
    // The message row is laid out from the next frame on.
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(widgets(&context, LOW_MEMORY_MESSAGE).len(), 1);
    assert_eq!(
        app.grid.cache.byte_limit(),
        MIN_THUMBNAIL_BUDGET_BYTES.min(ceiling)
    );
    let counts = app.nearby.counts();
    assert_eq!(
        (counts.ready, counts.queued + counts.loading),
        (1, 0),
        "only the current photo"
    );
    assert!(app.presented_photo.is_some() && app.image_error.is_none());

    // Memory recovers: the message goes and the neighbour loads again.
    app.grid.set_available_memory(Some(u64::MAX / 2));
    wait_until(&mut app, &context, "neighbour again", |app| {
        app.nearby.counts().ready == 2
    });
    assert!(widgets(&context, LOW_MEMORY_MESSAGE).is_empty());
    assert_eq!(app.grid.cache.byte_limit(), ceiling);

    // Low again in the same folder: the caches shrink, but the message is not shown twice.
    app.grid.set_available_memory(Some(0));
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert!(widgets(&context, LOW_MEMORY_MESSAGE).is_empty());
    assert_eq!(app.nearby.counts().ready, 1);

    // Another folder shows it once more.
    app.close_folder(false);
    wait_until(&mut app, &context, "close", |app| !app.closing());
    open(&mut app, &context, &second, &locks);
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(widgets(&context, LOW_MEMORY_MESSAGE).len(), 1);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
