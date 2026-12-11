//! Preview analysis policy (design Sections 5.4 and 6): the luma histogram of a decoded
//! preview and when focus peaking may be prepared for the displayed image. Both describe
//! embedded-preview pixels, never RAW sensor data. The GPU peaking pass lives in the desktop
//! renderer; this module owns only numbers and scheduling.

use std::time::{Duration, Instant};

pub const HISTOGRAM_BINS: usize = 256;

/// Analysis workers one machine may hold (design Section 2.1, "analysis"). The work is one
/// luma pass over a displayed preview; peaking is a GPU dispatch, so a second thread would
/// only take cores from culling.
pub const ANALYSIS_WORKER_CAP: usize = 1;

/// Rec. 709 luma weights applied to gamma-encoded 8-bit values, in 1/256ths (sum 256).
const LUMA_WEIGHTS: [u32; 3] = [54, 183, 19];

/// Luma of one gamma-encoded RGB pixel, 0-255.
pub fn luma(red: u8, green: u8, blue: u8) -> u8 {
    let sum = LUMA_WEIGHTS[0] * u32::from(red)
        + LUMA_WEIGHTS[1] * u32::from(green)
        + LUMA_WEIGHTS[2] * u32::from(blue);
    ((sum + 128) >> 8).min(255) as u8
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LumaHistogram {
    bins: [u32; HISTOGRAM_BINS],
    total: u64,
}

impl LumaHistogram {
    /// Counts the luma of every pixel of an opaque RGBA8 image (alpha is ignored). `None` for
    /// an empty buffer or one that is not whole pixels.
    pub fn from_rgba(pixels: &[u8]) -> Option<Self> {
        if pixels.is_empty() || !pixels.len().is_multiple_of(4) {
            return None;
        }
        let mut bins = [0u32; HISTOGRAM_BINS];
        for [red, green, blue, _] in pixels.as_chunks::<4>().0 {
            let bin = &mut bins[usize::from(luma(*red, *green, *blue))];
            *bin = bin.saturating_add(1);
        }
        Some(Self {
            bins,
            total: (pixels.len() / 4) as u64,
        })
    }

    pub fn bins(&self) -> &[u32; HISTOGRAM_BINS] {
        &self.bins
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// Bin heights scaled so the tallest bin is 1.0.
    pub fn heights(&self) -> [f32; HISTOGRAM_BINS] {
        let tallest = self.bins.iter().copied().max().unwrap_or(0).max(1) as f32;
        self.bins.map(|count| count as f32 / tallest)
    }

    /// Fractions of pixels at pure black and pure white luma in this preview.
    pub fn clipped(&self) -> (f32, f32) {
        let total = self.total.max(1) as f32;
        (
            self.bins[0] as f32 / total,
            self.bins[HISTOGRAM_BINS - 1] as f32 / total,
        )
    }
}

/// Tracks how long one displayed image (`K`, such as a texture ID) has been shown, so that
/// analysis is prepared only after navigation settles (design Section 5.4).
#[derive(Clone, Debug)]
pub struct AnalysisSchedule<K> {
    current: Option<(K, Instant)>,
}

impl<K> Default for AnalysisSchedule<K> {
    fn default() -> Self {
        Self { current: None }
    }
}

impl<K: PartialEq + Clone> AnalysisSchedule<K> {
    /// Records the image displayed now; a different image restarts the quiet interval.
    pub fn observe(&mut self, key: Option<K>, now: Instant) {
        match (&self.current, key) {
            (Some((current, _)), Some(key)) if *current == key => {}
            (_, key) => self.current = key.map(|key| (key, now)),
        }
    }

    /// The displayed image once it has been shown for `quiet` and no navigation key is held.
    pub fn settled(&self, now: Instant, quiet: Duration, navigation_held: bool) -> Option<&K> {
        let (key, since) = self.current.as_ref()?;
        (!navigation_held && now.saturating_duration_since(*since) >= quiet).then_some(key)
    }

    /// Time left before the displayed image settles; `None` without an image or once settled.
    pub fn remaining(&self, now: Instant, quiet: Duration) -> Option<Duration> {
        let (_, since) = self.current.as_ref()?;
        quiet
            .checked_sub(now.saturating_duration_since(*since))
            .filter(|left| !left.is_zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luma_uses_rec709_weights_and_spans_the_full_range() {
        assert_eq!(luma(0, 0, 0), 0);
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(255, 0, 0), 54);
        assert_eq!(luma(0, 255, 0), 182);
        assert_eq!(luma(0, 0, 255), 19);
    }

    #[test]
    fn histogram_counts_every_pixel_and_reports_clipping() {
        let mut pixels = Vec::new();
        for (value, count) in [(0u8, 3), (128, 5), (255, 2)] {
            for _ in 0..count {
                pixels.extend([value, value, value, 255]);
            }
        }
        let histogram = LumaHistogram::from_rgba(&pixels).unwrap();
        assert_eq!(histogram.total(), 10);
        assert_eq!(histogram.bins()[0], 3);
        assert_eq!(histogram.bins()[128], 5);
        assert_eq!(histogram.bins()[255], 2);
        assert_eq!(
            histogram.bins().iter().map(|&n| u64::from(n)).sum::<u64>(),
            10
        );
        let heights = histogram.heights();
        assert_eq!(heights[128], 1.0);
        assert!((heights[0] - 0.6).abs() < 1e-6);
        assert_eq!(heights[1], 0.0);
        let (shadows, highlights) = histogram.clipped();
        assert!((shadows - 0.3).abs() < 1e-6);
        assert!((highlights - 0.2).abs() < 1e-6);
    }

    #[test]
    fn histogram_ignores_alpha_and_refuses_partial_pixels() {
        let histogram = LumaHistogram::from_rgba(&[10, 10, 10, 0, 10, 10, 10, 255]).unwrap();
        assert_eq!(histogram.bins()[10], 2);
        assert_eq!(LumaHistogram::from_rgba(&[]), None);
        assert_eq!(LumaHistogram::from_rgba(&[1, 2, 3]), None);
    }

    /// Ignored probe: what one histogram pass costs on the largest image a viewer decode
    /// produces, which decides whether it needs its own lane (design Section 2.1, "analysis").
    #[test]
    #[ignore = "measurement probe"]
    fn probe_histogram_pass_cost() {
        for (width, height) in [
            (120usize, 120usize),
            (1616, 1080),
            (2048, 1365),
            (2048, 2048),
        ] {
            let mut pixels = Vec::with_capacity(width * height * 4);
            for index in 0..(width * height) {
                let value = (index % 251) as u8;
                pixels.extend([value, value.wrapping_add(7), value.wrapping_add(19), 255]);
            }
            let mut samples = Vec::new();
            for _ in 0..5 {
                let start = Instant::now();
                let histogram = LumaHistogram::from_rgba(&pixels).expect("whole pixels");
                samples.push(start.elapsed());
                assert_eq!(histogram.total(), (width * height) as u64);
            }
            samples.sort();
            println!(
                "{width}x{height} ({} pixels): median {:?}, slowest {:?}",
                width * height,
                samples[samples.len() / 2],
                samples[samples.len() - 1],
            );
        }
    }

    #[test]
    fn schedule_settles_after_quiet_interval_and_restarts_on_a_new_image() {
        let start = Instant::now();
        let quiet = Duration::from_millis(150);
        let mut schedule = AnalysisSchedule::default();
        assert_eq!(schedule.settled(start, quiet, false), None);
        schedule.observe(Some(1u64), start);
        assert_eq!(schedule.settled(start, quiet, false), None);
        assert_eq!(
            schedule.remaining(start, quiet),
            Some(Duration::from_millis(150))
        );
        let later = start + Duration::from_millis(100);
        schedule.observe(Some(1), later);
        assert_eq!(
            schedule.remaining(later, quiet),
            Some(Duration::from_millis(50))
        );
        let settled = start + quiet;
        assert_eq!(schedule.settled(settled, quiet, false), Some(&1));
        assert_eq!(schedule.remaining(settled, quiet), None);
        // A held navigation key suspends analysis even for a settled image.
        assert_eq!(schedule.settled(settled, quiet, true), None);
        // Moving to another image restarts the interval; the old image is never reported.
        schedule.observe(Some(2), settled);
        assert_eq!(schedule.settled(settled, quiet, false), None);
        assert_eq!(schedule.settled(settled + quiet, quiet, false), Some(&2));
        schedule.observe(None, settled + quiet);
        assert_eq!(schedule.settled(settled + quiet * 4, quiet, false), None);
    }
}
