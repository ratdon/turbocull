use std::time::{Duration, Instant};

use super::*;

#[test]
fn grid_geometry_follows_the_design_formula() {
    // 4 columns of 120 with 8 gaps need 4 * 120 + 3 * 8 = 504 points.
    assert_eq!(grid_columns(504.0, 120.0, 8.0), 4);
    assert_eq!(grid_columns(503.9, 120.0, 8.0), 3);
    assert_eq!(grid_columns(10.0, 120.0, 8.0), 1);
    assert_eq!(grid_columns(f32::NAN, 120.0, 8.0), 1);
    assert_eq!(grid_columns(500.0, 0.0, 0.0), 1);
    assert_eq!(overscan_rows(5..9, 3, 100), 2..12);
    assert_eq!(overscan_rows(0..4, 3, 5), 0..5);
    assert_eq!(overscan_rows(8..9, 3, 0), 0..0);
    assert_eq!(row_indices(2..4, 5, 17), 10..17);
    assert_eq!(row_indices(4..6, 5, 17), 17..17);
    assert_eq!(row_count(17, 5), 4);
    assert_eq!(row_count(0, 5), 0);
    assert_eq!(row_count(3, 0), 3);
}

#[test]
fn thumbnails_fit_the_box_without_cropping_or_enlarging() {
    assert_eq!(fit_box(6000, 4000, 120, 90), (120, 80));
    assert_eq!(fit_box(4000, 6000, 120, 90), (60, 90));
    assert_eq!(fit_box(1600, 1200, 120, 90), (120, 90));
    assert_eq!(fit_box(100, 50, 120, 90), (100, 50));
    assert_eq!(fit_box(10_000, 1, 120, 90), (120, 1));
    assert_eq!(fit_box(0, 5, 120, 90), (0, 1));
    assert_eq!(thumbnail_capacity(5_000, 1 << 30, 120, 90), 5_000);
    // 1 MB holds 23 full 120 x 90 RGBA tiles of 43,200 bytes.
    assert_eq!(thumbnail_capacity(5_000, 1_000_000, 120, 90), 23);
    assert_eq!(thumbnail_capacity(5_000, 10, 120, 90), 1);
}

#[test]
fn warming_starts_at_the_view_and_stays_within_capacity() {
    assert_eq!(
        warm_blocks(1_000, 300, 1_000, 128),
        vec![
            256..384,
            384..512,
            128..256,
            512..640,
            0..128,
            640..768,
            768..896,
            896..1_000
        ]
    );
    // Fewer than all photos: half before and half after the view, in view-aligned blocks.
    assert_eq!(
        warm_blocks(1_000, 300, 300, 128),
        vec![278..406, 406..450, 150..278]
    );
    // Shifted at the ends so the full capacity is still warmed.
    assert_eq!(
        warm_blocks(1_000, 990, 200, 128),
        vec![928..1_000, 800..928]
    );
    assert_eq!(warm_blocks(300, 0, 100, 128), vec![0..100]);
    assert_eq!(warm_blocks(10, 50, 100, 128), vec![0..10]);
    assert!(warm_blocks(0, 0, 10, 128).is_empty());
    assert!(warm_blocks(10, 0, 0, 128).is_empty());
}

#[test]
fn views_follow_the_largest_layout_and_the_travel_direction() {
    // A 1920 x 1080 monitor, 120-point tiles with 8-point gaps, 150-point rows:
    // 15 columns x 7 rows.
    assert_eq!(view_tiles(1920.0, 1080.0, 120.0, 150.0, 8.0), 105);
    assert_eq!(view_tiles(100.0, 10.0, 120.0, 150.0, 8.0), 1);
    assert_eq!(view_tiles(f32::NAN, f32::NAN, 120.0, 150.0, 8.0), 1);
    assert_eq!(view_tiles(1920.0, 1080.0, 120.0, 0.0, 8.0), 15);

    assert_eq!(
        loading_views(1_000, 300, 100, 1, 1, true),
        vec![300..400, 400..500, 200..300]
    );
    assert_eq!(
        loading_views(1_000, 300, 100, 1, 1, false),
        vec![300..400, 200..300, 400..500]
    );
    // Two ahead and none behind, nearest first; clipped at the end of the list.
    assert_eq!(
        loading_views(1_000, 750, 100, 2, 0, true),
        vec![750..850, 850..950, 950..1_000]
    );
    // The current view is shifted back so it is whole at the end.
    assert_eq!(
        loading_views(1_000, 980, 100, 1, 1, true),
        vec![900..1_000, 800..900]
    );
    assert_eq!(
        loading_views(1_000, 50, 100, 1, 2, true),
        vec![50..150, 150..250, 0..50]
    );
    assert_eq!(loading_views(30, 0, 100, 1, 1, true), vec![0..30]);
    assert_eq!(loading_views(1_000, 300, 100, 0, 0, true), vec![300..400]);
    assert!(loading_views(0, 0, 100, 1, 1, true).is_empty());
}

