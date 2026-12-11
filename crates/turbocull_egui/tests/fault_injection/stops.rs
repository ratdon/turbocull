//! A write error or a Cancel inside a transfer: stop at a recoverable boundary.

use super::*;

/// Runs a byte-copying copy or move of `A.ARW` (+`A.JPG`) and `B.ARW` with `cancellation`.
fn byte_transfer(
    source: &mut FolderSession,
    destination: &mut FolderSession,
    targets: &[PhotoRecordKey],
    kind: TransferKind,
    cancellation: &CancellationToken,
) -> turbocull_egui::platform::transfer::TransferReport {
    fault::simulate_other_volume(true);
    let report = source.transfer_selection_to(
        destination,
        targets,
        &TransferOptions {
            kind,
            ..move_options()
        },
        cancellation,
        |_| {},
        |_| {},
        || {},
    );
    fault::disarm();
    report.unwrap()
}

#[test]
fn a_write_permission_loss_inside_a_file_stops_and_keeps_what_was_published() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        let source_folder = scratch.source();
        let (mut source, targets) = move_source(&source_folder, &scratch.locks());
        // Four 64 KiB chunks, so the failing write is inside the file, not at its start.
        fs::write(source_folder.join("B.ARW"), arw(2, 200_000)).unwrap();
        scan(&mut source).unwrap();
        source
            .sync_now(false, &CancellationToken::default())
            .unwrap();
        let originals = files(&source_folder);
        let mut destination = open(
            &scratch.destination(),
            &scratch.locks(),
            LocalStateAccess::Open,
        );
        // Writes 1-2 are A.ARW and A.JPG; write 4 is the second chunk of B.ARW.
        fault::fail_write(4);
        let report = byte_transfer(
            &mut source,
            &mut destination,
            &targets,
            kind,
            &CancellationToken::default(),
        );

        assert!(
            matches!(
                &report.stopped,
                Some(FolderSessionError::StateIo(error))
                    if error.kind() == std::io::ErrorKind::PermissionDenied
            ),
            "{kind:?}: {:?}",
            report.stopped
        );
        assert_eq!(report.transferred, ["A.ARW"], "{kind:?}");
        assert!(report.incomplete.contains(&"B.ARW".to_owned()), "{kind:?}");
        let copied: Vec<_> = originals
            .iter()
            .filter(|(name, _)| name.starts_with("A."))
            .cloned()
            .collect();
        assert_eq!(files(&scratch.destination()), copied, "{kind:?}");
        no_job_files(&scratch.destination());
        assert!(scratch.destination().join(".turbocull.db").exists());
        assert_eq!(decisions(&destination), [("A.ARW".into(), 4)], "{kind:?}");
        assert_eq!(destination.incomplete_operations().unwrap(), 0);
        assert_eq!(source.incomplete_operations().unwrap(), 0);
        if kind == TransferKind::Move {
            let kept: Vec<_> = originals
                .iter()
                .filter(|(name, _)| !name.starts_with("A."))
                .cloned()
                .collect();
            assert_eq!(files(&source_folder), kept, "B.ARW was not published");
            assert_eq!(
                decisions(&source),
                [("B.ARW".into(), 2), ("C.ARW".into(), 0)]
            );
        } else {
            assert_eq!(files(&source_folder), originals);
            assert_eq!(
                decisions(&source),
                [
                    ("A.ARW".into(), 4),
                    ("B.ARW".into(), 2),
                    ("C.ARW".into(), 0)
                ]
            );
        }
    }
}

#[test]
fn a_cancel_racing_the_destination_publish_keeps_sources_and_leaves_the_sync_pending() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        let (mut source, targets) = move_source(&scratch.source(), &scratch.locks());
        source
            .sync_now(false, &CancellationToken::default())
            .unwrap();
        let originals = files(&scratch.source());
        let mut destination = open(
            &scratch.destination(),
            &scratch.locks(),
            LocalStateAccess::Open,
        );
        let cancellation = CancellationToken::default();
        // The destination snapshot is staged; Cancel arrives before it is published.
        fault::cancel_at(fault::SYNC_STAGED, cancellation.clone());
        let report = byte_transfer(&mut source, &mut destination, &targets, kind, &cancellation);

        assert!(
            matches!(
                report.destination_sync,
                Some(Err(FolderSessionError::SyncCancelled))
            ),
            "{kind:?}: {:?}",
            report.destination_sync
        );
        assert_eq!(report.transferred, ["A.ARW", "B.ARW"], "{kind:?}");
        assert!(report.sources_removed.is_empty(), "{kind:?}");
        assert_eq!(
            files(&scratch.source()),
            originals,
            "{kind:?}: sources kept"
        );
        let published: Vec<_> = originals
            .iter()
            .filter(|(name, _)| name != "C.ARW")
            .cloned()
            .collect();
        assert_eq!(files(&scratch.destination()), published, "{kind:?}");
        no_job_files(&scratch.destination());
        assert!(!scratch.destination().join(".turbocull.db").exists());
        assert!(destination.sync_status().unwrap().pending, "{kind:?}");
        assert_eq!(
            decisions(&destination),
            [("A.ARW".into(), 4), ("B.ARW".into(), 2)]
        );
        assert_eq!(source.incomplete_operations().unwrap(), 0);
        assert_eq!(destination.incomplete_operations().unwrap(), 0);

        destination
            .sync_now(false, &CancellationToken::default())
            .unwrap();
        assert!(!destination.sync_status().unwrap().pending);
        assert!(scratch.destination().join(".turbocull.db").exists());
    }
}

#[test]
fn a_cancel_after_the_destination_is_durable_still_removes_the_move_sources() {
    let scratch = Scratch::new();
    let (mut source, targets) = move_source(&scratch.source(), &scratch.locks());
    source
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let cancellation = CancellationToken::default();
    // Owner decision 2026-10-13 (f): a Cancel here is too late; the move finishes.
    fault::cancel_at(fault::MOVE_COMMITTED, cancellation.clone());
    let report = byte_transfer(
        &mut source,
        &mut destination,
        &targets,
        TransferKind::Move,
        &cancellation,
    );

    assert!(cancellation.is_cancelled());
    assert!(matches!(report.destination_sync, Some(Ok(_))));
    assert_eq!(report.sources_removed, ["A.ARW", "B.ARW"]);
    assert_eq!(files(&scratch.source()), [("C.ARW".into(), arw(3, 10))]);
    assert_eq!(decisions(&source), [("C.ARW".into(), 0)]);
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 4), ("B.ARW".into(), 2)]
    );
    assert_eq!(source.incomplete_operations().unwrap(), 0);
    no_job_files(&scratch.destination());
}
