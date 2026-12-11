//! The navigation profile run over the owner's private samples.

use super::*;

#[test]
#[ignore = "requires the owner's private Sony ARW samples; run with --release"]
pub(super) fn profile_navigation_on_samples() {
    let _preview_guard = crate::window_tests::tests::PREVIEW_TEST_LOCK
        .lock()
        .unwrap();
    let target = match std::env::var_os("TURBOCULL_PROFILE_ROOT") {
        Some(root) => PathBuf::from(root),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/profile"),
    };
    fs::create_dir_all(&target).unwrap();
    let scratch = target.join(format!(
        "run-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&scratch).unwrap();
    let locks = scratch.join("locks");
    let (folder, provided) = match std::env::var_os("TURBOCULL_PROFILE_FOLDER") {
        Some(folder) => (PathBuf::from(folder), true),
        None => (scratch.join("folder"), false),
    };
    let copies = std::env::var("TURBOCULL_PROFILE_COPIES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    let clone_time = if provided {
        None
    } else {
        fs::create_dir(&folder).unwrap();
        let started = Instant::now();
        let samples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples");
        let (count, method) = clone_samples(&samples, &folder, copies);
        let time = started.elapsed();
        Some((
            count,
            method,
            time,
            // A byte-copied folder leaves the drive writing back for minutes, which slows the
            // reads this profile is about; let that finish before the first scan.
            (method == CopyMethod::Copy).then(|| settle_writes(&folder, SETTLE_LIMIT * 6)),
        ))
    };

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let scan_started = Instant::now();
    let scanned = owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let scan_time = scan_started.elapsed();

    let mut settings = turbocull_core::settings::Settings::default();
    // Experiment knob: the quiet interval that pauses background preview work after input.
    if let Some(quiet) = std::env::var("TURBOCULL_PROFILE_QUIET_MS")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        settings.profiled.analysis_quiet_ms = Some(quiet);
    }
    // Experiment knob: window size in points, so a 4K-class display at 100 % scaling can be
    // measured. Defaults to the 1600 x 1000 every other run used.
    let viewport = [
        std::env::var("TURBOCULL_PROFILE_VIEWPORT_WIDTH")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1600.0_f32),
        std::env::var("TURBOCULL_PROFILE_VIEWPORT_HEIGHT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1000.0_f32),
    ];
    let mut app = DesktopApp::new(settings);
    // Experiment knob: show the histogram overlay for the whole run. The owner decision is to
    // analyse only while it is shown, so an overlay-off run does no analysis work at all.
    if std::env::var("TURBOCULL_PROFILE_HISTOGRAM").is_ok() {
        app.analysis.histogram_on = true;
    }
    let mut harness = Harness {
        context: egui::Context::default(),
        frame: eframe::Frame::_new_kittest(),
        app,
        events: Vec::new(),
        frame_times: Vec::new(),
        last_frame: Instant::now(),
        max_texture_side: adapter_texture_limit().unwrap_or(2048),
        viewport,
    };
    // The first frame reports the texture limit before the folder's first decode.
    harness.frame();
    harness.app.lock_directory = Some(locks.clone());
    harness.app.folder = Some(owner);
    let opened = Instant::now();
    harness.app.refresh_photos(&harness.context);
    let first_image = harness.wait_presented(opened);
    let mut populated = None;
    while opened.elapsed() < SETTLE_LIMIT * 3 {
        let counts = harness.app.nearby.counts();
        if counts.queued == 0 && counts.loading == 0 {
            populated = Some((opened.elapsed(), counts));
            break;
        }
        harness.frames_until(Instant::now() + FRAME);
    }
    let startup_frames = std::mem::take(&mut harness.frame_times);
    let total = harness
        .app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_count(&harness.app.photo_view)
        .unwrap();
    // The current and adjacent grid views fill first (the default loading scope).
    let views_started = Instant::now();
    while !harness.app.grid.views_loaded() && views_started.elapsed() < SETTLE_LIMIT * 3 {
        harness.frames_until(Instant::now() + Duration::from_millis(10));
    }
    let views_fill = (
        harness.app.grid.cache.len(),
        views_started.elapsed(),
        harness.app.grid.view_size(),
    );
    // Then the opt-in whole-folder loading until every photo has a cached thumbnail (or
    // the cache is full).
    let mut settings = harness.app.settings.clone();
    settings.navigation.load_all_thumbnails = true;
    harness.app.apply_settings(settings);
    let warming_started = Instant::now();
    let warmed_before = harness.app.grid.cache.len();
    let capacity = (harness.app.settings.thumbnail_limit as usize).min(total);
    while harness.app.grid.cache.len() < capacity && warming_started.elapsed() < SETTLE_LIMIT * 12 {
        harness.frames_until(Instant::now() + Duration::from_millis(50));
    }
    let warming = (
        harness.app.grid.cache.len() - warmed_before,
        warming_started.elapsed(),
        harness.app.grid.cache.len(),
    );
    harness.frame_times.clear();

    let scenarios: Vec<(&str, Pattern, usize, u32)> = vec![
        ("12/s forward", Pattern::Sustained, 60, 12),
        (
            "reversals 12/s (runs of 3)",
            Pattern::Reversals { run: 3 },
            60,
            12,
        ),
        (
            "random jumps 4/s",
            Pattern::Jumps {
                len: total,
                seed: 7,
            },
            30,
            4,
        ),
    ];
    let mut runs = Vec::new();
    for (label, pattern, count, rate) in &scenarios {
        // Settle between scenarios so background work from the previous one is idle.
        harness.frames_until(Instant::now() + Duration::from_secs(2));
        runs.push((label.to_string(), harness.run(*pattern, *count, *rate)));
    }
    let mut skims = Vec::new();
    for interval in [200, 83, 50] {
        harness.frames_until(Instant::now() + Duration::from_secs(2));
        skims.push(harness.skim(interval, Duration::from_secs(4)));
    }

    // The same navigation while background reads compete for the folder's own device (design
    // Section 2.1), run twice: forward navigation, where a warm sliding window usually presents
    // from cache and the claim is that culling is unaffected, and random jumps, where the
    // visible photo's own read is the read on the device. Both compare with the same script run
    // with the device to itself, so a report cannot read as if the throttle had been exercised.
    harness.frames_until(Instant::now() + Duration::from_secs(2));
    let mut throttle_notes = Vec::new();
    for (label, pattern, count, rate) in [
        ("12/s forward", Pattern::Sustained, 60, 12),
        (
            "random jumps 4/s",
            Pattern::Jumps {
                len: total,
                seed: 7,
            },
            30,
            4,
        ),
    ] {
        let alone = runs
            .iter()
            .find(|(other, _)| other == label)
            .map(|(_, run)| run.clone());
        let (run, stats, reader_bytes) =
            harness.run_against_competing_reads(pattern, count, rate, COMPETING_READERS);
        runs.push((
            format!("{label} against {COMPETING_READERS} background readers"),
            run.clone(),
        ));
        throttle_notes.push(read_throttle_note(
            &stats,
            reader_bytes,
            &run,
            alone.as_ref(),
        ));
    }

    let mut commits = Vec::new();
    for rating in 0..20u8 {
        harness.run(Pattern::Sustained, 1, 12);
        if harness.wait_presented(Instant::now()).is_some() {
            let started = Instant::now();
            assert!(
                harness
                    .app
                    .edit_presented(PhotoDecision::Rating(rating % 6))
            );
            commits.push(started.elapsed());
        }
    }

    // The same forward navigation while a JPEG conversion of the folder runs beside it.
    let out = scratch.join("jpeg");
    fs::create_dir(&out).unwrap();
    harness.frames_until(Instant::now() + Duration::from_secs(2));
    harness.app.convert.root = out.display().to_string();
    harness.app.start_conversion_in(locks.clone());
    assert!(
        harness.app.convert_error.is_none(),
        "{:?}",
        harness.app.convert_error
    );
    let conversion_started = Instant::now();
    let converting = harness.run(Pattern::Sustained, 60, 12);
    let run_time = conversion_started.elapsed();
    runs.push(("12/s forward during conversion".into(), converting));
    let conversion_note = match harness.app.conversions.first() {
        Some(job) => format!(
            "Conversion had finished {} of {} photos when the {:.1} s navigation run ended (then cancelled).",
            job.progress.done,
            job.progress.total,
            run_time.as_secs_f64()
        ),
        _ => format!(
            "Conversion of all {total} photos finished within the {:.1} s navigation run ({}).",
            run_time.as_secs_f64(),
            harness
                .app
                .convert_message
                .as_deref()
                .or(harness.app.convert_error.as_deref())
                .unwrap_or("no message")
        ),
    };
    for job in &harness.app.conversions {
        job.cancellation.cancel();
    }
    let cancelled = Instant::now();
    while harness.app.converting() && cancelled.elapsed() < SETTLE_LIMIT {
        harness.frames_until(Instant::now() + FRAME);
    }

    let mut report = String::new();
    let _ = writeln!(report, "# TurboCull navigation profile\n");
    let _ = writeln!(
        report,
        "- Build: {}; OS: {} {}; {}; peak RSS (whole test process): {} MiB.",
        if cfg!(debug_assertions) {
            "debug (numbers not representative)"
        } else {
            "release"
        },
        std::env::consts::OS,
        std::env::consts::ARCH,
        turbocull_core::jobs::BackgroundPlan::here().describe_parallelism(),
        peak_rss_mib(),
    );
    let _ = writeln!(
        report,
        "- Folder: {}; {total} reviewable photos. Scan: {} inserted in {:.0} ms.",
        match clone_time {
            Some((count, method, time, settled)) => format!(
                "{} {} of the sample ARWs ({} each), made in {:.0} ms{}",
                count,
                method.label(),
                copies,
                time.as_secs_f64() * 1000.0,
                settled.map_or(String::new(), |settled| {
                    match settled {
                        Some(time) => {
                            format!("; write-back settled after {:.0} s", time.as_secs_f64())
                        }
                        None => "; write-back could not be watched".into(),
                    }
                })
            ),
            None => format!("`{}` (provided)", folder.display()),
        },
        scanned.inserted,
        scan_time.as_secs_f64() * 1000.0,
    );
    let _ = writeln!(
        report,
        "- Headless egui frames (no GPU painting) paced at 120 Hz, 1600 x 1000 points, max texture side {} (default adapter), settings: window budget {} MiB, {} neighbours each side, quiet {} ms, rapid above {}/s.",
        harness.max_texture_side,
        harness
            .app
            .settings
            .profiled
            .preview_cache_bytes
            .unwrap_or(crate::DEFAULT_PREVIEW_WINDOW_BYTES)
            / (1024 * 1024),
        harness.app.settings.neighbor_previews,
        harness.app.navigation_quiet().as_millis(),
        harness
            .app
            .settings
            .profiled
            .analysis_rate_hz
            .unwrap_or(turbocull_core::preview_window::DEFAULT_RAPID_NAVIGATION_HZ),
    );
    let _ = writeln!(
        report,
        "- Background worker budget: {}.",
        turbocull_core::jobs::BackgroundPlan::here().describe()
    );
    // The analysis class only works while its overlay is shown (owner decision 2026-10-04), so a
    // run must say whether that class did anything rather than leave the figure ambiguous.
    let _ = writeln!(
        report,
        "- Analysis class: the luma histogram overlay is **{}** for this run, so its lane analysed {} image(s) and skipped {}.",
        if harness.app.analysis.histogram_on {
            "on"
        } else {
            "off"
        },
        harness
            .app
            .analysis_lane
            .as_ref()
            .map_or(0, |lane| lane.decoded()),
        harness
            .app
            .analysis_lane
            .as_ref()
            .map_or(0, |lane| lane.dropped()),
    );
    let _ = writeln!(
        report,
        "- First image: {}; sliding window settled: {}.",
        first_image.map_or("not shown within 10 s".into(), |time| format!(
            "{:.1} ms",
            time.as_secs_f64() * 1000.0
        )),
        populated.map_or("not within 30 s".into(), |(time, counts)| format!(
            "{:.0} ms ({} ready, {} failed, {} over budget, {} MiB)",
            time.as_secs_f64() * 1000.0,
            counts.ready,
            counts.failed,
            counts.over_budget,
            counts.bytes / (1024 * 1024)
        )),
    );
    let _ = writeln!(
        report,
        "- Grid views (current + 1 ahead; {} thumbnails per view from the 1600 x 1000 window, as no monitor is reported headless): {} thumbnails in {:.0} ms.",
        views_fill
            .2
            .map_or("unknown".into(), |tiles| tiles.to_string()),
        views_fill.0,
        views_fill.1.as_secs_f64() * 1000.0,
    );
    let _ = writeln!(
        report,
        "- Opt-in whole-folder thumbnail loading: {} more thumbnails in {:.1} s ({:.1}/s; {} of {total} cached at the end). Scenarios below start with a warm grid.",
        warming.0,
        warming.1.as_secs_f64(),
        warming.0 as f64 / warming.1.as_secs_f64().max(0.001),
        warming.2,
    );
    let _ = writeln!(
        report,
        "\n| Scenario | inputs | shown before next input | overtaken | last input to image ms |\n| :--- | ---: | ---: | ---: | ---: |"
    );
    for (label, run) in &runs {
        let _ = writeln!(
            report,
            "| {label} | {} | {} | {} | {} |",
            run.shown.len() + run.overtaken + usize::from(run.settle.is_some()),
            run.shown.len(),
            run.overtaken,
            run.settle.map_or("timeout".into(), |time| format!(
                "{:.1}",
                time.as_secs_f64() * 1000.0
            )),
        );
    }
    let _ = writeln!(
        report,
        "\n| Paced skim (held key, show every photo) | held s | steps | achieved photos/s | shown before next step |\n| :--- | ---: | ---: | ---: | ---: |"
    );
    for skim in &skims {
        let steps = skim.shown.len() + skim.unshown;
        let _ = writeln!(
            report,
            "| interval {} ms | {:.1} | {steps} | {:.1} | {} |",
            skim.interval_ms,
            skim.held.as_secs_f64(),
            steps as f64 / skim.held.as_secs_f64(),
            skim.shown.len(),
        );
    }
    let _ = writeln!(report, "\n{conversion_note}\n");
    for note in &throttle_notes {
        let _ = writeln!(
            report,
            "- Read throttling on the folder's device: {COMPETING_READERS} background reader(s) streamed whole photos through the same provider and the same read throttle a conversion uses. {note}"
        );
    }
    let _ = writeln!(report, "{LATENCY_TABLE_HEADER}");
    if let Some(summary) = LatencySummary::of(&startup_frames) {
        let _ = writeln!(report, "{}", summary.markdown_row("startup: UI frame"));
    }
    for (label, run) in &runs {
        summary_rows(&mut report, label, run);
    }
    for skim in &skims {
        let label = format!("skim {} ms", skim.interval_ms);
        if let Some(summary) = LatencySummary::of(&skim.shown) {
            let _ = writeln!(
                report,
                "{}",
                summary.markdown_row(&format!("{label}: step to image"))
            );
        }
        if let Some(summary) = LatencySummary::of(&skim.frames) {
            let _ = writeln!(
                report,
                "{}",
                summary.markdown_row(&format!("{label}: UI frame"))
            );
        }
    }
    if let Some(summary) = LatencySummary::of(&commits) {
        let _ = writeln!(
            report,
            "{}",
            summary.markdown_row("rating commit (FULL durability)")
        );
    }
    println!("{report}");
    fs::write(target.join("navigation.md"), &report).unwrap();

    harness.app.clear_viewer();
    let stopping = Instant::now();
    while harness
        .app
        .stopping_workers
        .iter()
        .any(|worker| !worker.is_stopped())
        && stopping.elapsed() < SETTLE_LIMIT
    {
        std::thread::yield_now();
    }
    drop(harness);
    fs::remove_dir_all(scratch).unwrap();
}
