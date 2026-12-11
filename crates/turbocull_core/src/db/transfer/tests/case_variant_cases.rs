use super::*;
use crate::transfer::{DecisionChoice, metadata_hash_for_name};

fn count(database: &LocalDatabase) -> i64 {
    database
        .connection
        .query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn import_refuses_a_name_held_under_another_letter_case_also_within_one_batch() {
    let scratch = Scratch::new();
    let mut source = scratch.open("source");
    let a = observe(&mut source, "A.ARW", 1);
    let b = observe(&mut source, "B.ARW", 2);
    let photos = source
        .transfer_photos(&[key(&a, "A.ARW"), key(&b, "B.ARW")])
        .unwrap();

    let mut held = scratch.open("held");
    observe(&mut held, "a.arw", 9);
    held.prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    assert!(matches!(
        held.import_transferred_photos("copy", &[copied(&photos[0])], DecisionChoice::UseSource),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "A.ARW"
    ));
    assert_eq!(count(&held), 1);

    let mut empty = scratch.open("empty");
    empty
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    let mut second = copied(&photos[1]);
    second.photo.relative_path = "a.ARW".into();
    assert!(matches!(
        empty.import_transferred_photos(
            "copy",
            &[copied(&photos[0]), second],
            DecisionChoice::UseSource
        ),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "a.ARW"
    ));
    assert_eq!(count(&empty), 0, "refused: nothing was written");
}

#[test]
fn rename_refuses_a_name_held_under_another_letter_case_also_within_one_batch() {
    let scratch = Scratch::new();
    let mut database = scratch.open("rename");
    let a = observe(&mut database, "A.ARW", 1);
    let b = observe(&mut database, "B.ARW", 2);
    observe(&mut database, "c.arw", 3);
    database
        .prepare_operation("rename", OperationKind::Rename, 2, b"plan")
        .unwrap();
    let photos = database
        .transfer_photos(&[key(&a, "A.ARW"), key(&b, "B.ARW")])
        .unwrap();
    let renamed = |index: usize, name: &str| RenamedPhoto {
        old: key(&photos[index].metadata_hash, &photos[index].relative_path),
        new: key(&metadata_hash_for_name(&photos[index], name).unwrap(), name),
        file_size: 10,
        file_version: vec![7],
    };

    assert!(matches!(
        database.apply_renames("rename", &[renamed(0, "C.ARW")]),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "C.ARW"
    ));
    assert!(matches!(
        database.apply_renames("rename", &[renamed(0, "X.ARW"), renamed(1, "x.arw")]),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "x.arw"
    ));
    assert_eq!(row(&database, "A.ARW").3, "unambiguous", "refused: A kept");
    assert_eq!(row(&database, "B.ARW").3, "unambiguous", "refused: B kept");
    assert_eq!(
        database
            .apply_renames("rename", &[renamed(0, "B.ARW"), renamed(1, "A.ARW")])
            .unwrap(),
        2,
        "a swap is not a case collision"
    );
}
