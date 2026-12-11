//! Ask and Replace collision handling, and leaf routing.

use super::*;

#[test]
fn ask_lists_each_colliding_bundle_then_applies_per_photo_choices() {
    let source = [
        entry("A.ARW", 1),
        entry("A.JPG", 2),
        entry("B.ARW", 3),
        entry("C.ARW", 4),
        entry("D.ARW", 5),
    ];
    let occupied: HashSet<String> = ["a.jpg", "c.arw", "d.arw"].map(str::to_owned).into();
    let replaceable: HashMap<String, (u64, Vec<u8>)> = [("C.ARW".to_owned(), (9, vec![9]))].into();
    let photos = vec![
        photo("D.ARW", 5),
        photo("C.ARW", 4),
        photo("B.ARW", 3),
        photo("A.ARW", 1),
    ];
    let request = |kind, choices: &HashMap<String, CollisionPolicy>| {
        plan_transfer(PlanRequest {
            operation_id: "op",
            kind,
            photos: photos.clone(),
            source: &source,
            occupied: &occupied,
            policy: CollisionPolicy::Ask,
            choices,
            naming: None,
            sequence_start: 1,
            sequence_numbers: None,
            replaceable: &replaceable,
            sync_decisions_sidecars_companions: true,
            extension: &crate::transfer::ExtensionChange::Keep,
        })
    };
    let asked = |source: &str, names: &[&str], replaceable| BundleCollision {
        source: source.into(),
        names: names.iter().map(|name| (*name).to_owned()).collect(),
        replaceable,
    };
    assert_eq!(
        request(TransferKind::Copy, &HashMap::new()),
        Err(TransferError::NeedsChoice(vec![
            asked("A.ARW", &["A.JPG"], false),
            asked("C.ARW", &["C.ARW"], true),
            asked("D.ARW", &["D.ARW"], false),
        ])),
        "every colliding bundle is listed in capture order, nothing is planned"
    );

    let partial: HashMap<String, CollisionPolicy> =
        [("A.ARW".to_owned(), CollisionPolicy::KeepBoth)].into();
    assert!(matches!(
        request(TransferKind::Copy, &partial),
        Err(TransferError::NeedsChoice(list)) if list.len() == 2 && list[0].source == "C.ARW"
    ));
    let choices: HashMap<String, CollisionPolicy> = [
        ("A.ARW".to_owned(), CollisionPolicy::KeepBoth),
        ("C.ARW".to_owned(), CollisionPolicy::Replace),
        ("D.ARW".to_owned(), CollisionPolicy::Skip),
    ]
    .into();
    let plan = request(TransferKind::Copy, &choices).unwrap();
    assert_eq!(plan.skipped, ["D.ARW"]);
    assert_eq!(names(&plan.bundles[0]), ["A-1.ARW", "A-1.JPG"]);
    assert_eq!(names(&plan.bundles[1]), ["B.ARW"]);
    assert_eq!(names(&plan.bundles[2]), ["C.ARW"]);
    assert!(plan.bundles[0].files[0].replaces.is_none());
    assert_eq!(plan.bundles[2].files[0].replaces.as_ref().unwrap().size, 9);

    let stop: HashMap<String, CollisionPolicy> =
        [("D.ARW".to_owned(), CollisionPolicy::Stop)].into();
    assert_eq!(
        request(TransferKind::Copy, &stop),
        Err(TransferError::Collision(vec!["D.ARW".into()])),
        "an explicit Stop still refuses the whole job"
    );
    let replace_d: HashMap<String, CollisionPolicy> =
        [("D.ARW".to_owned(), CollisionPolicy::Replace)].into();
    assert_eq!(
        request(TransferKind::Copy, &replace_d),
        Err(TransferError::Collision(vec!["D.ARW".into()])),
        "Replace of a file that is not replaceable still collides"
    );
    assert_eq!(
        request(TransferKind::Rename, &replace_d),
        Err(TransferError::ReplaceUnsupported)
    );
}

