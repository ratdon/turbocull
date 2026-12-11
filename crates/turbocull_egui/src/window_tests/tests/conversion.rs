//! JPEG conversion beside culling, other source folders, numeric entries and timezones.

use super::*;

#[test]
fn conversion_workers_use_the_idle_cores_or_the_set_value() {
    let mut app = DesktopApp::new(Default::default());
    let plan = turbocull_core::jobs::BackgroundPlan::here();
    // Every idle core, at least one (design ARC-14).
    let idle = plan.budget().clamp(1, MAX_CONVERSION_WORKERS);
    assert_eq!(app.conversion_workers(), idle);
    // The setting is an override, still bounded by the class cap.
    app.settings.profiled.worker_count = Some(2);
    assert_eq!(app.conversion_workers(), 2);
    app.settings.profiled.worker_count = Some(64);
    assert_eq!(app.conversion_workers(), MAX_CONVERSION_WORKERS);
    app.settings.profiled.worker_count = None;
    assert_eq!(app.conversion_workers(), idle);
}

#[test]
fn invalid_numeric_entries_block_conversion_and_file_jobs() {
    let mut app = DesktopApp::new(Default::default());
    app.convert_invalid = vec!["JPEG quality (accepted 1-100)".into()];
    app.start_conversion_in(std::env::temp_dir());
    assert!(
        app.convert_error
            .as_deref()
            .is_some_and(|error| error.contains("JPEG quality")),
        "{:?}",
        app.convert_error
    );
    assert!(!app.converting());
    assert!(!app.refuse_invalid_entries());
    app.file_job_invalid = vec!["Sequence start (accepted 0-999999999)".into()];
    assert!(app.refuse_invalid_entries());
    assert!(
        app.job_error
            .as_deref()
            .is_some_and(|error| error.contains("Sequence start"))
    );
}

