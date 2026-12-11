//! TASK_179, TASK_181, TASK_182: plain Copy, Move and Rename (with or without new names)
//! carry the source `.turbocull.db` rows (design PLF-07..PLF-10, OWN-2026-12-01-b).

use super::plain::{plain_job_answered, plain_job_with, run_operation};
use super::*;
use turbocull_core::transfer::DecisionChoice;
use turbocull_egui::platform::plain::{self, PlainError};

/// Opens `folder` in direct mode and scans it.
fn direct(folder: &Path, locks: &Path) -> FolderSession {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert!(session.is_direct());
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

/// `A.ARW` (+`A.JPG`, rated 4 Keep) and `B.ARW` (rated 2), decided in the folder's own
/// `.turbocull.db`.
fn culled(folder: &Path, locks: &Path) {
    fs::write(folder.join("A.ARW"), arw(1, 2_000)).unwrap();
    fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("B.ARW"), arw(2, 3_000)).unwrap();
    let mut session = direct(folder, locks);
    let keys = keys(&session);
    rate(&mut session, &keys[0], PhotoDecision::Rating(4));
    rate(&mut session, &keys[0], PhotoDecision::Tagged(true));
    rate(&mut session, &keys[1], PhotoDecision::Rating(2));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
}

/// The decisions a culling open of `folder` shows after its scan.
fn decided(folder: &Path, locks: &Path) -> Vec<(String, u8, bool)> {
    let session = direct(folder, locks);
    let decided = decisions(&session);
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    decided
}

fn expected() -> Vec<(String, u8, bool)> {
    vec![("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
}

fn run(scratch: &Scratch, kind: TransferKind) -> plain::PlainReport {
    let report = plain_job_with(scratch, kind, None, false).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    report
}

#[test]
fn a_plain_copy_carries_the_decisions_into_a_new_target_database() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    culled(&scratch.source(), &locks);
    let report = run(&scratch, TransferKind::Copy);
    assert_eq!((report.photos, report.photos_merged), (2, 2));
    // Recorded versions equal the checked files, so the rows keep the copies' versions and
    // the next open trusts them without a header read.
    let versions: i64 = rusqlite::Connection::open(scratch.destination().join(".turbocull.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM local_photo_versions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(versions, 2);
    assert_eq!(decided(&scratch.destination(), &locks), expected());
    assert_eq!(decided(&scratch.source(), &locks), expected());
}

#[test]
fn a_plain_move_carries_the_decisions_and_retires_the_source_rows() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    culled(&scratch.source(), &locks);
    let report = run(&scratch, TransferKind::Move);
    assert_eq!(report.photos_merged, 2);
    assert_eq!(decided(&scratch.destination(), &locks), expected());
    assert_eq!(
        names(&scratch.source()),
        Vec::<String>::new(),
        "the emptied source database is removed with the files"
    );
}

#[test]
fn rows_merge_beside_the_target_decisions_and_records_there_are_asked_about() {
    let scratch = Scratch::new();
    let (locks, target) = (scratch.locks(), scratch.destination());
    culled(&scratch.source(), &locks);
    fs::write(target.join("C.ARW"), arw(3, 100)).unwrap();
    let mut session = direct(&target, &locks);
    let c = keys(&session).remove(0);
    rate(&mut session, &c, PhotoDecision::Rating(5));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();

    run(&scratch, TransferKind::Copy);
    let mut both = expected();
    both.push(("C.ARW".into(), 5, false));
    assert_eq!(decided(&target, &locks), both);

    // The files are gone but their rows stay: a second copy asks about the same photos
    // before any change (PLF-13).
    for name in ["A.ARW", "A.JPG", "B.ARW"] {
        fs::remove_file(target.join(name)).unwrap();
    }
    let asked = plain_job_with(&scratch, TransferKind::Copy, None, false);
    assert!(
        matches!(&asked, Err(PlainError::Collisions(list))
            if list.len() == 2 && list.iter().all(|c| c.same_photo && c.taken[0].size.is_none())),
        "{asked:?}"
    );
    assert_eq!(names(&target), [".turbocull.db", "C.ARW"]);
}

/// With no source `.turbocull.db` a plain job does no database work (PLF-08).
#[test]
fn a_source_without_a_database_leaves_the_target_database_alone() {
    let scratch = Scratch::new();
    let (locks, target) = (scratch.locks(), scratch.destination());
    fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
    fs::write(target.join("C.ARW"), arw(3, 100)).unwrap();
    direct(&target, &locks)
        .close_and_clean_up(SqliteDurability::Full)
        .unwrap();
    let database = fs::read(target.join(".turbocull.db")).unwrap();
    let report = run(&scratch, TransferKind::Copy);
    assert_eq!(report.photos_merged, 0);
    assert_eq!(fs::read(target.join(".turbocull.db")).unwrap(), database);
    assert!(!scratch.source().join(".turbocull.db").exists());
}

fn renamed() -> Vec<(String, u8, bool)> {
    vec![("x_A.ARW".into(), 4, true), ("x_B.ARW".into(), 2, false)]
}

fn versions(folder: &Path) -> i64 {
    rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM local_photo_versions", [], |row| {
            row.get(0)
        })
        .unwrap()
}

