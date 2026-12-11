//! What failed, kept so nothing fails silently (owner decision 2026-10-03).
//!
//! A failure that was reported once in place and then gone cannot be diagnosed, reproduced or
//! reported. Every refusal, error and skipped fallback lands here instead: grouped, bounded,
//! newest first, with the repeats counted so one broken camera does not drown the list. The
//! window shows it behind a **Problems** menu item with an unread badge, and the app also
//! writes the same entries to a log file next to its settings.
//!
//! This module is headless: it stores and formats, and never touches the clock or the
//! filesystem, so the entries are reproducible in tests.

use std::collections::VecDeque;

/// What kind of failure an entry describes. The variants are the failures a user can act on
/// or report; a repeat of the same kind and subject is grouped into one entry.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ProblemKind {
    /// No usable embedded image for the displayed photo.
    PreviewUnavailable,
    /// An embedded image was read but could not be decoded.
    DecodeRefused,
    /// A pinned preview upload ran out of memory and used a fallback.
    PinnedGpuMemory,
    /// A smaller embedded image was passed over, so a larger one was decoded instead.
    SmallerImageSkipped,
    /// A grid tile has no usable image.
    ThumbnailUnavailable,
    /// The folder could not be listed for the grid.
    ListingFailed,
    /// A scan, sync or merge could not finish.
    BackgroundJobFailed,
    /// A copy, move or rename was refused.
    TransferRefused,
    /// A conversion could not be published.
    ConversionFailed,
    /// The database refused or lost an operation.
    DatabaseFailed,
    /// A photo could not be identified with enough evidence to rate.
    IdentityUnresolved,
    /// A changed setting applies to this session but could not be saved.
    SettingsNotSaved,
    /// A default shortcut could not be restored because its keys are already in use.
    ShortcutConflict,
    /// The system could not open a folder or file that a Help item asked for.
    OpenFailed,
    /// A photo's colour-space tag is not sRGB and it has no profile: shown as sRGB.
    ColourUnverified,
    /// A photo's EXIF Orientation tag is outside 1-8: shown unrotated.
    OrientationIgnored,
    /// Available memory or the process memory limit could not be verified.
    MemoryProbeFailed,
}

impl ProblemKind {
    pub const ALL: [ProblemKind; 17] = [
        ProblemKind::PreviewUnavailable,
        ProblemKind::DecodeRefused,
        ProblemKind::PinnedGpuMemory,
        ProblemKind::SmallerImageSkipped,
        ProblemKind::ThumbnailUnavailable,
        ProblemKind::ListingFailed,
        ProblemKind::BackgroundJobFailed,
        ProblemKind::TransferRefused,
        ProblemKind::ConversionFailed,
        ProblemKind::DatabaseFailed,
        ProblemKind::IdentityUnresolved,
        ProblemKind::SettingsNotSaved,
        ProblemKind::ShortcutConflict,
        ProblemKind::OpenFailed,
        ProblemKind::ColourUnverified,
        ProblemKind::OrientationIgnored,
        ProblemKind::MemoryProbeFailed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PreviewUnavailable => "Preview unavailable",
            Self::DecodeRefused => "Image not decoded",
            Self::PinnedGpuMemory => "Pinned preview GPU memory",
            Self::SmallerImageSkipped => "Smaller image skipped",
            Self::ThumbnailUnavailable => "Thumbnail unavailable",
            Self::ListingFailed => "Listing failed",
            Self::BackgroundJobFailed => "Background job failed",
            Self::TransferRefused => "Transfer refused",
            Self::ConversionFailed => "Conversion failed",
            Self::DatabaseFailed => "Database error",
            Self::IdentityUnresolved => "Photo not identified",
            Self::SettingsNotSaved => "Settings not saved",
            Self::ShortcutConflict => "Shortcut conflict",
            Self::OpenFailed => "Could not open",
            Self::ColourUnverified => "Colour unverified",
            Self::OrientationIgnored => "Orientation ignored",
            Self::MemoryProbeFailed => "Memory probe unavailable",
        }
    }
}

/// One failure, or one failure repeated: `count` rises while the same kind and subject keep
/// happening, and `resolved` records that a later attempt succeeded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Problem {
    pub kind: ProblemKind,
    /// One line saying what happened, without the subject (which is its own column).
    pub summary: String,
    /// The photo, folder or setting involved, when there is one.
    pub subject: Option<String>,
    /// How many times this has happened, including the first.
    pub count: u64,
    /// Whether a later attempt for the same kind and subject succeeded.
    pub resolved: bool,
}

impl Problem {
    /// `2026-02-26 14:59:40` UTC from Unix microseconds, so a test needs no clock and no time
    /// zone: the log records when the app saw the failure, and the machine's zone is applied
    /// when the text is read.
    pub fn timestamp(micros: u128) -> String {
        let seconds = (micros / 1_000_000) as i64;
        let subsec = (micros % 1_000_000) as u32;
        let (year, month, day, hour, minute, second) = civil_from_unix(seconds);
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{subsec:03}")
    }

