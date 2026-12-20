//! XMP export and purge from the window.

use super::*;

#[test]
fn xmp_export_and_purge_run_from_the_window_after_confirmation() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-xmp-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("a.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    fs::write(
        folder.join("b.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:01\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    owner
        .edit_photo(
            &photo.metadata_hash,
            &RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(4),
        )
        .unwrap();
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.folder = Some(owner);
    app.refresh_photos(&context);
    let wait = |app: &mut DesktopApp| {
        let start = std::time::Instant::now();
        while app.pending_job.is_some() {
            let mut output = context.run_ui(Default::default(), |ui| app.check_job(ui));
            output.textures_delta.clear();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "XMP job timed out"
            );
            std::thread::yield_now();
        }
    };

    app.begin_xmp(XmpAction::Export);
    assert!(
        app.job_error
            .as_deref()
            .unwrap()
            .contains("Open folders read-only")
    );
    app.folder_write_enabled = true;
    // With nothing selected, the displayed photo is the selection of one.
    app.begin_xmp(XmpAction::Export);
    assert_eq!(
        app.xmp_confirm.take().map(|(_, keys)| keys),
        Some(vec![record_key(app.selected_photo.as_ref().unwrap())])
    );
    let displayed = app.selected_photo.take();
    app.begin_xmp(XmpAction::Export);
    assert_eq!(app.job_error.as_deref(), Some("No photos to include."));
    app.selected_photo = displayed;
    app.xmp_whole_folder = true;
    app.begin_xmp(XmpAction::Export);
    assert_eq!(
        app.xmp_confirm
            .as_ref()
            .map(|(action, keys)| (*action, keys.len())),
        Some((XmpAction::Export, 2))
    );
    assert!(app.pending_job.is_none() && !folder.join("a.xmp").exists());

    app.continue_xmp();
    assert!(app.folder.is_some() && app.pending_job.is_some() && app.job_busy.is_empty());
    wait(&mut app);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("2 sidecar(s) created"), "{message}");
    let rating = |name: &str| {
        turbocull_core::xmp::read_rating(&fs::read_to_string(folder.join(name)).unwrap()).unwrap()
    };
    assert_eq!(
        rating("a.xmp"),
        turbocull_core::xmp::SidecarRating::Valid(4)
    );
    assert_eq!(
        rating("b.xmp"),
        turbocull_core::xmp::SidecarRating::Valid(0)
    );

    app.begin_xmp(XmpAction::Purge);
    app.continue_xmp();
    wait(&mut app);
    let message = app.job_message.clone().unwrap();
    assert!(message.contains("deleted 2 sidecar(s)"), "{message}");
    assert!(!folder.join("a.xmp").exists() && !folder.join("b.xmp").exists());
    assert_eq!(app.photo_page[0].rating, 4);

    // Import reads sidecars only, so it needs no folder write consent. Both sidecars are
    // third-party ones: no `turbocull:updated_at` marker, which by design Section 11.2
    // means another application wrote last, so the sidecar wins.
    let third_party = |rating: u8, keep: bool| {
        turbocull_core::xmp::without_marker(&turbocull_core::xmp::new_sidecar(
            rating,
            keep,
            1_700_000_000_000_000,
        ))
        .unwrap()
        .unwrap()
    };
    let rejected = third_party(0, false).replace("Rating=\"0\"", "Rating=\"-1\"");
    fs::write(folder.join("a.xmp"), &rejected).unwrap();
    fs::write(folder.join("b.xmp"), third_party(3, true)).unwrap();
    app.folder_write_enabled = false;
    app.begin_xmp(XmpAction::Import);
    assert_eq!(
        app.photo_page[1].rating, 0,
        "nothing changes before Continue"
    );
    app.continue_xmp();
    assert_eq!(
        app.job_busy.len(),
        2,
        "imported photos cannot be edited meanwhile"
    );
    wait(&mut app);
    let message = app.job_message.clone().unwrap();
    assert!(
        message.contains("Imported XMP decisions for 1 photo(s)"),
        "{message}"
    );
    let problems = app.job_error.clone().unwrap();
    assert!(problems.contains("a.xmp (-1)"), "{problems}");
    assert_eq!(
        app.photo_page
            .iter()
            .map(|photo| (photo.relative_path.as_str(), photo.rating, photo.tagged))
            .collect::<Vec<_>>(),
        [("a.ARW", 4, false), ("b.ARW", 3, true)]
    );
    assert_eq!(fs::read_to_string(folder.join("a.xmp")).unwrap(), rejected);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

