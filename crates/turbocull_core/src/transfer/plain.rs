//! Plans of plain file jobs (design 10.5, PLF-04..PLF-06): every supported photo in the
//! source root with its companions and sidecars, planned from directory metadata. A rename
//! template with a capture field reads each photo's EXIF head once; the plan keeps only the
//! names, never those fields. The photos carry no matching key and no decision.

use super::*;

/// The matching-key field of a plain job's photos: they are never identified, so they have
/// none. Plans need a non-empty value; nothing matches photos by it.
pub const PLAIN_UNREAD_KEY: &str = "plain-unread";

/// A plain job's plan and the root files it leaves in place.
#[derive(Clone, Debug, PartialEq)]
pub struct PlainPlan {
    pub plan: TransferPlan,
    /// Root files that are no photo and no companion, by name (PLF-04). TurboCull's own
    /// `.turbocull*` files are not listed.
    pub left_in_place: Vec<String>,
}

/// One plain job: Copy or Move into another folder, or Rename in the source folder.
pub struct PlainRequest<'a> {
    pub operation_id: &'a str,
    pub kind: TransferKind,
    /// Every regular file in the source root, each with its real size and version.
    pub source: &'a [SourceEntry],
    /// [`fold_name`] values in the destination folder (the source folder for Rename).
    pub occupied: &'a HashSet<String>,
    /// New names for Copy + Rename, Move + Rename and Rename; `None` keeps the names.
    pub naming: Option<&'a NameTemplate>,
    pub sequence_start: u64,
    /// How taken names are settled (PLF-12): [`CollisionPolicy::Ask`] plans nothing and lists
    /// every colliding bundle; `choices` (by source name) override it per photo.
    pub policy: CollisionPolicy,
    pub choices: &'a HashMap<String, CollisionPolicy>,
    /// Names Overwrite may replace, with the size and version seen while planning.
    pub replaceable: &'a HashMap<String, (u64, Vec<u8>)>,
}

/// The photos of a plain job: every supported root photo except a JPEG or HEIF with a
/// same-stem RAW, which is that RAW's companion. Nothing is read from the files.
pub fn plain_photos(source: &[SourceEntry]) -> Vec<TransferPhoto> {
    let raw_stems: HashSet<String> = source
        .iter()
        .filter_map(|entry| match PhotoFormat::of(&entry.name)? {
            (format, length) if !format.is_rendered() => {
                Some(fold_name(&entry.name[..entry.name.len() - length]))
            }
            _ => None,
        })
        .collect();
    source
        .iter()
        .filter(|entry| match PhotoFormat::of(&entry.name) {
            Some((format, length)) => {
                !format.is_rendered()
                    || !raw_stems.contains(&fold_name(&entry.name[..entry.name.len() - length]))
            }
            None => false,
        })
        .map(unread_photo)
        .collect()
}

/// Gives `photo` the capture fields a rename template reads (PLF-06).
pub fn with_capture_fields(photo: &mut TransferPhoto, metadata: CameraMetadata) {
    photo.capture_time = metadata.capture_time;
    photo.capture_subsec = metadata.capture_subsec;
    photo.capture_offset = metadata.capture_offset;
    photo.camera_model = metadata.model;
    photo.camera_serial = metadata.camera_serial;
    photo.iso = metadata.exposure.iso_column();
    photo.aperture = metadata.exposure.aperture_column();
    photo.exposure_seconds = metadata.exposure.exposure_seconds_column();
    photo.focal_length_mm = metadata.exposure.focal_length_column();
}

/// Plans a plain job for `photos` (from [`plain_photos`], with capture fields when the
/// template reads them). Taken names follow the request's policy and choices, as in a culling
/// job. A Rename leaves out photos whose names do not change. The returned plan holds no
/// capture field.
pub fn plan_plain(
    request: PlainRequest<'_>,
    photos: Vec<TransferPhoto>,
) -> Result<PlainPlan, TransferError> {
    let PlainRequest {
        operation_id,
        kind,
        source,
        occupied,
        naming,
        sequence_start,
        policy,
        choices,
        replaceable,
    } = request;
    if kind == TransferKind::Rename && naming.is_none() {
        return Err(TransferError::InvalidPlan);
    }
    let (none, unreplaceable, nothing) = (HashMap::new(), HashMap::new(), HashSet::new());
    let request = |kind, photos, occupied, naming, policy, choices, replaceable| PlanRequest {
        operation_id,
        kind,
        photos,
        source,
        occupied,
        policy,
        choices,
        naming,
        sequence_start,
        sequence_numbers: None,
        replaceable,
        sync_decisions_sidecars_companions: true,
        extension: &ExtensionChange::Keep,
    };
    // Every bundle as it is, to find the files that are no photo and no companion.
    let bundled = plan_transfer(request(
        TransferKind::Copy,
        photos.clone(),
        &nothing,
        None,
        CollisionPolicy::Stop,
        &none,
        &unreplaceable,
    ))?;
    let mut plan = plan_transfer(request(
        kind,
        photos,
        occupied,
        naming,
        policy,
        choices,
        replaceable,
    ))?;
    for bundle in &mut plan.bundles {
        with_capture_fields(&mut bundle.photo, CameraMetadata::default());
    }
    let planned: HashSet<&str> = bundled
        .bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .map(|file| file.source_name.as_str())
        .collect();
    let mut left_in_place: Vec<String> = source
        .iter()
        .map(|entry| entry.name.as_str())
        .filter(|name| !planned.contains(name) && !name.starts_with(".turbocull"))
        .map(str::to_owned)
        .collect();
    left_in_place.sort();
    Ok(PlainPlan {
        plan,
        left_in_place,
    })
}