    /// One line for the list and the log file.
    pub fn line(&self, micros: u128) -> String {
        let when = Self::timestamp(micros);
        let repeats = if self.count > 1 {
            format!(" x{}", self.count)
        } else {
            String::new()
        };
        let subject = self
            .subject
            .as_deref()
            .map(|subject| format!(" [{subject}]"))
            .unwrap_or_default();
        let state = if self.resolved { " (resolved)" } else { "" };
        format!(
            "{when} {}{repeats}{subject}: {}{state}",
            self.kind.label(),
            self.summary
        )
    }
}

/// A bounded, grouped record of failures, newest first.
///
/// Bounded: at most [`ProblemLog::CAPACITY`] entries, and once full the oldest entry is
/// dropped rather than refused, so a persistent failure keeps its latest count.
#[derive(Debug, Default)]
pub struct ProblemLog {
    entries: VecDeque<(u128, Problem)>,
    /// Entries recorded since the list was last opened.
    unread: u64,
    /// Entries dropped because the log was full.
    dropped: u64,
    /// Entries the app was asked to record but could not write to the log file.
    unwritten: u64,
}

impl ProblemLog {
    /// Entries kept. One broken camera must not grow this without limit.
    pub const CAPACITY: usize = 500;

    /// Records a failure, grouping a repeat of the same kind and subject into the entry that
    /// already exists, and returns the line to write to the log file.
    pub fn record(
        &mut self,
        kind: ProblemKind,
        summary: impl Into<String>,
        subject: Option<String>,
        micros: u128,
    ) -> String {
        let summary = summary.into();
        let entry = self
            .entries
            .iter_mut()
            .find(|(_, entry)| entry.kind == kind && entry.subject == subject)
            .map(|(_, entry)| entry);
        let when = match entry {
            // A failure that had been resolved is failing again: reopen it and count on.
            Some(entry) => {
                entry.count += 1;
                entry.resolved = false;
                micros
            }
            None => {
                self.entries.push_front((
                    micros,
                    Problem {
                        kind,
                        summary: summary.clone(),
                        subject,
                        count: 1,
                        resolved: false,
                    },
                ));
                while self.entries.len() > Self::CAPACITY {
                    self.entries.pop_back();
                    self.dropped += 1;
                }
                micros
            }
        };
        self.unread += 1;
        self.entries
            .front()
            .map(|(_, entry)| entry.line(when))
            .unwrap_or_default()
    }

    /// Whether this kind and subject already has an entry, so a caller that reports a state
    /// it re-reads can record only the first time instead of counting its own polling.
    pub fn contains(&self, kind: ProblemKind, subject: Option<&str>) -> bool {
        self.entries
            .iter()
            .any(|(_, entry)| entry.kind == kind && entry.subject.as_deref() == subject)
    }

    /// Records that a later attempt for the same kind and subject succeeded, so a failure
    /// that cleared itself does not read as an ongoing problem.
    pub fn resolve(&mut self, kind: ProblemKind, subject: Option<&str>) -> bool {
        self.entries
            .iter_mut()
            .find(|(_, entry)| {
                entry.kind == kind && !entry.resolved && entry.subject.as_deref() == subject
            })
            .is_some_and(|(_, entry)| {
                entry.resolved = true;
                true
            })
    }

