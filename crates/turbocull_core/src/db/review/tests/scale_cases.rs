use std::time::Instant;

use super::*;
use crate::review::PhotoView;

/// Heap and inline bytes one listed key holds.
fn key_bytes(key: &PhotoRecordKey) -> usize {
    std::mem::size_of::<PhotoRecordKey>()
        + key.metadata_hash.capacity()
        + key.relative_path.capacity()
}

/// FR-22 has no photo-count cap: lists more records than the old 100,000 bound and prints
/// the time and the metadata memory held. Count: `TURBOCULL_PROBE_PHOTOS` (default 150,000).
#[test]
#[ignore = "measurement probe: run with --release -- --ignored --nocapture"]
fn probe_metadata_held_beyond_100k_photos() {
    let count: u32 = std::env::var("TURBOCULL_PROBE_PHOTOS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(150_000);
    let mut fixture = Fixture::new();
    // Probe only: the inserts are not what is measured, so skip the per-commit sync.
    fixture
        .database
        .connection
        .execute_batch("PRAGMA synchronous = OFF")
        .unwrap();
    let start = Instant::now();
    for index in 0..count {
        let time = format!(
            "2026:{:02}:{:02} {:02}:{:02}:{:02}",
            1 + index / 2_678_400 % 12,
            1 + index / 86_400 % 28,
            index / 3_600 % 24,
            index / 60 % 60,
            index % 60
        );
        fixture.add(&format!("DSC{index:07}.ARW"), &time, None, "ILCE-1");
    }
    let insert = start.elapsed();
    let database_bytes: u64 = fs::read_dir(&fixture.root)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();

    let view = PhotoView::default();
    let start = Instant::now();
    let index = fixture.database.reviewable_root_photo_index(&view).unwrap();
    let index_time = start.elapsed();
    assert_eq!(index.len(), count as usize);
    let index_bytes: usize = index.iter().map(key_bytes).sum();

    let start = Instant::now();
    let selection = fixture
        .database
        .reviewable_root_photo_keys(&PhotoFilter::default())
        .unwrap();
    let selection_time = start.elapsed();
    assert_eq!(selection.len(), count as usize);

    let start = Instant::now();
    let transfer = fixture.database.transfer_photos(&selection).unwrap();
    let transfer_time = start.elapsed();
    assert_eq!(transfer.len(), count as usize);

    let per_photo = |bytes: usize| bytes as f64 / f64::from(count);
    println!(
        "photos {count}; inserts {insert:.1?}; database {:.1} MiB ({:.0} B/photo)",
        database_bytes as f64 / 1_048_576.0,
        database_bytes as f64 / f64::from(count)
    );
    println!(
        "view index {index_time:.1?}, {:.1} MiB held ({:.0} B/photo)",
        index_bytes as f64 / 1_048_576.0,
        per_photo(index_bytes)
    );
    println!("bulk selection keys {selection_time:.1?}");
    println!(
        "transfer records {transfer_time:.1?}; {} B inline per record plus strings",
        std::mem::size_of::<crate::transfer::TransferPhoto>()
    );
}