fn unread_photo(entry: &SourceEntry) -> TransferPhoto {
    TransferPhoto {
        metadata_hash: PLAIN_UNREAD_KEY.into(),
        relative_path: entry.name.clone(),
        original_filename: None,
        capture_time: None,
        capture_subsec: None,
        capture_offset: None,
        camera_model: None,
        camera_serial: None,
        file_size: i64::try_from(entry.size).ok(),
        iso: None,
        aperture: None,
        exposure_seconds: None,
        focal_length_mm: None,
        rating: 0,
        tagged: false,
        created_at: 0,
        updated_at: 0,
        file_version: entry.version.clone(),
        stack: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> SourceEntry {
        SourceEntry {
            name: name.into(),
            size: name.len() as u64,
            version: vec![1],
        }
    }

    fn plain(
        kind: TransferKind,
        source: &[SourceEntry],
        occupied: &HashSet<String>,
        naming: Option<&NameTemplate>,
    ) -> Result<PlainPlan, TransferError> {
        settled(
            kind,
            source,
            occupied,
            naming,
            CollisionPolicy::Stop,
            &HashMap::new(),
        )
    }

    fn settled(
        kind: TransferKind,
        source: &[SourceEntry],
        occupied: &HashSet<String>,
        naming: Option<&NameTemplate>,
        policy: CollisionPolicy,
        replaceable: &HashMap<String, (u64, Vec<u8>)>,
    ) -> Result<PlainPlan, TransferError> {
        let request = PlainRequest {
            operation_id: "plain-1",
            kind,
            source,
            occupied,
            naming,
            sequence_start: 1,
            policy,
            choices: &HashMap::new(),
            replaceable,
        };
        plan_plain(request, plain_photos(source))
    }

    fn bundles(plan: &PlainPlan) -> Vec<Vec<&str>> {
        plan.plan
            .bundles
            .iter()
            .map(|bundle| {
                bundle
                    .files
                    .iter()
                    .map(|file| file.destination_name.as_str())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_root_photo_travels_with_its_companions_and_other_files_stay() {
        let source: Vec<_> = [
            "A.ARW",
            "A.JPG",
            "A.ARW.xmp",
            "B.jpg",
            "B.xmp",
            "C.HIF",
            "notes.txt",
            ".turbocull-copy-x-0-0.tmp",
        ]
        .map(entry)
        .into();
        let plan = plain(TransferKind::Copy, &source, &HashSet::new(), None).unwrap();
        assert_eq!(
            bundles(&plan),
            [
                vec!["A.ARW", "A.ARW.xmp", "A.JPG"],
                vec!["B.jpg", "B.xmp"],
                vec!["C.HIF"]
            ]
        );
        assert_eq!(plan.left_in_place, ["notes.txt"]);
        assert!(plan.plan.bundles.iter().all(|bundle| {
            bundle.photo.metadata_hash == PLAIN_UNREAD_KEY && bundle.photo.capture_time.is_none()
        }));
        let decoded = TransferPlan::from_json(&plan.plan.to_json()).unwrap();
        assert_eq!(decoded, plan.plan, "the plan survives the journal");
    }

    #[test]
    fn a_taken_name_or_an_empty_folder_plans_nothing() {
        let source: Vec<_> = ["A.ARW", "A.JPG", "B.ARW"].map(entry).into();
        let occupied = HashSet::from(["a.jpg".to_owned(), "b.arw".to_owned()]);
        assert_eq!(
            plain(TransferKind::Move, &source, &occupied, None),
            Err(TransferError::Collision(vec![
                "A.JPG".into(),
                "B.ARW".into()
            ]))
        );
        assert_eq!(
            plain(
                TransferKind::Copy,
                &[entry("notes.txt")],
                &HashSet::new(),
                None
            ),
            Err(TransferError::EmptySelection)
        );
        assert_eq!(
            plain(TransferKind::Rename, &source, &HashSet::new(), None),
            Err(TransferError::InvalidPlan),
            "a rename needs a template"
        );
    }

    /// PLF-12: taken names are asked, then skipped, given `-n` names or overwritten.
    #[test]
    fn taken_names_are_asked_then_skipped_renamed_or_replaced() {
        let source: Vec<_> = ["A.ARW", "A.JPG", "B.ARW"].map(entry).into();
        let occupied = HashSet::from(["a.jpg".to_owned()]);
        let none = HashMap::new();
        let ask = settled(
            TransferKind::Copy,
            &source,
            &occupied,
            None,
            CollisionPolicy::Ask,
            &none,
        );
        assert_eq!(
            ask,
            Err(TransferError::NeedsChoice(vec![BundleCollision {
                source: "A.ARW".into(),
                names: vec!["A.JPG".into()],
                replaceable: false,
            }]))
        );
        let skip = settled(
            TransferKind::Move,
            &source,
            &occupied,
            None,
            CollisionPolicy::Skip,
            &none,
        )
        .unwrap();
        assert_eq!(bundles(&skip), [vec!["B.ARW"]]);
        assert_eq!(skip.plan.skipped, ["A.ARW"]);
        assert!(
            skip.left_in_place.is_empty(),
            "a skipped photo is no other file"
        );
        let rename = settled(
            TransferKind::Copy,
            &source,
            &occupied,
            None,
            CollisionPolicy::KeepBoth,
            &none,
        )
        .unwrap();
        assert_eq!(
            bundles(&rename),
            [vec!["A-1.ARW", "A-1.JPG"], vec!["B.ARW"]]
        );
        let replaceable = HashMap::from([("A.JPG".to_owned(), (7, vec![9]))]);
        let replace = settled(
            TransferKind::Copy,
            &source,
            &occupied,
            None,
            CollisionPolicy::Replace,
            &replaceable,
        )
        .unwrap();
        let prior = replace.plan.bundles[0].files[1].replaces.as_ref().unwrap();
        assert_eq!((prior.size, prior.version.clone()), (7, vec![9]));
        assert_eq!(
            TransferPlan::from_json(&replace.plan.to_json()).unwrap(),
            replace.plan,
            "the set-aside name survives the journal"
        );
    }

    /// PLF-06: capture fields name the files, then the plan keeps only the names.
    #[test]
    fn a_rename_uses_capture_fields_once_and_keeps_only_the_names() {
        let source: Vec<_> = ["A.ARW", "A.JPG", "B.ARW", "1.ARW", "notes.txt"]
            .map(entry)
            .into();
        let occupied: HashSet<String> = source.iter().map(|entry| fold_name(&entry.name)).collect();
        let template = NameTemplate::parse("{date}_{seq}").unwrap();
        let mut photos = plain_photos(&source);
        for (photo, second) in photos.iter_mut().zip([3, 1, 2]) {
            with_capture_fields(
                photo,
                CameraMetadata {
                    model: Some("cam".into()),
                    capture_time: Some(format!("2026:09:29 12:00:0{second}")),
                    ..CameraMetadata::default()
                },
            );
        }
        let request = PlainRequest {
            operation_id: "plain-1",
            kind: TransferKind::Rename,
            source: &source,
            occupied: &occupied,
            naming: Some(&template),
            sequence_start: 1,
            policy: CollisionPolicy::Stop,
            choices: &HashMap::new(),
            replaceable: &HashMap::new(),
        };
        let plan = plan_plain(request, photos).unwrap();
        assert_eq!(
            bundles(&plan),
            [
                vec!["2026-09-29_1.ARW"],
                vec!["2026-09-29_2.ARW"],
                vec!["2026-09-29_3.ARW", "2026-09-29_3.JPG"]
            ],
            "capture order numbers the photos"
        );
        assert_eq!(plan.left_in_place, ["notes.txt"]);
        assert!(plan.plan.bundles.iter().all(|bundle| {
            let photo = &bundle.photo;
            photo.capture_time.is_none() && photo.camera_model.is_none()
        }));

        // A name-only template needs no capture field; unchanged names are left out.
        let template = NameTemplate::parse("{name}").unwrap();
        assert!(!template.reads_capture_fields());
        assert!(
            NameTemplate::parse("{seq:3}_x")
                .map(|t| !t.reads_capture_fields())
                .unwrap()
        );
        assert!(
            NameTemplate::parse("{name}_{iso}")
                .unwrap()
                .reads_capture_fields()
        );
        let unchanged = plain(TransferKind::Rename, &source, &occupied, Some(&template)).unwrap();
        assert!(unchanged.plan.bundles.is_empty());
    }
}
