//! Bulk edits and imported ratings.

use super::*;

#[test]
fn bulk_edits_commit_once_and_toggle_keep_as_a_group() {
    let mut fixture = Fixture::new();
    let mut keys = Vec::new();
    for name in ["a.ARW", "b.ARW", "c.ARW"] {
        let hash = fixture.add(name, "2026:01:01 10:00:00", None, "ILCE-1");
        keys.push(PhotoRecordKey {
            metadata_hash: hash,
            relative_path: name.into(),
        });
    }
    fixture.decide("a.ARW", &keys[0].metadata_hash.clone(), 3, true);
    let before = fixture.generation();
    let unchanged_at = fixture.decision("a.ARW").2;
    assert_eq!(
        fixture
            .database
            .edit_photos_at(&keys, BulkEdit::Rating(3), 1)
            .unwrap(),
        BulkEditOutcome::Changed {
            photos: 2,
            updated_at: unchanged_at + 1,
            generation: before + 1
        }
    );
    assert_eq!(fixture.decision("a.ARW"), (3, true, unchanged_at));
    assert_eq!(fixture.decision("b.ARW"), (3, false, unchanged_at + 1));
    assert_eq!(fixture.decision("c.ARW"), (3, false, unchanged_at + 1));
    assert_eq!(
        fixture
            .database
            .edit_photos(&keys, BulkEdit::Rating(3))
            .unwrap(),
        BulkEditOutcome::Unchanged
    );
    assert_eq!(fixture.generation(), before + 1);

    assert!(matches!(
        fixture.database.edit_photos(&keys, BulkEdit::ToggleKeep),
        Ok(BulkEditOutcome::Changed { photos: 2, .. })
    ));
    for name in ["a.ARW", "b.ARW", "c.ARW"] {
        assert_eq!(fixture.decision(name).0, 3);
        assert!(fixture.decision(name).1);
    }
    assert!(matches!(
        fixture.database.edit_photos(&keys, BulkEdit::ToggleKeep),
        Ok(BulkEditOutcome::Changed { photos: 3, .. })
    ));
    assert!(
        ["a.ARW", "b.ARW", "c.ARW"]
            .iter()
            .all(|name| !fixture.decision(name).1)
    );
    let states = fixture.database.selected_photo_states(&keys).unwrap();
    assert_eq!(states.len(), 3);
    assert!(
        states
            .iter()
            .all(|state| state.rating == 3 && !state.tagged)
    );
}

#[test]
fn invalid_or_stale_bulk_targets_change_nothing() {
    let mut fixture = Fixture::new();
    let mut keys = Vec::new();
    for name in ["a.ARW", "b.ARW"] {
        let hash = fixture.add(name, "2026:01:01 10:00:00", None, "ILCE-1");
        keys.push(PhotoRecordKey {
            metadata_hash: hash,
            relative_path: name.into(),
        });
    }
    let generation = fixture.generation();
    let before: Vec<_> = ["a.ARW", "b.ARW"]
        .iter()
        .map(|name| fixture.decision(name))
        .collect();
    let mut stale = keys.clone();
    stale[1].metadata_hash.push('0');
    assert!(matches!(
        fixture.database.edit_photos(&stale, BulkEdit::Rating(4)),
        Err(DatabaseError::PhotoNotFound)
    ));
    let duplicate = vec![keys[0].clone(), keys[0].clone()];
    assert!(matches!(
        fixture
            .database
            .edit_photos(&duplicate, BulkEdit::Rating(4)),
        Err(DatabaseError::InvalidBulkEdit)
    ));
    assert!(matches!(
        fixture.database.edit_photos(&[], BulkEdit::ToggleKeep),
        Err(DatabaseError::InvalidBulkEdit)
    ));
    assert!(matches!(
        fixture.database.edit_photos(&keys, BulkEdit::Rating(6)),
        Err(DatabaseError::InvalidRating(6))
    ));
    let replacement = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:01:01 10:00:09".into()),
        ..CameraMetadata::default()
    };
    assert_eq!(
        fixture
            .database
            .observe_photo_versioned(
                &RelativeLocator::new(vec!["b.ARW".into()]).unwrap(),
                &replacement,
                Some(2),
                Some(b"v2"),
            )
            .unwrap(),
        ObservationOutcome::ConflictingPath
    );
    let generation_after_conflict = fixture.generation();
    assert!(generation_after_conflict > generation);
    assert!(matches!(
        fixture.database.edit_photos(&keys, BulkEdit::Rating(4)),
        Err(DatabaseError::PhotoNotFound)
    ));
    assert_eq!(fixture.generation(), generation_after_conflict);
    assert_eq!(fixture.decision("a.ARW"), before[0]);
    assert_eq!(fixture.decision("b.ARW"), before[1]);
    let states = fixture.database.selected_photo_states(&keys).unwrap();
    assert_eq!(
        states
            .iter()
            .map(|state| state.key.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["a.ARW"]
    );
}

#[test]
fn xmp_import_updates_only_supplied_fields_as_one_new_decision_batch() {
    let mut fixture = Fixture::new();
    let mut keys = Vec::new();
    for name in ["a.ARW", "b.ARW", "c.ARW"] {
        let hash = fixture.add(name, "2026:01:01 10:00:00", None, "ILCE-1");
        keys.push(PhotoRecordKey {
            metadata_hash: hash,
            relative_path: name.into(),
        });
    }
    fixture.decide("a.ARW", &keys[0].metadata_hash.clone(), 2, true);
    fixture.decide("b.ARW", &keys[1].metadata_hash.clone(), 4, false);
    let generation = fixture.generation();
    let (_, _, b_at) = fixture.decision("b.ARW");
    use crate::xmp::SidecarDecision;
    let stars = |value| SidecarDecision {
        rating: Some(value),
        keep: None,
    };
    // A wall clock behind the last edit still yields a strictly newer decision.
    assert_eq!(
        fixture
            .database
            .import_xmp_decisions_at(
                &[
                    (keys[0].clone(), stars(5)),
                    (
                        keys[1].clone(),
                        SidecarDecision {
                            rating: None,
                            keep: Some(true)
                        }
                    ),
                    (keys[2].clone(), stars(0))
                ],
                1
            )
            .unwrap(),
        BulkEditOutcome::Changed {
            photos: 2,
            updated_at: b_at + 1,
            generation: generation + 1
        }
    );
    assert_eq!(fixture.decision("a.ARW"), (5, true, b_at + 1));
    assert_eq!(fixture.decision("b.ARW"), (4, true, b_at + 1));
    assert_eq!(fixture.decision("c.ARW").0, 0);
    assert_eq!(
        fixture
            .database
            .import_xmp_decisions(&[(keys[0].clone(), stars(5))])
            .unwrap(),
        BulkEditOutcome::Unchanged
    );
    let mut stale = keys[1].clone();
    stale.metadata_hash.push('0');
    for invalid in [
        vec![(keys[2].clone(), stars(3)), (stale, stars(3))],
        vec![(keys[2].clone(), stars(3)), (keys[2].clone(), stars(1))],
        vec![(keys[2].clone(), stars(6))],
        Vec::new(),
    ] {
        assert!(fixture.database.import_xmp_decisions(&invalid).is_err());
    }
    assert_eq!(fixture.decision("c.ARW").0, 0);
    assert_eq!(fixture.generation(), generation + 1);
}