    /// Entries, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &(u128, Problem)> {
        self.entries.iter()
    }

    /// Entries still unresolved.
    pub fn unresolved(&self) -> usize {
        self.entries
            .iter()
            .filter(|(_, entry)| !entry.resolved)
            .count()
    }

    /// Entries recorded since the list was last opened.
    pub fn unread(&self) -> u64 {
        self.unread
    }

    /// Entries dropped because the log was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Entries that could not be written to the log file.
    pub fn unwritten(&self) -> u64 {
        self.unwritten
    }

    /// Notes that a line could not be written to the log file, which is itself reported
    /// rather than swallowed.
    pub fn note_unwritten(&mut self) {
        self.unwritten += 1;
    }

    /// Marks everything read, which happens when the list is opened.
    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.unread = 0;
        self.dropped = 0;
    }

    /// The whole log as text, newest first, for **Copy** and for the log file.
    pub fn to_text(&self) -> String {
        self.entries
            .iter()
            .map(|(micros, entry)| entry.line(*micros))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Days-to-civil conversion (Howard Hinnant's algorithm) so a timestamp needs no date crate
/// and no clock in tests.
fn civil_from_unix(seconds: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (
        year,
        month,
        day,
        (time / 3_600) as u32,
        ((time % 3_600) / 60) as u32,
        (time % 60) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u128 = 1_772_000_000_000_000;

    #[test]
    fn repeats_of_the_same_failure_are_one_entry_with_a_count() {
        let mut log = ProblemLog::default();
        let first = log.record(
            ProblemKind::PreviewUnavailable,
            "no usable embedded image",
            Some("DSC0001.ARW".into()),
            AT,
        );
        assert_eq!(log.entries().count(), 1);
        for step in 1..300 {
            log.record(
                ProblemKind::PreviewUnavailable,
                "no usable embedded image",
                Some("DSC0001.ARW".into()),
                AT + step,
            );
        }
        assert_eq!(
            log.entries().count(),
            1,
            "300 identical failures stay one entry"
        );
        assert_eq!(log.unread(), 300);
        // A different subject is a different problem.
        log.record(
            ProblemKind::PreviewUnavailable,
            "no usable embedded image",
            Some("DSC0002.ARW".into()),
            AT,
        );
        assert_eq!(log.entries().count(), 2);
        assert!(
            log.entries()
                .next()
                .unwrap()
                .1
                .line(AT)
                .starts_with(&Problem::timestamp(AT))
        );
        assert!(first.contains("Preview unavailable [DSC0001.ARW]"));
        // Newest first.
        let newest = log.entries().next().unwrap();
        assert_eq!(newest.1.subject.as_deref(), Some("DSC0002.ARW"));
        assert!(log.to_text().lines().count() >= 2);
    }

    #[test]
    fn a_resolved_failure_is_reopened_when_it_happens_again() {
        let mut log = ProblemLog::default();
        log.record(
            ProblemKind::DecodeRefused,
            "colour profile not usable",
            Some("DSC0001.ARW".into()),
            AT,
        );
        assert!(log.resolve(ProblemKind::DecodeRefused, Some("DSC0001.ARW")));
        assert_eq!(log.unresolved(), 0);
        // Unrelated resolutions change nothing.
        assert!(!log.resolve(ProblemKind::DecodeRefused, Some("other.ARW")));
        log.record(
            ProblemKind::DecodeRefused,
            "colour profile not usable",
            Some("DSC0001.ARW".into()),
            AT + 5,
        );
        assert_eq!(log.entries().count(), 1, "still one entry, reopened");
        assert_eq!(log.unresolved(), 1);
        assert_eq!(log.entries().next().unwrap().1.count, 2);
    }

    #[test]
    fn the_log_is_bounded_and_reports_what_it_dropped_and_could_not_write() {
        let mut log = ProblemLog::default();
        for index in 0..(ProblemLog::CAPACITY as u128 + 5) {
            log.record(
                ProblemKind::ThumbnailUnavailable,
                format!("no tile for {index}"),
                Some(format!("{index:04}.ARW")),
                AT + index,
            );
        }
        assert_eq!(log.entries().count(), ProblemLog::CAPACITY);
        assert_eq!(log.dropped(), 5);
        log.note_unwritten();
        assert_eq!(log.unwritten(), 1);
        log.mark_read();
        assert_eq!(log.unread(), 0);
        log.clear();
        assert_eq!(log.entries().count(), 0);
        assert_eq!(log.dropped(), 0);
    }

    #[test]
    fn a_recorded_failure_is_recognised_so_a_reread_state_records_once() {
        let mut log = ProblemLog::default();
        assert!(!log.contains(ProblemKind::IdentityUnresolved, Some("DSC0001.ARW")));
        log.record(
            ProblemKind::IdentityUnresolved,
            "needs an identity choice",
            Some("DSC0001.ARW".into()),
            AT,
        );
        assert!(log.contains(ProblemKind::IdentityUnresolved, Some("DSC0001.ARW")));
        // A resolved entry is still remembered, so the state is not re-recorded as it lasts.
        assert!(log.resolve(ProblemKind::IdentityUnresolved, Some("DSC0001.ARW")));
        assert!(log.contains(ProblemKind::IdentityUnresolved, Some("DSC0001.ARW")));
        assert!(
            !log.contains(ProblemKind::IdentityUnresolved, Some("DSC0002.ARW")),
            "another photo is its own entry"
        );
        assert!(
            !log.contains(ProblemKind::TransferRefused, Some("DSC0001.ARW")),
            "another kind is its own entry"
        );
        log.clear();
        assert!(!log.contains(ProblemKind::IdentityUnresolved, Some("DSC0001.ARW")));
    }

    #[test]
    fn timestamps_are_utc_without_a_clock() {
        // Checked against known instants: the epoch, the leap day, and a sample capture.
        assert_eq!(
            Problem::timestamp(1_772_213_980_000_000),
            "2026-02-27 17:39:40.000"
        );
        assert_eq!(Problem::timestamp(0), "1970-01-01 00:00:00.000");
        assert_eq!(
            Problem::timestamp(951_782_400_123_456),
            "2000-02-29 00:00:00.123456"
        );
        assert_eq!(
            Problem::timestamp(1_735_689_599_999_999),
            "2024-12-31 23:59:59.999999"
        );
    }
}
