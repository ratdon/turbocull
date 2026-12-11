//! Which embedded image resolutions the app actually decodes (design Section 5.2).
//!
//! The source is chosen per file and per purpose, so the resolutions a folder offers are not
//! known in advance. Counting them is what lets a user see what a tile or viewer setting is
//! really pulling from a camera, and therefore what tile size is worth configuring.

use std::collections::BTreeMap;

/// What asked for a preview. Ordered cheapest first so a summary reads in that order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SourceUse {
    /// Grid thumbnails, fitted inside the tile.
    Thumbnail,
    /// The viewer's sliding window, decoded at the display fit.
    Display,
    /// Zoom and dwell inspection, from the largest embedded image.
    Inspection,
}

impl SourceUse {
    pub const ALL: [SourceUse; 3] = [
        SourceUse::Thumbnail,
        SourceUse::Display,
        SourceUse::Inspection,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Thumbnail => "Thumbnail",
            Self::Display => "Viewer",
            Self::Inspection => "Inspection",
        }
    }
}

/// A session count of decoded embedded images, by purpose and oriented size.
///
/// Bounded: at most [`SourceStatistics::MAX_ENTRIES`] distinct sizes are counted and later
/// ones are refused, so a folder with many cameras' shapes cannot grow this without limit.
#[derive(Debug, Default)]
pub struct SourceStatistics {
    counts: BTreeMap<(SourceUse, u32, u32), u64>,
    /// Decodes whose size was not counted because the table was full, per purpose: a refused
    /// thumbnail says nothing about what the viewer decoded.
    overflow: [u64; 3],
}

impl SourceStatistics {
    /// Distinct `(purpose, width, height)` entries kept; a camera set beyond this is reported
    /// as an overflow count instead.
    pub const MAX_ENTRIES: usize = 48;

    fn slot(use_: SourceUse) -> usize {
        match use_ {
            SourceUse::Thumbnail => 0,
            SourceUse::Display => 1,
            SourceUse::Inspection => 2,
        }
    }

    /// Counts one decoded embedded image of `width` x `height` physical pixels.
    pub fn record(&mut self, use_: SourceUse, width: u32, height: u32) {
        let key = (use_, width, height);
        if self.counts.contains_key(&key) {
            *self.counts.entry(key).or_default() += 1;
        } else if self.counts.len() < Self::MAX_ENTRIES {
            self.counts.insert(key, 1);
        } else {
            self.overflow[Self::slot(use_)] += 1;
        }
    }

