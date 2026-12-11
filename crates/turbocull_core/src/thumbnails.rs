//! Headless policy for the virtualized thumbnail grid and its byte-budgeted cache (design
//! Section 5.2): column count, overscan rows, the views to load, optional whole-folder
//! loading order, capacity, and eviction. The desktop owns the decoded pixels and GPU
//! textures; this module never touches either.

use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;

/// Photos fetched or warmed per step; matches the review page limit.
pub const WARM_BLOCK: usize = 128;

/// Hard cap on the thumbnail worker pool, which bounds the decoded tiles in flight on a
/// many-core machine (design Sections 2.1 and 5.2, "Parallel thumbnail loading").
pub const THUMBNAIL_WORKER_CAP: usize = 4;

/// Held back from reported available memory for the operating system, other applications and
/// transient decodes before thumbnails may use it (design Section 5.2 "Budget"). This is a
/// safety bound, not a preference: the cache never consumes all reported available RAM.
pub const MEMORY_HEADROOM_BYTES: u64 = 512 * 1024 * 1024;
/// Smallest budget the cache ever takes, so the current view stays drawable on a machine
/// that is already close to its memory limit.
pub const MIN_THUMBNAIL_BUDGET_BYTES: u64 = 16 * 1024 * 1024;

/// Columns that fit `available` points: `max(1, floor((available + gap) / (tile + gap)))`.
pub fn grid_columns(available: f32, tile: f32, gap: f32) -> usize {
    let step = tile + gap;
    if !(step.is_finite() && step > 0.0 && available.is_finite()) {
        return 1;
    }
    (((available + gap) / step).floor() as usize).max(1)
}

/// `visible` rows widened by `overscan` rows on each side, clipped to `0..total`.
pub fn overscan_rows(visible: Range<usize>, overscan: usize, total: usize) -> Range<usize> {
    let start = visible.start.saturating_sub(overscan).min(total);
    let end = visible.end.saturating_add(overscan).min(total).max(start);
    start..end
}

/// Photo indices shown by `rows` of a grid `columns` wide holding `count` photos.
pub fn row_indices(rows: Range<usize>, columns: usize, count: usize) -> Range<usize> {
    let columns = columns.max(1);
    let start = rows.start.saturating_mul(columns).min(count);
    let end = rows.end.saturating_mul(columns).min(count).max(start);
    start..end
}

/// Rows needed for `count` photos in `columns` columns.
pub fn row_count(count: usize, columns: usize) -> usize {
    count.div_ceil(columns.max(1))
}

/// Tiles in one grid *view* (design Section 5.2): the grid at its largest layout, here a
/// `width` x `height` area (the monitor), with whole rows of `row_step` points. At least one.
pub fn view_tiles(width: f32, height: f32, tile_width: f32, row_step: f32, gap: f32) -> usize {
    let columns = grid_columns(width, tile_width, gap);
    let rows = if row_step.is_finite() && row_step > 0.0 && height.is_finite() && height > 0.0 {
        (height / row_step).floor() as usize
    } else {
        0
    };
    columns.saturating_mul(rows.max(1))
}

/// Index ranges of `count` photos to load, in order: the current view of `view` tiles from
/// `first_visible` (shifted back at the end), then the views ahead in the travel direction
/// and behind it, alternately and nearest first, `ahead` and `behind` of each.
pub fn loading_views(
    count: usize,
    first_visible: usize,
    view: usize,
    ahead: usize,
    behind: usize,
    forward: bool,
) -> Vec<Range<usize>> {
    let view = view.max(1);
    if count == 0 {
        return Vec::new();
    }
    let start = first_visible.min(count.saturating_sub(view));
    let end = (start + view).min(count);
    let later: Vec<_> = (0..ahead.max(behind))
        .map(|step| {
            let from = end.saturating_add(step.saturating_mul(view)).min(count);
            from..from.saturating_add(view).min(count)
        })
        .collect();
    let earlier: Vec<_> = (0..ahead.max(behind))
        .map(|step| {
            let to = start.saturating_sub(step.saturating_mul(view));
            to.saturating_sub(view)..to
        })
        .collect();
    let (travel, back) = if forward {
        (later, earlier)
    } else {
        (earlier, later)
    };
    let mut ranges = Vec::with_capacity(1 + ahead + behind);
    ranges.push(start..end);
    for step in 0..ahead.max(behind) {
        if step < ahead {
            ranges.push(travel[step].clone());
        }
        if step < behind {
            ranges.push(back[step].clone());
        }
    }
    ranges.retain(|range| !range.is_empty());
    ranges
}

