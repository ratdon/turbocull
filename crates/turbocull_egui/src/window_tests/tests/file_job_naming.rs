//! Copy, move and rename from the window: JPEG primaries with sidecars, leaf-folder templates
//! and timezone conversion with custom templates.

use super::*;

/// The window renames a standalone JPEG primary and its own sidecar in place, with no
/// format filter on the selection and no copy or move. `R.JPG` is an ARW's companion, so
/// it is not a selectable photo at all.
#[test]
fn a_jpeg_primary_and_its_sidecar_are_renamed_from_the_window() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-jpeg-rename-{}-{}-{}",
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
    let pixels = vec![180_u8; 40 * 20 * 3];
    let plain = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width: 40,
            pitch: 40 * 3,
            height: 20,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap();
    let camera_jpeg = |time: &[u8; 20]| {
        let tiff = synthetic_arw_header_at(time);
        jpeg_with_exif(plain.clone(), &tiff)
    };
    let primary = camera_jpeg(b"2026:09:30 09:00:00\0");
    fs::write(folder.join("P.JPG"), &primary).unwrap();
    let sidecar = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";
    fs::write(folder.join("P.xmp"), sidecar).unwrap();
    fs::write(
        folder.join("R.ARW"),
        synthetic_arw_header_at(b"2026:09:30 09:00:01\0"),
    )
    .unwrap();
    let companion = camera_jpeg(b"2026:09:30 09:00:01\0");
    fs::write(folder.join("R.JPG"), &companion).unwrap();

    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let listed: Vec<String> = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| photo.relative_path)
        .collect();
    assert_eq!(listed, ["P.JPG", "R.ARW"]);
    let photo = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "P.JPG")
        .unwrap();
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec!["P.JPG".into()]).unwrap(),
            PhotoDecision::Rating(4),
        )
        .unwrap();

    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    app.selection.insert(record_key(&photo));
    app.folder_write_enabled = true;
    app.name_template = "trip_{seq:3}".into();
    app.sequence_start = 3;
    assert_eq!(app.name_examples().unwrap(), ["P.JPG -> trip_003.JPG"]);
    app.begin_rename();
    assert!(app.pending_job.is_some(), "{:?}", app.job_error);
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "rename job timed out"
        );
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(
        app.job_message
            .as_deref()
            .unwrap()
            .contains("Renamed 1 photo")
    );
    // The JPEG's own bytes and its same-stem sidecar moved; the ARW and its companion did not.
    assert_eq!(fs::read(folder.join("trip_003.JPG")).unwrap(), primary);
    assert_eq!(fs::read(folder.join("trip_003.xmp")).unwrap(), sidecar);
    assert!(!folder.join("P.JPG").exists() && !folder.join("P.xmp").exists());
    assert_eq!(
        fs::read(folder.join("R.ARW")).unwrap(),
        synthetic_arw_header_at(b"2026:09:30 09:00:01\0")
    );
    assert_eq!(fs::read(folder.join("R.JPG")).unwrap(), companion);
    assert_eq!(
        app.photo_page
            .iter()
            .map(|photo| (photo.relative_path.as_str(), photo.rating))
            .collect::<Vec<_>>(),
        [("R.ARW", 0), ("trip_003.JPG", 4)],
        "the decision follows the renamed JPEG"
    );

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
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn copy_creates_leaf_folders_from_template_when_root_exists() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-copy-leaf-folders-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let destination = root.join("destination");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&destination).unwrap(); // Root destination exists
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "photo.ARW")
        .unwrap();
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(3),
        )
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = false; // Source folder is read-only
    app.refresh_photos(&context);
    app.selection.insert(record_key(&photo));
    app.destination_path = destination.display().to_string();
    app.leaf_template = "{date}".into(); // Leaf template generates subfolder
    app.collision_policy = CollisionPolicy::Stop;
    app.begin_transfer();
    // Should succeed - root exists, leaf folder will be created by job
    assert!(
        app.job_error.is_none(),
        "Copy should work: {:?}",
        app.job_error
    );
    assert!(app.pending_job.is_some());
    // Wait for job to complete
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "job timed out");
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    // Verify leaf folder was created and file copied there
    let leaf_folder = destination.join("2026-09-29");
    assert!(leaf_folder.exists(), "Leaf folder should be created");
    assert!(
        leaf_folder.join("photo.ARW").exists(),
        "File should be in leaf folder"
    );
    // Wait for file handle to be released
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        match fs::read(leaf_folder.join("photo.ARW")) {
            Ok(data) if data == original => break,
            Ok(_) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    assert_eq!(fs::read(leaf_folder.join("photo.ARW")).unwrap(), original);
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
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn copy_with_timezone_conversion_and_custom_templates() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-copy-tz-templates-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let destination = root.join("destination");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&destination).unwrap(); // Root destination exists
    // Photo with capture time in +05:30 (e.g., 2026-09-29 12:00:00 +05:30)
    let original = synthetic_arw_header_at(b"2026:09:29 12:00:00\0");
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "photo.ARW")
        .unwrap();
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(3),
        )
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.folder_write_enabled = false; // Source folder is read-only
    app.refresh_photos(&context);
    app.selection.insert(record_key(&photo));
    app.destination_path = destination.display().to_string();
    app.leaf_template = "{date:yyyy-MM-dd}".into(); // Leaf template with custom format
    app.name_template = "{datetime:yyyy-MM-dd_HH-mm-ss}_{name}".into(); // File template WITHOUT extension (user's exact template)
    app.rename_during_transfer = true; // Rename files checked
    app.name_timezone.enabled = true;
    app.name_timezone.from = "+05:30".into(); // From +05:30
    app.name_timezone.to = "+08:00".into(); // To +08:00
    app.name_timezone.avoid_repeats = true;
    app.collision_policy = CollisionPolicy::Stop;
    app.sequence_start = 0; // seq is there but unused
    app.begin_transfer();
    // Should succeed
    assert!(
        app.job_error.is_none(),
        "Copy with timezone should work: {:?}",
        app.job_error
    );
    assert!(app.pending_job.is_some());
    // Wait for job to complete
    let start = std::time::Instant::now();
    while app.pending_job.is_some() {
        let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
        output.textures_delta.clear();
        assert!(start.elapsed() < Duration::from_secs(10), "job timed out");
        std::thread::yield_now();
    }
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    // The photo at 12:00:00 +05:30 = 06:30:00 UTC
    // In +08:00, that's 14:30:00 on the same day (2026-09-29)
    let leaf_folder = destination.join("2026-09-29");
    assert!(leaf_folder.exists(), "Leaf folder should be created");
    // The template has no extension, so original extension .ARW is appended
    // Result: 2026-09-29_14-30-00_photo.ARW
    let expected_file = leaf_folder.join("2026-09-29_14-30-00_photo.ARW");
    assert!(
        expected_file.exists(),
        "File should be in leaf folder with converted name: {:?}",
        expected_file
    );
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
    fs::remove_dir_all(root).unwrap();
}
