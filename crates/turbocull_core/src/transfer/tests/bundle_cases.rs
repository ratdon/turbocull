//! Companion bundles, refusals, collisions and templates.

use super::*;

#[test]
fn companions_join_their_arw_bundle_case_insensitively() {
    let source = [
        entry("A.ARW", 1),
        entry("a.JPG", 2),
        entry("A.xmp", 3),
        entry("A.ARW.xmp", 4),
        entry("AB.JPG", 5),
        entry("B.ARW", 6),
        entry("notes.txt", 7),
    ];
    let plan = copy(
        vec![photo("B.ARW", 6), photo("A.ARW", 1)],
        &source,
        &HashSet::new(),
        CollisionPolicy::Stop,
    )
    .unwrap();
    assert_eq!(plan.bundles.len(), 2);
    assert_eq!(
        names(&plan.bundles[0]),
        ["A.ARW", "A.ARW.xmp", "A.xmp", "a.JPG"]
    );
    assert_eq!(names(&plan.bundles[1]), ["B.ARW"]);
    assert_eq!(
        plan.bundles[0].files[3].staged_name,
        ".turbocull-copy-op-0-3.tmp"
    );
    assert_eq!(plan.file_count(), 5);
    assert_eq!(plan.byte_count(), 11 + 12 + 13 + 14 + 16);
    assert_eq!(plan.member_index(1, 0), 4);
}

#[test]
fn jpeg_primaries_bundle_their_sidecars_and_never_claim_a_raw_companion() {
    let source = [
        entry("P.jpeg", 1),
        entry("p.XMP", 2),
        entry("P.jpeg.xmp", 3),
        entry("Q.JPG", 4),
        entry("R.ARW", 5),
        entry("R.JPG", 6),
    ];
    let template = NameTemplate::parse("trip_{seq}").unwrap();
    let renamed = plan(
        TransferKind::Rename,
        vec![photo("Q.JPG", 4), photo("P.jpeg", 1)],
        &source,
        &source.iter().map(|entry| fold_name(&entry.name)).collect(),
        CollisionPolicy::Stop,
        Some(&template),
    )
    .unwrap();
    assert_eq!(
        names(&renamed.bundles[0]),
        ["trip_1.jpeg", "trip_1.jpeg.xmp", "trip_1.XMP"]
    );
    assert_eq!(names(&renamed.bundles[1]), ["trip_2.JPG"]);
    let bytes = renamed.to_json();
    assert_eq!(TransferPlan::from_json(&bytes).unwrap(), renamed);

    let none = HashSet::new();
    assert_eq!(
        copy(
            vec![photo("R.JPG", 6)],
            &source,
            &none,
            CollisionPolicy::Stop
        ),
        Err(TransferError::AmbiguousCompanion("R.JPG".into()))
    );
    let raw = copy(
        vec![photo("R.ARW", 5)],
        &source,
        &none,
        CollisionPolicy::Stop,
    )
    .unwrap();
    assert_eq!(names(&raw.bundles[0]), ["R.ARW", "R.JPG"]);
    let twins = [entry("S.jpg", 1), entry("s.JPEG", 2), entry("S.xmp", 3)];
    assert_eq!(
        copy(
            vec![photo("S.jpg", 1)],
            &twins,
            &none,
            CollisionPolicy::Stop
        ),
        Err(TransferError::AmbiguousCompanion("S.jpg".into()))
    );
    let lone = [entry("S.jpg", 1), entry("s.JPEG", 2)];
    let plan = copy(vec![photo("S.jpg", 1)], &lone, &none, CollisionPolicy::Stop).unwrap();
    assert_eq!(names(&plan.bundles[0]), ["S.jpg"]);
}

