//! JPEG primaries with sidecars, and groups travelling with their photos.

use super::*;

#[test]
fn jpeg_primaries_are_viewed_rated_renamed_and_copied_with_their_sidecars() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let p = camera_jpeg("2026:09:30 12:00:01");
    fs::write(folder.join("P.JPG"), &p).unwrap();
    fs::write(folder.join("P.xmp"), b"<x:xmpmeta/>").unwrap();
    fs::write(folder.join("Q.jpeg"), camera_jpeg("2026:09:30 12:00:02")).unwrap();
    fs::write(folder.join("R.ARW"), arw(3, 0)).unwrap();
    fs::write(folder.join("R.JPG"), camera_jpeg("2026:09:30 12:00:03")).unwrap();
    let plain = {
        let mut bytes = camera_jpeg("2026:09:30 12:00:04");
        let exif_length = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        bytes.drain(2..4 + exif_length);
        bytes
    };
    fs::write(folder.join("plain.jpg"), &plain).unwrap();
    let before = snapshot(&folder);
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    let progress = session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    // `plain.jpg` has no EXIF: listed under a name key (owner decision 2026-11-18).
    assert_eq!((progress.inserted, progress.name_keyed), (4, 1));
    let all = keys(&session);
    let listed: Vec<&str> = all.iter().map(|key| key.relative_path.as_str()).collect();
    assert_eq!(listed, ["P.JPG", "Q.jpeg", "R.ARW", "plain.jpg"]);
    let plain_photo = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "plain.jpg")
        .unwrap();
    session
        .load_reviewable_preview(
            &plain_photo,
            turbocull_core::preview::PreviewPurpose::Display {
                min_long_edge: 2048,
            },
            &CancellationToken::default(),
        )
        .unwrap();

    let photo = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "P.JPG")
        .unwrap();
    let preview = session
        .load_reviewable_preview(
            &photo,
            turbocull_core::preview::PreviewPurpose::Display {
                min_long_edge: 2048,
            },
            &CancellationToken::default(),
        )
        .unwrap();
    assert_eq!((preview.width, preview.height), (32, 16));
    let decoded = turbocull_egui::preview_decode::decode_preview(&preview, 2048).unwrap();
    assert_eq!((decoded.width, decoded.height), (32, 16));
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    rate(&mut session, &all[1], PhotoDecision::Tagged(true));
    assert_eq!(snapshot(&folder), before);

    let none = HashMap::new();
    let report = session
        .rename_selection(
            &all[..1],
            &NameTemplate::parse("trip_{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &none,
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(fs::read(folder.join("trip_1.JPG")).unwrap(), p);
    assert!(folder.join("trip_1.xmp").exists() && !folder.join("P.JPG").exists());
    assert_eq!(
        decisions(&session),
        [
            ("Q.jpeg".into(), 0, true),
            ("R.ARW".into(), 0, false),
            ("plain.jpg".into(), 0, false),
            ("trip_1.JPG".into(), 5, false)
        ]
    );
    let companion = session.rename_selection(
        &[PhotoRecordKey {
            metadata_hash: "unrecorded".into(),
            relative_path: "R.JPG".into(),
        }],
        &NameTemplate::parse("x").unwrap(),
        1,
        CollisionPolicy::Stop,
        &none,
        true,
        true,
        &turbocull_core::transfer::ExtensionChange::Keep,
        &turbocull_core::jobs::CancellationToken::default(),
        |_| {},
    );
    assert!(companion.is_err(), "{companion:?}");

    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let q = keys(&session)
        .into_iter()
        .filter(|key| key.relative_path == "Q.jpeg")
        .collect::<Vec<_>>();
    let copied = transfer(
        &mut session,
        &mut destination,
        &q,
        &options(TransferKind::Copy, CollisionPolicy::Stop),
    )
    .unwrap();
    assert_eq!(copied.transferred, ["Q.jpeg"], "{:?}", copied.stopped);
    assert_eq!(decisions(&destination), [("Q.jpeg".into(), 0, true)]);
    drop(destination);
    let reopened = open(
        &scratch.destination(),
        &scratch.0.join("other-machine-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&reopened), [("Q.jpeg".into(), 0, true)]);
    drop(reopened);

    // A RAW arriving beside a recorded JPEG makes the JPEG its companion: the JPEG's
    // decision stays saved but it is no longer a photo of its own until the RAW is gone.
    fs::write(folder.join("Q.ARW"), arw(5, 0)).unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(!is_reviewable(&session, "Q.jpeg") && is_reviewable(&session, "Q.ARW"));
    fs::remove_file(folder.join("Q.ARW")).unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(
        decisions(&session).contains(&("Q.jpeg".into(), 0, true)),
        "{:?}",
        decisions(&session)
    );
    assert_eq!(fs::read(folder.join("plain.jpg")).unwrap(), plain);
}

#[test]
fn groups_travel_with_renames_copies_and_moves() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    for (second, name) in ["A.ARW", "B.ARW", "C.ARW", "D.ARW"].iter().enumerate() {
        fs::write(folder.join(name), arw(second as u8 + 1, 10)).unwrap();
    }
    let mut source = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&source);
    let GroupOutcome::Changed { stack_id, .. } = source.group_photos(&all[..3]).unwrap() else {
        panic!("not grouped");
    };
    rate(&mut source, &all[0], PhotoDecision::Rating(5));
    let group = || Some(stack_id.clone());
    let entry = |name: &str, group: Option<String>| (name.to_owned(), group);

    let template = NameTemplate::parse("kept_{name}").unwrap();
    let report = source
        .rename_selection(
            &all[1..2],
            &template,
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(
        groups(&source),
        [
            entry("A.ARW", group()),
            entry("C.ARW", group()),
            entry("D.ARW", None),
            entry("kept_B.ARW", group()),
        ],
        "a renamed photo stays in its group"
    );

    let current = keys(&source);
    let (a, c, kept_b) = (&current[0], &current[1], &current[3]);
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let report = transfer(
        &mut source,
        &mut destination,
        &[a.clone(), kept_b.clone()],
        &options(TransferKind::Copy, CollisionPolicy::Stop),
    )
    .unwrap();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    let copied = [entry("A.ARW", group()), entry("kept_B.ARW", group())];
    assert_eq!(groups(&destination), copied);
    drop(destination);
    let reopened = open(
        &scratch.destination(),
        &scratch.0.join("other-machine-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(
        groups(&reopened),
        copied,
        "the group is in the published database"
    );
    assert_eq!(decisions(&reopened)[0], ("A.ARW".into(), 5, false));
    drop(reopened);

    let other = scratch.0.join("other");
    fs::create_dir(&other).unwrap();
    let mut other_session = open(&other, &scratch.locks(), LocalStateAccess::Open);
    let moving = options(TransferKind::Move, CollisionPolicy::Stop);
    transfer(
        &mut source,
        &mut other_session,
        std::slice::from_ref(c),
        &moving,
    )
    .unwrap();
    assert_eq!(
        groups(&other_session),
        [entry("C.ARW", None)],
        "one photo of a group arrives standalone"
    );
    assert_eq!(
        groups(&source),
        [
            entry("A.ARW", group()),
            entry("D.ARW", None),
            entry("kept_B.ARW", group()),
        ]
    );
    transfer(
        &mut source,
        &mut other_session,
        std::slice::from_ref(a),
        &moving,
    )
    .unwrap();
    assert_eq!(
        groups(&source),
        [entry("D.ARW", None), entry("kept_B.ARW", None)],
        "the one photo left behind becomes standalone"
    );
    assert_eq!(
        groups(&other_session),
        [entry("A.ARW", None), entry("C.ARW", None)]
    );
    assert!(
        source
            .stack_summaries(std::slice::from_ref(&stack_id))
            .unwrap()
            .is_empty()
    );
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    drop(source);
    let reopened = open(
        &folder,
        &scratch.0.join("third-machine-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(
        groups(&reopened),
        [entry("D.ARW", None), entry("kept_B.ARW", None)]
    );
}