/// TASK_181: a plain rename gives the rows the new names and matching keys (PLF-08). The
/// recorded versions still describe the files, so the next open trusts them.
#[test]
fn a_plain_rename_gives_the_decisions_the_new_names() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    culled(&scratch.source(), &locks);
    let report = plain_job_with(&scratch, TransferKind::Rename, Some("x_{name}"), false).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(
        names(&scratch.source()),
        [".turbocull.db", "x_A.ARW", "x_A.JPG", "x_B.ARW"]
    );
    assert_eq!(versions(&scratch.source()), 2);
    assert_eq!(decided(&scratch.source(), &locks), renamed());
}

/// TASK_181: Copy + Rename and Move + Rename carry the rows under the new names.
#[test]
fn copy_and_move_with_a_rename_carry_the_decisions_under_the_new_names() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        let locks = scratch.locks();
        culled(&scratch.source(), &locks);
        let report = plain_job_with(&scratch, kind, Some("x_{name}"), false).unwrap();
        assert!(report.failed.is_none(), "{kind:?}: {report:?}");
        assert_eq!(report.photos_merged, 2, "{kind:?}");
        assert_eq!(versions(&scratch.destination()), 2, "{kind:?}");
        assert_eq!(
            decided(&scratch.destination(), &locks),
            renamed(),
            "{kind:?}"
        );
        if kind == TransferKind::Copy {
            assert_eq!(decided(&scratch.source(), &locks), expected());
        } else {
            assert!(names(&scratch.source()).is_empty());
        }
    }
}

