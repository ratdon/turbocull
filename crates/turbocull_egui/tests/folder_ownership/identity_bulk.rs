//! Reused names, unchanged reconnects, and bulk recovery without source writes.

use super::*;
use turbocull_core::db::DatabaseError;

fn setup(root: &TestDirectory, count: usize, direct: bool) -> (FolderSession, Vec<u8>) {
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let replacement = synthetic_arw_header_at(b"2026:09:28 16:29:34\0");
    for index in 0..count {
        fs::write(folder.join(format!("photo{index:05}.ARW")), &replacement).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, !direct)
        .unwrap();
    // Retained records describe the earlier occupants, including unrated culled photos.
    let database = if direct {
        folder.join(".turbocull.db")
    } else {
        owner.local_state_path()
    };
    let mut connection = rusqlite::Connection::open(database).unwrap();
    let transaction = connection.transaction().unwrap();
    let metadata = read_tiff_metadata(synthetic_arw_header().as_slice()).unwrap();
    for index in 0..count {
        let name = format!("photo{index:05}.ARW");
        let locator = RelativeLocator::new(vec![name.clone()]).unwrap();
        let hash = metadata_hash(&locator, &metadata).unwrap();
        transaction.execute(
            "INSERT INTO photos (metadata_hash,relative_path,capture_time,camera_model,file_size,
             rating,tagged,created_at,updated_at) VALUES (?1,?2,?3,?4,42,?5,?6,10,20)",
            rusqlite::params![hash, name, metadata.capture_time, metadata.model,
                if index % 2 == 0 { 5 } else { 0 }, index % 3 == 0],
        ).unwrap();
    }
    transaction.commit().unwrap();
    drop(connection);
    let scan = owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(scan.conflicts, count);
    (owner, replacement)
}

fn connection(owner: &FolderSession) -> rusqlite::Connection {
    rusqlite::Connection::open(if owner.is_direct() {
        owner.folder().join(".turbocull.db")
    } else {
        owner.local_state_path()
    })
    .unwrap()
}

