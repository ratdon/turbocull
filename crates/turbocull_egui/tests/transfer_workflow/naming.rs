//! Rename swaps, exposure-based names and per-photo collision choices.

use super::*;

#[test]
fn rename_swaps_names_and_moves_decisions_with_companions() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let one = arw(5, 10);
    let two = arw(4, 20);
    fs::write(folder.join("1.ARW"), &one).unwrap();
    fs::write(folder.join("1.JPG"), b"jpeg of one").unwrap();
    fs::write(folder.join("2.ARW"), &two).unwrap();
    fs::write(folder.join("keep.ARW"), arw(6, 30)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    rate(&mut session, &all[1], PhotoDecision::Rating(1));
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let sequence = NameTemplate::parse("{seq}").unwrap();
    let none = HashMap::new();
    assert!(matches!(
        session.rename_selection(
            &all[..2],
            &sequence,
            1,
            CollisionPolicy::Stop,
            &none,
            false,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {}
        ),
        Err(FolderSessionError::ReadOnlySource)
    ));
    let to_keep = NameTemplate::parse("keep").unwrap();
    assert!(matches!(
        session.rename_selection(&all[..1], &to_keep, 1, CollisionPolicy::Stop, &none, true, true, &turbocull_core::transfer::ExtensionChange::Keep, &turbocull_core::jobs::CancellationToken::default(), |_| {}),
        Err(FolderSessionError::Transfer(TransferError::Collision(names))) if names == ["keep.ARW"]
    ));

    let report = session
        .rename_selection(
            &all[..2],
            &sequence,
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
    assert_eq!(
        report.renamed,
        [
            ("2.ARW".into(), "1.ARW".into()),
            ("1.ARW".into(), "2.ARW".into())
        ]
    );
    assert_eq!(fs::read(folder.join("1.ARW")).unwrap(), two);
    assert_eq!(fs::read(folder.join("2.ARW")).unwrap(), one);
    assert_eq!(fs::read(folder.join("2.JPG")).unwrap(), b"jpeg of one");
    assert!(!folder.join("1.JPG").exists());
    assert_eq!(
        decisions(&session),
        [
            ("1.ARW".into(), 1, false),
            ("2.ARW".into(), 5, false),
            ("keep.ARW".into(), 0, false)
        ]
    );
    assert_eq!(session.incomplete_operations().unwrap(), 0);

    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(decisions(&session)[1], ("2.ARW".into(), 5, false));
    drop(session);
    let reopened = open(
        &folder,
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(
        decisions(&reopened),
        [
            ("1.ARW".into(), 1, false),
            ("2.ARW".into(), 5, false),
            ("keep.ARW".into(), 0, false)
        ]
    );
}

#[test]
fn exposure_fields_sort_the_view_and_name_renamed_photos() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(
        folder.join("A.ARW"),
        arw_exposed("2026:09:30 10:00:01", 3200, 28),
    )
    .unwrap();
    fs::write(
        folder.join("B.ARW"),
        arw_exposed("2026:09:30 10:00:02", 100, 80),
    )
    .unwrap();
    fs::write(folder.join("C.ARW"), arw(3, 0)).unwrap();
    let before = snapshot(&folder);
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let view = PhotoView {
        order: PhotoOrder {
            field: SortField::Iso,
            direction: SortDirection::Ascending,
        },
        ..PhotoView::default()
    };
    let page = session
        .reviewable_root_photo_page(&view, PageRequest::First)
        .unwrap();
    let order: Vec<&str> = page
        .photos
        .iter()
        .map(|photo| photo.relative_path.as_str())
        .collect();
    assert_eq!(order, ["B.ARW", "A.ARW", "C.ARW"]);
    assert_eq!(
        page.photos[1].exposure.summary().as_deref(),
        Some("ISO 3200 · f/2.8")
    );
    assert_eq!(snapshot(&folder), before);

    let template = NameTemplate::parse("ISO{iso}_f{aperture}_{name}").unwrap();
    let none = HashMap::new();
    let all = keys(&session);
    let missing = session.rename_selection(
        &all,
        &template,
        1,
        CollisionPolicy::Stop,
        &none,
        true,
        true,
        &turbocull_core::transfer::ExtensionChange::Keep,
        &turbocull_core::jobs::CancellationToken::default(),
        |_| {},
    );
    assert!(
        matches!(
            &missing,
            Err(FolderSessionError::Transfer(TransferError::Naming(
                NamingError::MissingField { field: "ISO", photo }
            ))) if photo == "C.ARW"
        ),
        "{missing:?}"
    );
    assert_eq!(snapshot(&folder), before);
    rate(&mut session, &all[0], PhotoDecision::Rating(4));
    let report = session
        .rename_selection(
            &all[..2],
            &template,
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
    assert_eq!(
        names(&folder),
        ["C.ARW", "ISO100_f8_B.ARW", "ISO3200_f2.8_A.ARW"]
    );
    let page = session
        .reviewable_root_photo_page(&view, PageRequest::First)
        .unwrap();
    let renamed: Vec<(&str, Option<u32>, u8)> = page
        .photos
        .iter()
        .map(|photo| {
            (
                photo.relative_path.as_str(),
                photo.exposure.iso,
                photo.rating,
            )
        })
        .collect();
    assert_eq!(
        renamed,
        [
            ("ISO100_f8_B.ARW", Some(100), 0),
            ("ISO3200_f2.8_A.ARW", Some(3200), 4),
            ("C.ARW", None, 0)
        ]
    );
}

/// Destination with a different photo at A.ARW (rated 5) plus A.JPG, B.ARW and D.ARW.
#[test]
fn ask_lists_collisions_in_every_leaf_then_runs_with_per_photo_choices() {
    let scratch = Scratch::new();
    let source_folder = scratch.source();
    fs::write(
        source_folder.join("A.ARW"),
        arw_at("2026:09:28 23:00:00", 10),
    )
    .unwrap();
    fs::write(source_folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(source_folder.join("B.ARW"), arw(2, 10)).unwrap();
    fs::write(source_folder.join("C.ARW"), arw(3, 10)).unwrap();
    let mut source = open(&source_folder, &scratch.locks(), LocalStateAccess::Open);
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let selected = keys(&source);
    rate(&mut source, &selected[0], PhotoDecision::Rating(4));
    let source_files = snapshot(&source_folder);

    let root = scratch.destination();
    let (earlier, later) = (root.join("2026-09-28"), root.join("2026-09-29"));
    fs::create_dir(&earlier).unwrap();
    fs::create_dir(&later).unwrap();
    fs::write(earlier.join("A.ARW"), b"older A").unwrap();
    fs::write(later.join("B.ARW"), b"older B").unwrap();
    let before = (snapshot(&earlier), snapshot(&later));
    let target = TransferTarget {
        root: root.clone(),
        leaf: Some(NameTemplate::parse("{date}").unwrap()),
        lock_directory: scratch.locks(),
        durability: SqliteDurability::Full,
        earlier_state: LocalStateAccess::Open,
    };
    let mut asking = options(TransferKind::Copy, CollisionPolicy::Ask);
    let mut updates = Vec::new();
    let Err(FolderSessionError::CollisionChoices(questions)) = source.transfer_selection_routed(
        &target,
        &selected,
        &asking,
        &CancellationToken::default(),
        |progress| updates.push(progress),
        |_| {}, // on_destination_unavailable
        || {},  // on_destination_available
    ) else {
        panic!("Ask must stop with the questions");
    };
    let listed: Vec<_> = questions
        .iter()
        .map(|question| {
            (
                question.folder.file_name().unwrap().to_str().unwrap(),
                question.collision.source.as_str(),
                question.collision.names.clone(),
                question.collision.replaceable,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("2026-09-28", "A.ARW", vec!["A.ARW".to_owned()], true),
            ("2026-09-29", "B.ARW", vec!["B.ARW".to_owned()], true),
        ],
        "every folder is checked and every colliding photo listed"
    );
    assert!(updates.is_empty());
    assert_eq!((snapshot(&earlier), snapshot(&later)), before);
    assert_eq!(snapshot(&source_folder), source_files);

    asking.choices = [
        ("A.ARW".to_owned(), CollisionPolicy::Replace),
        ("B.ARW".to_owned(), CollisionPolicy::KeepBoth),
    ]
    .into();
    let report = source
        .transfer_selection_routed(
            &target,
            &selected,
            &asking,
            &CancellationToken::default(),
            |_| {},
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(report.failed.is_none() && report.not_started.is_empty());
    assert_eq!(report.folders[0].report.replaced, ["A.ARW"]);
    assert_eq!(
        fs::read(earlier.join("A.ARW")).unwrap(),
        fs::read(source_folder.join("A.ARW")).unwrap()
    );
    assert_eq!(
        names(&earlier),
        [".turbocull.db", "A.ARW", "A.JPG"],
        "the set-aside previous file is gone after the commit"
    );
    assert_eq!(
        names(&later),
        [".turbocull.db", "B-1.ARW", "B.ARW", "C.ARW"]
    );
    assert_eq!(fs::read(later.join("B.ARW")).unwrap(), b"older B");
    assert_eq!(snapshot(&source_folder), source_files);

    let to_c = NameTemplate::parse("C").unwrap();
    let Err(FolderSessionError::CollisionChoices(questions)) = source.rename_selection(
        &selected[..1],
        &to_c,
        1,
        CollisionPolicy::Ask,
        &HashMap::new(),
        true,
        true,
        &turbocull_core::transfer::ExtensionChange::Keep,
        &turbocull_core::jobs::CancellationToken::default(),
        |_| {},
    ) else {
        panic!("a rename collision must be asked too");
    };
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].folder, source.folder());
    assert_eq!(questions[0].collision.names, ["C.ARW"]);
    assert!(!questions[0].collision.replaceable);
    assert_eq!(snapshot(&source_folder), source_files);
    let report = source
        .rename_selection(
            &selected[..1],
            &to_c,
            1,
            CollisionPolicy::Ask,
            &[("A.ARW".to_owned(), CollisionPolicy::KeepBoth)].into(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert_eq!(report.renamed, [("A.ARW".into(), "C-1.ARW".into())]);
    assert!(source_folder.join("C-1.JPG").exists());
}

#[test]
fn rename_reports_every_file_step_and_a_cancel_keeps_every_name() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("1.JPG"), b"jpeg of one").unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    let before = snapshot(&folder);
    let rated = decisions(&session);
    let template = NameTemplate::parse("{seq}").unwrap();
    let none = HashMap::new();
    let rename = |session: &mut FolderSession,
                  token: &CancellationToken,
                  updates: &mut Vec<TransferProgress>| {
        session
            .rename_selection(
                &all,
                &template,
                1,
                CollisionPolicy::Stop,
                &none,
                true,
                true,
                &turbocull_core::transfer::ExtensionChange::Keep,
                token,
                |progress| {
                    updates.push(progress);
                    if progress.files_done == 2 {
                        token.cancel();
                    }
                },
            )
            .unwrap()
    };

    // Cancelled after two of three files left their old names.
    let mut updates = Vec::new();
    let report = rename(&mut session, &CancellationToken::default(), &mut updates);
    assert!(report.cancelled && report.renamed.is_empty());
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(snapshot(&folder), before, "every file is back at its name");
    assert_eq!(session.incomplete_operations().unwrap(), 0);
    assert_eq!(decisions(&session), rated);
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    rate(&mut session, &all[1], PhotoDecision::Rating(0));

    let mut updates = Vec::new();
    let token = CancellationToken::default();
    let report = session
        .rename_selection(
            &all,
            &template,
            1,
            CollisionPolicy::Stop,
            &none,
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &token,
            |progress| updates.push(progress),
        )
        .unwrap();
    assert!(!report.cancelled);
    assert_eq!(report.renamed.len(), 2);
    let done: Vec<usize> = updates.iter().map(|progress| progress.files_done).collect();
    assert_eq!(
        done,
        [0, 1, 2, 3, 4, 5, 6, 7],
        "two steps for each swapped ARW, one for the JPEG whose new name is no old name, \
         one check for each photo"
    );
    assert!(updates.iter().all(|progress| progress.files_total == 7));
}

#[test]
fn cancelled_rename_does_not_confirm_a_changed_unmoved_photo() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    let token = CancellationToken::default();
    let report = session
        .rename_selection(
            &all,
            &NameTemplate::parse("{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &token,
            |progress| {
                if progress.files_done == 1 {
                    fs::write(folder.join("1.ARW"), arw(9, 50)).unwrap();
                    token.cancel();
                }
            },
        )
        .unwrap();
    assert!(report.cancelled);
    let restored = all.iter().find(|key| key.relative_path == "2.ARW").unwrap();
    let changed = all.iter().find(|key| key.relative_path == "1.ARW").unwrap();
    rate(&mut session, restored, PhotoDecision::Rating(5));
    let locator = RelativeLocator::new(vec![changed.relative_path.clone()]).unwrap();
    assert!(matches!(
        session.edit_photo(&changed.metadata_hash, &locator, PhotoDecision::Rating(5)),
        Err(FolderSessionError::Database(
            DatabaseError::FileVersionMismatch
        ))
    ));
}

#[test]
fn cancelled_rename_does_not_confirm_a_changed_staged_photo() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    let token = CancellationToken::default();
    let report = session
        .rename_selection(
            &all,
            &NameTemplate::parse("{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &token,
            |progress| {
                if progress.files_done == 1 {
                    let staged = fs::read_dir(&folder)
                        .unwrap()
                        .map(|entry| entry.unwrap().path())
                        .find(|path| {
                            path.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(".turbocull-rename-")
                        })
                        .unwrap();
                    fs::write(staged, arw(9, 50)).unwrap();
                    token.cancel();
                }
            },
        )
        .unwrap();
    assert!(report.cancelled);
    assert!(!report.problems.is_empty());
    let changed = all.iter().find(|key| key.relative_path == "2.ARW").unwrap();
    let untouched = all.iter().find(|key| key.relative_path == "1.ARW").unwrap();
    let locator = RelativeLocator::new(vec![changed.relative_path.clone()]).unwrap();
    let result = session.edit_photo(&changed.metadata_hash, &locator, PhotoDecision::Rating(5));
    assert!(
        matches!(
            result,
            Err(FolderSessionError::Database(
                DatabaseError::FileVersionMismatch
            ))
        ),
        "{result:?}"
    );
    rate(&mut session, untouched, PhotoDecision::Rating(5));
}

#[test]
fn cancelled_direct_rename_restores_a_usable_photo() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    let before = snapshot(&folder);
    let token = CancellationToken::default();
    let report = session
        .rename_selection(
            &all,
            &NameTemplate::parse("R{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &token,
            |progress| {
                if progress.files_done == 1 {
                    token.cancel();
                }
            },
        )
        .unwrap();
    assert!(report.cancelled && report.problems.is_empty());
    assert_eq!(snapshot(&folder), before);
    for key in &all {
        rate(&mut session, key, PhotoDecision::Rating(5));
    }
}

/// A renamed photo whose contents are unchanged keeps its key without a metadata read
/// (owner bug report 2026-11-19: 5,007 RAWs stayed at "5007 of 5007" for over 10 minutes
/// while each was read again). The rename may change the file index (FAT, exFAT) or the
/// ctime (Unix); neither is required to match.
#[test]
fn rename_reads_no_photo_bytes_when_the_files_are_unchanged() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    session.reads().reset_stats();
    let report = session
        .rename_selection(
            &all,
            &NameTemplate::parse("R{seq}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert_eq!(report.renamed.len(), 2);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(session.reads().stats().background_bytes, 0);
    assert!(
        decisions(&session)
            .iter()
            .any(|(name, rating, _)| name.starts_with('R') && *rating == 5)
    );
}

#[test]
fn rename_changes_only_the_photo_extension_and_keeps_its_decision() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let one = arw(5, 10);
    fs::write(folder.join("1.ARW"), &one).unwrap();
    fs::write(folder.join("1.JPG"), b"jpeg of one").unwrap();
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], PhotoDecision::Rating(5));
    let keep_name = NameTemplate::parse("{name}").unwrap();
    let none = HashMap::new();
    let listed = |folder: &std::path::Path| {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names
    };
    for (change, expected) in [
        (turbocull_core::transfer::ExtensionChange::Lower, "1.arw"),
        (
            turbocull_core::transfer::ExtensionChange::custom("DNG").unwrap(),
            "1.DNG",
        ),
    ] {
        let all = keys(&session);
        let report = session
            .rename_selection(
                &all,
                &keep_name,
                1,
                CollisionPolicy::Stop,
                &none,
                true,
                true,
                &change,
                &turbocull_core::jobs::CancellationToken::default(),
                |_| {},
            )
            .unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        let mut wanted = vec![expected.to_owned(), "1.JPG".to_owned()];
        wanted.sort();
        assert_eq!(listed(&folder), wanted, "the JPEG keeps its name");
        assert_eq!(
            fs::read(folder.join(expected)).unwrap(),
            one,
            "bytes unchanged"
        );
        assert_eq!(decisions(&session), [(expected.into(), 5, false)]);
        assert_eq!(session.incomplete_operations().unwrap(), 0);
    }
}