#[test]
fn heif_files_are_raw_companions_or_rendered_primaries() {
    let source = [
        entry("H.ARW", 1),
        entry("h.HIF", 2),
        entry("H.JPG", 3),
        entry("H.xmp", 4),
        entry("K.HEIC", 5),
        entry("K.heic.xmp", 6),
        entry("M.jpg", 7),
        entry("M.heif", 8),
        entry("M.xmp", 9),
        entry("N.HIF", 10),
        entry("n.jpeg", 11),
    ];
    let none = HashSet::new();
    let raw = copy(
        vec![photo("H.ARW", 1)],
        &source,
        &none,
        CollisionPolicy::Stop,
    )
    .unwrap();
    assert_eq!(names(&raw.bundles[0]), ["H.ARW", "H.JPG", "H.xmp", "h.HIF"]);
    assert_eq!(
        copy(
            vec![photo("h.HIF", 2)],
            &source,
            &none,
            CollisionPolicy::Stop
        ),
        Err(TransferError::AmbiguousCompanion("h.HIF".into()))
    );
    let template = NameTemplate::parse("trip_{seq}").unwrap();
    let renamed = plan(
        TransferKind::Rename,
        vec![photo("K.HEIC", 5)],
        &source,
        &source.iter().map(|entry| fold_name(&entry.name)).collect(),
        CollisionPolicy::Stop,
        Some(&template),
    )
    .unwrap();
    assert_eq!(
        names(&renamed.bundles[0]),
        ["trip_1.HEIC", "trip_1.heic.xmp"]
    );
    // A JPEG and a HEIF sharing a stem without a RAW cannot both claim `M.xmp`.
    assert_eq!(
        copy(
            vec![photo("M.heif", 8)],
            &source,
            &none,
            CollisionPolicy::Stop
        ),
        Err(TransferError::AmbiguousCompanion("M.heif".into()))
    );
    // Without a sidecar each is a photo of its own.
    let lone = copy(
        vec![photo("N.HIF", 10)],
        &source,
        &none,
        CollisionPolicy::Stop,
    )
    .unwrap();
    assert_eq!(names(&lone.bundles[0]), ["N.HIF"]);
}

#[test]
fn ambiguous_companions_and_invalid_targets_are_refused() {
    let source = [entry("A.ARW", 1), entry("a.arw", 2), entry("A.JPG", 3)];
    assert_eq!(
        copy(
            vec![photo("A.ARW", 1)],
            &source,
            &HashSet::new(),
            CollisionPolicy::Skip
        ),
        Err(TransferError::AmbiguousCompanion("A.ARW".into()))
    );
    let none = HashSet::new();
    let only = [entry("A.ARW", 1)];
    for (photos, expected) in [
        (vec![], TransferError::EmptySelection),
        (
            vec![photo("A.tif", 1)],
            TransferError::NotRootArw("A.tif".into()),
        ),
        (
            vec![photo("x/A.ARW", 1)],
            TransferError::NotRootArw("x/A.ARW".into()),
        ),
        (
            vec![photo("C.ARW", 1)],
            TransferError::SourceMissing("C.ARW".into()),
        ),
        (
            vec![photo("A.ARW", 9)],
            TransferError::SourceChanged("A.ARW".into()),
        ),
        (
            vec![photo("A.ARW", 1), photo("A.ARW", 1)],
            TransferError::DuplicateSelection("A.ARW".into()),
        ),
    ] {
        assert_eq!(
            copy(photos, &only, &none, CollisionPolicy::Stop),
            Err(expected)
        );
    }
    for id in ["bad id", "op-src"] {
        assert_eq!(
            plan_transfer(PlanRequest {
                operation_id: id,
                kind: TransferKind::Move,
                photos: vec![photo("A.ARW", 1)],
                source: &only,
                occupied: &none,
                policy: CollisionPolicy::Stop,
                choices: &HashMap::new(),
                naming: None,
                sequence_start: 1,
                sequence_numbers: None,
                replaceable: &HashMap::new(),
                sync_decisions_sidecars_companions: true,
                extension: &crate::transfer::ExtensionChange::Keep,
            }),
            Err(TransferError::InvalidOperationId)
        );
    }
    // No count cap (FR-22): 100,001 bundles reach the per-photo checks.
    let many = vec![photo("A.ARW", 1); 100_001];
    assert_eq!(
        copy(many, &only, &none, CollisionPolicy::Stop),
        Err(TransferError::DuplicateSelection("A.ARW".into()))
    );
}

