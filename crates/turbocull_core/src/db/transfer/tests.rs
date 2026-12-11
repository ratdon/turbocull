use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::db::{OperationKind, PhotoDecision, PhotoKey};
use crate::discovery::CameraMetadata;
use crate::settings::SqliteDurability;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-db-transfer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self, name: &str) -> LocalDatabase {
        let mut database = LocalDatabase::open(&self.0.join(name), SqliteDurability::Full).unwrap();
        database.bind_folder(name.as_bytes()).unwrap();
        database
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn locator(name: &str) -> RelativeLocator {
    RelativeLocator::new(vec![name.into()]).unwrap()
}

fn observe(database: &mut LocalDatabase, name: &str, second: u8) -> String {
    let metadata = CameraMetadata {
        model: Some("cam".into()),
        capture_time: Some(format!("2026:09:29 10:00:{second:02}")),
        ..Default::default()
    };
    match database
        .observe_photo_versioned(&locator(name), &metadata, Some(10), Some(&[second]))
        .unwrap()
    {
        crate::db::ObservationOutcome::Inserted { metadata_hash, .. } => metadata_hash,
        outcome => panic!("{outcome:?}"),
    }
}

fn key(hash: &str, name: &str) -> PhotoRecordKey {
    PhotoRecordKey {
        metadata_hash: hash.into(),
        relative_path: name.into(),
    }
}

fn copied(photo: &TransferPhoto) -> TransferredPhoto {
    TransferredPhoto {
        photo: photo.clone(),
        file_size: 10,
        file_version: vec![0xd0],
        replaces_prior: false,
    }
}

#[test]
fn restored_versions_are_atomic_and_accept_a_replay() {
    let scratch = Scratch::new();
    let mut database = scratch.open("folder");
    let a = observe(&mut database, "A.ARW", 1);
    let b = observe(&mut database, "B.ARW", 2);
    let mut versions = [
        RestoredPhotoVersion {
            key: key(&a, "A.ARW"),
            before: vec![1],
            after: vec![10],
        },
        RestoredPhotoVersion {
            key: key(&b, "B.ARW"),
            before: vec![99],
            after: vec![20],
        },
    ];
    assert!(matches!(
        database.refresh_restored_photo_versions(&versions),
        Err(DatabaseError::FileVersionMismatch)
    ));
    assert_eq!(
        database
            .observed_file_version(&a, &locator("A.ARW"))
            .unwrap(),
        [1]
    );
    versions[1].before = vec![2];
    database.refresh_restored_photo_versions(&versions).unwrap();
    database.refresh_restored_photo_versions(&versions).unwrap();
    assert_eq!(
        database
            .observed_file_version(&a, &locator("A.ARW"))
            .unwrap(),
        [10]
    );
    assert_eq!(
        database
            .observed_file_version(&b, &locator("B.ARW"))
            .unwrap(),
        [20]
    );
    versions[0].key.metadata_hash = "different".into();
    assert!(matches!(
        database.refresh_restored_photo_versions(&versions),
        Err(DatabaseError::FileVersionMismatch)
    ));
}

fn row(database: &LocalDatabase, name: &str) -> (u8, bool, i64, String) {
    database
        .connection
        .query_row(
            "SELECT rating, tagged, updated_at, identity_status FROM photos
                 WHERE relative_path = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
}

#[test]
fn transfer_photos_carry_decisions_and_group_placement() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = observe(&mut source, "A.ARW", 1);
    let b = observe(&mut source, "B.ARW", 2);
    let c = observe(&mut source, "C.ARW", 3);
    source
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Rating(4))
        .unwrap();
    source
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Tagged(true))
        .unwrap();
    let photos = source.transfer_photos(&[key(&a, "A.ARW")]).unwrap();
    assert_eq!(
        (
            photos[0].rating,
            photos[0].tagged,
            photos[0].file_version.as_slice()
        ),
        (4, true, [1].as_slice())
    );
    assert!(photos[0].updated_at > photos[0].created_at);
    assert!(matches!(
        source.transfer_photos(&[key("other", "A.ARW")]),
        Err(DatabaseError::PhotoNotFound)
    ));
    source
        .create_manual_stack(
            "stack",
            &[
                PhotoKey {
                    metadata_hash: &b,
                    locator: &locator("B.ARW"),
                },
                PhotoKey {
                    metadata_hash: &c,
                    locator: &locator("C.ARW"),
                },
            ],
        )
        .unwrap();
    let stack = source.transfer_photos(&[key(&b, "B.ARW")]).unwrap()[0]
        .stack
        .clone()
        .expect("a grouped photo carries its group");
    assert_eq!((stack.id.as_str(), stack.user_modified), ("stack", true));
    assert!(
        source.transfer_photos(&[key(&a, "A.ARW")]).unwrap()[0]
            .stack
            .is_none()
    );
    assert_eq!(
        source.folded_locators().unwrap(),
        ["a.arw", "b.arw", "c.arw"].map(String::from).into()
    );
}