/// Size of an oriented `width` x `height` image fitted inside a `box_width` x
/// `box_height` tile: aspect ratio kept, never cropped or enlarged, at least one pixel.
pub fn fit_box(width: u32, height: u32, box_width: u32, box_height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || box_width == 0 || box_height == 0 {
        return (width.min(1), height.min(1));
    }
    if width <= box_width && height <= box_height {
        return (width, height);
    }
    // Scale by the tighter side: compare box_width / width with box_height / height.
    let by_width =
        u64::from(box_width) * u64::from(height) <= u64::from(box_height) * u64::from(width);
    let scale = |side: u32, numerator: u32, denominator: u32| {
        let scaled = (u64::from(side) * u64::from(numerator) + u64::from(denominator) / 2)
            / u64::from(denominator);
        (scaled as u32).clamp(1, side)
    };
    if by_width {
        (box_width, scale(height, box_width, width).min(box_height))
    } else {
        (scale(width, box_height, height).min(box_width), box_height)
    }
}

/// Bytes one RGBA thumbnail of this tile size holds.
pub fn thumbnail_tile_bytes(box_width: u16, box_height: u16) -> u64 {
    (u64::from(box_width) * u64::from(box_height) * 4).max(1)
}

/// Thumbnails kept at once: at most `limit`, and at most as many full RGBA tiles of
/// `box_width` x `box_height` as fit in `budget` bytes (at least one).
pub fn thumbnail_capacity(limit: u32, budget: u64, box_width: u16, box_height: u16) -> usize {
    let tile = thumbnail_tile_bytes(box_width, box_height);
    let by_bytes = usize::try_from(budget / tile).unwrap_or(usize::MAX);
    (limit as usize).min(by_bytes).max(1)
}

/// Bytes the thumbnail cache may use: the smaller of the configured `ceiling` and what the
/// reported `available` memory leaves after `reserved` for the system, previews and jobs.
/// Without a probe (`None`) the ceiling stands unchanged.
pub fn thumbnail_budget(ceiling: u64, available: Option<u64>, reserved: u64) -> u64 {
    match available {
        Some(available) => ceiling
            .min(available.saturating_sub(reserved))
            .max(MIN_THUMBNAIL_BUDGET_BYTES.min(ceiling)),
        None => ceiling,
    }
}

/// Whether background thumbnail loading may continue: it stops once `available` no longer
/// leaves `reserved` bytes, even when the count and byte limits are ignored.
pub fn within_memory_headroom(available: Option<u64>, reserved: u64) -> bool {
    available.is_none_or(|available| available > reserved)
}

/// Thumbnails whole-folder loading may hold (design Section 5.2): the cache capacity, or
/// every photo of the folder when `ignore_limits` is on. The memory headroom still applies.
pub fn whole_folder_capacity(count: usize, cache_capacity: usize, ignore_limits: bool) -> usize {
    if ignore_limits {
        count.max(1)
    } else {
        cache_capacity
    }
}

