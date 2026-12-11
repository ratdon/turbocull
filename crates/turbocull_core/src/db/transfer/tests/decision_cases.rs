use super::*;
use crate::transfer::DecisionChoice;

const NAMES: [&str; 5] = ["A.ARW", "B.ARW", "C.ARW", "D.ARW", "E.ARW"];

/// Destination rows A-E and incoming copies of the same photos: A differs at the same edit
/// time (the only tie), B is older, C is newer, D meets an unedited row, E is identical.
fn fixture(scratch: &Scratch, name: &str) -> (LocalDatabase, Vec<TransferredPhoto>) {
    let mut destination = scratch.open(name);
    destination
        .prepare_operation("copy", OperationKind::Copy, 1, b"plan")
        .unwrap();
    let hashes: Vec<String> = NAMES
        .iter()
        .zip(1u8..)
        .map(|(name, second)| observe(&mut destination, name, second))
        .collect();
    for (index, rating) in [(0, 5), (1, 2), (2, 2), (4, 3)] {
        destination
            .edit_photo(
                &hashes[index],
                &locator(NAMES[index]),
                PhotoDecision::Rating(rating),
            )
            .unwrap();
    }
    let keys: Vec<_> = NAMES
        .iter()
        .zip(&hashes)
        .map(|(name, hash)| key(hash, name))
        .collect();
    let mut incoming: Vec<TransferredPhoto> = destination
        .transfer_photos(&keys)
        .unwrap()
        .iter()
        .map(copied)
        .collect();
    for (photo, (rating, tagged, shift)) in incoming.iter_mut().zip([
        (4, true, 0),
        (4, false, -1),
        (4, false, 1),
        (3, false, 0),
        (3, false, 0),
    ]) {
        photo.photo.rating = rating;
        photo.photo.tagged = tagged;
        photo.photo.updated_at += shift;
    }
    (destination, incoming)
}

fn photos(incoming: &[TransferredPhoto]) -> Vec<TransferPhoto> {
    incoming.iter().map(|entry| entry.photo.clone()).collect()
}

#[test]
fn only_equal_time_differences_are_asked_and_each_choice_settles_them() {
    let scratch = Scratch::new();
    let (destination, incoming) = fixture(&scratch, "preflight");
    let tie_time = row(&destination, "A.ARW").2;
    assert_eq!(
        destination
            .transfer_decision_ties(&photos(&incoming))
            .unwrap(),
        vec![DecisionTie {
            relative_path: "A.ARW".into(),
            source_rating: 4,
            source_tagged: true,
            destination_rating: 5,
            destination_tagged: false,
            updated_at: tie_time,
        }],
        "newer, older, unedited and identical rows need no answer"
    );
    let mut other_photo = incoming[0].photo.clone();
    other_photo.metadata_hash = "other".into();
    assert!(
        destination
            .transfer_decision_ties(&[other_photo])
            .unwrap()
            .is_empty(),
        "a different photo at the name is a collision, not a decision question"
    );

    for (choice, expected) in [
        (DecisionChoice::UseSource, (4, true)),
        (DecisionChoice::KeepDestination, (5, false)),
        (DecisionChoice::KeepNewest, (5, true)),
    ] {
        let (mut destination, incoming) = fixture(&scratch, choice.as_str());
        let tie_time = row(&destination, "A.ARW").2;
        assert_eq!(
            destination
                .import_transferred_photos("copy", &incoming, choice)
                .unwrap(),
            5
        );
        let (rating, tagged, updated_at, _) = row(&destination, "A.ARW");
        assert_eq!((rating, tagged), expected, "{choice:?}");
        match choice {
            DecisionChoice::KeepDestination => assert_eq!(updated_at, tie_time),
            _ => assert!(updated_at > tie_time, "{choice:?} is a new edit"),
        }
        assert_eq!(row(&destination, "B.ARW").0, 2, "newer destination kept");
        let (rating, _, updated_at, _) = row(&destination, "C.ARW");
        assert_eq!(
            (rating, updated_at),
            (4, incoming[2].photo.updated_at),
            "newer source wins with its own edit time"
        );
        assert_eq!(row(&destination, "D.ARW").0, 3, "unedited row takes it");
        assert_eq!(row(&destination, "E.ARW").0, 3);
        assert_eq!(destination.portable_conflict_count().unwrap(), 0);
        let remaining = destination
            .transfer_decision_ties(&photos(&incoming))
            .unwrap();
        assert_eq!(
            remaining.len(),
            usize::from(choice == DecisionChoice::KeepDestination),
            "{choice:?}"
        );
    }
}

#[test]
fn an_uncertain_match_is_a_different_file_that_only_an_explicit_replace_takes() {
    let scratch = Scratch::new();
    let (mut destination, mut incoming) = fixture(&scratch, "ambiguous");
    destination
        .connection
        .execute(
            "UPDATE photos SET identity_status = 'ambiguous'
             WHERE relative_path IN ('A.ARW', 'C.ARW', 'E.ARW')",
            [],
        )
        .unwrap();
    assert!(
        destination
            .transfer_decision_ties(&photos(&incoming))
            .unwrap()
            .is_empty(),
        "a different file is never a decision question"
    );
    let names: Vec<String> = NAMES.iter().map(|name| name.to_lowercase()).collect();
    let mut uncertain: Vec<String> = destination
        .uncertain_destination_names(&names)
        .unwrap()
        .into_iter()
        .collect();
    uncertain.sort();
    assert_eq!(uncertain, ["a.arw", "c.arw", "e.arw"], "any letter case");

    assert!(matches!(
        destination.import_transferred_photos("copy", &incoming, DecisionChoice::UseSource),
        Err(DatabaseError::TransferDestinationOccupied(name)) if name == "A.ARW"
    ));
    assert_eq!(row(&destination, "A.ARW").0, 5, "refused: nothing changed");
    assert_eq!(row(&destination, "B.ARW").0, 2);

    for entry in &mut incoming {
        entry.replaces_prior =
            ["A.ARW", "C.ARW", "E.ARW"].contains(&entry.photo.relative_path.as_str());
    }
    destination
        .import_transferred_photos("copy", &incoming, DecisionChoice::KeepDestination)
        .unwrap();
    for (name, rating, tagged) in [("A.ARW", 4, true), ("C.ARW", 4, false), ("E.ARW", 3, false)] {
        let (got_rating, got_tagged, updated_at, _) = row(&destination, name);
        assert_eq!(
            (got_rating, got_tagged),
            (rating, tagged),
            "{name}: source used"
        );
        let source = incoming
            .iter()
            .find(|entry| entry.photo.relative_path == name)
            .unwrap();
        assert_eq!(
            updated_at, source.photo.updated_at,
            "{name}: source edit time"
        );
    }
    assert_eq!(
        row(&destination, "B.ARW").0,
        2,
        "confident rows settle as before"
    );
    assert_eq!(
        destination.portable_conflict_count().unwrap(),
        0,
        "no conflict record"
    );
}
