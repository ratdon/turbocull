//! Rename planning and the journal plan format.

use super::*;

#[test]
fn renames_vacate_their_own_names_so_swaps_and_case_changes_plan() {
    let source = [entry("1.ARW", 1), entry("2.ARW", 2), entry("C.ARW", 3)];
    let occupied: HashSet<String> = source.iter().map(|e| fold_name(&e.name)).collect();
    let mut one = photo("1.ARW", 1);
    one.capture_time = Some("2026:09:29 10:00:01".into());
    let mut two = photo("2.ARW", 2);
    two.capture_time = Some("2026:09:29 10:00:00".into());
    let sequence = NameTemplate::parse("{seq}").unwrap();
    let request = |photos, naming, policy| {
        plan(
            TransferKind::Rename,
            photos,
            &source,
            &occupied,
            policy,
            naming,
        )
    };
    let unchanged = request(vec![one.clone()], None, CollisionPolicy::Stop).unwrap();
    assert!(unchanged.bundles.is_empty());
    let swapped = request(
        vec![one.clone(), two.clone()],
        Some(&sequence),
        CollisionPolicy::Stop,
    )
    .unwrap();
    assert_eq!(
        swapped
            .bundles
            .iter()
            .map(|bundle| (
                bundle.files[0].source_name.as_str(),
                bundle.files[0].destination_name.as_str()
            ))
            .collect::<Vec<_>>(),
        [("2.ARW", "1.ARW"), ("1.ARW", "2.ARW")]
    );
    assert!(
        swapped.bundles[0].files[0]
            .staged_name
            .starts_with(".turbocull-rename-op-")
    );
    assert_eq!(
        request(vec![two.clone()], Some(&sequence), CollisionPolicy::Skip)
            .unwrap()
            .skipped,
        ["2.ARW"]
    );

    let to_c = NameTemplate::parse("C").unwrap();
    assert_eq!(
        request(vec![one.clone()], Some(&to_c), CollisionPolicy::Stop),
        Err(TransferError::Collision(vec!["C.ARW".into()]))
    );
    let letter = NameTemplate::parse("c").unwrap();
    let keep_both = request(vec![one], Some(&letter), CollisionPolicy::KeepBoth).unwrap();
    assert_eq!(names(&keep_both.bundles[0]), ["c-1.ARW"]);
}

#[test]
fn renames_do_not_repeat_date_and_time_already_in_the_name() {
    let source = [
        entry("2026-02-26_145940_A.ARW", 1),
        entry("2026-02-26_145940_A.JPG", 2),
        entry("20260226_145941_B.ARW", 3),
    ];
    let occupied: HashSet<String> = source.iter().map(|e| fold_name(&e.name)).collect();
    let mut done = photo("2026-02-26_145940_A.ARW", 1);
    done.capture_time = Some("2026:02:26 14:59:40".into());
    let mut other = photo("20260226_145941_B.ARW", 3);
    other.capture_time = Some("2026:02:26 14:59:40".into());
    let template = NameTemplate::parse("{date}_{time}_{name}").unwrap();
    let guarded = plan(
        TransferKind::Rename,
        vec![done.clone(), other.clone()],
        &source,
        &occupied,
        CollisionPolicy::Stop,
        Some(&template),
    )
    .unwrap();
    assert_eq!(guarded.bundles.len(), 1);
    assert_eq!(names(&guarded.bundles[0]), ["2026-02-26_145940_B.ARW"]);
    let off = template.with_repeat_guard(false);
    let repeated = plan(
        TransferKind::Rename,
        vec![done],
        &source,
        &occupied,
        CollisionPolicy::Stop,
        Some(&off),
    )
    .unwrap();
    assert_eq!(
        names(&repeated.bundles[0]),
        [
            "2026-02-26_145940_2026-02-26_145940_A.ARW",
            "2026-02-26_145940_2026-02-26_145940_A.JPG"
        ]
    );
}

