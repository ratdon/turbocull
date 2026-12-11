use rusqlite::params;
use turbocull_core::transfer::DecisionChoice;

use super::*;

fn target(scratch: &Scratch) -> TransferTarget {
    TransferTarget {
        root: scratch.destination(),
        leaf: None,
        lock_directory: scratch.locks(),
        durability: SqliteDurability::Full,
        earlier_state: LocalStateAccess::Open,
    }
}

/// Overwrites every taken name, as a user does who copies the same card again.
fn again(
    source: &mut FolderSession,
    scratch: &Scratch,
    keys: &[PhotoRecordKey],
    kind: TransferKind,
    decisions: Option<DecisionChoice>,
) -> Result<RoutedTransferReport, FolderSessionError> {
    let mut options = options(kind, CollisionPolicy::Replace);
    options.decisions = decisions;
    source.transfer_selection_routed(
        &target(scratch),
        keys,
        &options,
        &CancellationToken::default(),
        |_| {},
        |_| {},
        || {},
    )
}

/// Sets a decision in the closed destination `.turbocull.db`, as another computer would.
fn set_destination(scratch: &Scratch, name: &str, rating: u8, tagged: bool, updated_at: i64) {
    let connection = rusqlite::Connection::open(scratch.destination().join(".turbocull.db"))
        .expect("destination database");
    let changed = connection
        .execute(
            "UPDATE photos SET rating = ?2, tagged = ?3, updated_at = ?4
             WHERE relative_path = ?1",
            params![name, rating, tagged, updated_at],
        )
        .unwrap();
    assert_eq!(changed, 1, "{name}");
}

fn destination_decisions(scratch: &Scratch) -> Vec<(String, u8, bool)> {
    let mut session = FolderSession::open_in(&scratch.destination(), &scratch.locks()).unwrap();
    session
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert!(session.is_direct());
    decisions(&session)
}

fn files_without_database(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = snapshot(folder);
    files.retain(|(name, _)| name != ".turbocull.db");
    files
}

/// OWN-2026-12-01-d: a copy or move during culling updates an older destination folder
/// database, as a culling scan does; its v1 decisions stay beside the carried ones.
#[test]
fn a_culling_transfer_updates_an_older_destination_database() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        let destination = scratch.destination();
        fs::write(destination.join("C.ARW"), arw(3, 100)).unwrap();
        let mut session = FolderSession::open_in(&destination, &scratch.locks()).unwrap();
        session
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
            .unwrap();
        session
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let c = keys(&session).remove(0);
        rate(&mut session, &c, PhotoDecision::Rating(5));
        session.close_and_clean_up(SqliteDurability::Full).unwrap();
        to_portable_v1(&destination);

        let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
        let report = again(&mut source, &scratch, &keys, kind, None).unwrap();
        assert_eq!(report.folders[0].report.transferred, ["A.ARW", "B.ARW"]);
        assert_eq!(portable_version(&destination), 2, "{kind:?}");
        // v1 rows carry no file version: the scan of the next open confirms them.
        let mut session = FolderSession::open_in(&destination, &scratch.locks()).unwrap();
        session
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
            .unwrap();
        session
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        assert_eq!(
            decisions(&session),
            [
                ("A.ARW".into(), 4, true),
                ("B.ARW".into(), 2, false),
                ("C.ARW".into(), 5, false)
            ],
            "{kind:?}"
        );
    }
}

#[test]
fn equal_time_differences_ask_once_before_any_change_and_newer_decisions_always_win() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let first = again(&mut source, &scratch, &keys, TransferKind::Copy, None).unwrap();
    assert_eq!(first.folders[0].report.transferred, ["A.ARW", "B.ARW"]);
    let (a_time, b_time) = (updated_at(&source, "A.ARW"), updated_at(&source, "B.ARW"));

    // A: another decision saved at the same time; B: a newer destination decision.
    set_destination(&scratch, "A.ARW", 5, false, a_time);
    set_destination(&scratch, "B.ARW", 1, false, b_time + 1);
    let source_files = snapshot(&scratch.source());
    let destination_files = files_without_database(&scratch.destination());
    let Err(FolderSessionError::DecisionChoices(ties)) =
        again(&mut source, &scratch, &keys, TransferKind::Copy, None)
    else {
        panic!("an equal-time difference asks first");
    };
    assert_eq!(ties.len(), 1, "{ties:?}");
    assert_eq!(
        (
            ties[0].folder.as_path(),
            ties[0].source.as_str(),
            ties[0].tie.relative_path.as_str()
        ),
        (
            fs::canonicalize(scratch.destination()).unwrap().as_path(),
            "A.ARW",
            "A.ARW"
        )
    );
    assert_eq!(
        (
            ties[0].tie.source_rating,
            ties[0].tie.source_tagged,
            ties[0].tie.destination_rating,
            ties[0].tie.destination_tagged
        ),
        (4, true, 5, false)
    );
    assert_eq!(snapshot(&scratch.source()), source_files, "nothing changed");
    assert_eq!(
        files_without_database(&scratch.destination()),
        destination_files
    );
    assert_eq!(
        destination_decisions(&scratch),
        [("A.ARW".into(), 5, false), ("B.ARW".into(), 1, false)]
    );

    let report = again(
        &mut source,
        &scratch,
        &keys,
        TransferKind::Copy,
        Some(DecisionChoice::KeepNewest),
    )
    .unwrap();
    assert!(report.folders[0].report.stopped.is_none());
    assert_eq!(
        destination_decisions(&scratch),
        [("A.ARW".into(), 5, true), ("B.ARW".into(), 1, false)],
        "Keep Newest combines a tie without loss; the newer destination B stays"
    );

    // A move with Use Source: the tie takes the source decision, the newer B still wins.
    set_destination(&scratch, "A.ARW", 2, false, a_time);
    let Err(FolderSessionError::DecisionChoices(ties)) =
        again(&mut source, &scratch, &keys, TransferKind::Move, None)
    else {
        panic!("the move asks too");
    };
    assert_eq!(ties.len(), 1);
    assert_eq!(names(&scratch.source()), names_of(&source_files));
    let report = again(
        &mut source,
        &scratch,
        &keys,
        TransferKind::Move,
        Some(DecisionChoice::UseSource),
    )
    .unwrap();
    assert_eq!(report.folders[0].report.sources_removed, ["A.ARW", "B.ARW"]);
    drop(source);
    assert_eq!(
        destination_decisions(&scratch),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 1, false)]
    );
}

