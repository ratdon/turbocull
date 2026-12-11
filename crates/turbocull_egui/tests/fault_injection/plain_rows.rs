//! TASK_179, TASK_181: a plain copy, move or rename with a source `.turbocull.db`, interrupted
//! by a crash, then finished or rolled back with its database steps (design PLF-07..PLF-09,
//! PLF-16).

use super::plain::{crashed, finish, journal, operation};
use super::*;
use turbocull_egui::platform::plain;

/// Opens `folder` in direct mode and scans it.
fn direct(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    scan(&mut session).unwrap();
    session
}

/// `A.ARW` (+`A.JPG`, rated 4) and `B.ARW` (rated 2) in the folder's own `.turbocull.db`.
fn culled(scratch: &Scratch) -> Vec<(String, Vec<u8>)> {
    let folder = scratch.source();
    fs::write(folder.join("A.ARW"), arw(1, 5_000)).unwrap();
    fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("B.ARW"), arw(2, 7_000)).unwrap();
    let mut session = direct(&folder, &scratch.locks());
    let keys = keys(&session);
    rate(&mut session, &keys[0], 4);
    rate(&mut session, &keys[1], 2);
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    files(&folder)
}

fn decided(folder: &Path, locks: &Path) -> Vec<(String, u8)> {
    let session = direct(folder, locks);
    let decided = decisions(&session);
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    decided
}

fn rated() -> Vec<(String, u8)> {
    vec![("A.ARW".into(), 4), ("B.ARW".into(), 2)]
}

fn roll_back(scratch: &Scratch, id: &str) -> plain::PlainReport {
    let report = plain::roll_back(id, &journal(scratch), &scratch.locks()).unwrap();
    assert!(
        report.rolled_back && report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    report
}

fn no_jobs(scratch: &Scratch) {
    assert!(
        plain::interrupted_jobs(&journal(scratch))
            .unwrap()
            .is_empty()
    );
}

/// A move crashes after its rows merged at the target (hit 1) and after the source rows were
/// retired (hit 2). Finish completes it; Roll Back puts files and decisions back.
#[test]
fn an_interrupted_move_with_a_database_finishes_or_rolls_back_whole() {
    for hit in [1, 2] {
        for finishing in [true, false] {
            let scratch = Scratch::new();
            let (locks, target) = (scratch.locks(), scratch.destination());
            let originals = culled(&scratch);
            let move_all = operation(TransferKind::Move, None);
            let job = crashed(&scratch, move_all, fault::PLAIN_ROWS, hit, false);
            if finishing {
                let report = finish(&scratch, &job.id);
                assert!(
                    report.failed.is_none() && !report.journal_kept,
                    "{report:?}"
                );
                assert_eq!(decided(&target, &locks), rated(), "hit {hit}");
                assert_eq!(files(&target), originals, "hit {hit}");
                assert!(files(&scratch.source()).is_empty(), "hit {hit}");
            } else {
                let report = roll_back(&scratch, &job.id);
                assert_eq!(report.files_returned, 3, "hit {hit}");
                assert_eq!(files(&scratch.source()), originals, "hit {hit}");
                assert_eq!(decided(&scratch.source(), &locks), rated(), "hit {hit}");
                assert!(files(&target).is_empty(), "hit {hit}");
                assert!(decided(&target, &locks).is_empty(), "hit {hit}");
            }
            no_jobs(&scratch);
        }
    }
}

/// A move crashes after the source rows were retired but before the journal recorded it.
/// Roll Back still puts the decisions back with the files; Finish completes the move.
#[test]
fn a_crash_before_the_retirement_is_journalled_keeps_the_decisions() {
    for finishing in [true, false] {
        let scratch = Scratch::new();
        let (locks, target) = (scratch.locks(), scratch.destination());
        let originals = culled(&scratch);
        let move_all = operation(TransferKind::Move, None);
        let job = crashed(&scratch, move_all, fault::PLAIN_RETIRED, 1, false);
        if finishing {
            let report = finish(&scratch, &job.id);
            assert!(report.failed.is_none(), "{report:?}");
            assert_eq!(decided(&target, &locks), rated());
            assert_eq!(files(&target), originals);
        } else {
            roll_back(&scratch, &job.id);
            assert_eq!(files(&scratch.source()), originals);
            assert_eq!(decided(&scratch.source(), &locks), rated());
            assert!(decided(&target, &locks).is_empty());
        }
        no_jobs(&scratch);
    }
}

/// A move crashes while files travel, before any database step: Finish merges every row.
#[test]
fn finish_merges_the_rows_after_a_crash_between_files() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    culled(&scratch);
    let move_all = operation(TransferKind::Move, None);
    let job = crashed(&scratch, move_all, fault::PLAIN_PUBLISHED, 2, true);
    let report = finish(&scratch, &job.id);
    assert!(report.failed.is_none(), "{report:?}");
    assert_eq!(report.photos_merged, 2);
    assert_eq!(decided(&scratch.destination(), &locks), rated());
    no_jobs(&scratch);
}

