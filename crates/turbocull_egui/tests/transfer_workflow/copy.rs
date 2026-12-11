//! Copy into one or many leaf folders, refusals, and Keep both.

use super::*;

#[test]
fn copy_publishes_selected_bundles_and_decisions_without_touching_sources() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let source_files = snapshot(&scratch.source());
    let source_state = decisions(&source);
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let mut updates: Vec<TransferProgress> = Vec::new();
    let report = source
        .transfer_selection_to(
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Stop),
            &CancellationToken::default(),
            |progress| updates.push(progress),
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert!(report.stopped.is_none(), "{:?}", report.stopped);
    assert_eq!(report.transferred, ["A.ARW", "B.ARW"]);
    assert!(report.incomplete.is_empty() && report.skipped.is_empty());
    assert!(matches!(report.destination_sync, Some(Ok(_))));
    let last = updates.last().unwrap();
    assert_eq!((last.files_done, last.files_total), (4, 4));
    assert_eq!(last.bytes_done, last.bytes_total);

    let mut copied: Vec<_> = source_files
        .iter()
        .filter(|(name, _)| ["A.ARW", "A.ARW.xmp", "A.JPG", "B.ARW"].contains(&name.as_str()))
        .cloned()
        .collect();
    let mut destination_files = snapshot(&scratch.destination());
    destination_files.retain(|(name, _)| name != ".turbocull.db");
    copied.sort();
    assert_eq!(destination_files, copied);
    assert_eq!(snapshot(&scratch.source()), source_files);
    assert_eq!(decisions(&source), source_state);
    assert_eq!(
        decisions(&destination),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
    assert_eq!(
        updated_at(&destination, "A.ARW"),
        updated_at(&source, "A.ARW")
    );
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    drop(destination);

    let fresh_locks = scratch.0.join("other-machine-locks");
    let reopened = open(&scratch.destination(), &fresh_locks, LocalStateAccess::Open);
    assert_eq!(
        decisions(&reopened),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
}

#[test]
fn routed_copy_preflights_every_leaf_folder_then_fans_out_with_one_sequence() {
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
    let blocked = root.join("2026-09-29");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("trip_3.ARW"), b"someone else's").unwrap();
    let target = TransferTarget {
        root: root.clone(),
        leaf: Some(NameTemplate::parse("{date}").unwrap()),
        lock_directory: scratch.locks(),
        durability: SqliteDurability::Full,
        earlier_state: LocalStateAccess::Open,
    };
    let mut named = options(TransferKind::Copy, CollisionPolicy::Stop);
    named.naming = Some(NameTemplate::parse("trip_{seq}").unwrap());
    let routed = |source: &mut FolderSession, updates: &mut Vec<TransferProgress>| {
        source.transfer_selection_routed(
            &target,
            &selected,
            &named,
            &CancellationToken::default(),
            |progress| updates.push(progress),
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
    };

    let mut updates = Vec::new();
    assert!(matches!(
        routed(&mut source, &mut updates),
        Err(FolderSessionError::Transfer(TransferError::Collision(names))) if names == ["trip_3.ARW"]
    ));
    assert!(
        updates.is_empty(),
        "nothing started before every folder was planned"
    );
    let root_entries: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        root_entries,
        ["2026-09-29"],
        "the created leaf was removed again"
    );
    assert_eq!(names(&blocked), ["trip_3.ARW"]);
    assert_eq!(snapshot(&source_folder), source_files);

    fs::remove_file(blocked.join("trip_3.ARW")).unwrap();
    let report = routed(&mut source, &mut updates).unwrap();
    assert!(report.failed.is_none() && report.not_started.is_empty());
    assert_eq!(report.folders.len(), 2);
    for folder in &report.folders {
        assert!(
            folder.report.stopped.is_none(),
            "{:?}",
            folder.report.stopped
        );
        assert!(folder.report.decisions_in_folder && folder.report.destination_sync.is_none());
    }
    let last = updates.last().unwrap();
    assert_eq!((last.files_done, last.files_total), (4, 4));
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(
        names(&root.join("2026-09-28")),
        [".turbocull.db", "trip_1.ARW", "trip_1.JPG"]
    );
    assert_eq!(
        names(&blocked),
        [".turbocull.db", "trip_2.ARW", "trip_3.ARW"]
    );
    assert_eq!(snapshot(&source_folder), source_files);

    // Writable destinations work in direct mode: the decisions are in each folder database and
    // this computer kept no local copy, so a plain open reads them back from the folder.
    for folder in [root.join("2026-09-28"), blocked.clone()] {
        let session = FolderSession::open_in(&folder, &scratch.locks()).unwrap();
        assert!(!session.local_state_path().exists(), "{folder:?}");
    }
    let earlier = open(
        &root.join("2026-09-28"),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&earlier), [("trip_1.ARW".into(), 4, false)]);
    let later = open(&blocked, &scratch.locks(), LocalStateAccess::Open);
    assert_eq!(
        decisions(&later),
        [
            ("trip_2.ARW".into(), 0, false),
            ("trip_3.ARW".into(), 0, false)
        ]
    );
}