fn placement(database: &LocalDatabase, name: &str) -> (Option<String>, i64) {
    database
        .connection
        .query_row(
            "SELECT stack_id, updated_at FROM photos WHERE relative_path = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

#[test]
fn transferred_stack_settings_advance_the_edit_clock() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = key(&observe(&mut source, "A.ARW", 1), "A.ARW");
    let b = key(&observe(&mut source, "B.ARW", 2), "B.ARW");
    let crate::db::GroupOutcome::Changed { stack_id, .. } =
        source.group_photos(&[a.clone(), b.clone()]).unwrap()
    else {
        panic!("not grouped");
    };
    source
        .connection
        .execute(
            "UPDATE stacks SET updated_at = 8000000000000000000 WHERE id = ?1",
            [&stack_id],
        )
        .unwrap();
    let photos: Vec<_> = source
        .transfer_photos(&[a, b])
        .unwrap()
        .iter()
        .map(copied)
        .collect();
    let mut destination = scratch.open("destination");
    destination
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    destination
        .import_transferred_photos("copy", &photos, DecisionChoice::KeepNewest)
        .unwrap();
    assert!(destination.set_stack_collapsed(&stack_id, false).unwrap());
    let updated: i64 = destination
        .connection
        .query_row(
            "SELECT updated_at FROM stacks WHERE id = ?1",
            [&stack_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(updated, 8_000_000_000_000_000_001);
}

#[test]
fn groups_travel_with_copies_and_moves_without_joining_unrelated_photos() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let names = ["B.ARW", "C.ARW", "D.ARW"];
    let keys: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| key(&observe(&mut source, name, index as u8 + 1), name))
        .collect();
    let crate::db::GroupOutcome::Changed { stack_id, .. } = source.group_photos(&keys).unwrap()
    else {
        panic!("not grouped");
    };
    source.set_stack_collapsed(&stack_id, true).unwrap();
    let photos = source.transfer_photos(&keys).unwrap();
    let group_created = photos[0].stack.as_ref().unwrap().created_at;
    let imported: Vec<_> = photos.iter().map(copied).collect();

    let mut destination = scratch.open("destination");
    destination
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    destination
        .import_transferred_photos("copy", &imported[..1], DecisionChoice::KeepNewest)
        .unwrap();
    assert_eq!(
        placement(&destination, "B.ARW"),
        (None, photos[0].updated_at),
        "one photo of a group is copied standalone, with its own edit time"
    );
    destination
        .import_transferred_photos("copy", &imported[1..], DecisionChoice::KeepNewest)
        .unwrap();
    assert_eq!(
        placement(&destination, "C.ARW").0.as_deref(),
        Some(stack_id.as_str())
    );
    assert_eq!(
        placement(&destination, "D.ARW").0.as_deref(),
        Some(stack_id.as_str())
    );
    assert_eq!(
        placement(&destination, "B.ARW").0,
        None,
        "an equal-time row keeps its placement"
    );
    let summary = &destination
        .stack_summaries(std::slice::from_ref(&stack_id))
        .unwrap()[0];
    assert!(summary.collapsed && !summary.automatic);
    assert_eq!(
        destination
            .import_transferred_photos("copy", &imported, DecisionChoice::KeepNewest)
            .unwrap(),
        3,
        "a replay changes nothing and does not conflict"
    );
    assert_eq!(placement(&destination, "B.ARW").0, None);

    let mut other = scratch.open("other");
    let x = observe(&mut other, "X.ARW", 7);
    let y = observe(&mut other, "Y.ARW", 8);
    other
        .connection
        .execute(
            "INSERT INTO stacks (id, created_at, updated_at) VALUES (?1, 1, 1)",
            [&stack_id],
        )
        .unwrap();
    other
        .connection
        .execute(
            "UPDATE photos SET stack_id = ?1 WHERE relative_path IN ('X.ARW', 'Y.ARW')",
            [&stack_id],
        )
        .unwrap();
    other
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    other
        .import_transferred_photos("copy", &imported[..2], DecisionChoice::KeepNewest)
        .unwrap();
    let renamed = format!("{stack_id}~{group_created}");
    assert_eq!(
        placement(&other, "B.ARW").0.as_deref(),
        Some(renamed.as_str())
    );
    assert_eq!(
        placement(&other, "C.ARW").0.as_deref(),
        Some(renamed.as_str())
    );
    assert_eq!(
        other
            .stack_member_keys(std::slice::from_ref(&stack_id))
            .unwrap(),
        [key(&x, "X.ARW"), key(&y, "Y.ARW")],
        "an unrelated group with the same ID is never joined"
    );

    source
        .prepare_operation("move-src", OperationKind::Move, 1, b"plan")
        .unwrap();
    let generation = source.sync_status().unwrap().generation;
    let before = placement(&source, "D.ARW").1;
    assert_eq!(
        source.retire_moved_photos("move-src", &keys[..1]).unwrap(),
        1
    );
    assert_eq!(
        placement(&source, "C.ARW").0.as_deref(),
        Some(stack_id.as_str())
    );
    assert_eq!(
        source.retire_moved_photos("move-src", &keys[1..2]).unwrap(),
        1
    );
    let (group, updated_at) = placement(&source, "D.ARW");
    assert_eq!(group, None, "the one photo left behind becomes standalone");
    assert!(updated_at > before);
    assert!(
        source
            .stack_summaries(std::slice::from_ref(&stack_id))
            .unwrap()
            .is_empty()
    );
    assert_eq!(source.sync_status().unwrap().generation, generation + 2);
}

#[test]
fn import_keeps_source_timestamps_and_completion_unblocks_sync() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = observe(&mut source, "A.ARW", 1);
    let b = observe(&mut source, "B.ARW", 2);
    source
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Rating(5))
        .unwrap();
    let photos = source
        .transfer_photos(&[key(&a, "A.ARW"), key(&b, "B.ARW")])
        .unwrap();

    let mut destination = scratch.open("destination");
    let before = destination.sync_status().unwrap().generation;
    assert!(matches!(
        destination.import_transferred_photos(
            "missing",
            &[copied(&photos[0])],
            DecisionChoice::KeepNewest
        ),
        Err(DatabaseError::OperationNotFound)
    ));
    destination
        .prepare_operation("copy-1", OperationKind::Copy, 1, b"plan")
        .unwrap();
    assert!(matches!(
        destination.ensure_portable_sync_ready(),
        Err(DatabaseError::PortableMergeBlocked)
    ));
    let imported: Vec<_> = photos.iter().map(copied).collect();
    assert_eq!(
        destination
            .import_transferred_photos("copy-1", &imported, DecisionChoice::KeepNewest)
            .unwrap(),
        2
    );
    assert_eq!(
        row(&destination, "A.ARW"),
        (5, false, photos[0].updated_at, "unambiguous".into())
    );
    assert_eq!(destination.sync_status().unwrap().generation, before + 1);
    assert!(destination.sync_status().unwrap().pending);
    assert_eq!(destination.incomplete_operation_ids().unwrap(), ["copy-1"]);
    destination.complete_operation("copy-1", b"{}").unwrap();
    assert!(destination.incomplete_operation_ids().unwrap().is_empty());
    destination.ensure_portable_sync_ready().unwrap();
    assert!(matches!(
        destination.append_operation_progress("copy-1", Some(0), "late", None),
        Err(DatabaseError::OperationComplete)
    ));
    let stages: Vec<_> = destination
        .operation_progress("copy-1", 0)
        .unwrap()
        .into_iter()
        .map(|progress| progress.stage)
        .collect();
    assert_eq!(stages, [STAGE_DECISIONS_MERGED, STAGE_COMPLETE]);

    let edit = destination
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Rating(1))
        .unwrap();
    let crate::db::EditOutcome::Changed { updated_at, .. } = edit else {
        panic!("edit unchanged");
    };
    assert!(updated_at > photos[0].updated_at);
}