#[test]
fn folder_open_offers_conversion_only_for_raw_folders_and_when_the_setting_is_on() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-offer-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("A.jpg"), b"jpeg").unwrap();
    fs::write(folder.join("B.HIF"), b"heif").unwrap();
    let context = eframe::egui::Context::default();
    let opened = |offer: bool| {
        let mut app = DesktopApp::new(Default::default());
        app.settings.offer_conversion_on_open = offer;
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut session = FolderSession::open_in(&folder, &locks).unwrap();
        session
            .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
            .unwrap();
        sender.send(Ok(session)).unwrap();
        app.pending_folder = Some(receiver);
        let mut output = context.run_ui(Default::default(), |ui| app.check_folder_open(ui));
        output.textures_delta.clear();
        let offered = app.convert_dialog;
        let start = std::time::Instant::now();
        while app.pending_scan.is_some() {
            let mut output = context.run_ui(Default::default(), |ui| app.check_scan(ui));
            output.textures_delta.clear();
            assert!(start.elapsed() < Duration::from_secs(10), "scan timed out");
            std::thread::yield_now();
        }
        // The toolbar and Tools menu still open the dialog for any folder.
        app.run_command(crate::commands::Command::ConvertFolder, &context);
        assert!(app.convert_dialog);
        // Workers of this app still hold the folder lock until they stop.
        super::paths::stop_app(app);
        offered
    };
    assert!(
        !opened(true),
        "a folder without RAW files is not offered conversion"
    );
    fs::write(folder.join("C.ARW"), b"raw").unwrap();
    assert!(
        opened(true),
        "a folder with a RAW file is offered conversion"
    );
    assert!(!opened(false), "the setting turns the offer off");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn folder_open_prompts_conversion_that_runs_beside_culling_and_close_waits() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-convert-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let out = root.join("out");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&out).unwrap();
    let pixels = vec![150_u8; 16 * 8 * 3];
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
    let originals = [
        sony_arw_preview_at(b"2026:09:28 12:00:00\0", &jpeg),
        sony_arw_preview_at(b"2026:09:29 12:00:00\0", &jpeg),
    ];
    fs::write(folder.join("A.ARW"), &originals[0]).unwrap();
    fs::write(folder.join("B.ARW"), &originals[1]).unwrap();
    fs::write(folder.join("C.jpg"), &jpeg).unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    assert!(!app.settings.offer_conversion_on_open, "off by default");
    app.settings.offer_conversion_on_open = true;
    app.convert.root = out.display().to_string();
    app.convert.naming = "{seq:3}".into();
    app.convert.size_pixels = 64;
    let retained = app.convert.clone();
    let (sender, receiver) = mpsc::sync_channel(1);
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    sender.send(Ok(session)).unwrap();
    app.pending_folder = Some(receiver);
    let mut output = context.run_ui(Default::default(), |ui| app.check_folder_open(ui));
    output.textures_delta.clear();
    assert!(app.convert_dialog, "every folder open offers conversion");
    assert_eq!(app.convert, retained);
    let start = std::time::Instant::now();
    while app.pending_scan.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_scan(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "scan timed out");
        std::thread::yield_now();
    }
    assert_eq!(
        app.conversion_example().unwrap().as_deref(),
        Some("A.ARW -> 2026-09-28/001.jpg")
    );
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = context.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame);
    });
    output.textures_delta.clear();
    assert!(app.convert_dialog && !app.converting());
    app.convert.leaf = "{bad}".into();
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.as_deref().unwrap().contains("{bad}"));
    assert!(!app.converting());
    app.convert.leaf = "{date}".into();

    let first = app.photo_page[0].clone();
    app.selection.insert(record_key(&first));
    app.apply_view(PhotoView {
        filter: turbocull_core::review::PhotoFilter {
            tag: TagFilter::Tagged,
            ..Default::default()
        },
        ..Default::default()
    });
    assert!(app.photo_page.is_empty() && app.selection.is_empty());
    app.selection.insert(record_key(&first));
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(!app.convert_dialog);
    assert!(app.converting() && app.folder.is_some());
    // B3c: Rename and Move queue behind the conversion of the open folder.
    app.begin_rename();
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(app.job_queued.is_some() && app.pending_job.is_none());
    app.drop_queued_job("you cancelled it.");
    let copies = root.join("copies");
    app.destination_path = copies.display().to_string();
    app.folder_write_enabled = true;
    app.transfer_kind = TransferKind::Move;
    app.create_folder_prompt = None;
    app.start_transfer_in(copies.clone(), true, locks.clone());
    assert!(app.job_queued.is_some() && app.pending_job.is_none());
    app.drop_queued_job("you cancelled it.");
    assert!(!copies.exists());
    app.transfer_kind = TransferKind::Copy;
    app.job_error = None;
    app.begin_transfer();
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert_eq!(
        app.create_folder_prompt
            .as_ref()
            .map(|prompt| prompt.target.as_path()),
        Some(copies.as_path())
    );
    app.create_folder_prompt = None;
    app.start_transfer_in(copies.clone(), true, locks.clone());
    assert!(app.pending_job.is_some() && app.converting());
    assert!(app.job_busy.is_empty(), "a copy marks nothing busy");
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "copy timed out");
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert_eq!(fs::read(copies.join("A.ARW")).unwrap(), originals[0]);
    app.selection.insert(record_key(&first));
    assert!(
        app.request_close(CloseTarget::Folder),
        "a conversion never blocks a folder close"
    );
    assert!(
        !app.request_close(CloseTarget::App),
        "it still blocks quitting"
    );
    app.resolve_close(false, false);
    assert!(app.close_request.is_none() && app.close_after_jobs.is_none());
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
    assert!(
        app.convert_message
            .as_deref()
            .unwrap()
            .contains("Converted 2 photo(s)")
    );
    // new_bugs.txt item 3: time and speed of the finished conversion; it counts no bytes.
    let message = app.convert_message.as_deref().unwrap();
    assert!(
        message.contains(" Took ") && message.contains(" photos/s)."),
        "{message}"
    );
    assert!(app.conversions.is_empty());
    for (leaf, name) in [("2026-09-28", "001.jpg"), ("2026-09-29", "002.jpg")] {
        let header = turbojpeg::read_header(&fs::read(out.join(leaf).join(name)).unwrap()).unwrap();
        assert_eq!((header.width, header.height), (16, 8));
    }

    // Ask (the default): taken names stop the job before any output and wait for one
    // job-wide choice; the choice applies to the next start only.
    assert_eq!(app.convert.policy, CollisionPolicy::Ask);
    app.start_conversion_in(locks.clone());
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
    assert_eq!(app.convert_collisions.as_ref().map(Vec::len), Some(2));
    app.convert_collisions = None;
    app.convert_run_policy = Some(CollisionPolicy::Skip);
    app.start_conversion_in(locks.clone());
    assert!(app.convert_run_policy.is_none(), "used for one start only");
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
    assert!(
        app.convert_message
            .as_deref()
            .unwrap()
            .contains("Skipped (name already present)"),
        "{:?}",
        app.convert_message
    );

    let selected_out = root.join("selected");
    fs::create_dir(&selected_out).unwrap();
    let prior = app.convert.clone();
    app.run_command(crate::commands::Command::ConvertFolder, &context);
    assert!(app.convert_dialog);
    assert!(!app.convert_selection_only);
    app.convert_selection_only = true;
    app.convert.root = selected_out.display().to_string();
    app.convert.leaf = "exports".into();
    app.convert.naming = "{original}".into();
    app.apply_view(PhotoView::default());
    let selected = app
        .photo_page
        .iter()
        .find(|p| p.relative_path == "C.jpg")
        .unwrap();
    app.selection.clear();
    app.selection.insert(record_key(selected));
    let finish = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app.converting() {
            let _ = context.run_ui(Default::default(), |ui| app.check_conversion(ui));
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "conversion timed out"
            );
            std::thread::yield_now();
        }
    };
    app.start_conversion_in(locks.clone());
    finish(&mut app);
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    let selected_leaf = selected_out.join("exports");
    assert!(selected_leaf.join("C.jpg").is_file());
    assert_eq!(fs::read_dir(&selected_leaf).unwrap().count(), 1);
    app.start_conversion_in(locks.clone());
    finish(&mut app);
    assert_eq!(app.convert_collisions.take().unwrap().len(), 1);
    app.selection.clear();
    app.selection.insert(record_key(&first));
    app.retry_conversion(CollisionPolicy::KeepBoth);
    finish(&mut app);
    assert!(selected_leaf.join("C-1.jpg").is_file());
    assert!(!selected_leaf.join("A.jpg").exists());
    app.convert_selection_only = false;
    app.convert = prior;

    app.convert.policy = CollisionPolicy::KeepBoth;
    app.start_conversion_in(locks.clone());
    assert!(app.converting());
    assert!(!app.request_close(CloseTarget::App));
    app.resolve_close(true, true);
    assert_eq!(app.close_after_jobs, Some(CloseTarget::App));
    let start = std::time::Instant::now();
    // A final sync on close holds the session on its own thread until it finishes.
    while app.folder.is_some() || app.pending_sync.is_some() || app.close_after_sync.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
        });
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "close timed out");
        std::thread::yield_now();
    }
    assert!(!app.converting() && app.close_after_jobs.is_none());
    assert_eq!(app.convert.policy, CollisionPolicy::KeepBoth);
    let mut pending = vec![out.clone()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            assert!(
                !path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".turbocull-export-"),
                "{path:?}"
            );
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    assert_eq!(fs::read(folder.join("A.ARW")).unwrap(), originals[0]);
    assert_eq!(fs::read(folder.join("B.ARW")).unwrap(), originals[1]);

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
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn conversion_from_another_source_folder_keeps_this_folder_free_to_change() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-source-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let (folder, source, out, locks) = (
        root.join("photos"),
        root.join("jpegs"),
        root.join("out"),
        root.join("locks"),
    );
    for path in [&folder, &source, &out] {
        fs::create_dir_all(path).unwrap();
    }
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
    fs::write(source.join("holiday.jpg"), &jpeg).unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    app.folder = Some(session);
    app.convert.root = out.display().to_string();
    app.convert.leaf = "keepsake".into();
    app.convert.source = "relative/path".into();
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.as_deref().unwrap().contains("full path"));
    assert!(!app.converting());

    app.convert.source = folder.display().to_string();
    assert_eq!(app.conversion_source(), Ok(None), "the open folder");
    app.convert.source = source.display().to_string();
    app.convert_selection_only = true; // Ignored for a separate source folder.
    assert_eq!(app.conversion_source(), Ok(Some(source.clone())));
    assert_eq!(app.conversion_example(), Ok(None));
    app.start_conversion_in(locks.clone());
    assert!(app.convert_error.is_none(), "{:?}", app.convert_error);
    assert!(app.converting() && !app.converting_open_folder());
    assert!(app.job_error.is_none());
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
    let message = app.convert_message.clone().unwrap();
    assert!(message.contains("Converted 1 photo(s)"), "{message}");
    assert!(message.contains("Assumed sRGB"), "{message}");
    assert!(message.contains("copied unchanged"), "{message}");
    assert_eq!(fs::read(out.join("keepsake/holiday.jpg")).unwrap(), jpeg);
    assert_eq!(fs::read(source.join("holiday.jpg")).unwrap(), jpeg);
    assert_eq!(fs::read_dir(&source).unwrap().count(), 1);
    drop(FolderSession::open_in(&source, &locks).unwrap());

    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn convert_timezone_is_off_until_asked_for_and_a_zone_reaches_the_template() {
    let mut form = TimezoneForm::default();
    assert!(!form.enabled, "Convert timezone is off by default");
    assert!(form.avoid_repeats, "the repeat guard stays on by default");
    let date = || NameTemplate::parse("{date}").unwrap();
    // Off means the fields are not read at all, so a half-typed zone cannot block a run.
    form.from = "not a zone".into();
    form.to = "also not a zone".into();
    assert!(form.apply(date()).is_ok());
    form.enabled = true;
    assert!(form.apply(date()).is_err());
    form.from = " Europe/Berlin ".into();
    form.to = "UTC".into();
    assert!(form.apply(date()).is_ok());
    // The one sentence every dialog offers the option with names both kinds of value.
    assert!(NAME_TIMEZONE_HINT.contains("+HH:MM") && NAME_TIMEZONE_HINT.contains("Europe/Berlin"));
    assert!(TIME_ZONE_DATABASE.len() >= 4, "{TIME_ZONE_DATABASE}");
    assert_eq!(search_time_zones("berlin"), ["Europe/Berlin"]);
}