#[test]
fn the_budget_is_the_smaller_of_the_ceiling_and_what_memory_leaves_after_headroom() {
    let gib = 1 << 30;
    assert_eq!(thumbnail_tile_bytes(120, 90), 43_200);
    assert_eq!(thumbnail_tile_bytes(0, 0), 1);
    // Without a probe the configured ceiling stands.
    assert_eq!(thumbnail_budget(gib, None, 0), gib);
    // Plenty free: the ceiling.
    assert_eq!(thumbnail_budget(gib, Some(16 * gib), gib), gib);
    // Little free: what is left after the reservation, never all of it.
    assert_eq!(thumbnail_budget(gib, Some(2 * gib), gib), gib);
    // Just above the reservation the floor applies rather than an almost empty cache.
    assert_eq!(
        thumbnail_budget(gib, Some(gib + 100), gib),
        MIN_THUMBNAIL_BUDGET_BYTES
    );
    // A machine already at the limit keeps the floor, so a view stays drawable.
    assert_eq!(
        thumbnail_budget(gib, Some(gib / 2), gib),
        MIN_THUMBNAIL_BUDGET_BYTES
    );
    // A ceiling below the floor is untouched, so small configured budgets still apply.
    assert_eq!(thumbnail_budget(1_600, Some(0), gib), 1_600);
    assert!(!within_memory_headroom(Some(gib), gib));
    assert!(within_memory_headroom(Some(gib + 1), gib));
    assert!(within_memory_headroom(None, gib));

    // With the limits ignored the whole folder may load, until memory runs out.
    assert_eq!(whole_folder_capacity(2_004, 50, false), 50);
    assert_eq!(whole_folder_capacity(2_004, 50, true), 2_004);
    assert_eq!(whole_folder_capacity(0, 50, true), 1);
}

#[test]
fn ignoring_the_limits_still_stops_at_the_memory_headroom() {
    let mut cache = ThumbnailCache::new(30, 3);
    cache.want(&[], &[]);
    assert!(cache.insert("a", 0, 10));
    assert!(cache.insert("b", 1, 10));
    assert!(cache.insert_warm("c", 2, 10));
    assert_eq!((cache.len(), cache.bytes()), (3, 30));
    // The configured limits stop whole-folder loading by default.
    assert!(!cache.insert_warm("d", 3, 10));
    assert_eq!(cache.len(), 3);

    // Ignoring them lets the folder load, but never past the headroom.
    cache.set_limits(30, 3, true, 65);
    assert_eq!(cache.byte_limit(), 65);
    assert!(cache.insert_warm("d", 3, 10));
    assert!(cache.insert_warm("e", 4, 10));
    assert!(cache.insert_warm("f", 5, 10));
    assert_eq!((cache.len(), cache.bytes()), (6, 60));
    // Nothing is evicted to make room for its own warming.
    assert!(!cache.insert_warm("g", 6, 10));
    assert!(!cache.insert_warm("huge", 7, 66));
    assert_eq!((cache.len(), cache.bytes()), (6, 60));

    // Turning it off restores both configured limits.
    cache.set_limits(30, 3, false, 65);
    assert_eq!(cache.byte_limit(), 30);
    // The thumbnails the limit override added are dropped at once, down to the
    // configured limits again.
    assert_eq!((cache.len(), cache.bytes()), (3, 30));
    cache.want(&["f"], &["f"]);
    assert!(cache.insert("g", 6, 10));
    assert!(cache.len() <= 3);
    assert!(cache.bytes() <= 30);
    // A headroom below what is already cached refuses further warming.
    cache.set_limits(30, 3, true, 20);
    assert!(!cache.insert_warm("h", 7, 10));
}