#[test]
fn import_merges_by_edit_time_and_refuses_occupied_paths_atomically() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = observe(&mut source, "A.ARW", 1);
    let b = observe(&mut source, "B.ARW", 2);
    let c = observe(&mut source, "C.ARW", 3);
    for (hash, name) in [(&a, "A.ARW"), (&b, "B.ARW"), (&c, "C.ARW")] {
        source
            .edit_photo(hash, &locator(name), PhotoDecision::Rating(3))
            .unwrap();
    }
    let photos = source
        .transfer_photos(&[key(&a, "A.ARW"), key(&b, "B.ARW"), key(&c, "C.ARW")])
        .unwrap();

    let mut destination = scratch.open("destination");
    destination
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    assert_eq!(observe(&mut destination, "A.ARW", 1), a);
    assert_eq!(observe(&mut destination, "B.ARW", 2), b);
    destination
        .edit_photo_at(
            &b,
            &locator("B.ARW"),
            PhotoDecision::Rating(1),
            photos[1].updated_at + 1,
        )
        .unwrap();
    let other = CameraMetadata {
        model: Some("cam".into()),
        capture_time: Some("2026:09:29 11:00:00".into()),
        ..Default::default()
    };
    destination
        .observe_photo_versioned(&locator("C.ARW"), &other, Some(10), Some(&[9]))
        .unwrap();
    let generation = destination.sync_status().unwrap().generation;

    let all: Vec<_> = photos.iter().map(copied).collect();
    assert!(matches!(
        destination.import_transferred_photos("copy", &all, DecisionChoice::KeepNewest),
        Err(DatabaseError::TransferDestinationOccupied(path)) if path == "C.ARW"
    ));
    assert_eq!(row(&destination, "A.ARW").0, 0);
    assert_eq!(destination.sync_status().unwrap().generation, generation);
    assert!(
        destination
            .operation_progress("copy", 0)
            .unwrap()
            .is_empty()
    );

    destination
        .import_transferred_photos("copy", &all[..2], DecisionChoice::KeepNewest)
        .unwrap();
    assert_eq!(
        row(&destination, "A.ARW").0,
        3,
        "unedited scan takes the copy"
    );
    assert_eq!(
        row(&destination, "B.ARW").0,
        1,
        "newer destination edit kept"
    );

    let mut twin = all[0].clone();
    twin.photo.relative_path = "a.arw".into();
    assert!(matches!(
        destination.import_transferred_photos("copy", &[twin], DecisionChoice::KeepNewest),
        Err(DatabaseError::TransferDestinationOccupied(path)) if path == "a.arw"
    ));
}

