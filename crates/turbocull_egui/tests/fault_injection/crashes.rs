//! Crashes inside a byte-copying move or a copy, recovered from the journal.

use super::*;

/// Moves by copying bytes (as across volumes) and crashes at `point`, then recovers both
/// folders. Returns the reopened source and destination.
fn crashed_copying_move(
    scratch: &Scratch,
    point: &'static str,
    hit: u32,
) -> (FolderSession, FolderSession, Vec<(String, Vec<u8>)>) {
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
    fault::simulate_other_volume(true);
    crash_at(point, hit, || {
        source.transfer_selection_to(
            &mut destination,
            &targets,
            &move_options(),
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        )
    });
    drop((source, destination));
    let source = reopen_and_recover(&scratch.source(), &scratch.locks());
    let destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    (source, destination, originals)
}

#[test]
fn a_move_interrupted_after_the_destination_was_durable_removes_sources_on_recovery() {
    for (point, hit) in [(fault::MOVE_COMMITTED, 1), (fault::MOVE_SOURCE_REMOVED, 1)] {
        let scratch = Scratch::new();
        let (source, mut destination, originals) = crashed_copying_move(&scratch, point, hit);
        let moved: Vec<_> = originals
            .iter()
            .filter(|(name, _)| name != "C.ARW")
            .cloned()
            .collect();
        assert_eq!(files(&scratch.destination()), moved, "{point}");
        assert_eq!(
            files(&scratch.source()),
            [("C.ARW".into(), arw(3, 10))],
            "{point}"
        );
        no_job_files(&scratch.destination());
        assert_eq!(decisions(&source), [("C.ARW".into(), 0)], "{point}");
        scan(&mut destination).unwrap();
        assert_eq!(
            decisions(&destination),
            [("A.ARW".into(), 4), ("B.ARW".into(), 2)],
            "{point}"
        );
    }
}

#[test]
fn a_move_interrupted_before_the_destination_database_was_published_keeps_sources() {
    let scratch = Scratch::new();
    let (source, mut destination, originals) =
        crashed_copying_move(&scratch, fault::TRANSFER_FINALIZED, 1);
    assert_eq!(files(&scratch.source()), originals, "sources are kept");
    assert_eq!(
        decisions(&source),
        [
            ("A.ARW".into(), 4),
            ("B.ARW".into(), 2),
            ("C.ARW".into(), 0)
        ]
    );
    // The destination merged its copies before the crash; its database publishes next.
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    scan(&mut destination).unwrap();
    destination
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 4), ("B.ARW".into(), 2)]
    );
    no_job_files(&scratch.destination());
}

/// Copies A (+A.JPG) and B, crashes at `point`, then recovers the destination. A copy
/// journals only in the destination, so the source reopens with nothing to recover.
fn crashed_copy(
    scratch: &Scratch,
    point: &'static str,
    hit: u32,
) -> (FolderSession, FolderSession, Vec<(String, Vec<u8>)>) {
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
    let options = TransferOptions {
        kind: TransferKind::Copy,
        ..move_options()
    };
    crash_at(point, hit, || {
        source.transfer_selection_to(
            &mut destination,
            &targets,
            &options,
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        )
    });
    drop((source, destination));
    let mut source = open(&scratch.source(), &scratch.locks(), LocalStateAccess::Open);
    assert_eq!(source.incomplete_operations().unwrap(), 0, "{point}");
    scan(&mut source).unwrap();
    let destination = reopen_and_recover(&scratch.destination(), &scratch.locks());
    (source, destination, originals)
}

#[test]
fn a_copy_interrupted_after_a_staged_file_recovers_with_nothing_published() {
    let scratch = Scratch::new();
    let (source, destination, originals) = crashed_copy(&scratch, fault::TRANSFER_STAGED, 1);
    assert!(files(&scratch.destination()).is_empty());
    assert!(decisions(&destination).is_empty());
    assert_eq!(files(&scratch.source()), originals);
    assert_eq!(
        decisions(&source),
        [
            ("A.ARW".into(), 4),
            ("B.ARW".into(), 2),
            ("C.ARW".into(), 0)
        ]
    );
}

#[test]
fn a_copy_interrupted_after_one_file_was_published_merges_only_that_photo() {
    let scratch = Scratch::new();
    // Hit 2: A.ARW and A.JPG are published; B.ARW was never started.
    let (source, destination, originals) = crashed_copy(&scratch, fault::TRANSFER_PUBLISHED, 2);
    let copied: Vec<_> = originals
        .iter()
        .filter(|(name, _)| name.starts_with("A."))
        .cloned()
        .collect();
    assert_eq!(files(&scratch.destination()), copied);
    assert_eq!(decisions(&destination), [("A.ARW".into(), 4)]);
    assert_eq!(files(&scratch.source()), originals);
    assert_eq!(
        decisions(&source),
        [
            ("A.ARW".into(), 4),
            ("B.ARW".into(), 2),
            ("C.ARW".into(), 0)
        ]
    );
}
