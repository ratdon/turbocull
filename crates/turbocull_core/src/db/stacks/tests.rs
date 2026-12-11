use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::db::{ObservationOutcome, PageRequest, PhotoDecision};
use crate::discovery::CameraMetadata;
use crate::filesystem::RelativeLocator;
use crate::review::{PhotoFilter, PhotoView, RatingRange, SortField};
use crate::settings::SqliteDurability;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: std::path::PathBuf,
    database: LocalDatabase,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "turbocull-stacks-db-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let mut database =
            LocalDatabase::open(&root.join("local.db"), SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        Self { root, database }
    }

    fn add(&mut self, name: &str, time: &str, subsec: &str) -> PhotoRecordKey {
        let locator = RelativeLocator::new(vec![name.into()]).unwrap();
        let metadata = CameraMetadata {
            model: Some("ILCE-1".into()),
            capture_time: Some(time.into()),
            capture_subsec: Some(subsec.into()).filter(|value: &String| !value.is_empty()),
            ..CameraMetadata::default()
        };
        match self
            .database
            .observe_photo_versioned(&locator, &metadata, Some(1), Some(b"v1"))
            .unwrap()
        {
            ObservationOutcome::Inserted { metadata_hash, .. } => PhotoRecordKey {
                metadata_hash,
                relative_path: name.into(),
            },
            other => panic!("unexpected observation {other:?}"),
        }
    }

    fn placement(&self, name: &str) -> (Option<String>, i64, i64) {
        self.database
            .connection
            .query_row(
                "SELECT stack_id, stack_order, updated_at FROM photos WHERE relative_path = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    fn generation(&self) -> i64 {
        self.database
            .connection
            .query_row("SELECT portable_generation FROM local_state", [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn listed(&self, view: &PhotoView) -> Vec<String> {
        self.database
            .reviewable_root_photo_page(view, PageRequest::First, 128)
            .unwrap()
            .photos
            .into_iter()
            .map(|photo| photo.relative_path)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn dropped_photos_join_the_target_group_and_leave_their_old_one_in_one_step() {
    let mut fixture = Fixture::new();
    let a = fixture.add("a.ARW", "2026:09:30 10:00:01", "");
    let b = fixture.add("b.ARW", "2026:09:30 10:00:02", "");
    let c = fixture.add("c.ARW", "2026:09:30 10:00:03", "");
    let d = fixture.add("d.ARW", "2026:09:30 10:00:04", "");
    let e = fixture.add("e.ARW", "2026:09:30 10:00:05", "");

    // Onto an ungrouped photo: a new group in capture order, target included.
    let GroupOutcome::Changed {
        stack_id: first,
        photos: 2,
        ..
    } = fixture
        .database
        .group_with(&b, std::slice::from_ref(&a))
        .unwrap()
    else {
        panic!("expected a new group");
    };
    assert_eq!(fixture.placement("a.ARW").1, 0);
    assert_eq!(fixture.placement("b.ARW").1, 1);
    let GroupOutcome::Changed {
        stack_id: second, ..
    } = fixture
        .database
        .group_with(&d, &[c.clone(), e.clone()])
        .unwrap()
    else {
        panic!("expected a second group");
    };

    // Moving b onto the second group dissolves the first (only a is left there).
    let before = fixture.generation();
    let (_, _, a_before) = fixture.placement("a.ARW");
    assert!(matches!(
        fixture.database.group_with(&e, std::slice::from_ref(&b)).unwrap(),
        GroupOutcome::Changed { ref stack_id, photos: 1, .. } if *stack_id == second
    ));
    assert_eq!(fixture.generation(), before + 1);
    assert_eq!(
        fixture.placement("b.ARW").0.as_deref(),
        Some(second.as_str())
    );
    assert_eq!(
        fixture.placement("b.ARW").1,
        3,
        "after the existing members"
    );
    let (a_group, _, a_after) = fixture.placement("a.ARW");
    assert_eq!(a_group, None);
    assert!(a_after > a_before);
    assert!(
        fixture
            .database
            .stack_summaries(&[first])
            .unwrap()
            .is_empty()
    );

    // Dropping members onto their own group, or a photo onto itself, changes nothing.
    let before = fixture.generation();
    assert_eq!(
        fixture
            .database
            .group_with(&c, &[d.clone(), c.clone()])
            .unwrap(),
        GroupOutcome::Unchanged
    );
    assert_eq!(fixture.generation(), before);

    // A stale target refuses with nothing changed.
    let stale = PhotoRecordKey {
        metadata_hash: "other".into(),
        relative_path: "a.ARW".into(),
    };
    assert!(
        fixture
            .database
            .group_with(&stale, std::slice::from_ref(&c))
            .is_err()
    );
    let stale_member = PhotoRecordKey {
        metadata_hash: "other".into(),
        relative_path: "b.ARW".into(),
    };
    assert!(
        fixture
            .database
            .group_with(&a, &[c.clone(), stale_member])
            .is_err()
    );
    assert_eq!(
        fixture.placement("c.ARW").0.as_deref(),
        Some(second.as_str())
    );
    assert_eq!(fixture.placement("a.ARW").0, None);
    assert_eq!(fixture.generation(), before);
}

#[test]
fn manual_groups_form_grow_split_and_dissolve_in_capture_order() {
    let mut fixture = Fixture::new();
    let a = fixture.add("a.ARW", "2026:09:30 10:00:02", "");
    let b = fixture.add("b.ARW", "2026:09:30 10:00:01", "");
    let c = fixture.add("c.ARW", "2026:09:30 10:00:03", "");
    let d = fixture.add("d.ARW", "not a time", "");
    assert!(matches!(
        fixture.database.group_photos(std::slice::from_ref(&a)),
        Err(DatabaseError::InvalidManualStack)
    ));
    assert!(matches!(
        fixture.database.group_photos(&[a.clone(), a.clone()]),
        Err(DatabaseError::InvalidBulkEdit)
    ));
    let before = fixture.generation();
    let GroupOutcome::Changed {
        stack_id,
        photos: 2,
        ..
    } = fixture
        .database
        .group_photos(&[a.clone(), b.clone()])
        .unwrap()
    else {
        panic!("expected a new group");
    };
    assert_eq!(fixture.generation(), before + 1);
    assert_eq!(
        fixture.placement("b.ARW").0.as_deref(),
        Some(stack_id.as_str())
    );
    assert_eq!(
        (fixture.placement("b.ARW").1, fixture.placement("a.ARW").1),
        (0, 1)
    );
    let (_, _, grouped_at) = fixture.placement("a.ARW");

    // Adding ungrouped photos appends them after the existing members.
    assert!(matches!(
        fixture
            .database
            .group_photos(&[d.clone(), a.clone(), c.clone()])
            .unwrap(),
        GroupOutcome::Changed { photos: 2, .. }
    ));
    assert_eq!(
        (fixture.placement("c.ARW").1, fixture.placement("d.ARW").1),
        (2, 3)
    );
    assert_eq!(fixture.placement("a.ARW").2, grouped_at);
    assert_eq!(
        fixture
            .database
            .group_photos(&[a.clone(), b.clone()])
            .unwrap(),
        GroupOutcome::Unchanged
    );
    let summary = &fixture
        .database
        .stack_summaries(std::slice::from_ref(&stack_id))
        .unwrap()[0];
    assert!(summary.collapsed && !summary.automatic);
    assert_eq!(summary.members.found, 4);
    assert_eq!(
        fixture
            .database
            .stack_member_keys(std::slice::from_ref(&stack_id))
            .unwrap(),
        vec![b.clone(), a.clone(), c.clone(), d.clone()]
    );

    assert!(matches!(
        fixture
            .database
            .ungroup_photos(&[c.clone(), d.clone()])
            .unwrap(),
        UngroupOutcome::Changed {
            photos: 2,
            dissolved: 0,
            ..
        }
    ));
    assert_eq!(fixture.placement("c.ARW").0, None);
    assert!(fixture.placement("c.ARW").2 > grouped_at);
    let second = fixture.add("e.ARW", "2026:09:30 11:00:00", "");
    fixture
        .database
        .group_photos(&[c.clone(), second.clone()])
        .unwrap();
    assert!(matches!(
        fixture.database.group_photos(&[a.clone(), c.clone()]),
        Err(DatabaseError::PhotosInDifferentGroups)
    ));
    // Taking one of two members out dissolves the group.
    assert!(matches!(
        fixture
            .database
            .ungroup_photos(std::slice::from_ref(&b))
            .unwrap(),
        UngroupOutcome::Changed {
            photos: 2,
            dissolved: 1,
            ..
        }
    ));
    assert_eq!(fixture.placement("a.ARW").0, None);
    assert!(
        fixture
            .database
            .stack_summaries(&[stack_id])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture.database.ungroup_photos(&[a, b]).unwrap(),
        UngroupOutcome::Unchanged
    );
}

#[test]
fn collapsed_groups_list_their_first_matching_member_and_keep_all_members_for_actions() {
    let mut fixture = Fixture::new();
    let a = fixture.add("a.ARW", "2026:09:30 10:00:00", "100");
    let b = fixture.add("b.ARW", "2026:09:30 10:00:00", "200");
    let c = fixture.add("c.ARW", "2026:09:30 10:00:00", "300");
    fixture.add("d.ARW", "2026:09:30 12:00:00", "");
    let GroupOutcome::Changed { stack_id, .. } = fixture
        .database
        .group_photos(&[a.clone(), b.clone(), c.clone()])
        .unwrap()
    else {
        panic!("expected a group");
    };
    let flat = PhotoView::default();
    let stacked = PhotoView {
        stacks: true,
        ..PhotoView::default()
    };
    assert_eq!(fixture.listed(&flat), ["a.ARW", "b.ARW", "c.ARW", "d.ARW"]);
    assert_eq!(fixture.listed(&stacked), ["a.ARW", "d.ARW"]);
    let page = fixture
        .database
        .reviewable_root_photo_page(&stacked, PageRequest::First, 128)
        .unwrap();
    assert_eq!(page.photos[0].stack_id.as_deref(), Some(stack_id.as_str()));
    assert_eq!(page.photos[1].stack_id, None);

    // A filter hiding the first member promotes the next matching one.
    let locator = RelativeLocator::new(vec!["b.ARW".into()]).unwrap();
    fixture
        .database
        .edit_photo(&b.metadata_hash, &locator, PhotoDecision::Rating(4))
        .unwrap();
    let four = PhotoView {
        filter: PhotoFilter {
            rating: Some(RatingRange::exactly(4).unwrap()),
            ..PhotoFilter::default()
        },
        stacks: true,
        ..PhotoView::default()
    };
    assert_eq!(fixture.listed(&four), ["b.ARW"]);
    assert_eq!(
        fixture
            .database
            .stack_member_keys(std::slice::from_ref(&stack_id))
            .unwrap()
            .len(),
        3
    );
    let mut by_capture = stacked;
    by_capture.order.field = SortField::CaptureTime;
    assert_eq!(fixture.listed(&by_capture), ["a.ARW", "d.ARW"]);

    let generation = fixture.generation();
    assert!(
        fixture
            .database
            .set_stack_collapsed(&stack_id, false)
            .unwrap()
    );
    assert!(
        !fixture
            .database
            .set_stack_collapsed(&stack_id, false)
            .unwrap()
    );
    assert_eq!(fixture.generation(), generation + 1);
    assert_eq!(
        fixture.listed(&stacked),
        ["a.ARW", "b.ARW", "c.ARW", "d.ARW"]
    );
    assert!(matches!(
        fixture.database.set_stack_collapsed("missing", true),
        Err(DatabaseError::StackNotFound)
    ));
    let summary = &fixture.database.stack_summaries(&[stack_id]).unwrap()[0];
    assert!(!summary.collapsed);
    assert_eq!(summary.members.uniform_rating(), None);
}

#[test]
fn gap_grouping_leaves_existing_groups_and_unknown_times_alone() {
    let mut fixture = Fixture::new();
    let a = fixture.add("a.ARW", "2026:09:30 10:00:00", "000");
    fixture.add("b.ARW", "2026:09:30 10:00:00", "400");
    let c = fixture.add("c.ARW", "2026:09:30 10:00:00", "800");
    fixture.add("d.ARW", "2026:09:30 10:00:01", "200");
    fixture.add("e.ARW", "2026:09:30 10:00:01", "600");
    let f = fixture.add("f.ARW", "2026:09:30 10:05:00", "000");
    fixture.add("g.ARW", "unknown", "");
    let z = fixture.add("z.ARW", "2026:09:30 11:00:00", "");
    fixture
        .database
        .group_photos(&[c.clone(), z.clone()])
        .unwrap();
    let manual = fixture.placement("c.ARW");
    assert!(matches!(
        fixture.database.group_by_capture_gap(MAX_STACK_GAP_MS + 1),
        Err(DatabaseError::InvalidStackGap(_))
    ));
    let generation = fixture.generation();
    assert_eq!(
        fixture.database.group_by_capture_gap(100).unwrap(),
        GapGrouping {
            groups: 0,
            photos: 0,
            unknown_time: 1
        }
    );
    assert_eq!(fixture.generation(), generation);
    let grouping = fixture.database.group_by_capture_gap(500).unwrap();
    assert_eq!(
        grouping,
        GapGrouping {
            groups: 2,
            photos: 4,
            unknown_time: 1
        }
    );
    assert_eq!(fixture.generation(), generation + 1);
    assert_eq!(fixture.placement("c.ARW"), manual);
    let first = fixture.placement("a.ARW").0.unwrap();
    assert_eq!(
        fixture.placement("b.ARW").0.as_deref(),
        Some(first.as_str())
    );
    let second = fixture.placement("d.ARW").0.unwrap();
    assert_ne!(first, second);
    assert_eq!(
        (fixture.placement("d.ARW").1, fixture.placement("e.ARW").1),
        (0, 1)
    );
    assert_eq!(
        fixture.placement("e.ARW").0.as_deref(),
        Some(second.as_str())
    );
    assert_eq!(
        (fixture.placement("f.ARW").0, fixture.placement("g.ARW").0),
        (None, None)
    );
    let summaries = fixture.database.stack_summaries(&[first, second]).unwrap();
    assert!(
        summaries
            .iter()
            .all(|summary| summary.automatic && summary.collapsed)
    );
    // Running it again finds nothing new; a hand edit marks the group manual.
    assert_eq!(
        fixture.database.group_by_capture_gap(500).unwrap().groups,
        0
    );
    let original_bursts = fixture.database.automatic_burst_members().unwrap();
    fixture.database.group_photos(&[a, f]).unwrap();
    let edited = fixture.placement("a.ARW");
    let generation = fixture.generation();
    assert!(matches!(
        fixture.database.ungroup_bursts(&original_bursts),
        Err(DatabaseError::PhotoEvidenceMismatch)
    ));
    assert_eq!(fixture.generation(), generation);
    let bursts = fixture.database.automatic_burst_members().unwrap();
    assert_eq!(
        fixture.database.ungroup_bursts(&bursts).unwrap(),
        UngroupOutcome::Changed {
            photos: 2,
            dissolved: 1,
            generation: generation + 1,
        }
    );
    for name in ["d.ARW", "e.ARW"] {
        let (stack, order, _) = fixture.placement(name);
        assert_eq!((stack, order), (None, 0));
    }
    assert_eq!(fixture.placement("a.ARW"), edited);
    assert_eq!(fixture.placement("f.ARW").0, edited.0);
    assert_eq!(fixture.placement("c.ARW"), manual);
    assert_eq!(
        fixture.database.ungroup_bursts(&[]).unwrap(),
        UngroupOutcome::Unchanged
    );
    assert_eq!(fixture.generation(), generation + 1);
}
