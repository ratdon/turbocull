//! Pause and resume, Replace, and volumes without hard links.

use super::*;

#[test]
fn a_paused_copy_waits_at_a_chunk_boundary_until_resumed_or_cancelled() {
    for cancel in [false, true] {
        let scratch = Scratch::new();
        let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
        let mut destination = open(
            &scratch.destination(),
            &scratch.locks(),
            LocalStateAccess::Open,
        );
        let token = CancellationToken::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let job = {
            let token = token.clone();
            std::thread::spawn(move || {
                let mut paused_once = false;
                let report = source.transfer_selection_to(
                    &mut destination,
                    &keys,
                    &options(TransferKind::Copy, CollisionPolicy::Stop),
                    &token,
                    |progress| {
                        if progress.bytes_done > 0 && !paused_once {
                            paused_once = true;
                            token.pause();
                        }
                        let _ = sender.send(progress);
                    },
                    |_| {}, // on_destination_unavailable
                    || {},  // on_destination_available
                );
                (report, destination)
            })
        };
        while receiver.recv().unwrap().bytes_done == 0 {}
        assert!(token.is_paused());
        assert!(
            receiver
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "no progress while paused"
        );
        let waiting = names(&scratch.destination());
        assert!(
            waiting
                .iter()
                .any(|name| name.starts_with(".turbocull-copy-")),
            "{waiting:?}"
        );
        assert!(!waiting.contains(&"A.ARW".to_owned()), "nothing published");
        if cancel {
            token.cancel();
        } else {
            token.resume();
        }
        let (report, destination) = job.join().unwrap();
        let report = report.unwrap();
        if cancel {
            assert!(matches!(
                report.stopped,
                Some(FolderSessionError::Provider(ProviderError::Cancelled))
            ));
            assert!(report.transferred.is_empty());
        } else {
            assert!(report.stopped.is_none(), "{:?}", report.stopped);
            assert_eq!(report.transferred, ["A.ARW", "B.ARW"]);
        }
        assert!(
            names(&scratch.destination())
                .iter()
                .all(|name| !name.starts_with(".turbocull-copy-"))
        );
        assert_eq!(destination.incomplete_operations().unwrap(), 0);
    }
}

#[test]
fn replace_takes_over_existing_destination_files_only_after_commit() {
    let scratch = Scratch::new();
    let (mut source, selected) = rated_source(&scratch.source(), &scratch.locks());
    let source_a = fs::read(scratch.source().join("A.ARW")).unwrap();
    let source_b = fs::read(scratch.source().join("B.ARW")).unwrap();
    let mut destination = occupied_destination(&scratch.destination(), &scratch.locks());
    let d_before = fs::read(scratch.destination().join("D.ARW")).unwrap();
    assert!(matches!(
        transfer(&mut source, &mut destination, &selected[..1], &options(TransferKind::Copy, CollisionPolicy::Stop)),
        Err(FolderSessionError::Transfer(TransferError::Collision(names))) if names == ["A.ARW", "A.JPG"]
    ));

    let report = transfer(
        &mut source,
        &mut destination,
        &selected[..1],
        &options(TransferKind::Copy, CollisionPolicy::Replace),
    )
    .unwrap();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.transferred, ["A.ARW"]);
    assert_eq!(report.replaced, ["A.ARW", "A.JPG"]);
    assert!(report.incomplete.is_empty(), "{:?}", report.incomplete);
    assert!(matches!(report.destination_sync, Some(Ok(_))));
    assert_eq!(
        fs::read(scratch.destination().join("A.ARW")).unwrap(),
        source_a
    );
    assert_eq!(
        fs::read(scratch.destination().join("A.JPG")).unwrap(),
        b"camera jpeg"
    );

    let report = transfer(
        &mut source,
        &mut destination,
        &selected[1..],
        &options(TransferKind::Move, CollisionPolicy::Replace),
    )
    .unwrap();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(
        (
            report.replaced.as_slice(),
            report.sources_removed.as_slice()
        ),
        (
            ["B.ARW".to_owned()].as_slice(),
            ["B.ARW".to_owned()].as_slice()
        )
    );
    assert_eq!(
        fs::read(scratch.destination().join("B.ARW")).unwrap(),
        source_b
    );
    assert_eq!(
        names(&scratch.destination()),
        [
            ".turbocull.db",
            "A.ARW",
            "A.ARW.xmp",
            "A.JPG",
            "B.ARW",
            "D.ARW"
        ]
    );
    assert_eq!(
        fs::read(scratch.destination().join("D.ARW")).unwrap(),
        d_before
    );
    let expected = [
        ("A.ARW".to_owned(), 4, true),
        ("B.ARW".to_owned(), 2, false),
        ("D.ARW".to_owned(), 0, false),
    ];
    assert_eq!(decisions(&destination), expected);
    assert_eq!(destination.incomplete_operations().unwrap(), 0);

    let renaming = keys(&destination);
    assert!(matches!(
        destination.rename_selection(
            &renaming,
            &NameTemplate::parse("x").unwrap(),
            1,
            CollisionPolicy::Replace,
            &HashMap::new(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        ),
        Err(FolderSessionError::Transfer(
            TransferError::ReplaceUnsupported
        ))
    ));
    drop(destination);
    let reopened = open(
        &scratch.destination(),
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&reopened), expected);
}