#[test]
fn convert_timezone_names_a_folder_in_a_named_zone_and_refuses_an_impossible_hour() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-zone-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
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
    // 2026-11-01 01:30 happens twice in New York, so nothing can name it without being
    // told which of the two hours is meant.
    fs::write(
        folder.join("A.ARW"),
        sony_arw_preview_at(b"2026:11:01 01:30:00\0", &jpeg),
    )
    .unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.convert.naming = "{date}_{time}".into();
    let (sender, receiver) = mpsc::sync_channel(1);
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    sender.send(Ok(session)).unwrap();
    app.pending_folder = Some(receiver);
    let mut output = context.run_ui(Default::default(), |ui| app.check_folder_open(ui));
    output.textures_delta.clear();
    let start = std::time::Instant::now();
    while app.pending_scan.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_scan(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "scan timed out");
        std::thread::yield_now();
    }
    // Off by default, so the photo's clock reading is the name until it is asked for.
    let unconverted = app.conversion_example().unwrap().unwrap();
    assert!(unconverted.contains("2026-11-01_013000"), "{unconverted}");
    app.convert.timezone.enabled = true;
    app.convert.timezone.to = "UTC".into();
    app.convert.timezone.from = "Asia/Tokyo".into();
    // A named zone reads the offset in force at this photo's own instant.
    let example = app.conversion_example().unwrap().unwrap();
    assert!(example.contains("2026-10-31_163000"), "{example}");
    // The same clock reading in New York is refused, with both hours named.
    app.convert.timezone.from = "America/New_York".into();
    let refusal = app.conversion_example().unwrap_err();
    assert!(refusal.contains("2026:11:01 01:30:00"), "{refusal}");
    assert!(refusal.contains("America/New_York"), "{refusal}");
    assert!(
        refusal.contains("-04:00") && refusal.contains("-05:00"),
        "{refusal}"
    );
    // An explicit offset is exactly what the refusal asks for, and then it is a name.
    app.convert.timezone.from = "-04:00".into();
    let example = app.conversion_example().unwrap().unwrap();
    assert!(example.contains("2026-11-01_053000"), "{example}");
    // A name the bundled database does not have is refused before anything is planned.
    app.convert.timezone.from = "Mars/Olympus_Mons".into();
    assert!(
        app.conversion_example()
            .unwrap_err()
            .contains("Mars/Olympus_Mons")
    );
    // Switching it off again leaves the original clock reading alone.
    app.convert.timezone.enabled = false;
    let example = app.conversion_example().unwrap().unwrap();
    assert!(example.contains("2026-11-01_013000"), "{example}");
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn convert_timezone_is_offered_the_displayed_photos_own_recorded_offset() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-offset-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let pixels = vec![120_u8; 48 * 24 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 48,
            pitch: 48 * 3,
            height: 24,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let tiff = synthetic_header_with_offset_at(b"2026:07:15 12:00:00\0", b"+09:30\0");
    let jpeg = jpeg_with_exif(jpeg, &tiff);
    fs::write(folder.join("B.jpg"), &jpeg).unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.folder = Some(owner);
    app.refresh_photos(&context);
    assert_eq!(app.photo_page.len(), 1);
    assert_eq!(
        app.displayed_capture_offset(),
        None,
        "nothing displayed yet"
    );
    let start = std::time::Instant::now();
    while app.presented_photo.is_none() {
        app.check_previews(&context);
        assert!(app.image_error.is_none(), "{:?}", app.image_error);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "preview timed out"
        );
        std::thread::yield_now();
    }
    // The displayed photo's own EXIF offset is the only evidence the source zone may be
    // prefilled from, and it reaches the window through the stored capture evidence.
    assert_eq!(app.displayed_capture_offset().as_deref(), Some("+09:30"));
    let mut form = TimezoneForm::default();
    form.prefill_from(app.displayed_capture_offset().as_deref());
    assert_eq!(form.from, "+09:30");
    // Nothing to offer, or an offset that is not one, leaves the user's choice alone.
    for refused in [
        None,
        Some(""),
        Some("Europe/Berlin"),
        Some("UTC"),
        Some("+9:30"),
    ] {
        form.from = "Asia/Tokyo".into();
        form.prefill_from(refused);
        assert_eq!(form.from, "Asia/Tokyo", "{refused:?}");
    }
    let mut worker = app.photo_worker.take().unwrap();
    worker.stop();
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
