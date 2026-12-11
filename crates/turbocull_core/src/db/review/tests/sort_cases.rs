//! Typed sorts, the view index, filters and navigation positions.

use super::*;

#[test]
fn typed_sorts_page_both_ways_with_unknown_last_and_locator_ties() {
    let mut fixture = Fixture::new();
    fixture.add("a.ARW", "2026:01:01 10:00:02", None, "ILCE-7");
    fixture.add("b.ARW", "2026:01:01 10:00:01", Some("5"), "ILCE-1");
    fixture.add("c.ARW", "2026:01:01 10:00:01", Some("25"), " ");
    fixture.add("d.ARW", "0000:00:00 00:00:00", None, "ILCE-1");
    fixture.add("e.ARW", "2026:01:01 10:00:01", Some("5"), "ILCE-7");
    fixture.add("f.ARW", "not a time", Some("x"), "ILCE-1");
    use SortDirection::{Ascending, Descending};
    use SortField::{CameraModel, CaptureTime, Filename};
    for (field, direction, expected) in [
        (Filename, Ascending, ["a", "b", "c", "d", "e", "f"]),
        (Filename, Descending, ["f", "e", "d", "c", "b", "a"]),
        (CaptureTime, Ascending, ["c", "b", "e", "a", "d", "f"]),
        (CaptureTime, Descending, ["a", "b", "e", "c", "d", "f"]),
        (CameraModel, Ascending, ["b", "d", "f", "a", "e", "c"]),
        (CameraModel, Descending, ["a", "e", "b", "d", "f", "c"]),
    ] {
        let expected: Vec<String> = expected.iter().map(|name| format!("{name}.ARW")).collect();
        for limit in [1, 2, 4, 128] {
            let (forward, backward) = fixture.walk(&view(field, direction), limit);
            assert_eq!(forward, expected, "{field:?} {direction:?} limit {limit}");
            assert_eq!(backward, expected, "{field:?} {direction:?} back {limit}");
        }
    }
    let page = fixture
        .database
        .reviewable_root_photo_page(&view(CameraModel, Ascending), PageRequest::First, 128)
        .unwrap();
    assert_eq!(page.photos[0].camera_model.as_deref(), Some("ILCE-1"));
    assert_eq!(page.photos[0].capture_subsec.as_deref(), Some("5"));
    assert_eq!(page.last.as_ref().unwrap().sort_key, None);
}

#[test]
fn the_record_carries_the_photos_own_exif_offset_for_both_query_paths() {
    use SortDirection::Ascending;
    let mut fixture = Fixture::new();
    fixture.add_offset("a.ARW", "2026:07:01 10:00:01", "+09:00");
    fixture.add_offset("b.ARW", "2026:07:02 10:00:02", "Europe/Berlin");
    fixture.add("c.ARW", "2026:07:03 10:00:03", None, "ILCE-1");
    let view = view(SortField::Filename, Ascending);
    let page = fixture
        .database
        .reviewable_root_photo_page(&view, PageRequest::First, 8)
        .unwrap();
    // Both records read the one column definition, so the photo's own evidence survives
    // whichever statement resolved it; a photo without one stays absent, never defaulted.
    assert_eq!(page.photos[0].capture_offset.as_deref(), Some("+09:00"));
    assert_eq!(
        page.photos[1].capture_offset.as_deref(),
        Some("Europe/Berlin")
    );
    assert_eq!(page.photos[2].capture_offset, None);
    let key = PhotoRecordKey {
        metadata_hash: page.photos[1].metadata_hash.clone(),
        relative_path: page.photos[1].relative_path.clone(),
    };
    let by_key = fixture.database.reviewable_photos_by_keys(&[key]).unwrap();
    assert_eq!(by_key, [page.photos[1].clone()]);
}