#[test]
fn interrupted_replace_puts_the_previous_destination_file_back() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = occupied_destination(&scratch.destination(), &scratch.locks());
    let before = snapshot(&scratch.destination());
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        source.transfer_selection_to(
            &mut destination,
            &keys[..1],
            &options(TransferKind::Copy, CollisionPolicy::Replace),
            &CancellationToken::default(),
            |progress| {
                assert!(
                    progress.bytes_done < 100_000,
                    "simulated crash while staging A.ARW"
                );
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
    }));
    assert!(crashed.is_err());
    let staged: Vec<_> = names(&scratch.destination())
        .into_iter()
        .filter(|name| name.starts_with(".turbocull-copy-"))
        .collect();
    assert_eq!(staged.len(), 1);
    // As if the crash came after the previous A.ARW was set aside but before publication.
    let set_aside = staged[0].replacen(".turbocull-copy-", ".turbocull-replaced-", 1);
    fs::rename(
        scratch.destination().join("A.ARW"),
        scratch.destination().join(&set_aside),
    )
    .unwrap();
    assert_eq!(destination.recover_interrupted_operations().unwrap(), 1);
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    let mut after = snapshot(&scratch.destination());
    after.retain(|(name, _)| !name.starts_with(".turbocull.db"));
    let mut expected = before;
    expected.retain(|(name, _)| !name.starts_with(".turbocull.db"));
    assert_eq!(after, expected, "the previous files are back unchanged");
    assert!(
        decisions(&destination).contains(&("A.ARW".into(), 5, false)),
        "the previous photo keeps its decision"
    );
}

#[test]
fn replace_refuses_a_destination_file_changed_during_the_job() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = occupied_destination(&scratch.destination(), &scratch.locks());
    let target = scratch.destination().join("A.ARW");
    let mut changed = false;
    let report = source
        .transfer_selection_to(
            &mut destination,
            &keys[..1],
            &options(TransferKind::Copy, CollisionPolicy::Replace),
            &CancellationToken::default(),
            |progress| {
                if progress.bytes_done > 0 && !changed {
                    fs::write(&target, b"edited by another program").unwrap();
                    changed = true;
                }
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(matches!(
        report.stopped,
        Some(FolderSessionError::Transfer(TransferError::DestinationChanged(name))) if name == "A.ARW"
    ));
    assert!(report.transferred.is_empty() && report.replaced.is_empty());
    assert_eq!(fs::read(&target).unwrap(), b"edited by another program");
    assert_eq!(
        fs::read(scratch.destination().join("A.JPG")).unwrap(),
        b"older jpeg"
    );
    assert!(
        names(&scratch.destination())
            .iter()
            .all(|name| !name.starts_with(".turbocull-"))
    );
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
}

/// Run with `TURBOCULL_TEST_VOLUME=/Volumes/<disposable FAT or exFAT volume>`; it creates and
/// leaves a uniquely named folder there.
#[test]
#[ignore = "requires a disposable mounted test volume"]
fn copy_move_and_rename_on_a_volume_without_hard_links() {
    let volume = PathBuf::from(std::env::var_os("TURBOCULL_TEST_VOLUME").unwrap());
    let scratch = Scratch::new();
    let target = volume.join(format!(
        "turbocull-volume-test-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&target).unwrap();
    let (mut source, selected) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = open(&target, &scratch.locks(), LocalStateAccess::Open);
    let copied = transfer(
        &mut source,
        &mut destination,
        &selected[..1],
        &options(TransferKind::Copy, CollisionPolicy::Stop),
    )
    .unwrap();
    assert_eq!(copied.transferred, ["A.ARW"], "{:?}", copied.stopped);
    let moved = transfer(
        &mut source,
        &mut destination,
        &selected[1..],
        &options(TransferKind::Move, CollisionPolicy::Stop),
    )
    .unwrap();
    assert_eq!(moved.sources_removed, ["B.ARW"], "{:?}", moved.stopped);
    assert_eq!(
        moved.moved_natively, 0,
        "another volume falls back to copying"
    );
    assert!(matches!(moved.destination_sync, Some(Ok(_))));
    let on_volume = keys(&destination);
    let report = destination
        .rename_selection(
            &on_volume,
            &NameTemplate::parse("card_{seq}").unwrap(),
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
        decisions(&destination),
        [
            ("card_1.ARW".into(), 4, true),
            ("card_2.ARW".into(), 2, false)
        ]
    );
    assert!(
        names(&target)
            .iter()
            .all(|name| !name.starts_with(".turbocull-"))
    );
}
