use super::*;

fn plan_with(
    kind: TransferKind,
    photos: Vec<TransferPhoto>,
    source: &[SourceEntry],
    naming: Option<&NameTemplate>,
    extension: &ExtensionChange,
) -> Result<TransferPlan, TransferError> {
    let occupied: HashSet<String> = if kind == TransferKind::Rename {
        source.iter().map(|entry| fold_name(&entry.name)).collect()
    } else {
        HashSet::new()
    };
    plan_transfer(PlanRequest {
        operation_id: "op",
        kind,
        photos,
        source,
        occupied: &occupied,
        policy: CollisionPolicy::Stop,
        choices: &HashMap::new(),
        naming,
        sequence_start: 1,
        sequence_numbers: None,
        replaceable: &HashMap::new(),
        sync_decisions_sidecars_companions: true,
        extension,
    })
}

#[test]
fn a_custom_extension_must_be_one_supported_photo_extension_and_keeps_its_case() {
    assert_eq!(
        ExtensionChange::custom(" .ARW "),
        Ok(ExtensionChange::Custom("ARW".into()))
    );
    assert_eq!(
        ExtensionChange::custom("jpeg"),
        Ok(ExtensionChange::Custom("jpeg".into()))
    );
    for refused in ["", ".", "txt", "tar.arw", "a/arw"] {
        assert!(
            matches!(
                ExtensionChange::custom(refused),
                Err(TransferError::InvalidExtension(_))
            ),
            "{refused}"
        );
    }
    let arw = ExtensionChange::Custom("ARW".into());
    assert_eq!(arw.apply(".dng"), ".ARW");
    assert_eq!(
        arw.apply(".jpg"),
        ".jpg",
        "another kind keeps its extension"
    );
    assert_eq!(ExtensionChange::Lower.apply(".JPG"), ".jpg");
    assert_eq!(ExtensionChange::Upper.apply(".heic"), ".HEIC");
    assert_eq!(ExtensionChange::Keep.apply(".Arw"), ".Arw");
}

#[test]
fn rename_changes_only_the_primary_extension_and_leaves_other_kinds_out() {
    let source = [
        entry("DSC1.dng", 1),
        entry("DSC1.JPG", 2),
        entry("DSC1.xmp", 3),
        entry("DSC2.jpg", 4),
    ];
    let keep_name = NameTemplate::parse("{name}").unwrap();
    let plan = plan_with(
        TransferKind::Rename,
        vec![photo("DSC1.dng", 1), photo("DSC2.jpg", 4)],
        &source,
        Some(&keep_name),
        &ExtensionChange::Custom("ARW".into()),
    )
    .unwrap();
    assert_eq!(
        plan.bundles.len(),
        1,
        "the unchanged JPEG photo is not planned"
    );
    assert_eq!(
        names(&plan.bundles[0]),
        ["DSC1.ARW", "DSC1.JPG", "DSC1.xmp"]
    );

    let upper = plan_with(
        TransferKind::Rename,
        vec![photo("DSC2.jpg", 4), photo("DSC1.dng", 1)],
        &source,
        Some(&keep_name),
        &ExtensionChange::Upper,
    )
    .unwrap();
    let mut planned: Vec<Vec<&str>> = upper.bundles.iter().map(names).collect();
    planned.sort();
    assert_eq!(
        planned,
        [vec!["DSC1.DNG", "DSC1.JPG", "DSC1.xmp"], vec!["DSC2.JPG"]],
        "a letter-case-only change is planned through the photo's own vacated name"
    );
}

#[test]
fn copy_without_new_names_still_changes_the_extension_and_refuses_an_unsupported_one() {
    let source = [entry("A.ARW", 1), entry("A.JPG", 2)];
    let plan = plan_with(
        TransferKind::Copy,
        vec![photo("A.ARW", 1)],
        &source,
        None,
        &ExtensionChange::Lower,
    )
    .unwrap();
    assert_eq!(names(&plan.bundles[0]), ["A.arw", "A.JPG"]);
    assert!(matches!(
        plan_with(
            TransferKind::Copy,
            vec![photo("A.ARW", 1)],
            &source,
            None,
            &ExtensionChange::Custom("txt".into()),
        ),
        Err(TransferError::InvalidExtension(text)) if text == "txt"
    ));
}
