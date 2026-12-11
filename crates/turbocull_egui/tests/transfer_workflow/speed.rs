//! Copy speed measurement (new_bugs item 8, batch N3). Ignored by default: it writes about
//! 1 GiB of disposable files to the temp folder. Run on demand:
//! `cargo test -p turbocull_egui --test transfer_workflow copy_speed -- --ignored --nocapture`
//! `TURBOCULL_SPEED_FILES` and `TURBOCULL_SPEED_MIB` change the file count and size.

use std::time::{Duration, Instant};

use super::*;

fn env_number(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn rate_line(label: &str, bytes: u64, files: usize, elapsed: Duration) {
    let seconds = elapsed.as_secs_f64().max(1e-9);
    println!(
        "{label:<34} {:>8.2} s {:>9.1} MiB/s {:>7.1} files/s",
        seconds,
        bytes as f64 / (1024.0 * 1024.0) / seconds,
        files as f64 / seconds,
    );
}

fn timed_copy(
    scratch: &Scratch,
    folder: &str,
    keys: &[PhotoRecordKey],
    source: &mut FolderSession,
    cancellation: &CancellationToken,
) -> Duration {
    let target = scratch.0.join(folder);
    fs::create_dir_all(&target).unwrap();
    let mut destination = open(&target, &scratch.locks(), LocalStateAccess::Open);
    let mut options = options(TransferKind::Copy, CollisionPolicy::Stop);
    options.buffer_bytes = 64 * 1024 * 1024;
    let start = Instant::now();
    let report = source
        .transfer_selection_to(
            &mut destination,
            keys,
            &options,
            cancellation,
            |_| {},
            |_| {},
            || {},
        )
        .unwrap();
    let elapsed = start.elapsed();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.transferred.len(), keys.len());
    elapsed
}

#[test]
#[ignore = "writes about 1 GiB to the temp folder; run on demand"]
fn copy_speed_against_a_plain_file_copy() {
    let files = env_number("TURBOCULL_SPEED_FILES", 40);
    let mebibytes = env_number("TURBOCULL_SPEED_MIB", 24);
    let scratch = Scratch::new();
    for index in 0..files {
        let capture = format!("2026:09:29 12:{:02}:{:02}", index / 60, index % 60);
        fs::write(
            scratch.source().join(format!("P{index:04}.ARW")),
            arw_at(&capture, mebibytes * 1024 * 1024),
        )
        .unwrap();
    }
    let bytes: u64 = fs::read_dir(scratch.source())
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    let mut source = open(&scratch.source(), &scratch.locks(), LocalStateAccess::Open);
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let keys = keys(&source);
    assert_eq!(keys.len(), files);
    println!(
        "{files} files of {mebibytes} MiB in {}",
        scratch.0.display()
    );

    let plain = scratch.0.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let start = Instant::now();
    for entry in fs::read_dir(scratch.source()).unwrap() {
        let entry = entry.unwrap();
        if entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "ARW")
        {
            fs::copy(entry.path(), plain.join(entry.file_name())).unwrap();
        }
    }
    rate_line("std::fs::copy", bytes, files, start.elapsed());

    let elapsed = timed_copy(
        &scratch,
        "idle",
        &keys,
        &mut source,
        &CancellationToken::default(),
    );
    rate_line("transfer, default token", bytes, files, elapsed);

    // As the app runs it: a job thread with lowered CPU and I/O priority, reading through the
    // folder's read throttle.
    let token = CancellationToken::with_reads(source.reads());
    let elapsed = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let lowered = turbocull_egui::platform::priority::lower_current_thread();
                println!("lowered priority (cpu, io): {lowered:?}");
                timed_copy(&scratch, "job", &keys, &mut source, &token)
            })
            .join()
            .unwrap()
    });
    rate_line("transfer, as a file job", bytes, files, elapsed);
}

/// Rename speed (2026-11-18 (d)): `TURBOCULL_SPEED_FILES` small ARWs, each with a JPEG
/// companion, renamed in place with `{seq}`.
#[test]
#[ignore = "writes thousands of small files to the temp folder; run on demand"]
fn rename_speed() {
    let files = env_number("TURBOCULL_SPEED_FILES", 2000);
    let scratch = Scratch::new();
    for index in 0..files {
        let capture = format!(
            "2026:09:{:02} {:02}:{:02}:{:02}",
            1 + index / 86_400,
            index / 3600 % 24,
            index / 60 % 60,
            index % 60
        );
        fs::write(
            scratch.source().join(format!("P{index:05}.ARW")),
            arw_at(&capture, 0),
        )
        .unwrap();
        fs::write(scratch.source().join(format!("P{index:05}.JPG")), b"jpeg").unwrap();
    }
    let mut source = open(&scratch.source(), &scratch.locks(), LocalStateAccess::Open);
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let keys = {
        let view = PhotoView::default();
        let mut all = Vec::new();
        let mut page = source
            .reviewable_root_photo_page(&view, PageRequest::First)
            .unwrap();
        loop {
            all.extend(page.photos.iter().map(|photo| PhotoRecordKey {
                metadata_hash: photo.metadata_hash.clone(),
                relative_path: photo.relative_path.clone(),
            }));
            if !page.has_next {
                break all;
            }
            let last = page.last.clone().unwrap();
            page = source
                .reviewable_root_photo_page(&view, PageRequest::After(&last))
                .unwrap();
        }
    };
    assert_eq!(keys.len(), files);
    let template = NameTemplate::parse("R{seq}").unwrap();
    let mut updates = 0_usize;
    let start = Instant::now();
    let report = source
        .rename_selection(
            &keys,
            &template,
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &CancellationToken::default(),
            |_| updates += 1,
        )
        .unwrap();
    let elapsed = start.elapsed();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(report.renamed.len(), files);
    rate_line("rename (photo + companion)", 0, files, elapsed);
    println!("progress updates: {updates}");
}