#[test]
fn loaded_views_stay_and_the_least_recently_shown_go_first() {
    let mut cache = ThumbnailCache::new(30, 10);
    assert_eq!(
        cache.want(&["a", "b", "c"], &["a", "b", "c"]),
        ["a", "b", "c"]
    );
    assert!(cache.insert("a", 1, 10));
    assert!(cache.insert("b", 2, 10));
    assert!(cache.insert("c", 3, 10));
    // Everything is in the loaded views, so nothing can make room.
    assert!(!cache.insert("d", 4, 10));
    assert!(cache.get(&"d").is_none());
    assert_eq!(cache.bytes(), 30);

    // "a" is shown again; then the views move to "c" and "d".
    cache.want(&["a"], &["a"]);
    assert_eq!(cache.want(&["c"], &["c", "d"]), ["d"]);
    // "b" was never shown after loading, "a" two frames ago; "c" is loaded now.
    assert!(cache.insert("d", 4, 10));
    assert!(cache.get(&"b").is_none());
    assert_eq!(cache.get(&"a"), Some(Thumbnail::Ready(&1)));
    assert!(cache.insert("e", 5, 10));
    assert!(cache.get(&"a").is_none());
    assert_eq!(cache.get(&"c"), Some(Thumbnail::Ready(&3)));
    assert_eq!((cache.len(), cache.bytes()), (3, 30));

    // A loaded but never drawn entry is protected like a shown one.
    cache.want(&[], &["c", "d", "e"]);
    assert!(!cache.insert("f", 6, 10));
    assert_eq!(cache.len(), 3);

    // Larger than the whole budget is refused without evicting anything.
    assert!(!cache.insert("huge", 6, 31));
    assert_eq!(cache.len(), 3);
    // Replacing an entry releases its old bytes first.
    assert!(cache.insert("e", 7, 5));
    assert_eq!(cache.bytes(), 25);
}

#[test]
fn dropping_a_large_excess_costs_one_pass_not_one_per_entry() {
    // Whole-folder loading can hold the whole view; turning the override off then drops
    // everything above the configured limit at once (bugs.md finding 2). The quadratic
    // version took 54 s of render-thread time at this size, so the bound is on passes: the
    // ranking must be built once, not once per removed entry.
    let mut cache = ThumbnailCache::new(u64::MAX, 50_000);
    cache.set_limits(u64::MAX, 50_000, true, u64::MAX);
    for index in 0..50_000u32 {
        assert!(cache.insert_warm(index, index, 64));
    }
    // A frame has been drawn, so nothing is marked as loaded and everything is droppable.
    assert!(cache.want(&[] as &[u32], &[]).is_empty());
    assert_eq!(cache.len(), 50_000);
    let started = Instant::now();
    cache.set_limits(64 * 5_000, 5_000, false, u64::MAX);
    let elapsed = started.elapsed();
    assert!(
        cache.len() <= 5_000 && cache.bytes() <= 64 * 5_000,
        "down to the configured limits again: {:?}",
        (cache.len(), cache.bytes())
    );
    // A quadratic pass over 45,000 removals is seconds; one ranking pass is far less.
    assert!(
        elapsed < Duration::from_secs(2),
        "limit change took {elapsed:?}, which means the ranking ran per removal"
    );
}

#[test]
fn below_the_limits_nothing_is_evicted() {
    let mut cache = ThumbnailCache::new(1_000, 100);
    for frame in 0..50 {
        cache.want(&[frame], &[frame]);
        assert!(cache.insert(frame, frame, 10));
    }
    assert_eq!((cache.len(), cache.bytes()), (50, 500));
    assert!((0..50).all(|key| cache.contains(&key)));
}

#[test]
fn warming_never_evicts_and_its_entries_go_before_shown_ones() {
    let mut cache = ThumbnailCache::new(1_000, 3);
    cache.want(&[], &["shown"]);
    assert!(cache.insert("shown", 0, 1));
    cache.want(&["shown"], &["shown"]);
    assert!(cache.insert_warm("w1", 1, 1));
    assert!(cache.insert_warm_unavailable("w2"));
    assert_eq!(cache.get(&"w2"), Some(Thumbnail::Unavailable));
    // The entry limit is reached: warming stops instead of evicting.
    assert!(!cache.insert_warm("w3", 3, 1));
    assert_eq!(cache.len(), 3);
    // A loaded thumbnail evicts a never-shown warmed entry before an earlier shown one.
    cache.want(&["next"], &["next"]);
    assert!(cache.insert("next", 4, 1));
    assert!(cache.contains(&"shown"));
    assert_eq!(
        [cache.contains(&"w1"), cache.contains(&"w2")]
            .iter()
            .filter(|kept| **kept)
            .count(),
        1
    );
    cache.clear();
    assert!(cache.is_empty());
    assert_eq!(cache.bytes(), 0);
}