#[test]
fn unsafe_transfers_are_refused_before_any_change() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    fs::write(scratch.destination().join("a.jpg"), b"existing").unwrap();
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let before = snapshot(&scratch.destination());
    let source_before = snapshot(&scratch.source());
    let mut read_only = options(TransferKind::Copy, CollisionPolicy::Stop);
    read_only.destination_writes_allowed = false;
    assert!(matches!(
        transfer(&mut source, &mut destination, &keys, &read_only),
        Err(FolderSessionError::DestinationReadOnly)
    ));
    let mut locked_source = options(TransferKind::Move, CollisionPolicy::Stop);
    locked_source.source_writes_allowed = false;
    assert!(matches!(
        transfer(&mut source, &mut destination, &keys, &locked_source),
        Err(FolderSessionError::ReadOnlySource)
    ));
    assert!(matches!(
        transfer(
            &mut source,
            &mut destination,
            &keys,
            &options(TransferKind::Move, CollisionPolicy::Stop)
        ),
        Err(FolderSessionError::Transfer(TransferError::Collision(names))) if names == ["A.JPG"]
    ));
    let mut reserved = options(TransferKind::Copy, CollisionPolicy::Stop);
    reserved.naming = Some(NameTemplate::parse("{name}:x").unwrap());
    assert!(matches!(
        transfer(&mut source, &mut destination, &keys, &reserved),
        Err(FolderSessionError::Transfer(TransferError::Naming(_)))
    ));
    assert_eq!(snapshot(&scratch.destination()), before);
    assert_eq!(snapshot(&scratch.source()), source_before);
    assert!(decisions(&destination).is_empty());
    assert_eq!(destination.incomplete_operations().unwrap(), 0);
    assert_eq!(source.incomplete_operations().unwrap(), 0);

    let original_b = fs::read(scratch.source().join("B.ARW")).unwrap();
    fs::write(
        scratch.source().join("B.ARW"),
        [original_b.as_slice(), b"edited elsewhere"].concat(),
    )
    .unwrap();
    assert!(matches!(
        transfer(
            &mut source,
            &mut destination,
            &keys,
            &options(TransferKind::Copy, CollisionPolicy::Skip)
        ),
        Err(FolderSessionError::Database(
            DatabaseError::FileVersionMismatch
        ))
    ));
    assert_eq!(snapshot(&scratch.destination()), before);

    fs::write(scratch.source().join("B.ARW"), &original_b).unwrap();
    source
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let report = transfer(
        &mut source,
        &mut destination,
        &keys,
        &options(TransferKind::Copy, CollisionPolicy::Skip),
    )
    .unwrap();
    assert_eq!(report.skipped, ["A.ARW"]);
    assert_eq!(report.transferred, ["B.ARW"]);
    assert_eq!(
        fs::read(scratch.destination().join("a.jpg")).unwrap(),
        b"existing"
    );
    assert_eq!(decisions(&destination), [("B.ARW".into(), 2, false)]);
}

#[test]
fn keep_both_and_templates_rename_whole_bundles_at_the_destination() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    fs::write(scratch.destination().join("A.ARW"), b"someone else's photo").unwrap();
    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let report = transfer(
        &mut source,
        &mut destination,
        &keys[..1],
        &options(TransferKind::Copy, CollisionPolicy::KeepBoth),
    )
    .unwrap();
    assert_eq!(report.transferred, ["A-1.ARW"]);
    let mut named = options(TransferKind::Copy, CollisionPolicy::Stop);
    named.naming = Some(NameTemplate::parse("trip_{seq:2}").unwrap());
    named.sequence_start = 5;
    let report = transfer(&mut source, &mut destination, &keys, &named).unwrap();
    assert_eq!(report.transferred, ["trip_05.ARW", "trip_06.ARW"]);
    assert_eq!(
        names(&scratch.destination()),
        [
            ".turbocull.db",
            "A-1.ARW",
            "A-1.ARW.xmp",
            "A-1.JPG",
            "A.ARW",
            "trip_05.ARW",
            "trip_05.ARW.xmp",
            "trip_05.JPG",
            "trip_06.ARW"
        ]
    );
    assert_eq!(
        fs::read(scratch.destination().join("A.ARW")).unwrap(),
        b"someone else's photo"
    );
    assert_eq!(
        fs::read(scratch.destination().join("trip_05.ARW")).unwrap(),
        fs::read(scratch.source().join("A.ARW")).unwrap()
    );
    assert_eq!(
        decisions(&destination),
        [
            ("A-1.ARW".into(), 4, true),
            ("trip_05.ARW".into(), 4, true),
            ("trip_06.ARW".into(), 2, false)
        ]
    );
    let original: Option<String> = rusqlite::Connection::open(destination.local_state_path())
        .unwrap()
        .query_row(
            "SELECT original_filename FROM photos WHERE relative_path = 'trip_06.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(original.as_deref(), Some("B.ARW"));
}

