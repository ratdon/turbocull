//! Separate source folders, plain JPEGs, size options and refused targets.

use super::*;

#[test]
fn a_separate_source_folder_without_raws_converts_its_plain_jpegs_read_only() {
    let scratch = Scratch::new();
    let source = scratch.0.join("jpegs");
    fs::create_dir_all(source.join("nested")).unwrap();
    let untagged = jpeg(40, 30);
    for (name, bytes) in [
        ("untagged.jpg", untagged.clone()),
        (
            "tagged.JPG",
            exif_jpeg(160, 80, 6, "2026:09:27 12:00:00", Some(1)),
        ),
        (
            "adobe.jpeg",
            exif_jpeg(16, 16, 1, "2026:09:29 12:00:00", Some(0xffff)),
        ),
        (
            "sideways.jpg",
            exif_jpeg(16, 8, 9, "2026:09:28 12:00:00", Some(1)),
        ),
        ("broken.jpg", b"not a jpeg".to_vec()),
        ("._untagged.jpg", b"AppleDouble".to_vec()),
        ("notes.txt", b"text".to_vec()),
        ("nested/inner.jpg", jpeg(8, 8)),
    ] {
        fs::write(source.join(name), bytes).unwrap();
    }
    let originals = tree(&source);

    let snapshot =
        ConversionSnapshot::open_folder(&source, &scratch.locks(), &CancellationToken::default())
            .unwrap();
    assert_eq!(
        snapshot.relative_paths(),
        [
            "tagged.JPG",
            "sideways.jpg",
            "adobe.jpeg",
            "broken.jpg",
            "untagged.jpg"
        ]
    );
    assert!(matches!(
        FolderSession::open_in(&source, &scratch.locks()),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    let report = convert_to_jpeg(
        &snapshot,
        &options(&scratch, "keepsake", "{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        report.written,
        [
            "keepsake/tagged.jpg",
            "keepsake/sideways.jpg",
            "keepsake/adobe.jpg",
            "keepsake/untagged.jpg"
        ]
    );
    let failed: Vec<&str> = report
        .failed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(failed, ["broken.jpg"], "{:?}", report.failed);
    assert!(report.failed[0].1.contains("not a readable JPEG"));
    // Owner decision 2026-11-26 (g): an unverified colour space converts as sRGB and an
    // out-of-range orientation converts unrotated; both are listed.
    assert_eq!(report.colour_unverified, ["adobe.jpeg"]);
    assert_eq!(report.orientation_ignored, ["sideways.jpg"]);
    assert_eq!(report.assumed_srgb, ["untagged.jpg"]);
    assert_eq!(report.copied_unchanged, ["untagged.jpg"]);
    assert!(report.companions.is_empty() && report.rendered_kept.is_empty());
    let out = scratch.out().join("keepsake");
    assert_eq!(fs::read(out.join("untagged.jpg")).unwrap(), untagged);
    assert_eq!(dimensions(&out.join("tagged.jpg")), (32, 64));
    assert_eq!(dimensions(&out.join("sideways.jpg")), (16, 8));
    assert_eq!(dimensions(&out.join("adobe.jpg")), (16, 16));
    assert!(
        !fs::read(out.join("tagged.jpg"))
            .unwrap()
            .windows(4)
            .any(|window| window == b"Exif")
    );

    let full = ExportOptions {
        leaf: None,
        settings: ExportSettings {
            size: OutputSize::FullResolution,
            quality: 10,
        },
        ..options(&scratch, "unused", "{name}", CollisionPolicy::Stop)
    };
    let report = convert_to_jpeg(&snapshot, &full, &CancellationToken::default(), |_| {}).unwrap();
    assert!(report.copied_unchanged.is_empty());
    let output = scratch.out().join("untagged.jpg");
    assert_eq!(dimensions(&output), (40, 30));
    assert_ne!(fs::read(output).unwrap(), untagged);
    assert_eq!(dimensions(&scratch.out().join("tagged.jpg")), (80, 160));

    drop(snapshot);
    assert_eq!(tree(&source), originals);
    drop(FolderSession::open_in(&source, &scratch.locks()).unwrap());
    let owner = FolderSession::open_in(&source, &scratch.locks()).unwrap();
    assert!(matches!(
        ConversionSnapshot::open_folder(&source, &scratch.locks(), &CancellationToken::default()),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    drop(owner);

    let dated = convert_to_jpeg(
        &ConversionSnapshot::open_folder(&source, &scratch.locks(), &CancellationToken::default())
            .unwrap(),
        &options(&scratch, "{date}", "{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    // An undated JPEG keeps its name in the fallback folder and is reported.
    assert_eq!(
        dated.written,
        [
            "2026-09-27/tagged.jpg",
            "2026-09-28/sideways.jpg",
            "2026-09-29/adobe.jpg",
            "unknown-date/untagged.jpg"
        ]
    );
    assert_eq!(dated.fallback, ["untagged.jpg"]);
    assert_eq!(tree(&source), originals);
}

#[test]
fn beside_raws_heif_and_jpeg_files_are_kept_and_alone_heif_is_reported_without_a_decoder() {
    let scratch = Scratch::new();
    let source = scratch.0.join("heif");
    fs::create_dir_all(&source).unwrap();
    for (name, bytes) in [
        ("R.ARW", sony_arw("2026:09:28 10:00:00", 1, &jpeg(160, 80))),
        ("r.HIF", b"camera heif".to_vec()),
        ("S.heic", b"standalone heif".to_vec()),
        ("T.jpg", jpeg(8, 8)),
    ] {
        fs::write(source.join(name), bytes).unwrap();
    }
    let originals = tree(&source);
    let snapshot =
        ConversionSnapshot::open_folder(&source, &scratch.locks(), &CancellationToken::default())
            .unwrap();
    assert_eq!(snapshot.relative_paths(), ["R.ARW"]);
    let report = convert_to_jpeg(
        &snapshot,
        &options(&scratch, "out", "{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert_eq!(report.written, ["out/R.jpg"]);
    assert_eq!(report.companions, ["r.HIF"]);
    // Owner decision 2026-10-21 (i): beside RAWs, JPEG and HEIF files are not converted again.
    assert_eq!(report.rendered_kept, ["S.heic", "T.jpg"]);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let (summary, _) = turbocull_egui::summaries::conversion_summary(report);
    assert!(summary.contains("not converted again"), "{summary}");
    drop(snapshot);
    assert_eq!(tree(&source), originals);

    // A folder of only HEIF files converts them; without a decoder each is reported.
    fs::remove_file(source.join("R.ARW")).unwrap();
    fs::remove_file(source.join("T.jpg")).unwrap();
    let snapshot =
        ConversionSnapshot::open_folder(&source, &scratch.locks(), &CancellationToken::default())
            .unwrap();
    assert_eq!(snapshot.relative_paths(), ["r.HIF", "S.heic"]);
    let report = convert_to_jpeg(
        &snapshot,
        &options(&scratch, "alone", "{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert!(report.written.is_empty() && report.rendered_kept.is_empty());
    assert_eq!(report.failed.len(), 2, "{:?}", report.failed);
    // These test files hold no image: without libheif the decoder is unavailable, with it
    // they are refused as not decodable.
    assert!(
        report.failed.iter().all(|(_, reason)| {
            reason.contains("HEIF decoder not available")
                || reason.contains("HEIF could not be decoded")
        }),
        "{:?}",
        report.failed
    );
}

#[test]
fn the_open_folder_with_raws_keeps_its_plain_jpegs_unconverted() {
    let scratch = Scratch::new();
    write_photos(&scratch);
    fs::write(scratch.photos().join("Z.jpeg"), jpeg(40, 30)).unwrap();
    let session = open_scanned(&scratch);
    let snapshot = ConversionSnapshot::scanned(
        &session.preview_reader().unwrap(),
        session.export_snapshot(PhotoOrder::default()).unwrap(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(
        snapshot.relative_paths(),
        ["A.ARW", "B.ARW", "C.ARW", "D.ARW", "E.ARW"]
    );
    let report = convert_to_jpeg(
        &snapshot,
        &options(&scratch, "all", "{seq:2}_{name}", CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        report.written,
        ["all/01_A.jpg", "all/02_B.jpg", "all/03_C.jpg"]
    );
    assert_eq!(report.companions, ["E.jpg"]);
    assert_eq!(report.rendered_kept, ["Z.jpeg"]);
    assert!(report.copied_unchanged.is_empty());
}

#[test]
fn size_options_apply_to_the_oriented_preview_without_enlarging() {
    let scratch = Scratch::new();
    write_photos(&scratch);
    let session = open_scanned(&scratch);
    for (leaf, size, expected) in [
        (
            "height",
            OutputSize::Height(64),
            [(128, 64), (32, 64), (40, 30)],
        ),
        (
            "width",
            OutputSize::Width(64),
            [(64, 32), (64, 128), (40, 30)],
        ),
        (
            "half",
            OutputSize::Percent(50),
            [(80, 40), (40, 80), (20, 15)],
        ),
        (
            "keep",
            OutputSize::KeepPreview,
            [(160, 80), (80, 160), (40, 30)],
        ),
    ] {
        let sized = ExportOptions {
            settings: ExportSettings { size, quality: 85 },
            ..options(&scratch, leaf, "{name}", CollisionPolicy::Stop)
        };
        let report = convert(&session, &sized, &CancellationToken::default()).unwrap();
        assert_eq!(report.written.len(), 3, "{leaf}: {:?}", report.failed);
        for (name, size) in ["A", "B", "C"].into_iter().zip(expected) {
            assert_eq!(
                dimensions(&scratch.out().join(format!("{leaf}/{name}.jpg"))),
                size,
                "{leaf}/{name}"
            );
        }
    }
}

#[test]
fn paused_conversion_waits_before_claiming_a_photo_and_wakes_on_cancel_or_resume() {
    use std::sync::mpsc;
    use std::time::Duration;

    for cancel in [false, true] {
        let scratch = Scratch::new();
        write_photos(&scratch);
        let session = open_scanned(&scratch);
        let token = CancellationToken::default();
        let snapshot = ConversionSnapshot::scanned(
            &session.preview_reader().unwrap(),
            session.export_snapshot(PhotoOrder::default()).unwrap(),
            &token,
        )
        .unwrap();
        let options = options(&scratch, "{date}", "{name}", CollisionPolicy::Stop);
        let (sender, receiver) = mpsc::channel();
        token.pause();
        let report = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                convert_to_jpeg(&snapshot, &options, &token, |progress| {
                    sender.send(progress.done).unwrap();
                })
            });
            let first = receiver.recv_timeout(Duration::from_secs(5));
            let next = receiver.recv_timeout(Duration::from_millis(200));
            if cancel {
                token.cancel();
            } else {
                token.resume();
            }
            assert_eq!(first, Ok(0));
            assert_eq!(next, Err(mpsc::RecvTimeoutError::Timeout));
            worker.join().unwrap().unwrap()
        });
        assert_eq!(report.cancelled, cancel);
        assert_eq!(report.written.is_empty(), cancel);
    }
}

#[test]
fn unsafe_targets_locked_leaves_and_cancellation_change_nothing() {
    let scratch = Scratch::new();
    write_photos(&scratch);
    let session = open_scanned(&scratch);
    let into_source = ExportOptions {
        root: scratch.0.clone(),
        ..options(&scratch, "photos", "{name}_out", CollisionPolicy::Stop)
    };
    assert!(matches!(
        convert(&session, &into_source, &CancellationToken::default()),
        Err(FolderSessionError::SameFolder)
    ));
    for root in [scratch.0.join("missing"), PathBuf::from("relative")] {
        let target = ExportOptions {
            root: root.clone(),
            ..options(&scratch, "x", "{name}", CollisionPolicy::Stop)
        };
        assert!(matches!(
            convert(&session, &target, &CancellationToken::default()),
            Err(FolderSessionError::ExportTarget(path)) if path == root
        ));
        assert!(!scratch.0.join("missing").exists());
    }
    // With the user's consent the whole missing path is created (owner decision 2026-10-15).
    let relative = ExportOptions {
        root: PathBuf::from("relative"),
        create_root: true,
        ..options(&scratch, "x", "{name}", CollisionPolicy::Stop)
    };
    assert!(matches!(
        convert(&session, &relative, &CancellationToken::default()),
        Err(FolderSessionError::ExportTarget(_))
    ));
    let nested = scratch.0.join("new").join("deeper");
    let created = ExportOptions {
        root: nested.clone(),
        create_root: true,
        ..options(&scratch, "x", "{name}", CollisionPolicy::Stop)
    };
    convert(&session, &created, &CancellationToken::default()).unwrap();
    assert!(nested.join("x").is_dir());
    assert!(fs::read_dir(nested.join("x")).unwrap().next().is_some());
    let bad_settings = ExportOptions {
        settings: ExportSettings {
            size: OutputSize::LongestEdge(8),
            quality: 85,
        },
        ..options(&scratch, "x", "{name}", CollisionPolicy::Stop)
    };
    assert!(matches!(
        convert(&session, &bad_settings, &CancellationToken::default()),
        Err(FolderSessionError::Export(ExportError::InvalidSettings))
    ));

    let busy = scratch.out().join("2026-09-29");
    fs::create_dir(&busy).unwrap();
    let owner = FolderSession::open_in(&busy, &scratch.locks()).unwrap();
    assert!(matches!(
        convert(
            &session,
            &options(&scratch, "{date}", "{name}", CollisionPolicy::Stop),
            &CancellationToken::default()
        ),
        Err(FolderSessionError::Lock(FolderLockError::AlreadyOwned))
    ));
    assert!(!scratch.out().join("2026-09-28").exists());
    drop(owner);

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        convert(
            &session,
            &options(&scratch, "{date}", "{name}", CollisionPolicy::Stop),
            &cancelled,
        ),
        Err(FolderSessionError::Provider(ProviderError::Cancelled))
    ));
    let snapshot = ConversionSnapshot::scanned(
        &session.preview_reader().unwrap(),
        session.export_snapshot(PhotoOrder::default()).unwrap(),
        &CancellationToken::default(),
    )
    .unwrap();
    let report = convert_to_jpeg(
        &snapshot,
        &options(&scratch, "{date}", "{name}", CollisionPolicy::Stop),
        &cancelled,
        |_| {},
    )
    .unwrap();
    assert!(report.cancelled && report.written.is_empty());
    assert!(!scratch.out().join("2026-09-28").exists());
    assert!(tree(&scratch.out()).is_empty());
}
