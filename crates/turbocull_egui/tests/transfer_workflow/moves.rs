//! Moves, concurrent edits, interruptions and cancellation.

use super::*;

#[test]
fn move_removes_sources_only_after_the_destination_is_durable() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let a_bytes = fs::read(scratch.source().join("A.ARW")).unwrap();
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let report = transfer(
        &mut source,
        &mut destination,
        &keys,
        &options(TransferKind::Move, CollisionPolicy::Stop),
    )
    .unwrap();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.sources_removed, ["A.ARW", "B.ARW"]);
    assert_eq!(report.moved_natively, 4, "same volume: renamed, not copied");
    assert!(report.sources_kept.is_empty());
    assert_eq!(
        names(&scratch.source()),
        [".turbocull.db", "C.ARW", "notes.txt"]
    );
    assert_eq!(
        fs::read(scratch.destination().join("A.ARW")).unwrap(),
        a_bytes
    );
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
    assert_eq!(decisions(&source), [("C.ARW".into(), 0, false)]);
    assert_eq!(source.incomplete_operations().unwrap(), 0);

    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let portable = rusqlite::Connection::open(scratch.source().join(".turbocull.db")).unwrap();
    let rows: Vec<String> = portable
        .prepare("SELECT relative_path FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, ["C.ARW"], "stale portable rows were not recreated");
    drop(portable);
    drop(destination);
    drop(source);
    let reopened = open(
        &scratch.source(),
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&reopened), [("C.ARW".into(), 0, false)]);
}

fn routed_move(
    source: &mut FolderSession,
    root: &Path,
    locks: &Path,
    keys: &[PhotoRecordKey],
) -> RoutedTransferReport {
    source
        .transfer_selection_routed(
            &TransferTarget {
                root: root.to_owned(),
                leaf: None,
                lock_directory: locks.to_owned(),
                durability: SqliteDurability::Full,
                earlier_state: LocalStateAccess::Open,
            },
            keys,
            &options(TransferKind::Move, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        )
        .unwrap()
}

fn portable_rows(folder: &Path) -> Vec<String> {
    let portable = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
    portable
        .prepare("SELECT relative_path FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_move_that_leaves_no_decision_removes_the_source_database() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    // Every rated photo moves; unrated C.ARW stays.
    let report = routed_move(&mut source, &scratch.destination(), &scratch.locks(), &keys);
    assert!(matches!(
        report.source_database,
        Some(Ok(SourceDatabase::Removed))
    ));
    assert_eq!(names(&scratch.source()), ["C.ARW", "notes.txt"]);
    assert!(!source.portable_present());
    assert_eq!(decisions(&source), [("C.ARW".into(), 0, false)]);
    assert!(!source.sync_status().unwrap().pending);
    let state = source.local_state_path();
    assert!(state.exists(), "the open session keeps its working copy");
    assert!(matches!(
        source.close_and_clean_up(SqliteDurability::Full),
        Ok(SessionCleanup::Removed)
    ));
    assert!(!state.exists());
    let mut reopened = open(
        &scratch.source(),
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    reopened
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(decisions(&reopened), [("C.ARW".into(), 0, false)]);
}

#[test]
fn a_move_of_some_rated_photos_removes_only_their_records_from_the_source_database() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let c = self::keys(&source)
        .into_iter()
        .find(|key| key.relative_path == "C.ARW")
        .unwrap();
    rate(&mut source, &c, PhotoDecision::Rating(3));
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let report = routed_move(&mut source, &scratch.destination(), &scratch.locks(), &keys);
    assert!(matches!(
        report.source_database,
        Some(Ok(SourceDatabase::Published(_)))
    ));
    assert_eq!(portable_rows(&scratch.source()), ["C.ARW"]);
    assert_eq!(portable_rows(&scratch.destination()), ["A.ARW", "B.ARW"]);
    assert_eq!(decisions(&source), [("C.ARW".into(), 3, false)]);
    drop(source);
    let reopened = open(
        &scratch.source(),
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&reopened), [("C.ARW".into(), 3, false)]);
}

#[test]
fn a_move_never_creates_a_source_database() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let report = routed_move(&mut source, &scratch.destination(), &scratch.locks(), &keys);
    assert!(matches!(
        report.source_database,
        Some(Ok(SourceDatabase::Absent))
    ));
    assert_eq!(names(&scratch.source()), ["C.ARW", "notes.txt"]);
}

