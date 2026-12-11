//! Conversion outputs, collisions, private samples and volumes without hard links.

use super::*;

#[test]
fn full_resolution_raw_exports_directly_to_the_target_and_checks_collisions() {
    use turbocull_egui::types::{ConvertForm, SizeMode};

    let mut form = ConvertForm {
        leaf: "  ".into(),
        size_mode: SizeMode::Percent,
        size_percent: 0,
        full_resolution: true,
        ..ConvertForm::default()
    };
    let scratch = Scratch::new();
    let mut source = sony_arw("2026:09:29 09:00:00", 6, &jpeg(160, 80));
    let full = jpeg(960, 480);
    // Link the first IFD to a second IFD with the larger preview.
    let next_ifd = source.len() as u32;
    source[82..86].copy_from_slice(&next_ifd.to_le_bytes());
    source.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, next_ifd + 30), (0x0202, full.len() as u32)] {
        source.extend(tag.to_le_bytes());
        source.extend(4u16.to_le_bytes());
        source.extend(1u32.to_le_bytes());
        source.extend(value.to_le_bytes());
    }
    source.extend(0u32.to_le_bytes());
    source.extend(full);
    let raw = scratch.photos().join("A.ARW");
    fs::write(&raw, &source).unwrap();
    let session = open_scanned(&scratch);
    let mut options = options(&scratch, "unused", "{name}", CollisionPolicy::Stop);
    (options.leaf, options.naming) = form.templates().unwrap();
    options.settings.size = form.size();
    form.full_resolution = false;
    assert_eq!(form.size(), OutputSize::Percent(0));
    let cancellation = CancellationToken::default();
    let report = convert(&session, &options, &cancellation).unwrap();
    assert_eq!(report.written, ["A.jpg"]);
    let files = tree(&scratch.out());
    assert_eq!(files.len(), 1);
    let header = turbojpeg::read_header(&files["A.jpg"]).unwrap();
    assert_eq!((header.width, header.height), (480, 960));
    assert!(matches!(
        convert(&session, &options, &cancellation),
        Err(FolderSessionError::Export(turbocull_core::export::ExportError::Collision(names)))
            if names == ["A.jpg"]
    ));
    assert_eq!(tree(&scratch.out()), files);
    options.settings.quality = 10;
    options.policy = CollisionPolicy::Replace;
    let report = convert(&session, &options, &cancellation).unwrap();
    assert_eq!(report.replaced, ["A.jpg"]);
    let output = fs::read(scratch.out().join("A.jpg")).unwrap();
    assert_ne!(output, files["A.jpg"]);
    options.root = scratch.photos();
    assert!(matches!(
        convert(&session, &options, &cancellation),
        Err(FolderSessionError::SameFolder)
    ));
    assert!(!scratch.photos().join("A.jpg").exists());
    assert_eq!(fs::read(raw).unwrap(), source);
}

#[test]
fn conversion_writes_every_supported_photo_into_date_folders_without_touching_sources() {
    let scratch = Scratch::new();
    write_photos(&scratch);
    let originals = tree(&scratch.photos());
    let session = open_scanned(&scratch);
    let stale = scratch.out().join("2026-09-28");
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join(".turbocull-export-old-0.tmp"), b"partial").unwrap();

    let report = convert(
        &session,
        &options(&scratch, "{date}", "{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(
        report.written,
        ["2026-09-28/A.jpg", "2026-09-29/B.jpg", "2026-09-29/C.jpg"]
    );
    // E.ARW has no metadata, so it has no record; it is still tried (owner decision
    // 2026-10-14) and reported because it holds no preview.
    let failed: Vec<&str> = report
        .failed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(failed, ["D.ARW", "E.ARW"], "{:?}", report.failed);
    assert!(
        report.failed[0].1.contains("preview"),
        "{:?}",
        report.failed
    );
    assert!(!report.cancelled && report.skipped.is_empty());
    assert_eq!(
        dimensions(&scratch.out().join("2026-09-28/A.jpg")),
        (64, 32)
    );
    assert_eq!(
        dimensions(&scratch.out().join("2026-09-29/B.jpg")),
        (32, 64)
    );
    assert_eq!(
        dimensions(&scratch.out().join("2026-09-29/C.jpg")),
        (40, 30)
    );
    let outputs = tree(&scratch.out());
    assert_eq!(outputs.len(), 3, "{:?}", outputs.keys());
    assert!(
        outputs
            .values()
            .all(|bytes| !bytes.windows(4).any(|window| window == b"Exif"))
    );
    assert_eq!(tree(&scratch.photos()), originals);

    let shifted = ExportOptions {
        leaf: Some(
            NameTemplate::parse("{date}")
                .unwrap()
                .with_time_shift(Some(TimeShift::parse("+00:00", "-09:00").unwrap())),
        ),
        naming: NameTemplate::parse("{date}_{time}_{seq:2}").unwrap(),
        ..options(&scratch, "x", "x", CollisionPolicy::Stop)
    };
    let report = convert(&session, &shifted, &CancellationToken::default()).unwrap();
    assert_eq!(
        report.written,
        [
            "2026-09-28/2026-09-28_235959_01.jpg",
            "2026-09-28/2026-09-29_000001_02.jpg",
            "2026-09-28/2026-09-29_080000_03.jpg"
        ]
    );
    assert_eq!(tree(&scratch.photos()), originals);
}

