//! Crashes inside a rename or a move in a direct-mode folder (design Section 14.0): the
//! journal is in this computer's control store, never in `.turbocull.db`, and the next direct
//! open finishes or rolls back the job before it scans.

use rusqlite::{Connection, OpenFlags};
use turbocull_egui::platform::SessionCleanup;

use super::*;

fn open_direct(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert!(session.is_direct());
    session
}

/// The fixture of [`super::rename`], rated in the folder database itself.
fn direct_rename_folder(folder: &Path, locks: &Path) -> (FolderSession, Vec<PhotoRecordKey>) {
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("1.JPG"), b"jpeg of one").unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    fs::write(folder.join("keep.ARW"), arw(6, 30)).unwrap();
    let mut session = open_direct(folder, locks);
    scan(&mut session).unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], 5);
    rate(&mut session, &all[1], 1);
    (session, all[..2].to_vec())
}

fn rename(session: &mut FolderSession, targets: &[PhotoRecordKey]) {
    let _ = session.rename_selection(
        targets,
        &NameTemplate::parse("{seq}").unwrap(),
        1,
        CollisionPolicy::Stop,
        &HashMap::new(),
        true,
        true,
        &turbocull_core::transfer::ExtensionChange::Keep,
        &turbocull_core::jobs::CancellationToken::default(),
        |_| {},
    );
}

/// Folder files without the open folder database (`.turbocull.db`, `-wal`, `-shm`).
fn photo_files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    files(folder)
        .into_iter()
        .filter(|(name, _)| !name.starts_with(".turbocull.db"))
        .collect()
}