/// A copy Roll Back keeps the finished copy of `A` and carries its decision with it.
#[test]
fn a_copy_roll_back_keeps_finished_copies_with_their_decisions() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    let originals = culled(&scratch);
    let copy = operation(TransferKind::Copy, None);
    let job = crashed(&scratch, copy, fault::PLAIN_PUBLISHED, 2, false);
    let report = roll_back(&scratch, &job.id);
    assert_eq!(report.photos_merged, 1);
    assert_eq!(
        decided(&scratch.destination(), &locks),
        [("A.ARW".to_owned(), 4)]
    );
    assert_eq!(files(&scratch.source()), originals);
    assert_eq!(decided(&scratch.source(), &locks), rated());
    no_jobs(&scratch);
}

/// TASK_182: a read-only Copy with **Use Edits on This Computer** crashes between files.
/// Finish and Roll Back read the same edits again and never change the source folder.
#[test]
fn an_interrupted_read_only_copy_keeps_reading_this_computers_edits() {
    for finishing in [true, false] {
        let scratch = Scratch::new();
        let (locks, source) = (scratch.locks(), scratch.source());
        let originals = culled(&scratch);
        let mut local = FolderSession::open_in(&source, &locks).unwrap();
        local
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, true)
            .unwrap();
        let a = keys(&local).remove(0);
        rate(&mut local, &a, 1);
        local.close_and_clean_up(SqliteDurability::Full).unwrap();
        let mut copy = operation(TransferKind::Copy, None);
        copy.read_only_source = true;
        copy.source_decisions = Some(plain::SourceDecisions::ThisComputer);
        let job = crashed(&scratch, copy, fault::PLAIN_PUBLISHED, 2, false);
        let report = if finishing {
            finish(&scratch, &job.id)
        } else {
            roll_back(&scratch, &job.id)
        };
        assert!(report.failed.is_none(), "{report:?}");
        let wanted: &[(String, u8)] = if finishing {
            &[("A.ARW".into(), 1), ("B.ARW".into(), 2)]
        } else {
            &[("A.ARW".into(), 1)]
        };
        assert_eq!(decided(&scratch.destination(), &locks), wanted);
        assert_eq!(files(&source), originals);
        no_jobs(&scratch);
    }
}

fn renamed(originals: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let renamed = originals
        .iter()
        .map(|(name, bytes)| (format!("x_{name}"), bytes.clone()));
    renamed.collect()
}

fn renamed_rated() -> Vec<(String, u8)> {
    vec![("x_A.ARW".into(), 4), ("x_B.ARW".into(), 2)]
}

fn crashed_rename(scratch: &Scratch, hit: u32) -> plain::InterruptedJob {
    let rename = operation(TransferKind::Rename, Some("x_{name}"));
    crashed(scratch, rename, fault::PLAIN_ROWS, hit, false)
}

/// TASK_181: a rename crashes after its rows left their old names (hit 1) or took their new
/// ones (hit 2). Finish completes it; Roll Back puts names and decisions back.
#[test]
fn an_interrupted_rename_with_a_database_finishes_or_rolls_back_whole() {
    for hit in [1, 2] {
        for finishing in [true, false] {
            let scratch = Scratch::new();
            let (locks, folder) = (scratch.locks(), scratch.source());
            let originals = culled(&scratch);
            let job = crashed_rename(&scratch, hit);
            if finishing {
                let report = finish(&scratch, &job.id);
                assert!(
                    report.failed.is_none() && !report.journal_kept,
                    "{report:?}"
                );
                assert_eq!(files(&folder), renamed(&originals), "hit {hit}");
                assert_eq!(decided(&folder, &locks), renamed_rated(), "hit {hit}");
            } else {
                let report = roll_back(&scratch, &job.id);
                assert_eq!(report.names_restored, 3, "hit {hit}");
                assert_eq!(files(&folder), originals, "hit {hit}");
                assert_eq!(decided(&folder, &locks), rated(), "hit {hit}");
            }
            no_jobs(&scratch);
        }
    }
}

/// A Roll Back crashes after the rows left their new names (hit 1) or took their old ones
/// (hit 2): Finish continues the Roll Back.
#[test]
fn finish_continues_a_crashed_rename_roll_back() {
    for hit in [1, 2] {
        let scratch = Scratch::new();
        let (locks, folder) = (scratch.locks(), scratch.source());
        let originals = culled(&scratch);
        let job = crashed_rename(&scratch, 2);
        crash_at(fault::PLAIN_ROWS, hit, || {
            plain::roll_back(&job.id, &journal(&scratch), &locks)
        });
        let report = finish(&scratch, &job.id);
        assert!(
            report.rolled_back && report.failed.is_none() && !report.journal_kept,
            "hit {hit}: {report:?}"
        );
        assert_eq!(files(&folder), originals, "hit {hit}");
        assert_eq!(decided(&folder, &locks), rated(), "hit {hit}");
        no_jobs(&scratch);
    }
}
