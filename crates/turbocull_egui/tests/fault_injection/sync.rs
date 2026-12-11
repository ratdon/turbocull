//! Crashes and refusals around Sync Now.

use super::*;

#[test]
fn an_interrupted_sync_keeps_the_previous_database_and_the_next_sync_cleans_up() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let (mut session, targets) = move_source(&folder, &scratch.locks());
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let published = fs::read(folder.join(".turbocull.db")).unwrap();
    rate(&mut session, &targets[0], 1);
    crash_at(fault::SYNC_STAGED, 1, || {
        session.sync_now(false, &CancellationToken::default())
    });
    assert_eq!(fs::read(folder.join(".turbocull.db")).unwrap(), published);
    assert!(
        files(&folder)
            .iter()
            .any(|(name, _)| name.starts_with(".turbocull.db-")),
        "the staged snapshot is left as a crash would leave it"
    );
    drop(session);

    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    assert!(session.sync_status().unwrap().pending);
    assert_eq!(decisions(&session)[0], ("A.ARW".into(), 1));
    fs::write(folder.join(".turbocull.db-notes.tmp"), b"not ours").unwrap();
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!session.sync_status().unwrap().pending);
    let leftovers: Vec<_> = files(&folder)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with(".turbocull"))
        .collect();
    assert_eq!(leftovers, [".turbocull.db-notes.tmp"], "only ours removed");
    drop(session);
    let fresh = open(
        &folder,
        &scratch.0.join("fresh-locks"),
        LocalStateAccess::Open,
    );
    assert_eq!(decisions(&fresh)[0], ("A.ARW".into(), 1));
}

#[test]
fn a_folder_with_an_unresolved_photo_review_reopens_and_merges_after_the_choice() {
    use turbocull_egui::platform::PhotoRecoveryChoice;

    let scratch = Scratch::new();
    let folder = scratch.source();
    let (mut session, _) = move_source(&folder, &scratch.locks());
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    fs::write(folder.join("B.ARW"), arw(9, 7_000)).unwrap();
    scan(&mut session).unwrap();
    drop(session);

    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    assert!(session.portable_merge_deferred());
    let pending = session.unresolved_photo_alternatives(None).unwrap();
    let [candidate] = pending.as_slice() else {
        panic!("{pending:?}");
    };
    assert_eq!(
        (candidate.relative_path.as_str(), candidate.previous_rating),
        ("B.ARW", 2)
    );
    session
        .recover_root_arw_conflict(
            &RelativeLocator::new(vec!["B.ARW".into()]).unwrap(),
            &candidate.previous_hash,
            &candidate.candidate_hash,
            candidate.file_version.as_deref().unwrap(),
            PhotoRecoveryChoice::NewOccupant,
        )
        .unwrap();
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!session.portable_merge_deferred());
    assert_eq!(
        decisions(&session),
        [
            ("A.ARW".into(), 4),
            ("B.ARW".into(), 0),
            ("C.ARW".into(), 0)
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_sync_to_a_read_only_folder_fails_and_keeps_decisions_pending() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new();
    let folder = scratch.source();
    let (mut session, _) = move_source(&folder, &scratch.locks());
    let original = fs::metadata(&folder).unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let refused = session.sync_now(false, &CancellationToken::default());
    fs::set_permissions(&folder, original).unwrap();
    assert!(
        matches!(
            &refused,
            Err(FolderSessionError::Database(DatabaseError::Io(error)))
                if error.kind() == std::io::ErrorKind::PermissionDenied
        ),
        "{refused:?}"
    );
    assert!(!folder.join(".turbocull.db").exists());
    assert!(session.sync_status().unwrap().pending);
    assert_eq!(
        decisions(&session),
        [
            ("A.ARW".into(), 4),
            ("B.ARW".into(), 2),
            ("C.ARW".into(), 0)
        ]
    );
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    assert!(!session.sync_status().unwrap().pending);
    no_job_files(&folder);
}