#[test]
fn a_destination_lost_mid_copy_pauses_and_a_cancel_keeps_what_was_published() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let source_files = snapshot(&scratch.source());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let (present, away) = (scratch.destination(), scratch.0.join("away"));
    let token = CancellationToken::default();
    let mut lost = false;
    let mut unavailable = 0;
    let report = source
        .transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Stop),
            &token,
            |progress| {
                // A's bundle (ARW, JPG, sidecar) is published; the card is then pulled.
                if progress.files_done == 3 && !lost {
                    lost = true;
                    fs::rename(&present, &away).unwrap();
                }
            },
            |_| {
                unavailable += 1;
                fs::rename(&away, &present).unwrap();
                token.cancel();
            },
            || {},
        )
        .unwrap();
    assert_eq!(unavailable, 1);
    assert!(matches!(
        report.stopped,
        Some(FolderSessionError::Provider(ProviderError::Cancelled))
    ));
    assert_eq!(report.transferred, ["A.ARW"]);
    assert_eq!(
        names(&scratch.destination()),
        ["A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4, true)]);
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    assert_eq!(snapshot(&scratch.source()), source_files);
}

#[test]
fn continue_waiting_retries_the_lost_destination_and_finishes_the_copy() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let (present, away) = (scratch.destination(), scratch.0.join("away"));
    let token = CancellationToken::default();
    let asked = std::sync::atomic::AtomicBool::new(false);
    let (mut lost, mut unavailable, mut available) = (false, 0, 0);
    let started = std::time::Instant::now();
    let report = std::thread::scope(|scope| {
        // The user answers Continue waiting while the card is still out, then reinserts it.
        scope.spawn(|| {
            while !asked.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            token.resume();
            std::thread::sleep(std::time::Duration::from_millis(500));
            fs::rename(&away, &present).unwrap();
        });
        source
            .transfer_selection_to(
                &mut destination,
                &keys,
                &options(TransferKind::Copy, CollisionPolicy::Stop),
                &token,
                |progress| {
                    if progress.files_done == 3 && !lost {
                        lost = true;
                        fs::rename(&present, &away).unwrap();
                    }
                },
                |_| {
                    unavailable += 1;
                    assert!(token.is_paused(), "paused before the prompt");
                    asked.store(true, Ordering::Release);
                },
                || available += 1,
            )
            .unwrap()
    });
    assert!(started.elapsed() >= DESTINATION_RETRY_INTERVAL);
    assert_eq!((unavailable, available), (1, 1));
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.transferred, ["A.ARW", "B.ARW"]);
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
}

#[test]
fn a_job_session_moves_photos_while_the_viewer_session_keeps_editing() {
    let scratch = Scratch::new();
    let (mut viewer, keys) = rated_source(&scratch.source(), &scratch.locks());
    let other = self::keys(&viewer)
        .into_iter()
        .find(|key| key.relative_path == "C.ARW")
        .unwrap();
    let mut job = viewer.job_session(SqliteDurability::Full).unwrap();
    assert!(matches!(
        FolderSession::open_in(&scratch.source(), &scratch.locks()),
        Err(FolderSessionError::Lock(_))
    ));
    let destination_path = scratch.destination();
    let locks = scratch.locks();
    let (progress_tx, progress_rx) = std::sync::mpsc::sync_channel(0);
    let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
    let worker = std::thread::spawn(move || {
        let mut destination = open(&destination_path, &locks, LocalStateAccess::Open);
        let mut paused = false;
        let report = job.transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Move, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |progress| {
                if progress.files_done == 1 && !paused {
                    paused = true;
                    progress_tx.send(()).unwrap();
                    resume_rx
                        .recv_timeout(std::time::Duration::from_secs(30))
                        .unwrap();
                }
            },
            |_| {},
            || {},
        );
        (report, decisions(&destination))
    });
    progress_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    for edits in 1..=5 {
        rate(&mut viewer, &other, PhotoDecision::Rating(edits));
    }
    resume_tx.send(()).unwrap();
    let (report, moved) = worker.join().unwrap();
    let report = report.unwrap();
    assert_eq!(
        report.sources_removed,
        ["A.ARW", "B.ARW"],
        "{:?}",
        report.stopped
    );
    assert_eq!(
        moved,
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
    assert_eq!(decisions(&viewer), [("C.ARW".into(), 5, false)]);
    assert_eq!(viewer.incomplete_operations().unwrap(), 0);
    viewer
        .sync_now(false, &CancellationToken::default())
        .unwrap();
}

