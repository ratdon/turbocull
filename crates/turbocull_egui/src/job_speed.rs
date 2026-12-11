//! Elapsed time and speed of a background job for its progress bar and completion message
//! (new_bugs.txt items 2 and 3, owner decision 2026-10-26).
//!
//! Speeds are averages over the job's active time: time spent paused (Pause, or a destination
//! that became unavailable) does not count. Byte units follow Windows Explorer: 1 KB = 1024
//! bytes.

use std::time::{Duration, Instant};

/// Below this active time a running job shows no speed, because the first values are noise.
const MIN_RATE_TIME: Duration = Duration::from_millis(500);

/// The active time of one job.
#[derive(Clone, Copy, Debug)]
pub struct JobClock {
    started: Instant,
    paused_total: Duration,
    paused_since: Option<Instant>,
}

impl JobClock {
    pub fn start(now: Instant) -> Self {
        Self {
            started: now,
            paused_total: Duration::ZERO,
            paused_since: None,
        }
    }

    /// Records whether the job is paused at `now`; call once per frame.
    pub fn observe(&mut self, paused: bool, now: Instant) {
        match (paused, self.paused_since) {
            (true, None) => self.paused_since = Some(now),
            (false, Some(since)) => {
                self.paused_total += now.saturating_duration_since(since);
                self.paused_since = None;
            }
            _ => {}
        }
    }

    /// Time since the start, less the time spent paused.
    pub fn active(&self, now: Instant) -> Duration {
        let paused = self.paused_total
            + self
                .paused_since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        now.saturating_duration_since(self.started)
            .saturating_sub(paused)
    }
}

/// What a job counts: `unit` names its items ("files", "photos"); `bytes` is `None` when the
/// job moves no bytes it can count (rename, conversion).
#[derive(Clone, Copy, Debug)]
pub struct JobAmount {
    pub items: usize,
    pub unit: &'static str,
    pub bytes: Option<u64>,
}

/// "12.3 s" below a minute, else "m:ss" or "h:mm:ss".
pub fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        return format!("{:.1} s", elapsed.as_secs_f64());
    }
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours == 0 {
        format!("{minutes}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// A byte count with Explorer's binary units: "512 bytes", "4.0 KB", "1.5 MB", "2.25 GB".
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 10.0 {
        2
    } else if value < 100.0 {
        1
    } else {
        0
    };
    format!("{value:.digits$} {}", UNITS[unit])
}

fn rates(amount: JobAmount, active: Duration) -> String {
    let seconds = active.as_secs_f64().max(0.001);
    let items = amount.items as f64 / seconds;
    let items = if items < 10.0 {
        format!("{items:.1}")
    } else {
        format!("{items:.0}")
    };
    let mut text = format!("{items} {}/s", amount.unit);
    if let Some(bytes) = amount.bytes {
        let per_second = (bytes as f64 / seconds).round() as u64;
        text.push_str(&format!(", {}/s", format_bytes(per_second)));
    }
    text
}

/// The running job's suffix for its progress bar: "12.3 s, 4.2 files/s, 120 MB/s". Speeds
/// show only after [`MIN_RATE_TIME`] of active time.
pub fn progress_text(amount: JobAmount, active: Duration) -> String {
    let elapsed = format_elapsed(active);
    if active < MIN_RATE_TIME || amount.items == 0 {
        return elapsed;
    }
    format!("{elapsed}, {}", rates(amount, active))
}

/// The sentence added to a completion message: " Took 12.3 s (4.2 files/s, 120 MB/s)."
pub fn completion_text(amount: JobAmount, active: Duration) -> String {
    let elapsed = format_elapsed(active);
    if amount.items == 0 {
        return format!(" Took {elapsed}.");
    }
    format!(" Took {elapsed} ({}).", rates(amount, active))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(items: usize, bytes: u64) -> JobAmount {
        JobAmount {
            items,
            unit: "files",
            bytes: Some(bytes),
        }
    }

    #[test]
    fn clock_leaves_out_paused_time() {
        let start = Instant::now();
        let mut clock = JobClock::start(start);
        clock.observe(false, start + Duration::from_secs(2));
        clock.observe(true, start + Duration::from_secs(3));
        assert_eq!(
            clock.active(start + Duration::from_secs(10)),
            Duration::from_secs(3),
            "a pause still running does not count"
        );
        clock.observe(true, start + Duration::from_secs(8));
        clock.observe(false, start + Duration::from_secs(13));
        assert_eq!(
            clock.active(start + Duration::from_secs(15)),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn elapsed_switches_to_minutes_and_hours() {
        assert_eq!(format_elapsed(Duration::from_millis(12_340)), "12.3 s");
        assert_eq!(format_elapsed(Duration::from_secs(62)), "1:02");
        assert_eq!(format_elapsed(Duration::from_secs(3_723)), "1:02:03");
    }

    #[test]
    fn bytes_use_explorer_binary_units() {
        assert_eq!(format_bytes(512), "512 bytes");
        assert_eq!(format_bytes(4 * 1024), "4.00 KB");
        assert_eq!(format_bytes(1536 * 1024), "1.50 MB");
        assert_eq!(format_bytes(120 * 1024 * 1024), "120 MB");
        assert_eq!(format_bytes(45 * 1024 * 1024 * 1024 / 2), "22.5 GB");
    }

    #[test]
    fn progress_shows_speed_after_the_first_half_second() {
        let amount = files(42, 120 * 1024 * 1024 * 10);
        assert_eq!(progress_text(amount, Duration::from_millis(300)), "0.3 s");
        assert_eq!(
            progress_text(amount, Duration::from_secs(10)),
            "10.0 s, 4.2 files/s, 120 MB/s"
        );
        let rename = JobAmount {
            items: 300,
            unit: "photos",
            bytes: None,
        };
        assert_eq!(
            progress_text(rename, Duration::from_secs(2)),
            "2.0 s, 150 photos/s"
        );
    }

    #[test]
    fn completion_names_time_and_speed() {
        assert_eq!(
            completion_text(files(10, 10 * 1024 * 1024), Duration::from_secs(4)),
            " Took 4.0 s (2.5 files/s, 2.50 MB/s)."
        );
        assert_eq!(
            completion_text(files(0, 0), Duration::from_secs(1)),
            " Took 1.0 s."
        );
    }
}