/// The `capacity` photo indices of `count` around `center` (half before, half after,
/// shifted at the ends) to warm, in blocks of up to `block`: the block holding `center`
/// first, then the others alternately after and before it, nearest first.
pub fn warm_blocks(
    count: usize,
    center: usize,
    capacity: usize,
    block: usize,
) -> Vec<Range<usize>> {
    let block = block.max(1);
    let capacity = capacity.min(count);
    if capacity == 0 {
        return Vec::new();
    }
    let center = center.min(count - 1);
    let start = center.saturating_sub(capacity / 2).min(count - capacity);
    let end = start + capacity;
    let blocks = capacity.div_ceil(block);
    let first = (center - start) / block;
    let mut order = vec![first];
    for step in 1..blocks {
        if let Some(after) = first.checked_add(step).filter(|index| *index < blocks) {
            order.push(after);
        }
        if let Some(before) = first.checked_sub(step) {
            order.push(before);
        }
    }
    order
        .into_iter()
        .map(|index| {
            let from = start + index * block;
            from..(from + block).min(end)
        })
        .collect()
}

#[derive(Debug, Eq, PartialEq)]
pub enum Thumbnail<'a, V> {
    Ready(&'a V),
    /// The photo has no usable preview; kept so it is not requested again.
    Unavailable,
}

struct Entry<V> {
    value: Option<V>,
    bytes: u64,
    /// Frame in which the grid last showed (or overscanned) this entry; 0 = never.
    seen: u64,
    /// Frame in which this entry was last inside the loaded views.
    kept: u64,
}

/// Decoded thumbnails of the open folder within a byte budget and an entry limit. Entries
/// the grid shows or keeps loaded (current and adjacent views) in the current frame are
/// never evicted; otherwise the least recently shown go first, and entries never shown go
/// before all shown ones. Nothing is evicted until a limit is reached. Whole-folder loading
/// may ignore both limits, but never the memory headroom.
pub struct ThumbnailCache<K, V> {
    budget: u64,
    limit: usize,
    /// Byte ceiling while the limits are ignored; follows the memory headroom.
    headroom: u64,
    unbounded: bool,
    used: u64,
    frame: u64,
    entries: HashMap<K, Entry<V>>,
}

impl<K: Clone + Eq + Hash, V> ThumbnailCache<K, V> {
    pub fn new(budget_bytes: u64, limit: usize) -> Self {
        Self {
            budget: budget_bytes,
            limit: limit.max(1),
            headroom: u64::MAX,
            unbounded: false,
            used: 0,
            frame: 0,
            entries: HashMap::new(),
        }
    }

    /// Bytes this cache refuses to exceed, whether or not the configured limits are ignored.
    pub fn byte_limit(&self) -> u64 {
        if self.unbounded {
            self.headroom
        } else {
            self.budget
        }
    }

    /// Replaces the count and byte limits, and whether whole-folder loading ignores them
    /// (design Section 5.2 limit override). While ignored, entries past those limits are
    /// kept, but nothing larger than `headroom` bytes is stored, so loading still stops at
    /// the memory headroom.
    pub fn set_limits(&mut self, budget: u64, limit: usize, unbounded: bool, headroom: u64) {
        let changed =
            (self.budget, self.limit, self.unbounded) != (budget, limit.max(1), unbounded);
        self.budget = budget;
        self.limit = limit.max(1);
        self.unbounded = unbounded;
        self.headroom = headroom;
        // Lowering a limit drops what is above it at once: those entries are only kept while
        // nothing has to be stored, so waiting would leave the extra thumbnails in memory.
        if changed && !self.unbounded {
            let frame = self.frame;
            self.evict_until(
                |cache| cache.entries.len() <= cache.limit && cache.used <= cache.budget,
                // Entries a loaded view still needs are not dropped by a limit change.
                |entry| entry.kept < frame,
            );
        }
    }

    pub fn get(&self, key: &K) -> Option<Thumbnail<'_, V>> {
        self.entries.get(key).map(|entry| match &entry.value {
            Some(value) => Thumbnail::Ready(value),
            None => Thumbnail::Unavailable,
        })
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> u64 {
        self.used
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
    }