#[test]
fn the_view_index_is_listed_once_and_lost_records_are_reported_by_a_short_lookup() {
    use SortDirection::Ascending;
    let mut fixture = Fixture::new();
    let hash = fixture.add("a.ARW", "2026:01:01 10:00:01", None, "ILCE-1");
    fixture.add("b.ARW", "2026:01:01 10:00:02", None, "ILCE-1");
    fixture.add("c.ARW", "2026:01:01 10:00:03", None, "ILCE-1");
    let view = view(SortField::Filename, Ascending);
    let keys = fixture.database.reviewable_root_photo_index(&view).unwrap();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys[0].relative_path, "a.ARW");
    assert_eq!(keys[0].metadata_hash, hash);
    let records = fixture
        .database
        .reviewable_photos_by_keys(&keys[1..])
        .unwrap();
    assert_eq!(
        records
            .iter()
            .map(|photo| photo.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["b.ARW", "c.ARW"]
    );
    assert_eq!(records[0].camera_model.as_deref(), Some("ILCE-1"));

    // A record that stopped being reviewable is skipped, so the grid lists the view again
    // rather than showing a photo the folder no longer has.
    fixture
        .database
        .connection
        .execute(
            "UPDATE photos SET presence_state = 'missing' WHERE relative_path = 'b.ARW'",
            [],
        )
        .unwrap();
    assert_eq!(
        fixture
            .database
            .reviewable_root_photo_index(&view)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        fixture
            .database
            .reviewable_photos_by_keys(&keys)
            .unwrap()
            .len(),
        2
    );
    // An unknown or reused key is skipped too, never resolved to another photo.
    let unknown = PhotoRecordKey {
        metadata_hash: hash.clone(),
        relative_path: "gone.ARW".into(),
    };
    let wrong_hash = PhotoRecordKey {
        metadata_hash: "0".repeat(64),
        relative_path: "c.ARW".into(),
    };
    assert!(
        fixture
            .database
            .reviewable_photos_by_keys(&[unknown, wrong_hash])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn exposure_sorts_are_numeric_page_both_ways_and_refresh_without_pending_sync() {
    use crate::discovery::{Exposure, Ratio};
    let mut fixture = Fixture::new();
    let exposures = [
        (
            "a",
            Some(100),
            Ratio::new(28, 10),
            Ratio::new(1, 8000),
            Ratio::new(240, 10),
        ),
        (
            "b",
            Some(6400),
            Ratio::new(8, 1),
            Ratio::new(25, 10),
            Ratio::new(2000, 10),
        ),
        (
            "c",
            Some(800),
            Ratio::new(11, 1),
            Ratio::new(1, 250),
            Ratio::new(35, 1),
        ),
        ("d", None, None, None, None),
        (
            "e",
            Some(800),
            Ratio::new(14, 10),
            Ratio::new(1, 30),
            Ratio::new(35, 1),
        ),
    ];
    for (name, iso, f_number, exposure_time, focal_length) in exposures {
        let locator = RelativeLocator::new(vec![format!("{name}.ARW")]).unwrap();
        let metadata = CameraMetadata {
            model: Some("ILCE-1".into()),
            capture_time: Some("2026:01:01 10:00:00".into()),
            exposure: Exposure {
                iso,
                f_number,
                exposure_time,
                focal_length,
            },
            ..CameraMetadata::default()
        };
        fixture
            .database
            .observe_photo_versioned(&locator, &metadata, Some(1), Some(b"v1"))
            .unwrap();
    }
    use SortDirection::{Ascending, Descending};
    use SortField::{Aperture, FocalLength, Iso, ShutterSpeed};
    for (field, direction, expected) in [
        (Iso, Ascending, ["a", "c", "e", "b", "d"]),
        (Iso, Descending, ["b", "c", "e", "a", "d"]),
        (Aperture, Ascending, ["e", "a", "b", "c", "d"]),
        (Aperture, Descending, ["c", "b", "a", "e", "d"]),
        (ShutterSpeed, Ascending, ["a", "c", "e", "b", "d"]),
        (ShutterSpeed, Descending, ["b", "e", "c", "a", "d"]),
        (FocalLength, Ascending, ["a", "c", "e", "b", "d"]),
        (FocalLength, Descending, ["b", "c", "e", "a", "d"]),
    ] {
        let expected: Vec<String> = expected.iter().map(|name| format!("{name}.ARW")).collect();
        for limit in [1, 2, 128] {
            let (forward, backward) = fixture.walk(&view(field, direction), limit);
            assert_eq!(forward, expected, "{field:?} {direction:?} limit {limit}");
            assert_eq!(backward, expected, "{field:?} {direction:?} back {limit}");
        }
    }
    let page = fixture
        .database
        .reviewable_root_photo_page(&view(Iso, Descending), PageRequest::First, 128)
        .unwrap();
    assert_eq!(
        page.photos[0].exposure.summary().as_deref(),
        Some("ISO 6400 · f/8 · 2.5 s · 200 mm")
    );
    assert_eq!(page.photos[4].exposure, Exposure::default());

    // A matching rescan written before exposure parsing existed is backfilled locally.
    fixture
        .database
        .connection
        .execute("UPDATE photos SET iso = NULL, aperture = NULL", [])
        .unwrap();
    let generation = fixture.generation();
    let locator = RelativeLocator::new(vec!["c.ARW".into()]).unwrap();
    let metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("2026:01:01 10:00:00".into()),
        exposure: Exposure {
            iso: Some(800),
            f_number: Ratio::new(11, 1),
            exposure_time: Ratio::new(1, 250),
            focal_length: Ratio::new(35, 1),
        },
        ..CameraMetadata::default()
    };
    assert!(matches!(
        fixture
            .database
            .observe_photo_versioned(&locator, &metadata, Some(1), Some(b"v1"))
            .unwrap(),
        ObservationOutcome::Existing { .. }
    ));
    assert_eq!(fixture.generation(), generation);
    let (iso, aperture): (Option<i64>, Option<f64>) = fixture
        .database
        .connection
        .query_row(
            "SELECT iso, aperture FROM photos WHERE relative_path = 'c.ARW'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((iso, aperture), (Some(800), Some(11.0)));
}

#[test]
fn sql_filters_agree_with_core_filter_rules() {
    let mut fixture = Fixture::new();
    let mut decisions = Vec::new();
    for rating in 0..=5_u8 {
        for tagged in [false, true] {
            let name = format!("r{rating}-{}.ARW", u8::from(tagged));
            let hash = fixture.add(&name, "2026:01:01 10:00:00", None, "ILCE-1");
            fixture.decide(&name, &hash, rating, tagged);
            decisions.push((name, rating, tagged));
        }
    }
    let ranges = [
        None,
        Some(RatingRange::exactly(0).unwrap()),
        Some(RatingRange::new(3, 5).unwrap()),
        Some(RatingRange::new(1, 2).unwrap()),
    ];
    for tag in [TagFilter::All, TagFilter::Tagged, TagFilter::Untagged] {
        for rating in ranges {
            for combine in [FilterCombine::And, FilterCombine::Or] {
                let filter = PhotoFilter {
                    tag,
                    rating,
                    combine,
                };
                let view = PhotoView {
                    filter,
                    ..PhotoView::default()
                };
                let expected: Vec<_> = decisions
                    .iter()
                    .filter(|(_, rating, tagged)| filter.matches(*rating, *tagged))
                    .map(|(name, _, _)| name.clone())
                    .collect();
                let (listed, backward) = fixture.walk(&view, 3);
                assert_eq!(listed, expected, "{filter:?}");
                assert_eq!(backward, expected, "{filter:?}");
                let keys = fixture
                    .database
                    .reviewable_root_photo_keys(&filter)
                    .unwrap();
                assert_eq!(
                    keys.iter()
                        .map(|key| key.relative_path.clone())
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
    }
}

#[test]
fn filtered_out_photo_keeps_its_position_for_navigation() {
    let mut fixture = Fixture::new();
    let mut keys = Vec::new();
    for (index, name) in ["a.ARW", "b.ARW", "c.ARW", "d.ARW"].into_iter().enumerate() {
        let hash = fixture.add(name, "2026:01:01 10:00:00", None, "ILCE-1");
        fixture.decide(name, &hash, if index % 2 == 0 { 5 } else { 0 }, false);
        keys.push(PhotoRecordKey {
            metadata_hash: hash,
            relative_path: name.into(),
        });
    }
    let five = PhotoView {
        filter: PhotoFilter {
            rating: Some(RatingRange::exactly(5).unwrap()),
            ..PhotoFilter::default()
        },
        ..PhotoView::default()
    };
    let held = fixture
        .database
        .photo_cursor(&five.order, &keys[1])
        .unwrap()
        .unwrap();
    let next = fixture
        .database
        .reviewable_root_photo_page(&five, PageRequest::After(&held), 128)
        .unwrap();
    assert_eq!(next.photos[0].relative_path, "c.ARW");
    assert!(next.has_previous);
    let previous = fixture
        .database
        .reviewable_root_photo_page(&five, PageRequest::Before(&held), 128)
        .unwrap();
    assert_eq!(previous.photos.last().unwrap().relative_path, "a.ARW");
    assert!(previous.has_next);
    let starting = fixture
        .database
        .reviewable_root_photo_page(&five, PageRequest::StartingAt(&held), 128)
        .unwrap();
    assert_eq!(starting.photos[0].relative_path, "c.ARW");
    let at_match = fixture
        .database
        .photo_cursor(&five.order, &keys[2])
        .unwrap()
        .unwrap();
    let starting = fixture
        .database
        .reviewable_root_photo_page(&five, PageRequest::StartingAt(&at_match), 128)
        .unwrap();
    assert_eq!(starting.photos[0].relative_path, "c.ARW");
    assert!(starting.has_previous);
    let mut stale = keys[0].clone();
    stale.metadata_hash.push('0');
    assert_eq!(
        fixture.database.photo_cursor(&five.order, &stale).unwrap(),
        None
    );
}
