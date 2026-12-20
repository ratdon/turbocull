//! TASK_140: conversion state is a list of jobs (design EXP-48). TASK_141: concurrent
//! conversions and overlap refusal (EXP-48, EXP-49). TASK_142: one shared pool (EXP-50).

use super::paths::{click_at, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use std::path::Path;

#[test]
fn each_conversion_job_keeps_its_own_progress_cancel_and_end() {
    let root = scratch("window-conversion-jobs");
    let (first, second) = (root.join("first"), root.join("second"));
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let (first_sender, first_receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    let (second_sender, second_receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    let first_token = CancellationToken::default();
    let second_token = CancellationToken::default();
    let first_id = app.add_conversion(first_receiver, first.clone(), &first, first_token.clone());
    let second_id = app.add_conversion(
        second_receiver,
        second.clone(),
        &second,
        second_token.clone(),
    );
    assert_ne!(first_id, second_id);
    assert!(app.conversion_reads(&first) && app.conversion_reads(&second));
    assert!(!app.conversion_reads(&root));

    // Progress reaches only the job that sent it.
    let progress = ExportProgress {
        done: 1,
        total: 3,
        ..Default::default()
    };
    second_sender
        .send(ConvertEvent::Progress(progress))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(app.conversions[0].progress, ExportProgress::default());
    assert_eq!(app.conversions[1].progress, progress);

    // The job strip shows one Cancel per job; each cancels only its own job. The strip
    // settles its height over a few frames.
    let mut cancels = Vec::new();
    for _ in 0..10 {
        frame_with(&mut app, &context, Vec::new());
        cancels = widgets(&context, "Cancel");
        if cancels.iter().all(|rect| rect.max.y <= 900.0) {
            break;
        }
    }
    assert_eq!(cancels.len(), 2, "{cancels:?}");
    let mut pauses = widgets(&context, "Pause");
    assert_eq!(pauses.len(), 2);
    pauses.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    click_at(&mut app, &context, pauses[1].center());
    assert!(second_token.is_paused() && !first_token.is_paused());
    frame_with(&mut app, &context, Vec::new());
    super::paths::click(&mut app, &context, "Resume");
    assert!(!second_token.is_paused());
    cancels.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    click_at(&mut app, &context, cancels[1].center());
    assert!(second_token.is_cancelled() && !first_token.is_cancelled());

    // The end of one job removes only that job; the other still reads its folder.
    first_sender
        .send(ConvertEvent::Finished(Box::new(
            Ok(ExportReport::default()),
        )))
        .unwrap();
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(app.conversions.len(), 1);
    assert_eq!(app.conversions[0].id, second_id);
    assert!(app.convert_message.is_some());
    assert!(!app.conversion_reads(&first) && app.conversion_reads(&second));
    assert!(!app.request_close(CloseTarget::App), "quitting still asks");
    app.resolve_close(false, false);

    drop(second_sender);
    frame_with(&mut app, &context, Vec::new());
    assert!(!app.converting());
    assert!(app.convert_error.is_some());
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

/// A tiny JPEG named `holiday.jpg` in `folder`.
fn write_jpeg(folder: &Path) {
    let pixels = vec![90_u8; 16 * 8 * 3];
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
    fs::write(folder.join("holiday.jpg"), jpeg).unwrap();
}

/// TASK_141: a second conversion of another folder starts beside a running one; the same
/// source or an overlapping target folder is refused and names the running job (EXP-48,
/// EXP-49).
#[test]
fn a_second_conversion_starts_unless_source_or_target_overlaps() {
    let root = scratch("window-conversion-overlap");
    let (first, second, out, locks) = (
        root.join("first"),
        root.join("second"),
        root.join("out"),
        root.join("locks"),
    );
    for path in [&first, &second, &out] {
        fs::create_dir_all(path).unwrap();
    }
    write_jpeg(&second);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let (_running_sender, running_receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    // The running job's target does not exist yet; it is still compared resolved.
    app.add_conversion(
        running_receiver,
        first.canonicalize().unwrap(),
        &out.join("a"),
        CancellationToken::default(),
    );
    let refused = |app: &mut DesktopApp, source: &Path, target: PathBuf, why: &str| {
        app.convert.source = source.display().to_string();
        app.convert.root = target.display().to_string();
        app.start_conversion_in(locks.clone());
        let error = app.convert_error.take().unwrap_or_default();
        assert!(error.contains(why) && error.contains("first"), "{error}");
        assert_eq!(app.conversions.len(), 1);
    };
    refused(&mut app, &first, out.join("b"), "already reads this source");
    refused(&mut app, &second, out.join("a"), "writes to");
    refused(&mut app, &second, out.clone(), "writes to");
    refused(&mut app, &second, out.join("a").join("day"), "writes to");

    app.convert.source = second.display().to_string();
    app.convert.root = out.join("b").display().to_string();
    app.convert_create_root = true;
    app.convert.leaf = "keepsake".into();
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert_eq!(app.conversions.len(), 2);
    assert_eq!(
        app.conversions[1].window,
        crate::app::conversion_window::StatusWindow::Shown,
        "a conversion of another folder opens its status window (TASK_143)"
    );
    let start = std::time::Instant::now();
    while app.conversions.len() == 2 {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "conversion timed out"
        );
        std::thread::yield_now();
    }
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(out.join("b/keepsake/holiday.jpg").is_file());
    assert!(app.conversion_reads(&first), "the first job still runs");
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

/// TASK_142: two running conversions draw from one shared worker pool (design EXP-50). With
/// its only slot held, neither job converts a photo; once released, both finish.
#[test]
fn all_conversions_share_one_worker_pool() {
    let root = scratch("window-conversion-pool");
    let (first, second, out, locks) = (
        root.join("first"),
        root.join("second"),
        root.join("out"),
        root.join("locks"),
    );
    for folder in [&first, &second] {
        fs::create_dir_all(folder).unwrap();
        write_jpeg(folder);
    }
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let pool = std::sync::Arc::new(turbocull_core::jobs::SlotPool::new(1));
    app.conversion_slots = pool.clone();
    app.settings.profiled.worker_count = Some(1);
    let held = pool.acquire(&|| false).unwrap();
    for (source, target) in [(&first, out.join("a")), (&second, out.join("b"))] {
        app.convert.source = source.display().to_string();
        app.convert.root = target.display().to_string();
        app.convert_create_root = true;
        app.convert.leaf = "keepsake".into();
        app.start_conversion_in(locks.clone());
        assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    }
    assert_eq!(app.conversions.len(), 2);

    // Both jobs plan their photo, then wait for the held slot.
    let start = std::time::Instant::now();
    while !app.conversions.iter().all(|job| job.progress.total == 1) {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "planning timed out"
        );
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(200));
    frame_with(&mut app, &context, Vec::new());
    assert_eq!(app.conversions.len(), 2);
    assert!(app.conversions.iter().all(|job| job.progress.done == 0));
    assert_eq!(pool.in_use(), 1);

    drop(held);
    let start = std::time::Instant::now();
    while !app.conversions.is_empty() {
        frame_with(&mut app, &context, Vec::new());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "conversion timed out"
        );
        std::thread::yield_now();
    }
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(out.join("a/keepsake/holiday.jpg").is_file());
    assert!(out.join("b/keepsake/holiday.jpg").is_file());
    assert_eq!(pool.in_use(), 0);
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}

/// TASK_143: a conversion of another folder has a status-only window (design EXP-51,
/// PLF-02). Closing it does not cancel the job, the job strip reopens it, quitting still
/// asks (EXP-52), and it shows the final report. The open folder's conversion has none.
#[test]
fn a_conversion_of_another_folder_has_a_status_window_that_closes_without_cancelling() {
    use crate::app::conversion_window::StatusWindow;
    let root = scratch("window-conversion-status");
    let (other, open) = (root.join("other"), root.join("open"));
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let (sender, receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    let token = CancellationToken::default();
    let id = app.add_conversion(receiver, other.clone(), &root.join("out"), token.clone());
    app.give_status_window(id);
    let (_open_sender, open_receiver) = mpsc::sync_channel::<ConvertEvent>(4);
    let open_token = CancellationToken::default();
    app.add_conversion(open_receiver, open, &root.join("b"), open_token.clone());
    let settle = |app: &mut DesktopApp| {
        for _ in 0..6 {
            frame_with(app, &context, Vec::new());
        }
    };
    settle(&mut app);
    // One Cancel per strip row, one in the window; no Show while the window is open.
    assert_eq!(widgets(&context, "Cancel").len(), 3);
    assert!(widgets(&context, "Show").is_empty());

    // Close keeps the job running; quitting still asks.
    let close = widgets(&context, "Close");
    assert_eq!(close.len(), 1, "{close:?}");
    click_at(&mut app, &context, close[0].center());
    assert_eq!(app.conversions[0].window, StatusWindow::Hidden);
    assert!(!token.is_cancelled());
    assert!(!app.request_close(CloseTarget::App), "quitting still asks");
    app.resolve_close(false, false);
    settle(&mut app);
    assert_eq!(widgets(&context, "Cancel").len(), 2);

    // Show in the job strip opens it again; its Cancel stops only this job.
    let show = widgets(&context, "Show");
    assert_eq!(show.len(), 1, "only the other folder's job has a window");
    click_at(&mut app, &context, show[0].center());
    assert_eq!(app.conversions[0].window, StatusWindow::Shown);
    settle(&mut app);
    let mut cancels = widgets(&context, "Cancel");
    assert_eq!(cancels.len(), 3);
    cancels.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    click_at(&mut app, &context, cancels[0].center());
    assert!(token.is_cancelled() && !open_token.is_cancelled());

    // The end leaves the final report in the window until it is closed.
    sender
        .send(ConvertEvent::Finished(Box::new(
            Ok(ExportReport::default()),
        )))
        .unwrap();
    settle(&mut app);
    assert_eq!(app.conversions.len(), 1);
    assert_eq!(app.conversion_reports.len(), 1);
    assert_eq!(app.conversion_reports[0].message, app.convert_message);
    let close = widgets(&context, "Close");
    assert_eq!(close.len(), 1, "{close:?}");
    click_at(&mut app, &context, close[0].center());
    assert!(app.conversion_reports.is_empty());
    stop_app(app);
    fs::remove_dir_all(root).unwrap();
}