#[test]
fn bulk_identity_recovers_all_4377_replacements_and_preserves_every_archived_decision() {
    let root = TestDirectory::new();
    let (mut owner, replacement) = setup(&root, 4377, true);
    let snapshot = owner.pending_identity_snapshot().unwrap();
    assert_eq!(snapshot.len(), 4377);
    let mut progress = Vec::new();
    let report = owner.recover_photo_identities(
        &snapshot,
        PhotoRecoveryChoice::NewOccupant,
        &CancellationToken::default(),
        |p| progress.push((p.files_done, p.files_total)),
    );
    assert_eq!((report.resolved, report.total), (4377, 4377));
    assert!(report.stopped.is_none());
    assert_eq!(progress.first(), Some(&(1, 4377)));
    assert_eq!(progress.last(), Some(&(4377, 4377)));
    assert!(owner.pending_identity_snapshot().unwrap().is_empty());
    let c = connection(&owner);
    let archived: (i64, i64, i64) = c
        .query_row(
            "SELECT count(*),sum(rating=5),sum(tagged=1) FROM local_displaced_photos
         WHERE resolution_kind='new_occupant' AND updated_at=20",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(archived, (4377, 2189, 1459));
    let current: i64 = c
        .query_row(
            "SELECT count(*) FROM photos WHERE rating=0 AND tagged=0 AND stack_id IS NULL
         AND presence_state='present'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(current, 4377);
    drop(c);
    let folder = owner.folder().to_owned();
    owner.close_and_clean_up(SqliteDurability::Full).unwrap();
    let mut reopened = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    reopened
        .open_database(SqliteDurability::Full, LocalStateAccess::Open, false)
        .unwrap();
    let scan = reopened
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!((scan.existing, scan.conflicts), (4377, 0));
    for index in 0..4377 {
        assert_eq!(
            fs::read(folder.join(format!("photo{index:05}.ARW"))).unwrap(),
            replacement
        );
    }
}

#[test]
fn bulk_identity_both_choices_work_across_pages_and_storage_modes() {
    for direct in [false, true] {
        for choice in [
            PhotoRecoveryChoice::SamePhoto,
            PhotoRecoveryChoice::NewOccupant,
        ] {
            let root = TestDirectory::new();
            let (mut owner, replacement) = setup(&root, 130, direct);
            let snapshot = owner.pending_identity_snapshot().unwrap();
            assert_eq!(snapshot.len(), 130);
            let report = owner.recover_photo_identities(
                &snapshot,
                choice,
                &CancellationToken::default(),
                |_| {},
            );
            assert!(report.stopped.is_none());
            assert_eq!(report.resolved, 130);
            let c = connection(&owner);
            let current: (i64, i64, i64) = c
                .query_row(
                    "SELECT count(*),sum(rating=5),sum(tagged=1) FROM photos",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                current,
                if choice == PhotoRecoveryChoice::SamePhoto {
                    (130, 65, 44)
                } else {
                    (130, 0, 0)
                }
            );
            let archived: i64 = c
                .query_row("SELECT count(*) FROM local_displaced_photos", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(archived, 130);
            if choice == PhotoRecoveryChoice::SamePhoto {
                let timestamps: i64 = c
                    .query_row("SELECT count(*) FROM photos WHERE updated_at=20", [], |r| {
                        r.get(0)
                    })
                    .unwrap();
                assert_eq!(timestamps, 130);
            }
            assert_eq!(
                fs::read(owner.folder().join("photo00000.ARW")).unwrap(),
                replacement
            );
        }
    }
}

#[test]
fn bulk_identity_cancel_or_stale_evidence_keeps_unfinished_rows_pending() {
    for stop in ["cancel", "file", "decision", "offline"] {
        let root = TestDirectory::new();
        let (mut owner, _) = setup(&root, 3, false);
        let snapshot = owner.pending_identity_snapshot().unwrap();
        let cancellation = CancellationToken::default();
        let path = owner.folder().join("photo00001.ARW");
        if stop == "file" {
            fs::write(&path, synthetic_arw_header_at(b"2026:09:28 16:29:35\0")).unwrap();
        } else if stop == "decision" {
            connection(&owner)
                .execute(
                    "UPDATE photos SET rating=4 WHERE relative_path='photo00001.ARW'",
                    [],
                )
                .unwrap();
        } else if stop == "offline" {
            fs::remove_file(&path).unwrap();
        }
        let report = owner.recover_photo_identities(
            &snapshot,
            PhotoRecoveryChoice::NewOccupant,
            &cancellation,
            |_| {
                if stop == "cancel" {
                    cancellation.cancel();
                }
            },
        );
        assert_eq!((report.resolved, report.total), (1, 3));
        let (failed, error) = report.stopped.unwrap();
        assert_eq!(failed, "photo00001.ARW");
        if stop == "cancel" {
            assert!(matches!(
                error,
                FolderSessionError::Provider(ProviderError::Cancelled)
            ));
        } else if stop != "offline" {
            assert!(matches!(
                error,
                FolderSessionError::Database(DatabaseError::PhotoEvidenceMismatch)
            ));
        }
        assert_eq!(owner.pending_identity_snapshot().unwrap().len(), 2);
        let archived: i64 = connection(&owner)
            .query_row("SELECT count(*) FROM local_displaced_photos", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(archived, 1);
    }
}

#[test]
fn bulk_identity_refuses_competing_candidates_including_across_page_boundaries() {
    let root = TestDirectory::new();
    let (mut owner, _) = setup(&root, 128, false);
    fs::write(
        owner.folder().join("photo00127.ARW"),
        synthetic_arw_header_at(b"2026:09:28 16:29:35\0"),
    )
    .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    assert!(matches!(owner.pending_identity_snapshot(),
        Err(FolderSessionError::MultiplePhotoCandidates(path)) if path == "photo00127.ARW"));
    let archived: i64 = connection(&owner)
        .query_row("SELECT count(*) FROM local_displaced_photos", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(archived, 0);
}

#[test]
fn unchanged_folder_reopen_preserves_rated_and_unrated_photos_without_conflicts() {
    for direct in [false, true] {
        let root = TestDirectory::new();
        let folder = root.0.join("photos");
        let locks = root.0.join("locks");
        fs::create_dir(&folder).unwrap();
        let original = synthetic_arw_header();
        for name in ["rated.ARW", "unrated.ARW"] {
            fs::write(folder.join(name), &original).unwrap();
        }
        let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
        owner
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, !direct)
            .unwrap();
        owner
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        let rated = owner.reviewable_root_photos(None).unwrap().remove(0);
        owner
            .edit_photo(
                &rated.metadata_hash,
                &RelativeLocator::new(vec![rated.relative_path]).unwrap(),
                PhotoDecision::Rating(5),
            )
            .unwrap();
        let saved: Vec<(String, i64, i64)> = connection(&owner)
            .prepare("SELECT relative_path,rating,updated_at FROM photos ORDER BY relative_path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(owner);
        let mut reopened = FolderSession::open_in(&folder, &locks).unwrap();
        reopened
            .open_database(SqliteDurability::Full, LocalStateAccess::Open, !direct)
            .unwrap();
        let scan = reopened
            .discover_root_arws(&CancellationToken::default(), |_| {})
            .unwrap();
        assert_eq!((scan.existing, scan.conflicts), (2, 0));
        assert!(reopened.pending_identity_snapshot().unwrap().is_empty());
        let after: Vec<(String, i64, i64)> = connection(&reopened)
            .prepare("SELECT relative_path,rating,updated_at FROM photos ORDER BY relative_path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(saved, after);
        for name in ["rated.ARW", "unrated.ARW"] {
            assert_eq!(fs::read(folder.join(name)).unwrap(), original);
        }
    }
}