#[test]
fn collisions_stop_skip_or_keep_both_before_any_output() {
    let scratch = Scratch::new();
    write_photos(&scratch);
    let session = open_scanned(&scratch);
    let static_leaf = options(&scratch, "keepsake", "{name}", CollisionPolicy::Stop);
    convert(&session, &static_leaf, &CancellationToken::default()).unwrap();
    let first = tree(&scratch.out());
    assert_eq!(first.len(), 3);

    let error = convert(&session, &static_leaf, &CancellationToken::default()).unwrap_err();
    assert!(
        matches!(&error, FolderSessionError::Export(ExportError::Collision(names)) if names.len() == 3),
        "{error:?}"
    );
    let fresh_leaf = options(&scratch, "{date}", "{name}", CollisionPolicy::Stop);
    fs::create_dir(scratch.out().join("2026-09-29")).unwrap();
    fs::write(scratch.out().join("2026-09-29/c.JPG"), b"mine").unwrap();
    assert!(matches!(
        convert(&session, &fresh_leaf, &CancellationToken::default()),
        Err(FolderSessionError::Export(ExportError::Collision(_)))
    ));
    assert!(!scratch.out().join("2026-09-28").exists());

    let skip = convert(
        &session,
        &ExportOptions {
            policy: CollisionPolicy::Skip,
            ..static_leaf.clone()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(skip.written.is_empty());
    assert_eq!(skip.skipped.len(), 3);
    assert_eq!(skip.failed.len(), 2);

    let both = convert(
        &session,
        &ExportOptions {
            policy: CollisionPolicy::KeepBoth,
            ..static_leaf
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(
        both.written,
        ["keepsake/A-1.jpg", "keepsake/B-1.jpg", "keepsake/C-1.jpg"]
    );
    let after = tree(&scratch.out());
    for (name, bytes) in &first {
        assert_eq!(after.get(name), Some(bytes));
    }
    assert_eq!(
        fs::read(scratch.out().join("2026-09-29/c.JPG")).unwrap(),
        b"mine"
    );

    // Overwrite replaces only the existing outputs, after each new one is complete.
    fs::write(scratch.out().join("keepsake/A.jpg"), b"old output").unwrap();
    let overwrite = convert(
        &session,
        &ExportOptions {
            policy: CollisionPolicy::Replace,
            ..options(&scratch, "keepsake", "{name}", CollisionPolicy::Stop)
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(
        overwrite.replaced,
        ["keepsake/A.jpg", "keepsake/B.jpg", "keepsake/C.jpg"]
    );
    assert_eq!(dimensions(&scratch.out().join("keepsake/A.jpg")), (64, 32));
    assert!(
        tree(&scratch.out())
            .keys()
            .all(|name| !name.contains(".turbocull-export-")),
        "no set-aside file is left"
    );
    // Ask reports the taken names like Stop; the window then asks once for the whole job.
    assert!(matches!(
        convert(
            &session,
            &ExportOptions {
                policy: CollisionPolicy::Ask,
                ..options(&scratch, "keepsake", "{name}", CollisionPolicy::Stop)
            },
            &CancellationToken::default()
        ),
        Err(FolderSessionError::Export(ExportError::Collision(names))) if names.len() == 3
    ));
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn private_sony_samples_convert_to_bounded_jpegs_without_source_writes() {
    let scratch = Scratch::new();
    let samples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let before = tree(&samples);
    let mut session = FolderSession::open_in(&samples, &scratch.locks()).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let dated = ExportOptions {
        settings: ExportSettings::default(),
        ..options(
            &scratch,
            "{date}",
            "{date}_{time}_{name}",
            CollisionPolicy::Stop,
        )
    };
    // The folder has RAW files, so its four darktable JPEGs are not converted again and are
    // reported (owner decision 2026-10-21 (i)).
    let fallback = convert(&session, &dated, &CancellationToken::default()).unwrap();
    assert_eq!(fallback.written.len(), 6, "{:?}", fallback.failed);
    assert!(fallback.fallback.is_empty(), "{:?}", fallback.fallback);
    assert_eq!(
        fallback.rendered_kept.len(),
        4,
        "{:?}",
        fallback.rendered_kept
    );
    let report = convert(
        &session,
        &ExportOptions {
            leaf: Some(NameTemplate::parse("keepsake").unwrap()),
            naming: NameTemplate::parse("{name}").unwrap(),
            ..dated
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(report.written.len(), 6, "{:?}", report.failed);
    assert!(report.companions.is_empty() && report.copied_unchanged.is_empty());
    for output in &report.written {
        let (width, height) = dimensions(&scratch.out().join(output));
        assert_eq!(width.max(height), 2048, "{output}");
        assert!(width.min(height) > 1000, "{output}");
    }
    assert!(report.assumed_srgb.is_empty(), "{:?}", report.assumed_srgb);
    drop(session);
    assert_eq!(tree(&samples), before);

    let separate =
        ConversionSnapshot::open_folder(&samples, &scratch.locks(), &CancellationToken::default())
            .unwrap();
    assert_eq!(separate.len(), 6);
    let report = convert_to_jpeg(
        &separate,
        &ExportOptions {
            leaf: Some(NameTemplate::parse("separate").unwrap()),
            naming: NameTemplate::parse("{seq:2}_{name}").unwrap(),
            settings: ExportSettings::default(),
            ..options(&scratch, "x", "x", CollisionPolicy::Stop)
        },
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert_eq!(report.written.len(), 6, "{:?}", report.failed);
    drop(separate);
    assert_eq!(tree(&samples), before);
}

#[test]
#[ignore = "set TURBOCULL_TEST_VOLUME to a disposable mounted volume, e.g. an exFAT disk image"]
fn conversion_publishes_on_a_volume_without_hard_links() {
    let volume = PathBuf::from(std::env::var("TURBOCULL_TEST_VOLUME").unwrap());
    let scratch = Scratch::new();
    write_photos(&scratch);
    let originals = tree(&scratch.photos());
    let session = open_scanned(&scratch);
    let target = volume.join(format!(
        "turbocull-export-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&target).unwrap();
    let options = ExportOptions {
        root: target.clone(),
        ..options(&scratch, "{date}", "{name}", CollisionPolicy::KeepBoth)
    };
    for suffix in ["", "-1"] {
        let report = convert(&session, &options, &CancellationToken::default()).unwrap();
        assert_eq!(
            report.written,
            [
                format!("2026-09-28/A{suffix}.jpg"),
                format!("2026-09-29/B{suffix}.jpg"),
                format!("2026-09-29/C{suffix}.jpg")
            ]
        );
    }
    let outputs: Vec<String> = tree(&target)
        .into_keys()
        .filter(|name| !name.rsplit('/').next().unwrap().starts_with("._"))
        .collect();
    assert_eq!(outputs.len(), 6, "{outputs:?}");
    assert!(
        outputs
            .iter()
            .all(|name| !name.contains(".turbocull-export-"))
    );
    assert_eq!(dimensions(&target.join("2026-09-29/B-1.jpg")), (32, 64));
    assert_eq!(tree(&scratch.photos()), originals);
    fs::remove_dir_all(&target).unwrap();
}
