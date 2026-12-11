//! Headless review-view policy: rating/keep filters, typed sort order, and explicit
//! photo-record selection that is independent of the saved keep flag.

use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TagFilter {
    #[default]
    All,
    Tagged,
    Untagged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RatingRange {
    min: u8,
    max: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReviewError {
    InvalidRatingRange { min: u8, max: u8 },
}

impl RatingRange {
    pub fn new(min: u8, max: u8) -> Result<Self, ReviewError> {
        if min > max || max > 5 {
            return Err(ReviewError::InvalidRatingRange { min, max });
        }
        Ok(Self { min, max })
    }

    pub fn exactly(value: u8) -> Result<Self, ReviewError> {
        Self::new(value, value)
    }

    pub fn min(self) -> u8 {
        self.min
    }

    pub fn max(self) -> u8 {
        self.max
    }

    pub fn contains(self, rating: u8) -> bool {
        (self.min..=self.max).contains(&rating)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FilterCombine {
    #[default]
    And,
    Or,
}

/// An unconstrained criterion (`TagFilter::All` or no rating range) takes no part in the
/// composition; when neither criterion is active every photo matches.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhotoFilter {
    pub tag: TagFilter,
    pub rating: Option<RatingRange>,
    pub combine: FilterCombine,
}

impl PhotoFilter {
    pub fn matches(&self, rating: u8, tagged: bool) -> bool {
        let tag = match self.tag {
            TagFilter::All => None,
            TagFilter::Tagged => Some(tagged),
            TagFilter::Untagged => Some(!tagged),
        };
        let rating = self.rating.map(|range| range.contains(rating));
        match (tag, rating, self.combine) {
            (None, None, _) => true,
            (Some(value), None, _) | (None, Some(value), _) => value,
            (Some(tag), Some(rating), FilterCombine::And) => tag && rating,
            (Some(tag), Some(rating), FilterCombine::Or) => tag || rating,
        }
    }

    pub fn is_active(&self) -> bool {
        self.tag != TagFilter::All || self.rating.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortField {
    #[default]
    Filename,
    CaptureTime,
    CameraModel,
    Iso,
    Aperture,
    ShutterSpeed,
    FocalLength,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

/// Unknown values sort last in either direction; ties break by ascending relative locator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhotoOrder {
    pub field: SortField,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhotoView {
    pub filter: PhotoFilter,
    pub order: PhotoOrder,
    /// Stack presentation (design Section 7.1 `S`): a collapsed group lists only its first
    /// member that matches the filter. Stored groups are the same either way.
    pub stacks: bool,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PhotoRecordKey {
    pub metadata_hash: String,
    pub relative_path: String,
}

/// Transient action targets identified by photo record, never by row position.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PhotoSelection {
    records: BTreeSet<PhotoRecordKey>,
}

impl PhotoSelection {
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn contains(&self, key: &PhotoRecordKey) -> bool {
        self.records.contains(key)
    }

    pub fn insert(&mut self, key: PhotoRecordKey) -> bool {
        self.records.insert(key)
    }

    pub fn remove(&mut self, key: &PhotoRecordKey) -> bool {
        self.records.remove(key)
    }

    /// Returns whether the record is selected after the toggle.
    pub fn toggle(&mut self, key: PhotoRecordKey) -> bool {
        if self.records.remove(&key) {
            false
        } else {
            self.records.insert(key);
            true
        }
    }

    pub fn clear(&mut self) {
        self.records.clear();
    }

    /// Returns the number of records removed.
    pub fn retain(&mut self, mut keep: impl FnMut(&PhotoRecordKey) -> bool) -> usize {
        let before = self.records.len();
        self.records.retain(|key| keep(key));
        before - self.records.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhotoRecordKey> {
        self.records.iter()
    }
}

/// Bulk keep rule: set every target if any is unset, otherwise clear every target.
pub fn bulk_keep_value(current: impl IntoIterator<Item = bool>) -> bool {
    current.into_iter().any(|tagged| !tagged)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SelectionSummary {
    pub found: usize,
    pub rating_counts: [usize; 6],
    pub tagged: usize,
}

impl SelectionSummary {
    pub fn add(&mut self, rating: u8, tagged: bool) {
        self.found += 1;
        if let Some(count) = self.rating_counts.get_mut(usize::from(rating)) {
            *count += 1;
        }
        if tagged {
            self.tagged += 1;
        }
    }

    /// The shared rating, or `None` when ratings are mixed or nothing was found.
    pub fn uniform_rating(&self) -> Option<u8> {
        let mut present = self
            .rating_counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0);
        let (rating, _) = present.next()?;
        present.next().is_none().then_some(rating as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> PhotoRecordKey {
        PhotoRecordKey {
            metadata_hash: format!("hash-{path}"),
            relative_path: path.into(),
        }
    }

    #[test]
    fn rating_ranges_reject_inverted_or_out_of_range_bounds() {
        assert!(RatingRange::new(0, 5).is_ok());
        assert_eq!(
            RatingRange::new(4, 3),
            Err(ReviewError::InvalidRatingRange { min: 4, max: 3 })
        );
        assert!(RatingRange::new(0, 6).is_err());
        assert!(RatingRange::exactly(6).is_err());
        let range = RatingRange::new(2, 4).unwrap();
        assert!(!range.contains(1) && range.contains(2) && range.contains(4));
        assert!(!range.contains(5));
    }

    #[test]
    fn filters_compose_only_active_criteria_with_explicit_and_or() {
        let all = PhotoFilter::default();
        assert!(!all.is_active());
        let at_least_three = Some(RatingRange::new(3, 5).unwrap());
        let tagged_and = PhotoFilter {
            tag: TagFilter::Tagged,
            rating: at_least_three,
            combine: FilterCombine::And,
        };
        let tagged_or_five = PhotoFilter {
            tag: TagFilter::Tagged,
            rating: Some(RatingRange::exactly(5).unwrap()),
            combine: FilterCombine::Or,
        };
        let unrated = PhotoFilter {
            rating: Some(RatingRange::exactly(0).unwrap()),
            combine: FilterCombine::Or,
            ..PhotoFilter::default()
        };
        let untagged = PhotoFilter {
            tag: TagFilter::Untagged,
            ..PhotoFilter::default()
        };
        for rating in 0..=5 {
            for tagged in [false, true] {
                assert!(all.matches(rating, tagged));
                assert_eq!(tagged_and.matches(rating, tagged), tagged && rating >= 3);
                assert_eq!(
                    tagged_or_five.matches(rating, tagged),
                    tagged || rating == 5
                );
                assert_eq!(unrated.matches(rating, tagged), rating == 0);
                assert_eq!(untagged.matches(rating, tagged), !tagged);
            }
        }
    }

    #[test]
    fn selection_tracks_records_independent_of_order() {
        let mut selection = PhotoSelection::default();
        assert!(selection.toggle(key("b.ARW")));
        assert!(selection.insert(key("a.ARW")));
        assert!(!selection.insert(key("a.ARW")));
        assert!(!selection.toggle(key("b.ARW")));
        assert!(selection.toggle(key("c.ARW")));
        assert_eq!(
            selection
                .iter()
                .map(|key| key.relative_path.as_str())
                .collect::<Vec<_>>(),
            ["a.ARW", "c.ARW"]
        );
        assert_eq!(selection.retain(|key| key.relative_path != "a.ARW"), 1);
        assert!(selection.contains(&key("c.ARW")));
        let mut other = key("c.ARW");
        other.metadata_hash.push('x');
        assert!(!selection.contains(&other));
        selection.clear();
        assert!(selection.is_empty());
    }

    #[test]
    fn bulk_keep_sets_all_unless_every_target_is_kept() {
        assert!(bulk_keep_value([true, false, true]));
        assert!(bulk_keep_value([false]));
        assert!(!bulk_keep_value([true, true]));
        assert!(!bulk_keep_value([]));
    }

    #[test]
    fn selection_summary_reports_uniform_or_mixed_values() {
        let mut summary = SelectionSummary::default();
        assert_eq!(summary.uniform_rating(), None);
        summary.add(3, true);
        summary.add(3, false);
        assert_eq!(summary.uniform_rating(), Some(3));
        summary.add(0, false);
        assert_eq!(summary.uniform_rating(), None);
        assert_eq!((summary.found, summary.tagged), (3, 1));
    }
}
