//! Measurement helpers for the initial profiling milestone (design Section 17.1): latency
//! percentiles and deterministic navigation scripts. They hold numbers only; the desktop
//! harness drives the real viewer and records what it measures.

use std::fmt::Write;
use std::time::Duration;

/// Nearest-rank summary of a set of latencies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LatencySummary {
    pub count: usize,
    pub min: Duration,
    pub p50: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub max: Duration,
    pub mean: Duration,
}

impl LatencySummary {
    /// `None` for no samples.
    pub fn of(samples: &[Duration]) -> Option<Self> {
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let count = sorted.len();
        let rank = |percent: usize| sorted[(count * percent).div_ceil(100).max(1) - 1];
        let total: Duration = sorted.iter().sum();
        Some(Self {
            count,
            min: *sorted.first()?,
            p50: rank(50),
            p95: rank(95),
            p99: rank(99),
            max: sorted[count - 1],
            mean: total / u32::try_from(count).unwrap_or(u32::MAX),
        })
    }

    /// One Markdown table row: label, count, then min/p50/p95/p99/max/mean in milliseconds.
    pub fn markdown_row(&self, label: &str) -> String {
        let mut row = format!("| {label} | {} |", self.count);
        for value in [self.min, self.p50, self.p95, self.p99, self.max, self.mean] {
            let _ = write!(row, " {:.1} |", value.as_secs_f64() * 1000.0);
        }
        row
    }
}

/// Header matching [`LatencySummary::markdown_row`].
pub const LATENCY_TABLE_HEADER: &str = "| Measure | n | min ms | p50 ms | p95 ms | p99 ms | max ms | mean ms |\n| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Step {
    Next,
    Previous,
    /// Show the photo at this index of the view.
    Jump(usize),
}

/// A navigation input `at` this offset from the start of the script.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptedStep {
    pub at: Duration,
    pub step: Step,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pattern {
    /// Forward at a steady rate.
    Sustained,
    /// Alternating runs of `run` forward and `run` back.
    Reversals { run: usize },
    /// Jumps to pseudo-random indices of a `len`-photo view (fixed seed).
    Jumps { len: usize, seed: u64 },
}

/// `count` inputs spaced at `per_second`, starting at zero.
pub fn navigation_script(pattern: Pattern, count: usize, per_second: u32) -> Vec<ScriptedStep> {
    let interval = Duration::from_secs(1) / per_second.max(1);
    let mut state = match pattern {
        Pattern::Jumps { seed, .. } => seed | 1,
        _ => 0,
    };
    (0..count)
        .map(|index| {
            let step = match pattern {
                Pattern::Sustained => Step::Next,
                Pattern::Reversals { run } if (index / run.max(1)).is_multiple_of(2) => Step::Next,
                Pattern::Reversals { .. } => Step::Previous,
                Pattern::Jumps { len, .. } => {
                    // xorshift64: reproducible without a dependency.
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    Step::Jump((state % len.max(1) as u64) as usize)
                }
            };
            ScriptedStep {
                at: interval * u32::try_from(index).unwrap_or(u32::MAX),
                step,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(values: &[u64]) -> Vec<Duration> {
        values
            .iter()
            .map(|value| Duration::from_millis(*value))
            .collect()
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        assert_eq!(LatencySummary::of(&[]), None);
        let one = LatencySummary::of(&ms(&[7])).unwrap();
        let seven = Duration::from_millis(7);
        assert_eq!((one.p50, one.p99, one.mean), (seven, seven, seven));
        let hundred: Vec<u64> = (1..=100).rev().collect();
        let summary = LatencySummary::of(&ms(&hundred)).unwrap();
        assert_eq!(summary.count, 100);
        assert_eq!(
            [
                summary.min,
                summary.p50,
                summary.p95,
                summary.p99,
                summary.max
            ],
            <[Duration; 5]>::try_from(ms(&[1, 50, 95, 99, 100])).unwrap()
        );
        assert_eq!(summary.mean, Duration::from_micros(50_500));
        let row = LatencySummary::of(&ms(&[2, 4])).unwrap().markdown_row("x");
        assert_eq!(row, "| x | 2 | 2.0 | 2.0 | 4.0 | 4.0 | 4.0 | 3.0 |");
    }

    #[test]
    fn scripts_are_spaced_deterministic_and_within_the_view() {
        let sustained = navigation_script(Pattern::Sustained, 3, 12);
        assert_eq!(sustained[2].at, Duration::from_secs(1) / 12 * 2);
        assert!(sustained.iter().all(|step| step.step == Step::Next));
        let reversals: Vec<Step> = navigation_script(Pattern::Reversals { run: 2 }, 6, 30)
            .into_iter()
            .map(|step| step.step)
            .collect();
        assert_eq!(
            reversals,
            [
                Step::Next,
                Step::Next,
                Step::Previous,
                Step::Previous,
                Step::Next,
                Step::Next
            ]
        );
        let jumps = navigation_script(Pattern::Jumps { len: 10, seed: 42 }, 50, 4);
        assert_eq!(
            jumps,
            navigation_script(Pattern::Jumps { len: 10, seed: 42 }, 50, 4)
        );
        assert!(
            jumps
                .iter()
                .all(|step| matches!(step.step, Step::Jump(index) if index < 10))
        );
        let distinct: std::collections::HashSet<_> = jumps.iter().map(|step| step.step).collect();
        assert!(distinct.len() > 5, "jumps spread over the view");
        assert!(navigation_script(Pattern::Sustained, 0, 12).is_empty());
    }
}