/// A record of a photo that is gone holds a new name: the rename asks before any change
/// (TASK_180, PLF-12), and **Rename** gives that photo a `-n` name.
#[test]
fn a_record_at_a_new_name_is_asked_then_renamed_around() {
    let scratch = Scratch::new();
    let (locks, folder) = (scratch.locks(), scratch.source());
    fs::write(folder.join("x_A.ARW"), arw(9, 100)).unwrap();
    culled(&folder, &locks);
    fs::remove_file(folder.join("x_A.ARW")).unwrap();
    let photo_rows = || -> Vec<(String, String, i64)> {
        let database = rusqlite::Connection::open(folder.join(".turbocull.db")).unwrap();
        let mut statement = database
            .prepare("SELECT relative_path, metadata_hash, rating FROM photos ORDER BY 1")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let (before, rows_before) = (names(&folder), photo_rows());
    let asked = plain_job_with(&scratch, TransferKind::Rename, Some("x_{name}"), false);
    let Err(PlainError::Collisions(list)) = &asked else {
        panic!("{asked:?}");
    };
    assert_eq!(list.len(), 1);
    let (source, taken) = (&list[0].source, &list[0].taken[0]);
    assert_eq!(
        (source.name.as_str(), source.rating, source.keep),
        ("A.ARW", Some(4), Some(true))
    );
    assert_eq!(
        (taken.name.as_str(), taken.size, taken.rating),
        ("x_A.ARW", None, Some(0))
    );
    assert_eq!((names(&folder), photo_rows()), (before, rows_before));

    let operation = plain::PlainOperation {
        kind: TransferKind::Rename,
        naming: Some(NameTemplate::parse("x_{name}").unwrap()),
        sequence_start: 1,
        read_only_source: false,
        source_decisions: None,
        collisions: Some(CollisionPolicy::KeepBoth),
        same_photos: None,
        decisions: None,
    };
    let report = run_operation(&scratch, &operation).unwrap();
    assert!(report.failed.is_none(), "{report:?}");
    assert_eq!(
        names(&folder),
        [".turbocull.db", "x_A-1.ARW", "x_A-1.JPG", "x_B.ARW"]
    );
}

/// TASK_180, TASK_183 (OWN-2026-12-01-e): **Overwrite** of a different photo retires its
/// record and the incoming row takes the name. Copying again meets the same photos (same
/// matching key): they are asked as such; **Skip** changes nothing; **Replace** publishes the
/// incoming files and the newer decision wins; a tie asks **Different decisions found**.
#[test]
fn overwrite_retires_the_target_record_and_the_same_photo_is_asked() {
    let scratch = Scratch::new();
    let locks = scratch.locks();
    culled(&scratch.source(), &locks);
    let target = scratch.destination();
    fs::write(target.join("B.ARW"), arw(7, 4_000)).unwrap();
    let mut session = direct(&target, &locks);
    let key = keys(&session).remove(0);
    rate(&mut session, &key, PhotoDecision::Rating(5));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    let answered = |collisions, same_photos, decisions| {
        let operation = plain::PlainOperation {
            kind: TransferKind::Copy,
            naming: None,
            sequence_start: 1,
            read_only_source: false,
            source_decisions: None,
            collisions,
            same_photos,
            decisions,
        };
        run_operation(&scratch, &operation)
    };
    let asked = answered(None, None, None);
    let Err(PlainError::Collisions(list)) = &asked else {
        panic!("{asked:?}");
    };
    let taken = &list[0].taken[0];
    assert_eq!((taken.name.as_str(), taken.rating), ("B.ARW", Some(5)));
    assert_eq!(list[0].source.rating, Some(2));
    assert!(!list[0].same_photo);
    assert_eq!(
        names(&target),
        [".turbocull.db", "B.ARW"],
        "asking changes nothing"
    );

    let report = answered(Some(CollisionPolicy::Replace), None, None).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(names(&target), [".turbocull.db", "A.ARW", "A.JPG", "B.ARW"]);
    assert_eq!(fs::read(target.join("B.ARW")).unwrap(), arw(2, 3_000));
    assert_eq!(decided(&target, &locks), expected());

    // Copying again meets the same photos: asked, and Skip changes nothing (PLF-13).
    let unchanged = || (names(&target), fs::read(target.join("B.ARW")).unwrap());
    let before = unchanged();
    let asked = answered(Some(CollisionPolicy::Replace), None, None);
    assert!(
        matches!(&asked, Err(PlainError::Collisions(list))
            if list.len() == 2 && list.iter().all(|collision| collision.same_photo)),
        "{asked:?}"
    );
    let skipped = answered(None, Some(CollisionPolicy::Skip), None).unwrap();
    assert_eq!(skipped.skipped.len(), 2, "{skipped:?}");
    assert_eq!(unchanged(), before);
    assert_eq!(decided(&target, &locks), expected());

    // Replace: a newer decision in the target wins.
    let mut session = direct(&target, &locks);
    let b = keys(&session)
        .into_iter()
        .find(|key| key.relative_path == "B.ARW")
        .unwrap();
    rate(&mut session, &b, PhotoDecision::Rating(1));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    let report = answered(None, Some(CollisionPolicy::Replace), None).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(unchanged(), before, "no set-aside file is left");
    let newer = vec![("A.ARW".into(), 4, true), ("B.ARW".into(), 1, false)];
    assert_eq!(decided(&target, &locks), newer);

    // Replace: a different decision saved at the same time asks, then settles as answered.
    let source_time: i64 = rusqlite::Connection::open(scratch.source().join(".turbocull.db"))
        .unwrap()
        .query_row(
            "SELECT updated_at FROM photos WHERE relative_path = 'B.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    rusqlite::Connection::open(target.join(".turbocull.db"))
        .unwrap()
        .execute(
            "UPDATE photos SET rating = 3, updated_at = ?1 WHERE relative_path = 'B.ARW'",
            [source_time],
        )
        .unwrap();
    let tie = answered(None, Some(CollisionPolicy::Replace), None);
    let Err(PlainError::DecisionTies(ties)) = &tie else {
        panic!("{tie:?}");
    };
    assert_eq!(ties.len(), 1);
    assert_eq!(
        (ties[0].source.rating, ties[0].taken[0].rating),
        (Some(2), Some(3))
    );
    assert_eq!(unchanged(), before, "asking changes nothing");
    let report = answered(
        None,
        Some(CollisionPolicy::Replace),
        Some(DecisionChoice::UseSource),
    )
    .unwrap();
    assert!(report.failed.is_none(), "{report:?}");
    assert_eq!(decided(&target, &locks), expected(), "Use Source");
}

/// TASK_182: Read-only source folder refuses Move, Move + Rename and Rename, with or without
/// a database, with nothing changed (OWN-2026-12-01-b).
#[test]
fn a_read_only_source_refuses_move_and_rename() {
    for with_database in [false, true] {
        let scratch = Scratch::new();
        if with_database {
            culled(&scratch.source(), &scratch.locks());
        } else {
            fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
        }
        let before = snapshot(&scratch.source());
        for (kind, template) in [
            (TransferKind::Move, None),
            (TransferKind::Move, Some("x_{name}")),
            (TransferKind::Rename, Some("x_{name}")),
        ] {
            let refused = plain_job_with(&scratch, kind, template, true);
            assert!(
                matches!(&refused, Err(PlainError::ReadOnlySource(folder)) if folder.ends_with("source")),
                "{kind:?}: {refused:?}"
            );
        }
        assert_eq!(snapshot(&scratch.source()), before);
        assert!(names(&scratch.destination()).is_empty());
    }
}

/// TASK_182: with no newer local edits, a read-only Copy reads the folder database and
/// writes nothing in the source folder.
#[test]
fn a_read_only_copy_carries_the_folder_decisions_and_leaves_the_source_alone() {
    let scratch = Scratch::new();
    culled(&scratch.source(), &scratch.locks());
    let before = snapshot(&scratch.source());
    let report = plain_job_with(&scratch, TransferKind::Copy, None, true).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(report.photos_merged, 2);
    assert_eq!(snapshot(&scratch.source()), before);
    assert_eq!(
        decided(&scratch.destination(), &scratch.locks()),
        expected()
    );
}

/// Rates `A.ARW` 1 in this computer's copy of `folder`'s decisions (Read-only source folder
/// on), so that copy is newer than the folder `.turbocull.db`.
fn edit_locally(folder: &Path, locks: &Path) {
    let mut session = FolderSession::open_in(folder, locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, true)
        .unwrap();
    assert!(!session.is_direct());
    let a = keys(&session).remove(0);
    rate(&mut session, &a, PhotoDecision::Rating(1));
    assert!(matches!(
        session.close_and_clean_up(SqliteDurability::Full).unwrap(),
        SessionCleanup::Retained(_)
    ));
}

/// OWN-2026-12-01-c: a portable v1 folder database is not migrated in read-only mode. The
/// common fields travel; the copy has no versions, so its next open reads the headers.
#[test]
fn a_read_only_copy_carries_a_v1_folder_database_without_migrating_it() {
    let scratch = Scratch::new();
    culled(&scratch.source(), &scratch.locks());
    to_portable_v1(&scratch.source());
    let before = snapshot(&scratch.source());
    let report = plain_job_with(&scratch, TransferKind::Copy, None, true).unwrap();
    assert!(report.failed.is_none(), "{report:?}");
    assert_eq!(report.photos_merged, 2);
    assert_eq!(versions(&scratch.destination()), 0);
    assert_eq!(snapshot(&scratch.source()), before);
    assert_eq!(
        decided(&scratch.destination(), &scratch.locks()),
        expected()
    );
}

/// OWN-2026-12-01-d: a writable plain job updates an older folder database at the source
/// and at the destination, as a culling scan does. The v1 rows travel and stay.
#[test]
fn a_plain_copy_updates_older_folder_databases_at_both_ends() {
    let scratch = Scratch::new();
    let (locks, source, target) = (scratch.locks(), scratch.source(), scratch.destination());
    culled(&source, &locks);
    fs::write(target.join("C.ARW"), arw(3, 100)).unwrap();
    let mut session = direct(&target, &locks);
    let c = keys(&session).remove(0);
    rate(&mut session, &c, PhotoDecision::Rating(5));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    to_portable_v1(&source);
    to_portable_v1(&target);

    let report = run(&scratch, TransferKind::Copy);
    assert_eq!(report.photos_merged, 2);
    assert_eq!(
        (portable_version(&source), portable_version(&target)),
        (2, 2)
    );
    let mut both = expected();
    both.push(("C.ARW".into(), 5, false));
    assert_eq!(decided(&target, &locks), both);
    assert_eq!(decided(&source, &locks), expected());
}

/// OWN-2026-12-01-c: with no folder `.turbocull.db`, edits on this computer are not looked
/// at. A read-only Copy asks nothing, copies each photo with its JPEG and XMP companions,
/// and does no database work.
#[test]
fn a_read_only_copy_without_a_folder_database_asks_nothing() {
    let scratch = Scratch::new();
    let (locks, source) = (scratch.locks(), scratch.source());
    fs::write(source.join("A.ARW"), arw(1, 2_000)).unwrap();
    fs::write(source.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(source.join("A.ARW.xmp"), b"<x:xmpmeta/>").unwrap();
    let mut session = FolderSession::open_in(&source, &locks).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, true)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let a = keys(&session).remove(0);
    rate(&mut session, &a, PhotoDecision::Rating(1));
    session.close_and_clean_up(SqliteDurability::Full).unwrap();
    let before = snapshot(&source);

    let report = plain_job_answered(&scratch, TransferKind::Copy, None, true, None).unwrap();
    assert!(report.failed.is_none(), "{report:?}");
    assert_eq!(report.photos_merged, 0);
    assert_eq!(
        names(&scratch.destination()),
        ["A.ARW", "A.ARW.xmp", "A.JPG"]
    );
    assert_eq!(snapshot(&source), before);
}

/// TASK_182: newer local edits ask before any change (PLF-10). Each answer carries its
/// decisions; the source folder and this computer's edits stay as they were.
#[test]
fn newer_local_edits_ask_which_decisions_travel() {
    use plain::SourceDecisions;
    for answer in [
        None,
        Some(SourceDecisions::ThisComputer),
        Some(SourceDecisions::FolderDatabase),
    ] {
        let scratch = Scratch::new();
        let (locks, source) = (scratch.locks(), scratch.source());
        culled(&source, &locks);
        edit_locally(&source, &locks);
        let before = snapshot(&source);
        let result = plain_job_answered(&scratch, TransferKind::Copy, None, true, answer);
        match answer {
            None => {
                assert!(
                    matches!(&result, Err(PlainError::NewerLocalEdits(folder)) if folder.ends_with("source")),
                    "{result:?}"
                );
                assert!(names(&scratch.destination()).is_empty());
            }
            Some(answer) => {
                let report = result.unwrap();
                assert!(report.failed.is_none(), "{answer:?}: {report:?}");
                let mut wanted = expected();
                if answer == SourceDecisions::ThisComputer {
                    wanted[0].1 = 1;
                }
                assert_eq!(
                    decided(&scratch.destination(), &locks),
                    wanted,
                    "{answer:?}"
                );
            }
        }
        assert_eq!(snapshot(&source), before, "{answer:?}");
        let mut direct = FolderSession::open_in(&source, &locks).unwrap();
        assert!(
            matches!(
                direct.open_database(SqliteDurability::Full, LocalStateAccess::Open, false),
                Err(FolderSessionError::UnpublishedLocalCopy(_))
            ),
            "{answer:?}: the local edits are still unpublished"
        );
    }
}
