//! Listing during a scan: only confirmed photos are listed or editable until the scan ends.

use super::*;
use crate::review::{PhotoFilter, RatingRange, TagFilter};

fn listing_database(directory: &TestDirectory) -> LocalDatabase {
    let mut database =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    database.bind_folder(b"folder").unwrap();
    database
        .connection
        .execute_batch(
            "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
             VALUES ('a', 'a.ARW', 0, 0, 1, 1), ('b', 'b.ARW', 4, 1, 1, 1),
                    ('c', 'c.ARW', 2, 0, 1, 1), ('d', 'roll/d.ARW', 5, 1, 1, 1);
             INSERT INTO local_photo_versions (relative_path, version)
             VALUES ('a.ARW', x'01'), ('b.ARW', x'02'), ('c.ARW', x'03');",
        )
        .unwrap();
    database
}

fn listed(database: &LocalDatabase) -> Vec<String> {
    database
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| photo.relative_path)
        .collect()
}

#[test]
fn a_running_scan_lists_and_edits_only_confirmed_photos() {
    let directory = TestDirectory::new();
    let mut database = listing_database(&directory);
    assert!(!database.scan_listing_limited().unwrap());
    assert_eq!(database.scan_listed_paths().unwrap(), None);
    // Without a running scan, naming photos changes nothing.
    database.list_scanned_photos(&["a.ARW".into()]).unwrap();
    assert_eq!(listed(&database), ["a.ARW", "b.ARW", "c.ARW"]);

    database.begin_scan_listing().unwrap();
    assert!(database.scan_listing_limited().unwrap());
    assert!(listed(&database).is_empty());
    let a = RelativeLocator::new(vec!["a.ARW".into()]).unwrap();
    assert!(matches!(
        database.edit_photo("a", &a, PhotoDecision::Rating(3)),
        Err(DatabaseError::PhotoNotFound)
    ));

    database
        .list_scanned_photos(&["c.ARW".into(), "a.ARW".into(), String::new()])
        .unwrap();
    assert_eq!(listed(&database), ["a.ARW", "c.ARW"]);
    // A second connection copies the limit from these paths; the marker is not one.
    assert_eq!(
        database.scan_listed_paths().unwrap(),
        Some(vec!["a.ARW".to_owned(), "c.ARW".to_owned()])
    );
    assert!(matches!(
        database.edit_photo("a", &a, PhotoDecision::Rating(3)),
        Ok(EditOutcome::Changed { .. })
    ));
    // The empty name is the marker, never a photo: the scan is still unfinished.
    assert!(database.scan_listing_limited().unwrap());

    // A new scan forgets the earlier confirmations.
    database.begin_scan_listing().unwrap();
    assert!(listed(&database).is_empty());
    database.end_scan_listing().unwrap();
    assert!(!database.scan_listing_limited().unwrap());
    assert_eq!(listed(&database), ["a.ARW", "b.ARW", "c.ARW"]);
    assert_eq!(decision(&database, "a.ARW").0, 3);
}

#[test]
fn the_listing_limit_belongs_to_one_connection() {
    let directory = TestDirectory::new();
    let mut window = listing_database(&directory);
    window.begin_scan_listing().unwrap();
    let mut scan = LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    scan.bind_folder(b"folder").unwrap();
    assert!(!scan.scan_listing_limited().unwrap());
    assert_eq!(listed(&scan), ["a.ARW", "b.ARW", "c.ARW"]);
    assert!(listed(&window).is_empty());

    // The scan's open write transaction does not make the window wait to list photos.
    let held = scan
        .connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let start = std::time::Instant::now();
    window.list_scanned_photos(&["a.ARW".into()]).unwrap();
    window.begin_scan_listing().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(held);
}

#[test]
fn stored_root_photos_page_through_the_filter_first() {
    let directory = TestDirectory::new();
    let database = listing_database(&directory);
    let rated = PhotoFilter {
        tag: TagFilter::All,
        rating: Some(RatingRange::new(1, 5).unwrap()),
        ..PhotoFilter::default()
    };
    assert_eq!(
        database
            .stored_root_photos_page(Some(&rated), None, 10)
            .unwrap(),
        ["b.ARW", "c.ARW"]
    );
    assert_eq!(
        database
            .stored_root_photos_page(Some(&rated), Some("b.ARW"), 10)
            .unwrap(),
        ["c.ARW"]
    );
    // Root records only, in pages.
    assert_eq!(
        database.stored_root_photos_page(None, None, 2).unwrap(),
        ["a.ARW", "b.ARW"]
    );
    assert_eq!(
        database
            .stored_root_photos_page(None, Some("b.ARW"), 2)
            .unwrap(),
        ["c.ARW"]
    );
}