/// The earlier job's state stays behind for the folder at `root`, which is then replaced by a
/// new folder with the same name (the owner's 2026-10-19 bug). Returns the state file and its
/// bytes.
fn reuse_destination_path(scratch: &Scratch, root: &Path) -> (PathBuf, Vec<u8>) {
    let earlier = open(root, &scratch.locks(), LocalStateAccess::Open);
    let retained = earlier.local_state_path();
    drop(earlier);
    fs::rename(root, scratch.0.join("earlier")).unwrap();
    fs::create_dir(root).unwrap();
    let bytes = fs::read(&retained).unwrap();
    (retained, bytes)
}

fn routed_to(
    source: &mut FolderSession,
    target: &TransferTarget,
    keys: &[PhotoRecordKey],
    kind: TransferKind,
) -> Result<RoutedTransferReport, FolderSessionError> {
    source.transfer_selection_routed(
        target,
        keys,
        &options(kind, CollisionPolicy::Stop),
        &CancellationToken::default(),
        |_| {},
        |_| {},
        || {},
    )
}

fn target_at(scratch: &Scratch, root: &Path) -> TransferTarget {
    TransferTarget {
        root: root.to_owned(),
        leaf: None,
        lock_directory: scratch.locks(),
        durability: SqliteDurability::Full,
        earlier_state: LocalStateAccess::Open,
    }
}

#[test]
fn a_writable_destination_at_a_reused_path_takes_the_decisions_without_a_question() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
        let root = scratch.destination();
        let (retained, retained_bytes) = reuse_destination_path(&scratch, &root);

        // Direct mode (design Section 10.3): the earlier folder's state is neither asked
        // about, used nor changed; the decisions go into the new folder's own database.
        let report = routed_to(&mut source, &target_at(&scratch, &root), &keys, kind).unwrap();
        assert!(report.failed.is_none(), "{:?}", report.failed);
        let folder = &report.folders[0].report;
        assert!(folder.stopped.is_none(), "{:?}", folder.stopped);
        assert_eq!(folder.transferred, ["A.ARW", "B.ARW"]);
        assert!(folder.decisions_in_folder && folder.destination_sync.is_none());
        if kind == TransferKind::Move {
            assert_eq!(
                folder.sources_removed,
                ["A.ARW", "B.ARW"],
                "no publication wait"
            );
        }
        assert_eq!(fs::read(&retained).unwrap(), retained_bytes, "{kind:?}");
        let mut files = names(&root);
        files.retain(|name| name.starts_with(".turbocull"));
        assert_eq!(files, [".turbocull.db"], "closed to one standalone file");
        drop(source);

        let mut reopened = FolderSession::open_in(&root, &scratch.locks()).unwrap();
        reopened
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
            .unwrap();
        assert!(reopened.is_direct());
        assert_eq!(
            decisions(&reopened),
            [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)],
            "{kind:?}"
        );
        drop(reopened);
        assert_eq!(fs::read(&retained).unwrap(), retained_bytes);
    }
}

#[test]
fn an_unwritable_destination_keeps_the_local_copy_path_and_its_earlier_state_question() {
    let scratch = Scratch::new();
    let (mut source, keys) = rated_source(&scratch.source(), &scratch.locks());
    let root = scratch.destination();
    let (retained, retained_bytes) = reuse_destination_path(&scratch, &root);
    // A folder database the destination refuses to write makes the direct open fail.
    let mut empty = FolderSession::open_in(&root, &scratch.locks()).unwrap();
    empty
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    assert!(empty.is_direct());
    empty.close_and_clean_up(SqliteDurability::Full).unwrap();
    let database = root.join(".turbocull.db");
    let mut permissions = fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&database, permissions.clone()).unwrap();
    let database_bytes = fs::read(&database).unwrap();

    let mut target = target_at(&scratch, &root);
    assert!(matches!(
        routed_to(&mut source, &target, &keys, TransferKind::Copy),
        Err(FolderSessionError::DestinationStateFromOtherFolder(folders)) if folders == [root.clone()]
    ));
    assert_eq!(names(&root), [".turbocull.db"]);
    assert_eq!(fs::read(&retained).unwrap(), retained_bytes);

    target.earlier_state = LocalStateAccess::SetAsideEarlier;
    let report = routed_to(&mut source, &target, &keys, TransferKind::Copy).unwrap();
    let folder = &report.folders[0].report;
    assert_eq!(folder.transferred, ["A.ARW", "B.ARW"]);
    assert!(!folder.decisions_in_folder && folder.destination_sync.is_some());
    drop(source);
    let aside = fs::read_dir(retained.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path != &retained && fs::read(path).unwrap() == retained_bytes)
        .count();
    assert_eq!(aside, 1, "earlier state kept aside unchanged");
    if cfg!(windows) {
        // Windows refuses the publication over the read-only file, so the decisions stay in
        // this computer's local copy.
        assert_eq!(fs::read(&database).unwrap(), database_bytes);
    }

    let reopened = open(&root, &scratch.locks(), LocalStateAccess::Open);
    assert_eq!(
        decisions(&reopened),
        [("A.ARW".into(), 4, true), ("B.ARW".into(), 2, false)]
    );
    drop(reopened);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&database, permissions).unwrap();
}