    /// Starts a frame drawing `shown` (visible plus overscan) with `loaded` the photos of
    /// the current and adjacent views, and returns the `loaded` ones not cached yet, in order.
    pub fn want(&mut self, shown: &[K], loaded: &[K]) -> Vec<K> {
        self.frame += 1;
        for key in shown {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.seen = self.frame;
            }
        }
        let mut missing = Vec::new();
        for key in loaded {
            match self.entries.get_mut(key) {
                Some(entry) => entry.kept = self.frame,
                None => missing.push(key.clone()),
            }
        }
        missing
    }

    /// Stores a thumbnail of the loaded views, evicting entries neither shown nor loaded in
    /// this frame (least recently shown first). Returns false, storing nothing, if it cannot
    /// fit.
    pub fn insert(&mut self, key: K, value: V, bytes: u64) -> bool {
        self.store(key, Some(value), bytes, true)
    }

    /// Records that `key` has no usable preview; counts toward the entry limit.
    pub fn insert_unavailable(&mut self, key: K) -> bool {
        self.store(key, None, 0, true)
    }

    /// Stores a thumbnail only when it fits without evicting anything (whole-folder loading
    /// and thumbnails derived from viewer images).
    pub fn insert_warm(&mut self, key: K, value: V, bytes: u64) -> bool {
        self.store(key, Some(value), bytes, false)
    }

    pub fn insert_warm_unavailable(&mut self, key: K) -> bool {
        self.store(key, None, 0, false)
    }

    fn store(&mut self, key: K, value: Option<V>, bytes: u64, evict: bool) -> bool {
        if bytes > self.byte_limit() || (!evict && self.entries.contains_key(&key)) {
            return false;
        }
        // Not shown until the grid draws it; loaded-view entries are protected by `kept`.
        let kept = if evict { self.frame } else { 0 };
        if let Some(previous) = self.entries.remove(&key) {
            self.used -= previous.bytes;
        }
        let fits = |cache: &Self| {
            cache.used + bytes <= cache.byte_limit()
                && (cache.unbounded || cache.entries.len() < cache.limit)
        };
        let frame = self.frame;
        if !evict {
            if !fits(self) {
                return false;
            }
        } else if !self.evict_until(fits, |entry| entry.seen < frame && entry.kept < frame) {
            return false;
        }
        self.used += bytes;
        self.entries.insert(
            key,
            Entry {
                value,
                bytes,
                seen: 0,
                kept,
            },
        );
        true
    }

    /// Drops entries, least recently shown first, until `done` reports the cache acceptable,
    /// and reports whether it is. Candidates are ranked in **one** pass over the map, so
    /// dropping a large excess costs one scan rather than one per removed entry: with whole
    /// folder loading the cache can hold the whole view, and a limit change then drops
    /// everything above the new limit at once. Only entries `evictable` accepts are dropped,
    /// which is what keeps what the grid is drawing or has loaded.
    fn evict_until<F, E>(&mut self, done: F, evictable: E) -> bool
    where
        F: Fn(&Self) -> bool,
        E: Fn(&Entry<V>) -> bool,
    {
        if done(self) {
            return true;
        }
        let mut ranked: Vec<(K, u64)> = self
            .entries
            .iter()
            .filter(|(_, entry)| evictable(entry))
            .map(|(key, entry)| (key.clone(), entry.seen))
            .collect();
        if ranked.is_empty() {
            return false;
        }
        // Entries never shown all tie at 0 and drop in an arbitrary but fixed order.
        ranked.sort_unstable_by_key(|(_, seen)| *seen);
        for (key, _) in ranked {
            if done(self) {
                return true;
            }
            if let Some(removed) = self.entries.remove(&key) {
                self.used -= removed.bytes;
            }
        }
        done(self)
    }
}

#[cfg(test)]
mod tests;