#[test]
fn renames_and_retirements_replay_idempotently_and_block_stale_portable_rows() {
    let scratch = Scratch::new();
    let mut database = scratch.open("folder");
    let a = observe(&mut database, "A.ARW", 1);
    let b = observe(&mut database, "B.ARW", 2);
    database
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Rating(5))
        .unwrap();
    let stale = scratch.0.join("stale.db");
    database.create_portable_snapshot(&stale).unwrap();
    database
        .prepare_operation("rename", OperationKind::Rename, 2, b"plan")
        .unwrap();
    let photos = database
        .transfer_photos(&[key(&a, "A.ARW"), key(&b, "B.ARW")])
        .unwrap();
    let new_a = crate::transfer::metadata_hash_for_name(&photos[0], "B.ARW").unwrap();
    let new_b = crate::transfer::metadata_hash_for_name(&photos[1], "A.ARW").unwrap();
    assert_eq!(
        crate::transfer::metadata_hash_for_name(&photos[0], "A.ARW").as_deref(),
        Some(a.as_str())
    );
    let swap = [
        RenamedPhoto {
            old: key(&a, "A.ARW"),
            new: key(&new_a, "B.ARW"),
            file_size: 10,
            file_version: vec![7],
        },
        RenamedPhoto {
            old: key(&b, "B.ARW"),
            new: key(&new_b, "A.ARW"),
            file_size: 10,
            file_version: vec![8],
        },
    ];
    for path in ["A.xmp", "b.XMP", "keep.xmp"] {
        database
            .record_sidecar_write(path, crate::db::SidecarWrite::Created, "d")
            .unwrap();
    }
    let eligible = |database: &LocalDatabase, path: &str| {
        database
            .sidecar_record(path)
            .unwrap()
            .unwrap()
            .purge_eligible
    };
    let generation = database.sync_status().unwrap().generation;
    assert_eq!(database.apply_renames("rename", &swap).unwrap(), 2);
    assert!(!eligible(&database, "A.xmp") && !eligible(&database, "b.XMP"));
    assert!(eligible(&database, "keep.xmp"));
    assert_eq!(database.apply_renames("rename", &swap).unwrap(), 0);
    assert_eq!(database.sync_status().unwrap().generation, generation + 1);
    assert_eq!(row(&database, "B.ARW").0, 5);
    let original: Option<String> = database
        .connection
        .query_row(
            "SELECT original_filename FROM photos WHERE relative_path = 'B.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(original.as_deref(), Some("A.ARW"));
    database.complete_operation("rename", b"").unwrap();
    assert_eq!(database.merge_portable(&stale).unwrap(), 0);
    assert_eq!(row(&database, "B.ARW").0, 5);

    database
        .prepare_operation("move-src", OperationKind::Move, 2, b"plan")
        .unwrap();
    assert_eq!(
        database
            .retire_moved_photos("move-src", &[key(&new_a, "B.ARW")])
            .unwrap(),
        1
    );
    assert_eq!(
        database
            .retire_moved_photos("move-src", &[key(&new_a, "B.ARW")])
            .unwrap(),
        0
    );
    assert_eq!(
        database.folded_locators().unwrap(),
        ["a.arw".to_owned(), "keep.xmp".to_owned()].into()
    );
    database.complete_operation("move-src", b"").unwrap();
    assert_eq!(database.merge_portable(&stale).unwrap(), 0);
    assert!(matches!(
        database.apply_renames("missing", &swap),
        Err(DatabaseError::PhotoNotFound)
    ));
}