#[test]
fn collisions_stop_skip_or_keep_both_whole_bundles() {
    let source = [
        entry("A.ARW", 1),
        entry("A.JPG", 2),
        entry("B.ARW", 3),
        entry("C.ARW", 4),
    ];
    let occupied: HashSet<String> =
        ["a.jpg".to_owned(), "c.arw".to_owned(), "c-1.arw".to_owned()].into();
    let photos = vec![photo("A.ARW", 1), photo("B.ARW", 3), photo("C.ARW", 4)];
    assert_eq!(
        copy(photos.clone(), &source, &occupied, CollisionPolicy::Stop),
        Err(TransferError::Collision(vec![
            "A.JPG".into(),
            "C.ARW".into()
        ]))
    );
    let skipped = copy(photos.clone(), &source, &occupied, CollisionPolicy::Skip).unwrap();
    assert_eq!(skipped.skipped, ["A.ARW", "C.ARW"]);
    assert_eq!(skipped.bundles.len(), 1);
    assert_eq!(names(&skipped.bundles[0]), ["B.ARW"]);
    assert_eq!(
        skipped.bundles[0].files[0].staged_name,
        ".turbocull-copy-op-0-0.tmp"
    );
    let both = copy(photos, &source, &occupied, CollisionPolicy::KeepBoth).unwrap();
    assert!(both.skipped.is_empty());
    assert_eq!(names(&both.bundles[0]), ["A-1.ARW", "A-1.JPG"]);
    assert_eq!(names(&both.bundles[1]), ["B.ARW"]);
    assert_eq!(names(&both.bundles[2]), ["C-2.ARW"]);

    let case_twins = [entry("D.ARW", 5), entry("d.ARW", 6)];
    assert_eq!(
        copy(
            vec![photo("D.ARW", 5), photo("d.ARW", 6)],
            &case_twins,
            &HashSet::new(),
            CollisionPolicy::Stop
        ),
        Err(TransferError::Collision(vec!["d.ARW".into()]))
    );
}

#[test]
fn templates_name_bundles_in_capture_order_and_validate_results() {
    let source = [
        entry("DSC2.ARW", 1),
        entry("DSC2.JPG", 2),
        entry("DSC1.ARW", 3),
    ];
    let mut late = photo("DSC1.ARW", 3);
    late.capture_time = Some("2026:09:29 10:00:05".into());
    let template = NameTemplate::parse("trip_{seq:3}").unwrap();
    let named = plan(
        TransferKind::Move,
        vec![late.clone(), photo("DSC2.ARW", 1)],
        &source,
        &HashSet::new(),
        CollisionPolicy::Stop,
        Some(&template),
    )
    .unwrap();
    assert_eq!(names(&named.bundles[0]), ["trip_001.ARW", "trip_001.JPG"]);
    assert_eq!(names(&named.bundles[1]), ["trip_002.ARW"]);
    assert_eq!(named.bundles[1].files[0].source_name, "DSC1.ARW");

    let same = NameTemplate::parse("same").unwrap();
    assert_eq!(
        plan_transfer(PlanRequest {
            operation_id: "op",
            kind: TransferKind::Copy,
            photos: vec![photo("DSC2.ARW", 1), late.clone()],
            source: &source,
            occupied: &HashSet::new(),
            policy: CollisionPolicy::Stop,
            choices: &HashMap::new(),
            naming: Some(&same),
            sequence_start: 1,
            sequence_numbers: None,
            replaceable: &HashMap::new(),
            sync_decisions_sidecars_companions: true,
            extension: &crate::transfer::ExtensionChange::Keep,
        }),
        Err(TransferError::Collision(vec!["same.ARW".into()]))
    );
    let reserved = NameTemplate::parse("CON").unwrap();
    assert_eq!(
        plan(
            TransferKind::Copy,
            vec![late],
            &source,
            &HashSet::new(),
            CollisionPolicy::Stop,
            Some(&reserved)
        ),
        Err(TransferError::Naming(NamingError::InvalidName(
            "CON.ARW".into()
        )))
    );
}