#[test]
fn a_copy_carries_decisions_edited_while_its_files_were_copying() {
    let scratch = Scratch::new();
    let (mut viewer, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut job = viewer.job_session(SqliteDurability::Full).unwrap();
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let mut edited = false;
    let report = job
        .transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |progress| {
                if progress.files_done == 1 && !edited {
                    rate(&mut viewer, &keys[0], PhotoDecision::Rating(1));
                    rate(&mut viewer, &keys[0], PhotoDecision::Tagged(false));
                    edited = true;
                }
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(edited && report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.transferred, ["A.ARW", "B.ARW"]);
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 1, false), ("B.ARW".into(), 2, false)]
    );
    assert_eq!(
        updated_at(&destination, "A.ARW"),
        updated_at(&viewer, "A.ARW")
    );
    drop(job);
    drop(destination);
    let reopened = open(
        &scratch.destination(),
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(
        decisions(&reopened),
        [("A.ARW".into(), 1, false), ("B.ARW".into(), 2, false)]
    );
}

#[test]
fn interrupted_native_move_is_recovered_from_both_journals() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        source.transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Move, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |progress| {
                assert!(
                    progress.files_done != 3,
                    "simulated crash after moving the A.ARW bundle"
                );
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
    }));
    assert!(crashed.is_err());
    assert_eq!(
        names(&scratch.destination()),
        ["A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(names(&scratch.source()), ["B.ARW", "C.ARW", "notes.txt"]);
    assert_eq!(destination.incomplete_operations().unwrap(), 1);
    assert_eq!(source.incomplete_operations().unwrap(), 1);

    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(source.incomplete_operations().unwrap(), 0);
    assert_eq!(
        decisions(&source),
        [("B.ARW".into(), 2, false), ("C.ARW".into(), 0, false)],
        "the moved-away record is retired, the unmoved one kept"
    );

    assert!(matches!(
        destination.discover_root_arws(&CancellationToken::default(), |_| {}),
        Err(FolderSessionError::InterruptedOperations(1))
    ));
    destination
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    let scan = destination
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(scan.existing, 1, "recovery already recorded the moved file");
    assert_eq!(
        names(&scratch.destination()),
        [".turbocull.db", "A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4, true)]);
}

#[test]
fn interrupted_copy_keeps_sources_and_recovers_the_destination() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let source_files = snapshot(&scratch.source());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        source.transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |progress| {
                assert!(
                    !(progress.files_done == 3 && progress.bytes_done > 200_300),
                    "simulated crash while staging B.ARW"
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
    assert_eq!(staged.len(), 1, "B.ARW was mid-stage");
    assert_eq!(destination.incomplete_operations().unwrap(), 1);
    assert_eq!(source.incomplete_operations().unwrap(), 0);
    assert_eq!(snapshot(&scratch.source()), source_files);

    assert!(matches!(
        destination.discover_root_arws(&CancellationToken::default(), |_| {}),
        Err(FolderSessionError::InterruptedOperations(1))
    ));
    destination
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    let scan = destination
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(
        scan.existing, 1,
        "recovery already recorded the published copy"
    );
    assert_eq!(
        names(&scratch.destination()),
        [".turbocull.db", "A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4, true)]);
}

#[test]
fn cancelled_native_move_keeps_unmoved_sources() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let cancellation = CancellationToken::default();
    let report = source
        .transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Move, CollisionPolicy::Stop),
            &cancellation,
            |progress| {
                if progress.files_done == 3 {
                    cancellation.cancel();
                }
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(matches!(
        report.stopped,
        Some(FolderSessionError::Provider(ProviderError::Cancelled))
    ));
    assert_eq!(report.moved_natively, 3);
    assert_eq!(report.sources_removed, ["A.ARW"]);
    assert_eq!(report.sources_kept, ["B.ARW"]);
    assert_eq!(names(&scratch.source()), ["B.ARW", "C.ARW", "notes.txt"]);
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4, true)]);
    assert_eq!(
        decisions(&source),
        [("B.ARW".into(), 2, false), ("C.ARW".into(), 0, false)]
    );
}

#[test]
fn cancelled_copy_keeps_published_decisions_and_removes_only_staged_output() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let source_files = snapshot(&scratch.source());
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let cancellation = CancellationToken::default();
    let report = source
        .transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Stop),
            &cancellation,
            |progress| {
                if progress.files_done == 3 && progress.bytes_done > 200_300 {
                    cancellation.cancel();
                }
            },
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(matches!(
        report.stopped,
        Some(FolderSessionError::Provider(ProviderError::Cancelled))
    ));
    assert_eq!(report.transferred, ["A.ARW"]);
    assert_eq!(report.incomplete, ["B.ARW"]);
    assert_eq!(report.moved_natively, 0);
    assert!(report.sources_removed.is_empty());
    assert_eq!(
        names(&scratch.destination()),
        ["A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(snapshot(&scratch.source()), source_files);
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4, true)]);
    assert_eq!(decisions(&source).len(), 3);
}