#[test]
fn journal_plan_round_trips_and_rejects_tampering() {
    let source = [entry("A.ARW", 1), entry("A.JPG", 2)];
    let template = NameTemplate::parse("new").unwrap();
    let mut grouped = photo("A.ARW", 1);
    grouped.stack = Some(TransferStack {
        id: "g7".into(),
        order: 3,
        collapsed: true,
        user_modified: false,
        created_at: 5,
        updated_at: 6,
    });
    let mut plan = plan(
        TransferKind::Move,
        vec![grouped],
        &source,
        &HashSet::new(),
        CollisionPolicy::Stop,
        Some(&template),
    )
    .unwrap();
    assert_eq!(plan.decisions, DecisionChoice::KeepNewest);
    plan.decisions = DecisionChoice::UseSource;
    let bytes = plan.to_json();
    assert_eq!(TransferPlan::from_json(&bytes).unwrap(), plan);

    let text = String::from_utf8(bytes).unwrap();
    for (from, to) in [
        (".turbocull-copy-op-0-1.tmp", "../escape.tmp"),
        ("\"destination\":\"new.JPG\"", "\"destination\":\"new.ARW\""),
        (
            "\"destination\":\"new.ARW\"",
            "\"destination\":\"x/new.ARW\"",
        ),
        ("\"rating\":4", "\"rating\":6"),
        ("\"version\":6", "\"version\":7"),
        ("\"version\":6", "\"version\":5"),
        ("\"version\":6", "\"version\":3"),
        ("\"direct\":false", "\"direct\":true"),
        ("\"direct\":false", "\"direct\":0"),
        ("\"decisions\":\"use_source\"", "\"decisions\":\"ask\""),
        ("\"decisions\":\"use_source\"", "\"decisions\":null"),
        ("\"order\":3", "\"order\":-1"),
        ("\"id\":\"g7\"", "\"id\":\"\""),
        ("\"collapsed\":true", "\"collapsed\":1"),
        ("\"kind\":\"move\"", "\"kind\":\"delete\""),
        ("\"source_version\":\"01\"", "\"source_version\":\"02\""),
    ] {
        assert!(text.contains(from), "{from}");
        assert_eq!(
            TransferPlan::from_json(text.replacen(from, to, 1).as_bytes()),
            Err(TransferError::InvalidPlan),
            "{from}"
        );
    }
    assert_eq!(
        TransferPlan::from_json(b"not json"),
        Err(TransferError::InvalidPlan)
    );
    let tidy = |text: String| {
        text.replace(",,", ",")
            .replace("{,", "{")
            .replace(",}", "}")
    };
    let version_five = tidy(
        text.replacen("\"version\":6", "\"version\":5", 1)
            .replace("\"direct\":false", ""),
    );
    let decoded =
        TransferPlan::from_json(version_five.as_bytes()).expect("a version 5 plan still reads");
    assert_eq!(decoded, plan);
    let version_four = tidy(
        version_five
            .replacen("\"version\":5", "\"version\":4", 1)
            .replacen("\"decisions\":\"use_source\"", "", 1),
    );
    assert_eq!(
        TransferPlan::from_json(
            version_five
                .replacen("\"version\":5", "\"version\":4", 1)
                .as_bytes()
        ),
        Err(TransferError::InvalidPlan),
        "a version 4 plan has no decision choice"
    );
    let decoded =
        TransferPlan::from_json(version_four.as_bytes()).expect("a version 4 plan still reads");
    assert_eq!(decoded.decisions, DecisionChoice::KeepNewest);
    assert_eq!(decoded.bundles, plan.bundles);
    let older = tidy(
        version_four
            .replacen("\"version\":4", "\"version\":3", 1)
            .replacen(
                &format!(
                    "\"stack\":{}",
                    plan.bundles[0].photo.stack.as_ref().unwrap().to_json()
                ),
                "",
                1,
            ),
    );
    let decoded = TransferPlan::from_json(older.as_bytes()).expect("a version 3 plan still reads");
    assert_eq!(decoded.bundles[0].photo.stack, None);
}

#[test]
fn renames_skip_the_temporary_name_unless_the_new_name_is_an_old_name_in_the_job() {
    let source = [entry("2.ARW", 1), entry("3.ARW", 2), entry("3.JPG", 3)];
    let occupied: HashSet<String> = source.iter().map(|e| fold_name(&e.name)).collect();
    let mut two = photo("2.ARW", 1);
    two.capture_time = Some("2026:09:29 10:00:00".into());
    let mut three = photo("3.ARW", 2);
    three.capture_time = Some("2026:09:29 10:00:01".into());
    let sequence = NameTemplate::parse("{seq}").unwrap();
    let renamed = plan(
        TransferKind::Rename,
        vec![three, two],
        &source,
        &occupied,
        CollisionPolicy::Stop,
        Some(&sequence),
    )
    .unwrap();
    let marks: Vec<(&str, &str, bool)> = renamed
        .bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .map(|file| {
            (
                file.source_name.as_str(),
                file.destination_name.as_str(),
                file.direct,
            )
        })
        .collect();
    assert_eq!(
        marks,
        [
            ("2.ARW", "1.ARW", true),
            ("3.ARW", "2.ARW", false),
            ("3.JPG", "2.JPG", true),
        ]
    );
    let bytes = renamed.to_json();
    assert_eq!(TransferPlan::from_json(&bytes).unwrap(), renamed);
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(
        TransferPlan::from_json(
            text.replacen("\"direct\":false", "\"direct\":true", 1)
                .as_bytes()
        ),
        Err(TransferError::InvalidPlan),
        "a new name that is an old name in the job must use its temporary name"
    );

    let source = [entry("X.ARW", 1)];
    let occupied: HashSet<String> = source.iter().map(|e| fold_name(&e.name)).collect();
    let letter = NameTemplate::parse("x").unwrap();
    let case_only = plan(
        TransferKind::Rename,
        vec![photo("X.ARW", 1)],
        &source,
        &occupied,
        CollisionPolicy::Stop,
        Some(&letter),
    )
    .unwrap();
    assert_eq!(names(&case_only.bundles[0]), ["x.ARW"]);
    assert!(!case_only.bundles[0].files[0].direct);
}