fn no_direct_job_files(folder: &Path) {
    let leftovers: Vec<_> = photo_files(folder)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with(".turbocull"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

fn read_only(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

/// Journals in the control store that have no `complete` stage.
fn open_journals(control: &Path) -> i64 {
    read_only(control)
        .query_row(
            "SELECT count(*) FROM local_operation_journals AS journals
             WHERE NOT EXISTS (SELECT 1 FROM local_operation_progress AS progress
                               WHERE progress.journal_id = journals.id
                                 AND progress.stage = 'complete')",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn folder_journal_tables(folder: &Path) -> i64 {
    read_only(&folder.join(".turbocull.db"))
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE '%operation%'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

/// The next direct open: the scan waits for the journal, the window's scan job recovers it
/// first, and the scan then sees the final files.
fn reopen_direct_and_recover(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = open_direct(folder, locks);
    assert!(matches!(
        scan(&mut session),
        Err(FolderSessionError::InterruptedOperations(1))
    ));
    assert_eq!(session.recover_interrupted_operations().unwrap(), 1);
    assert_eq!(session.incomplete_operations().unwrap(), 0);
    scan(&mut session).unwrap();
    session
}

#[test]
fn a_direct_mode_rename_interrupted_at_any_stage_recovers_at_the_next_direct_open() {
    // (point, hit, completes forward)
    for (point, hit, forward) in [
        (fault::RENAME_TEMPORARY, 2, false),
        (fault::RENAME_FINAL, 1, true),
        (fault::RENAME_FINAL, 2, true),
        (fault::RENAME_RECORDS, 1, true),
    ] {
        let scratch = Scratch::new();
        let folder = scratch.source();
        let (mut session, targets) = direct_rename_folder(&folder, &scratch.locks());
        let control = session.control_store_path();
        let before = photo_files(&folder);
        let one = fs::read(folder.join("1.ARW")).unwrap();
        let two = fs::read(folder.join("2.ARW")).unwrap();
        crash_at(point, hit, || rename(&mut session, &targets));
        drop(session);

        assert_eq!(open_journals(&control), 1, "{point} {hit}");
        assert_eq!(folder_journal_tables(&folder), 0, "{point} {hit}");
        let session = reopen_direct_and_recover(&folder, &scratch.locks());
        assert_eq!(open_journals(&control), 0);
        no_direct_job_files(&folder);
        let expected = if forward {
            assert_eq!(
                fs::read(folder.join("1.ARW")).unwrap(),
                two,
                "{point} {hit}"
            );
            assert_eq!(fs::read(folder.join("2.ARW")).unwrap(), one);
            assert_eq!(fs::read(folder.join("2.JPG")).unwrap(), b"jpeg of one");
            assert!(!folder.join("1.JPG").exists());
            [(1, 1), (2, 5)]
        } else {
            assert_eq!(photo_files(&folder), before, "{point} {hit}");
            [(1, 5), (2, 1)]
        };
        let expected: Vec<(String, u8)> = expected
            .iter()
            .map(|&(name, rating)| (format!("{name}.ARW"), rating))
            .chain([("keep.ARW".into(), 0)])
            .collect();
        assert_eq!(decisions(&session), expected, "{point} {hit}");
        session.close_and_clean_up(SqliteDurability::Full).unwrap();

        // The recovered rows are in the folder database: another computer reads them.
        let fresh = open_direct(&folder, &scratch.0.join("fresh-locks"));
        assert_eq!(
            decisions(&fresh),
            expected,
            "{point} {hit} in the folder file"
        );
        assert_eq!(fresh.incomplete_operations().unwrap(), 0);
        fresh.close_and_clean_up(SqliteDurability::Full).unwrap();
    }
}

#[test]
fn a_direct_mode_move_interrupted_after_the_destination_was_durable_finishes_at_the_next_direct_open()
 {
    for (point, hit) in [(fault::MOVE_COMMITTED, 1), (fault::MOVE_SOURCE_REMOVED, 1)] {
        let scratch = Scratch::new();
        let folder = scratch.source();
        fs::write(folder.join("A.ARW"), arw(1, 5_000)).unwrap();
        fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
        fs::write(folder.join("B.ARW"), arw(2, 7_000)).unwrap();
        fs::write(folder.join("C.ARW"), arw(3, 10)).unwrap();
        let mut source = open_direct(&folder, &scratch.locks());
        scan(&mut source).unwrap();
        let all = keys(&source);
        rate(&mut source, &all[0], 4);
        rate(&mut source, &all[1], 2);
        let control = source.control_store_path();
        let originals = photo_files(&folder);
        let mut destination = open(
            &scratch.destination(),
            &scratch.locks(),
            LocalStateAccess::Open,
        );
        fault::simulate_other_volume(true);
        crash_at(point, hit, || {
            source.transfer_selection_to(
                &mut destination,
                &all[..2],
                &move_options(),
                &CancellationToken::default(),
                |_| {},
                |_| {},
                || {},
            )
        });
        fault::simulate_other_volume(false);
        drop((source, destination));
        assert_eq!(open_journals(&control), 1, "{point}");
        assert_eq!(folder_journal_tables(&folder), 0, "{point}");

        let source = reopen_direct_and_recover(&folder, &scratch.locks());
        assert_eq!(open_journals(&control), 0, "{point}");
        assert_eq!(
            photo_files(&folder),
            [("C.ARW".into(), arw(3, 10))],
            "{point}"
        );
        assert_eq!(decisions(&source), [("C.ARW".into(), 0)], "{point}");
        let moved: Vec<_> = originals
            .into_iter()
            .filter(|(name, _)| name != "C.ARW")
            .collect();
        assert_eq!(files(&scratch.destination()), moved, "{point}");
        // The recovered move counts: no decision is left, so the close removes the database.
        assert_eq!(
            source.close_and_clean_up(SqliteDurability::Full).unwrap(),
            SessionCleanup::RemovedFromFolder,
            "{point}"
        );
        assert!(!folder.join(".turbocull.db").exists(), "{point}");
        no_direct_job_files(&folder);
        let mut destination = open(
            &scratch.destination(),
            &scratch.locks(),
            LocalStateAccess::Open,
        );
        scan(&mut destination).unwrap();
        assert_eq!(
            decisions(&destination),
            [("A.ARW".into(), 4), ("B.ARW".into(), 2)],
            "{point}"
        );
    }
}