#[test]
fn replace_sets_aside_only_listed_exact_destination_files() {
    let source = [entry("A.ARW", 1), entry("A.JPG", 2), entry("B.ARW", 3)];
    let occupied: HashSet<String> =
        ["a.arw".to_owned(), "a.jpg".to_owned(), "b.arw".to_owned()].into();
    let replaceable: HashMap<String, (u64, Vec<u8>)> = [
        ("A.ARW".to_owned(), (70, vec![7])),
        ("A.JPG".to_owned(), (80, vec![8])),
    ]
    .into();
    let request = |photos, kind, replaceable| {
        plan_transfer(PlanRequest {
            operation_id: "op",
            kind,
            photos,
            source: &source,
            occupied: &occupied,
            policy: CollisionPolicy::Replace,
            choices: &HashMap::new(),
            naming: None,
            sequence_start: 1,
            sequence_numbers: None,
            replaceable,
            sync_decisions_sidecars_companions: true,
            extension: &crate::transfer::ExtensionChange::Keep,
        })
    };
    let plan = request(vec![photo("A.ARW", 1)], TransferKind::Move, &replaceable).unwrap();
    assert_eq!(
        plan.bundles[0].files[0].replaces,
        Some(ReplacedFile {
            set_aside_name: ".turbocull-replaced-op-0-0.tmp".into(),
            size: 70,
            version: vec![7],
        })
    );
    assert_eq!(plan.bundles[0].files[1].replaces.as_ref().unwrap().size, 80);
    let bytes = plan.to_json();
    assert_eq!(TransferPlan::from_json(&bytes).unwrap(), plan);
    let text = String::from_utf8(bytes).unwrap();
    for (from, to) in [
        ("replaced-op-0-1.tmp", "replaced-op-0-0.tmp"),
        ("\"version\":\"07\"", "\"version\":\"\""),
        ("\"kind\":\"move\"", "\"kind\":\"rename\""),
        ("\"version\":6", "\"version\":2"),
    ] {
        assert!(text.contains(from), "{from}");
        assert_eq!(
            TransferPlan::from_json(text.replacen(from, to, 1).as_bytes()),
            Err(TransferError::InvalidPlan),
            "{from}"
        );
    }

    assert_eq!(
        request(vec![photo("B.ARW", 3)], TransferKind::Copy, &replaceable),
        Err(TransferError::Collision(vec!["B.ARW".into()])),
        "an occupied name without a replaceable file still collides"
    );
    let lower: HashMap<String, (u64, Vec<u8>)> = [("a.arw".to_owned(), (70, vec![7]))].into();
    assert!(matches!(
        request(vec![photo("A.ARW", 1)], TransferKind::Copy, &lower),
        Err(TransferError::Collision(_))
    ));
    assert_eq!(
        request(vec![photo("A.ARW", 1)], TransferKind::Rename, &replaceable),
        Err(TransferError::ReplaceUnsupported)
    );
    let twins = [entry("D.ARW", 5), entry("d.ARW", 6)];
    let twin_replaceable: HashMap<String, (u64, Vec<u8>)> =
        [("d.ARW".to_owned(), (1, vec![1]))].into();
    assert_eq!(
        plan_transfer(PlanRequest {
            operation_id: "op",
            kind: TransferKind::Copy,
            photos: vec![photo("D.ARW", 5), photo("d.ARW", 6)],
            source: &twins,
            occupied: &HashSet::new(),
            policy: CollisionPolicy::Replace,
            choices: &HashMap::new(),
            naming: None,
            sequence_start: 1,
            sequence_numbers: None,
            replaceable: &twin_replaceable,
            sync_decisions_sidecars_companions: true,
            extension: &crate::transfer::ExtensionChange::Keep,
        }),
        Err(TransferError::Collision(vec!["d.ARW".into()])),
        "two incoming files never replace each other"
    );
}