    /// Every counted size for `use_`, smallest first.
    pub fn counts(&self, use_: SourceUse) -> impl Iterator<Item = ((u32, u32), u64)> + '_ {
        self.counts
            .iter()
            .filter(move |((purpose, _, _), _)| *purpose == use_)
            .map(|((_, width, height), count)| ((*width, *height), *count))
    }

    /// Decodes counted for `use_`, including any refused as overflow.
    pub fn total(&self, use_: SourceUse) -> u64 {
        self.counts(use_).map(|(_, count)| count).sum::<u64>() + self.overflow[Self::slot(use_)]
    }

    /// Decodes counted for `use_` that did not fit the bounded table.
    pub fn overflow(&self, use_: SourceUse) -> u64 {
        self.overflow[Self::slot(use_)]
    }

    /// Every decode that did not fit the bounded table, across purposes.
    pub fn total_overflow(&self) -> u64 {
        self.overflow.iter().sum()
    }

    /// The most frequent size for `use_`, which is the one a tile size should not exceed.
    pub fn most_common(&self, use_: SourceUse) -> Option<((u32, u32), u64)> {
        self.counts(use_)
            .max_by_key(|(size, count)| (*count, std::cmp::Reverse(*size)))
    }

    /// One line per size, most frequent first: `160 x 120: 431 (97%)`.
    pub fn summary(&self, use_: SourceUse) -> Vec<String> {
        let mut entries: Vec<((u32, u32), u64)> = self.counts(use_).collect();
        entries.sort_by(|(left, left_count), (right, right_count)| {
            right_count.cmp(left_count).then(right.cmp(left))
        });
        let total: u64 = entries.iter().map(|(_, count)| count).sum();
        entries
            .into_iter()
            .map(|((width, height), count)| {
                let share = (count.saturating_mul(100) / total).min(100);
                format!("{width} x {height}: {count} ({share}%)")
            })
            .collect()
    }

    /// Forgets everything, which is what closing a folder does: the counts describe the photos
    /// browsed, not the app.
    pub fn clear(&mut self) {
        self.counts.clear();
        self.overflow = [0; 3];
    }

    /// What the configured tile is actually costing, in the terms a user can act on: a tile takes
    /// the smallest embedded image whose long edge covers it, so a source near the tile size means
    /// the camera's own small image is in use, while a much larger one means it offers nothing
    /// smaller. `None` until a thumbnail has been decoded.
    pub fn tile_hint(&self, tile_long_edge: u32) -> Option<String> {
        let ((width, height), _) = self.most_common(SourceUse::Thumbnail)?;
        let source_edge = width.max(height);
        Some(if source_edge <= tile_long_edge.saturating_mul(2) {
            format!(
                "Tiles decode {width} x {height} for the {tile_long_edge} px tile: the smallest \
             image these photos offer, fitted inside the tile without enlarging it."
            )
        } else {
            format!(
                "Tiles decode {width} x {height} for the {tile_long_edge} px tile: these photos \
             offer nothing smaller than {source_edge} px, so a tile of {source_edge} px or more \
             would not cost more to decode."
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_by_purpose_and_ranked_by_frequency() {
        let mut statistics = SourceStatistics::default();
        for _ in 0..30 {
            statistics.record(SourceUse::Thumbnail, 160, 120);
        }
        for _ in 0..3 {
            statistics.record(SourceUse::Thumbnail, 1616, 1080);
        }
        statistics.record(SourceUse::Display, 1616, 1080);
        statistics.record(SourceUse::Inspection, 8640, 5760);

        assert_eq!(statistics.total(SourceUse::Thumbnail), 33);
        assert_eq!(statistics.total(SourceUse::Display), 1);
        assert_eq!(statistics.total(SourceUse::Inspection), 1);
        assert_eq!(
            statistics.most_common(SourceUse::Thumbnail),
            Some(((160, 120), 30))
        );
        assert_eq!(
            statistics.summary(SourceUse::Thumbnail),
            vec![
                "160 x 120: 30 (90%)".to_string(),
                "1616 x 1080: 3 (9%)".to_string()
            ]
        );
        assert_eq!(
            statistics.most_common(SourceUse::Display),
            Some(((1616, 1080), 1))
        );
        statistics.clear();
        assert_eq!(statistics.total(SourceUse::Thumbnail), 0);
    }

    #[test]
    fn the_table_is_bounded_and_reports_what_it_refused() {
        let mut statistics = SourceStatistics::default();
        for index in 0..SourceStatistics::MAX_ENTRIES as u32 {
            statistics.record(SourceUse::Thumbnail, 100 + index, 80);
        }
        statistics.record(SourceUse::Thumbnail, 9999, 1);
        statistics.record(SourceUse::Thumbnail, 100, 80);
        assert_eq!(
            statistics.total(SourceUse::Thumbnail),
            SourceStatistics::MAX_ENTRIES as u64 + 2
        );
        assert_eq!(statistics.overflow(SourceUse::Thumbnail), 1);
        // A refused thumbnail says nothing about the viewer or inspection counts.
        assert_eq!(statistics.total(SourceUse::Display), 0);
        assert_eq!(statistics.total(SourceUse::Inspection), 0);
        assert_eq!(statistics.total_overflow(), 1);
        assert_eq!(
            statistics.most_common(SourceUse::Thumbnail),
            Some(((100, 80), 2))
        );
    }

    #[test]
    fn the_tile_hint_names_the_cost_of_the_configured_tile() {
        let mut statistics = SourceStatistics::default();
        assert_eq!(statistics.tile_hint(120), None);
        // The camera's own 160 x 120 image covers a 120 px tile: nothing smaller exists.
        statistics.record(SourceUse::Thumbnail, 160, 120);
        assert_eq!(statistics.total(SourceUse::Thumbnail), 1);
        assert!(
            statistics
                .tile_hint(120)
                .unwrap()
                .contains("the smallest image these photos offer")
        );
        // Nothing smaller than 1616 exists: the tile pays for the medium preview, and a bigger
        // tile would not cost more.
        let mut statistics = SourceStatistics::default();
        statistics.record(SourceUse::Thumbnail, 1616, 1080);
        assert!(
            statistics
                .tile_hint(120)
                .unwrap()
                .contains("nothing smaller than 1616 px")
        );
    }
}
