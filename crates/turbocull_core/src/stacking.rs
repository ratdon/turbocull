//! Headless burst-grouping policy (design Section 7.1): adjacent photos in capture order
//! join one group while the gap between them stays within a configured threshold.

use std::cmp::Ordering;
use std::ops::Range;

use crate::naming::{capture_seconds, parse_utc_offset};

/// Same upper bound as the `stack_gap_ms` setting.
pub const MAX_STACK_GAP_MS: u32 = 120_000;

/// A capture time as an interval: EXIF seconds without subseconds cover a whole second, so
/// the true instant is somewhere in `[start, start + unit)`. Times with a known UTC offset are
/// compared in UTC; times without one are camera-local and never compared with UTC times.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureInstant {
    start_micros: i64,
    unit_micros: i64,
    utc: bool,
}

impl CaptureInstant {
    /// `None` when the time is missing or malformed, or an offset is present but malformed.
    pub fn from_exif(
        time: Option<&str>,
        subsec: Option<&str>,
        offset: Option<&str>,
    ) -> Option<Self> {
        let seconds = capture_seconds(time?.trim())?;
        let (fraction, unit_micros) = match subsec.map(str::trim).filter(|value| !value.is_empty())
        {
            None => (0, 1_000_000),
            Some(digits) if digits.bytes().all(|byte| byte.is_ascii_digit()) => {
                let used = &digits[..digits.len().min(6)];
                let scale = 10_i64.pow(6 - used.len() as u32);
                (used.parse::<i64>().ok()? * scale, scale)
            }
            Some(_) => return None,
        };
        let (shift, utc) = match offset.map(str::trim).filter(|value| !value.is_empty()) {
            None => (0, false),
            Some(value) => (i64::from(parse_utc_offset(value).ok()?) * 60, true),
        };
        let start_micros = (seconds - shift)
            .checked_mul(1_000_000)?
            .checked_add(fraction)?;
        Some(Self {
            start_micros,
            unit_micros,
            utc,
        })
    }

    /// Largest possible gap from `self` to a later-or-equal `later`, or `None` when the two
    /// cannot be compared (one camera-local, one UTC).
    fn max_gap_to(self, later: Self) -> Option<i64> {
        (self.utc == later.utc)
            .then(|| later.start_micros + later.unit_micros - 1 - self.start_micros)
    }

    /// Capture order: UTC times after camera-local ones, then by start.
    pub fn order(self, other: Self) -> Ordering {
        (self.utc, self.start_micros).cmp(&(other.utc, other.start_micros))
    }
}

/// Runs of at least two consecutive entries of `sorted` (already in capture order) whose
/// largest possible gap to the previous entry is within `gap_ms`. `None` entries are photos
/// that must stay where they are (already grouped or conflicted) and end a run.
pub fn burst_runs(sorted: &[Option<CaptureInstant>], gap_ms: u32) -> Vec<Range<usize>> {
    let limit = i64::from(gap_ms.min(MAX_STACK_GAP_MS)) * 1_000;
    let mut runs = Vec::new();
    let mut start = 0;
    for index in 1..=sorted.len() {
        let joins = index < sorted.len()
            && matches!(
                (sorted[index - 1], sorted[index]),
                (Some(previous), Some(current))
                    if previous.max_gap_to(current).is_some_and(|gap| (0..=limit).contains(&gap))
            );
        if !joins {
            if index - start >= 2 && sorted[start].is_some() {
                runs.push(start..index);
            }
            start = index;
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str, subsec: Option<&str>) -> Option<CaptureInstant> {
        CaptureInstant::from_exif(Some(time), subsec, None)
    }

    #[test]
    fn capture_instants_keep_their_precision_and_offsets() {
        let whole = at("2026:09:30 10:00:00", None).unwrap();
        assert_eq!(whole.unit_micros, 1_000_000);
        let tenth = at("2026:09:30 10:00:00", Some("5")).unwrap();
        assert_eq!(
            (tenth.start_micros - whole.start_micros, tenth.unit_micros),
            (500_000, 100_000)
        );
        let fine = at("2026:09:30 10:00:00", Some("1234567")).unwrap();
        assert_eq!(
            (fine.start_micros - whole.start_micros, fine.unit_micros),
            (123_456, 1)
        );
        assert!(at("2026:09:30 10:00:00", Some("12a")).is_none());
        assert!(at("0000:00:00 00:00:00", None).is_none());
        assert!(CaptureInstant::from_exif(None, None, None).is_none());
        assert!(CaptureInstant::from_exif(Some("2026:09:30 10:00:00"), None, Some("+9")).is_none());
        let tokyo =
            CaptureInstant::from_exif(Some("2026:09:30 19:00:00"), None, Some("+09:00")).unwrap();
        let utc =
            CaptureInstant::from_exif(Some("2026:09:30 10:00:00"), None, Some("+00:00")).unwrap();
        assert_eq!(tokyo, utc);
        assert_eq!(whole.max_gap_to(utc), None);
    }

    #[test]
    fn bursts_split_at_gaps_boundaries_and_incomparable_times() {
        let times = [
            at("2026:09:30 10:00:00", Some("000")),
            at("2026:09:30 10:00:00", Some("300")),
            at("2026:09:30 10:00:00", Some("700")),
            at("2026:09:30 10:00:02", Some("000")),
            at("2026:09:30 10:00:02", Some("200")),
            None,
            at("2026:09:30 10:00:02", Some("400")),
            at("2026:09:30 10:00:09", Some("000")),
        ];
        assert_eq!(burst_runs(&times, 500), vec![0..3, 3..5]);
        assert_eq!(burst_runs(&times, 1_300), vec![0..3, 3..5]);
        assert_eq!(burst_runs(&times, 1_301), vec![0..5]);
        assert_eq!(burst_runs(&times, 0), Vec::<Range<usize>>::new());
        assert!(burst_runs(&[], 500).is_empty());
        let local = at("2026:09:30 10:00:00", Some("100"));
        let utc =
            CaptureInstant::from_exif(Some("2026:09:30 10:00:00"), Some("100"), Some("+00:00"));
        assert!(burst_runs(&[local, utc], MAX_STACK_GAP_MS).is_empty());
    }

    #[test]
    fn whole_second_times_group_only_when_the_threshold_covers_the_unknown_fraction() {
        let same = [
            at("2026:09:30 10:00:00", None),
            at("2026:09:30 10:00:00", None),
        ];
        assert!(burst_runs(&same, 999).is_empty());
        assert_eq!(burst_runs(&same, 1_000), vec![0..2]);
        let next = [
            at("2026:09:30 10:00:00", None),
            at("2026:09:30 10:00:01", None),
        ];
        assert!(burst_runs(&next, 1_999).is_empty());
        assert_eq!(burst_runs(&next, 2_000), vec![0..2]);
    }
}