#[test]
fn leaf_routing_groups_by_folder_and_keeps_one_job_wide_sequence() {
    let mut first = photo("C.ARW", 1);
    first.capture_time = Some("2026:09:28 23:59:59".into());
    let mut second = photo("A.ARW", 2);
    second.capture_time = Some("2026:09:29 08:00:00".into());
    let mut third = photo("B.ARW", 3);
    third.capture_time = Some("2026:09:29 09:00:00".into());
    let mut unknown = photo("D.ARW", 4);
    unknown.capture_time = None;
    let photos = vec![third.clone(), unknown, second.clone(), first.clone()];

    let by_date = NameTemplate::parse("{date}").unwrap();
    assert!(matches!(
        route_leaves(&photos, &by_date, 1),
        Err(TransferError::Naming(NamingError::MissingField { .. }))
    ));
    let known = vec![third.clone(), second.clone(), first];
    let routes = route_leaves(&known, &by_date, 1).unwrap();
    assert_eq!(
        routes
            .iter()
            .map(|(leaf, members)| (
                leaf.as_str(),
                members
                    .iter()
                    .map(|index| known[*index].relative_path.as_str())
                    .collect::<Vec<_>>()
            ))
            .collect::<Vec<_>>(),
        [
            ("2026-09-28", vec!["C.ARW"]),
            ("2026-09-29", vec!["A.ARW", "B.ARW"])
        ]
    );

    // A named zone moves the destination folder with the offset in force at each photo's
    // own instant: unshifted these three photos split across two dates, and read as
    // Honolulu time they are all one evening.
    let shifted = by_date.with_time_shift(Some(
        crate::naming::TimeShift::parse("UTC", "Pacific/Honolulu").unwrap(),
    ));
    assert_eq!(
        route_leaves(&known, &shifted, 1).unwrap(),
        [("2026-09-28".to_owned(), vec![2, 1, 0])]
    );

    let numbers = sequence_numbers(&photos, 10);
    assert_eq!(numbers["C.ARW"], 10);
    assert_eq!(numbers["A.ARW"], 11);
    assert_eq!(numbers["B.ARW"], 12);
    assert_eq!(numbers["D.ARW"], 13, "Unknown capture time sorts last");
    let source = [entry("A.ARW", 2), entry("B.ARW", 3)];
    let template = NameTemplate::parse("trip_{seq}").unwrap();
    let later_leaf = plan_transfer(PlanRequest {
        operation_id: "op",
        kind: TransferKind::Copy,
        photos: vec![third, second],
        source: &source,
        occupied: &HashSet::new(),
        policy: CollisionPolicy::Stop,
        choices: &HashMap::new(),
        naming: Some(&template),
        sequence_start: 10,
        sequence_numbers: Some(&numbers),
        replaceable: &HashMap::new(),
        sync_decisions_sidecars_companions: true,
        extension: &crate::transfer::ExtensionChange::Keep,
    })
    .unwrap();
    assert_eq!(names(&later_leaf.bundles[0]), ["trip_11.ARW"]);
    assert_eq!(names(&later_leaf.bundles[1]), ["trip_12.ARW"]);

    let case_twins = ["Trip", "trip"];
    let mut twin_photos = Vec::new();
    for (index, name) in ["E.ARW", "F.ARW"].into_iter().enumerate() {
        let mut photo = photo(name, 5);
        photo.camera_model = Some(case_twins[index].into());
        twin_photos.push(photo);
    }
    let by_model = NameTemplate::parse("{model}").unwrap();
    let routes = route_leaves(&twin_photos, &by_model, 1).unwrap();
    assert_eq!(
        routes.len(),
        1,
        "leaves differing only in case are one folder"
    );
    assert_eq!(routes[0].1.len(), 2);
    let bad = NameTemplate::parse("CON").unwrap();
    assert!(matches!(
        route_leaves(&twin_photos, &bad, 1),
        Err(TransferError::Naming(NamingError::InvalidName(_)))
    ));
    assert_eq!(
        route_leaves(&[], &by_model, 1),
        Err(TransferError::EmptySelection)
    );
}