fn names_of(files: &[(String, Vec<u8>)]) -> Vec<String> {
    files.iter().map(|(name, _)| name.clone()).collect()
}

/// Rating, Keep mark and identity status of one row in the closed destination database.
fn destination_row(scratch: &Scratch, name: &str) -> (u8, bool, String) {
    rusqlite::Connection::open(scratch.destination().join(".turbocull.db"))
        .unwrap()
        .query_row(
            "SELECT rating, tagged, identity_status FROM photos WHERE relative_path = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

#[test]
fn an_uncertain_destination_photo_is_a_different_file_that_is_always_asked() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    again(&mut source, &scratch, &keys, TransferKind::Copy, None).unwrap();
    let a_time = updated_at(&source, "A.ARW");
    // A second record with A's matching key makes A uncertain at the destination; A also
    // holds a newer decision that a confident match would keep.
    let connection = rusqlite::Connection::open(scratch.destination().join(".turbocull.db"))
        .expect("destination database");
    connection
        .execute_batch(
            "CREATE TEMP TABLE twin AS SELECT * FROM photos WHERE relative_path = 'A.ARW';
             UPDATE twin SET relative_path = 'Z.ARW', presence_state = 'missing', rating = 1;
             INSERT INTO photos SELECT * FROM twin;
             UPDATE photos SET identity_status = 'ambiguous'
             WHERE relative_path IN ('A.ARW', 'Z.ARW');",
        )
        .unwrap();
    drop(connection);
    set_destination(&scratch, "A.ARW", 2, false, a_time + 10);
    let source_files = snapshot(&scratch.source());
    let destination_files = files_without_database(&scratch.destination());

    for policy in [
        CollisionPolicy::Replace,
        CollisionPolicy::Skip,
        CollisionPolicy::KeepBoth,
    ] {
        let mut options = options(TransferKind::Copy, policy);
        options
            .choices
            .insert("B.ARW".into(), CollisionPolicy::Skip);
        let result = source.transfer_selection_routed(
            &target(&scratch),
            &keys,
            &options,
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        );
        let Err(FolderSessionError::CollisionChoices(questions)) = result else {
            panic!("{policy:?}: a different file with the same name is always asked: {result:?}");
        };
        assert_eq!(questions.len(), 1, "{policy:?}: only A is asked");
        assert_eq!(questions[0].collision.source, "A.ARW");
        assert!(questions[0].different_file);
        assert!(questions[0].collision.names.contains(&"A.ARW".to_owned()));
        assert_eq!(snapshot(&scratch.source()), source_files, "nothing changed");
        assert_eq!(
            files_without_database(&scratch.destination()),
            destination_files
        );
        let (rating, tagged, _) = destination_row(&scratch, "A.ARW");
        assert_eq!(
            (rating, tagged),
            (2, false),
            "{policy:?}: decision unchanged"
        );
    }

    // Overwrite chosen in the prompt: the incoming photo replaces the different file and
    // keeps its own decision; no conflict is recorded.
    let mut options = options(TransferKind::Copy, CollisionPolicy::Replace);
    options
        .choices
        .insert("A.ARW".into(), CollisionPolicy::Replace);
    let report = source
        .transfer_selection_routed(
            &target(&scratch),
            &keys,
            &options,
            &CancellationToken::default(),
            |_| {},
            |_| {},
            || {},
        )
        .unwrap();
    assert!(report.folders[0].report.stopped.is_none());
    assert!(
        report.folders[0]
            .report
            .replaced
            .contains(&"A.ARW".to_owned())
    );
    let (rating, tagged, _) = destination_row(&scratch, "A.ARW");
    assert_eq!((rating, tagged), (4, true), "source decision used");
    assert_eq!(
        destination_row(&scratch, "Z.ARW").0,
        1,
        "the other record stays"
    );
    let conflicts: i64 = rusqlite::Connection::open(scratch.destination().join(".turbocull.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM local_portable_conflicts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(conflicts, 0);
}