/// Export writes the rating, the keep flag and TurboCull's own update marker; import decides
/// conflicts by that marker; and purge deletes a sidecar holding nothing else while
/// stripping only the marker from one another tool has added fields to (design Sections
/// 11.2-11.3, owner decisions 2026-10-05).
///
/// Each case uses its own photo: writing a sidecar behind the job's back revokes its purge
/// eligibility by design, so the delete case needs a sidecar only TurboCull has touched.
#[test]
fn xmp_export_writes_the_keep_flag_and_marker_and_purge_removes_only_what_it_may() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!(
        "turbocull-window-xmp-marker-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let third_party = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\"\n    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"\n   xmp:Rating=\"1\"\n   xmp:Label=\"Red\"\n   crs:Exposure2012=\"+0.35\"/>\n </rdf:RDF>\n</x:xmpmeta>\n";
    for (index, name) in ["ours", "theirs", "older", "fresh"].iter().enumerate() {
        let capture = format!("2026:09:29 12:00:0{index}\0");
        fs::write(
            folder.join(format!("{name}.ARW")),
            synthetic_arw_header_at(capture.as_bytes().try_into().unwrap()),
        )
        .unwrap();
    }
    fs::write(folder.join("theirs.xmp"), third_party).unwrap();
    // A sidecar TurboCull wrote, but stamped long ago: it loses a conflict.
    fs::write(
        folder.join("older.xmp"),
        xmp::new_sidecar(5, false, 1_600_000_000_000_000),
    )
    .unwrap();
    // A sidecar with no marker at all: another application wrote last, so it wins.
    fs::write(
        folder.join("fresh.xmp"),
        xmp::without_marker(&xmp::new_sidecar(1, false, 1_700_000_000_000_000))
            .unwrap()
            .unwrap(),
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
    let key = |name: &str| -> &str {
        photos
            .iter()
            .find(|photo| photo.relative_path == format!("{name}.ARW"))
            .unwrap()
            .metadata_hash
            .as_str()
    };
    for (name, rating) in [
        ("ours", 5),
        ("theirs", 3),
        ("older", 2),
        ("older", 0),
        ("fresh", 0),
    ] {
        owner
            .edit_photo(
                key(name),
                &RelativeLocator::new(vec![format!("{name}.ARW")]).unwrap(),
                PhotoDecision::Rating(rating),
            )
            .unwrap();
    }
    owner
        .edit_photo(
            key("ours"),
            &RelativeLocator::new(vec!["ours.ARW".into()]).unwrap(),
            PhotoDecision::Tagged(true),
        )
        .unwrap();
    let target = |name: &str| PhotoRecordKey {
        metadata_hash: key(name).to_owned(),
        relative_path: format!("{name}.ARW"),
    };
    let stamps = owner
        .selected_photo_states(&[
            target("ours"),
            target("theirs"),
            target("older"),
            target("fresh"),
        ])
        .unwrap();
    let targets = vec![
        target("ours"),
        target("theirs"),
        target("older"),
        target("fresh"),
    ];

    let report = owner
        .export_ratings_to_xmp(&targets, true, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(report.created, ["ours.xmp"]);
    assert_eq!(report.updated, ["theirs.xmp", "older.xmp", "fresh.xmp"]);
    assert!(report.failed.is_empty(), "{report:?}");

    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
    let ours = read("ours.xmp");
    assert_eq!(xmp::read_rating(&ours), Ok(xmp::SidecarRating::Valid(5)));
    assert_eq!(xmp::read_keep(&ours), Ok(xmp::SidecarKeep::Keep));
    assert_eq!(
        xmp::read_marker(&ours),
        Ok(xmp::SidecarMarker::Micros(
            u64::try_from(stamps[0].updated_at).unwrap()
        )),
        "the marker carries the database's own edit stamp, so the two are comparable"
    );
    // The other application's fields survive, and it gains our three.
    let theirs = read("theirs.xmp");
    assert!(theirs.contains("xmp:Label=\"Red\""));
    assert!(theirs.contains("crs:Exposure2012=\"+0.35\""));
    assert_eq!(xmp::read_rating(&theirs), Ok(xmp::SidecarRating::Valid(3)));
    assert!(xmp::read_marker(&theirs).unwrap().value().is_some());

    // Import decides by the marker, so both cases are set up behind the export's back:
    // a stale marker loses, and a sidecar with no marker at all wins.
    fs::write(
        folder.join("older.xmp"),
        xmp::with_decision(&read("older.xmp"), 5, Some(false), 1_600_000_000_000_000).unwrap(),
    )
    .unwrap();
    fs::write(
        folder.join("fresh.xmp"),
        xmp::without_marker(&read("fresh.xmp"))
            .unwrap()
            .unwrap()
            .replace("Rating=\"0\"", "Rating=\"2\""),
    )
    .unwrap();
    let report = owner
        .import_decisions_from_xmp(&targets, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(report.older, ["older.ARW"]);
    assert_eq!(report.unchanged, ["ours.ARW", "theirs.ARW"]);
    assert_eq!(report.imported, ["fresh.ARW"]);
    assert!(report.failed.is_empty(), "{report:?}");

    // Purge: ours holds nothing but what TurboCull wrote, so the file goes. Theirs keeps
    // every field and loses only the marker, because TurboCull cannot tell whether the
    // rating in it came from TurboCull or from the other application.
    let report = owner
        .purge_xmp(&targets, true, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(report.removed, ["ours.xmp"]);
    assert_eq!(report.markers_removed, ["theirs.xmp", "older.xmp"]);
    assert_eq!(
        report.kept,
        [(
            "fresh.xmp".into(),
            "pre-existing sidecar with no TurboCull marker".into()
        )]
    );
    assert!(!folder.join("ours.xmp").exists());
    let theirs = read("theirs.xmp");
    assert_eq!(xmp::read_marker(&theirs), Ok(xmp::SidecarMarker::Absent));
    assert_eq!(
        xmp::read_rating(&theirs),
        Ok(xmp::SidecarRating::Valid(3)),
        "the rating stays: TurboCull cannot tell who wrote it"
    );
    assert!(theirs.contains("xmp:Label=\"Red\""));
    // Purging again has nothing left to remove, and says so instead of claiming success.
    let report = owner
        .purge_xmp(&targets, true, &CancellationToken::default(), |_| {})
        .unwrap();
    assert!(report.removed.is_empty() && report.markers_removed.is_empty());
    assert_eq!(report.kept.len(), 3, "{:?}", report.kept);
    assert_eq!(
        owner.selected_photo_states(&[target("fresh")]).unwrap()[0].rating,
        2,
        "purging a sidecar never changes TurboCull's own rating"
    );
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}