#[test]
fn replace_retires_the_prior_record_and_a_stale_portable_copy_cannot_restore_it() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = observe(&mut source, "A.ARW", 1);
    source
        .edit_photo(&a, &locator("A.ARW"), PhotoDecision::Rating(4))
        .unwrap();
    let incoming = copied(&source.transfer_photos(&[key(&a, "A.ARW")]).unwrap()[0]);

    let mut destination = scratch.open("destination");
    let prior = observe(&mut destination, "A.ARW", 9);
    observe(&mut destination, "S.ARW", 8);
    destination
        .edit_photo(&prior, &locator("A.ARW"), PhotoDecision::Rating(5))
        .unwrap();
    assert!(destination.replaceable_locator("A.ARW").unwrap());
    assert!(destination.replaceable_locator("new.ARW").unwrap());
    assert!(
        !destination.replaceable_locator("a.arw").unwrap(),
        "another letter case is not the same destination"
    );
    let stale = scratch.0.join("stale.db");
    destination.create_portable_snapshot(&stale).unwrap();
    destination
        .prepare_operation("copy", OperationKind::Copy, 3, b"plan")
        .unwrap();
    assert!(matches!(
        destination.import_transferred_photos("copy", std::slice::from_ref(&incoming), DecisionChoice::KeepNewest),
        Err(DatabaseError::TransferDestinationOccupied(path)) if path == "A.ARW"
    ));
    let replacing = TransferredPhoto {
        replaces_prior: true,
        ..incoming
    };
    assert_eq!(
        destination
            .import_transferred_photos(
                "copy",
                std::slice::from_ref(&replacing),
                DecisionChoice::KeepNewest
            )
            .unwrap(),
        1
    );
    assert_eq!(row(&destination, "A.ARW").0, 4);
    assert_eq!(
        destination
            .import_transferred_photos("copy", &[replacing], DecisionChoice::KeepNewest)
            .unwrap(),
        1,
        "a replayed import merges with the replacement"
    );
    destination.complete_operation("copy", b"").unwrap();
    assert_eq!(destination.merge_portable(&stale).unwrap(), 0);
    let hash: String = destination
        .connection
        .query_row(
            "SELECT metadata_hash FROM photos WHERE relative_path = 'A.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((hash, row(&destination, "A.ARW").0), (a, 4));

    destination
        .connection
        .execute(
            "INSERT INTO stacks (id, created_at, updated_at) VALUES ('g', 1, 1)",
            [],
        )
        .unwrap();
    destination
        .connection
        .execute(
            "UPDATE photos SET stack_id = 'g' WHERE relative_path = 'S.ARW'",
            [],
        )
        .unwrap();
    assert!(!destination.replaceable_locator("S.ARW").unwrap());
}

mod case_variant_cases;
mod decision_cases;
