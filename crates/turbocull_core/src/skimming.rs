//! Paced skimming (design Section 13.2): after a start delay, each held-key step
//! waits for the selected photo to draw and the skim interval to elapse.

use std::time::{Duration, Instant};

use crate::settings::navigation::{MIN_SKIM_INTERVAL_MS, NavigationSettings};

/// Smallest change made by Skim faster / Skim slower.
pub const MIN_SKIM_STEP_MS: u32 = 25;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SkimPace {
    pub start_delay: Duration,
    pub interval: Duration,
}

impl SkimPace {
    /// The saved pace, with `interval_ms` replacing the saved interval (session changes).
    pub fn from_settings(settings: &NavigationSettings, interval_ms: u32) -> Self {
        Self {
            start_delay: Duration::from_millis(settings.skim_start_delay_ms.into()),
            interval: Duration::from_millis(interval_ms.max(MIN_SKIM_INTERVAL_MS).into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkimPoll {
    /// Move one photo now (`true` = forward).
    Step(bool),
    /// Nothing to do yet; check again after this long, or when the photo is presented.
    Wait(Option<Duration>),
}

#[derive(Clone, Copy, Debug)]
struct Held {
    forward: bool,
    pressed_at: Instant,
    stepped_at: Instant,
    steps: u32,
}

/// State of the previous/next key between frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct Skimmer {
    held: Option<Held>,
}

impl Skimmer {
    /// A new (not auto-repeated) press: the caller moves one photo if ready.
    pub fn press(&mut self, forward: bool, now: Instant) {
        self.held = Some(Held {
            forward,
            pressed_at: now,
            stepped_at: now,
            steps: 0,
        });
    }

    /// The key was released; returns whether it had been skimming.
    pub fn release(&mut self, now: Instant, pace: &SkimPace) -> bool {
        let skimming = self.is_skimming(now, pace);
        self.held = None;
        skimming
    }

    pub fn held_direction(&self) -> Option<bool> {
        self.held.map(|held| held.forward)
    }

    /// True while a key is held past the start delay: no inspection decoding then.
    pub fn is_skimming(&self, now: Instant, pace: &SkimPace) -> bool {
        self.held.is_some_and(|held| {
            held.steps > 0 || now.saturating_duration_since(held.pressed_at) >= pace.start_delay
        })
    }

    /// While a key is held: whether the next skim step is due. `presented_at` is when the
    /// selected photo was drawn (`None` while it loads).
    pub fn poll(
        &mut self,
        now: Instant,
        presented_at: Option<Instant>,
        pace: &SkimPace,
    ) -> SkimPoll {
        let Some(held) = &mut self.held else {
            return SkimPoll::Wait(None);
        };
        let Some(ready) = presented_at.filter(|&at| at >= held.stepped_at) else {
            return SkimPoll::Wait(None);
        };
        let due = (ready + pace.interval).max(held.pressed_at + pace.start_delay);
        if now >= due {
            held.stepped_at = now;
            held.steps = held.steps.saturating_add(1);
            SkimPoll::Step(held.forward)
        } else {
            SkimPoll::Wait(Some(due - now))
        }
    }
}

/// Interval after one Skim faster (`faster`) or Skim slower step: 20 % of the current
/// interval, at least [`MIN_SKIM_STEP_MS`], never below the minimum interval.
pub fn adjust_interval(interval_ms: u32, faster: bool) -> u32 {
    let step = (interval_ms / 5).max(MIN_SKIM_STEP_MS);
    if faster {
        interval_ms.saturating_sub(step).max(MIN_SKIM_INTERVAL_MS)
    } else {
        interval_ms.saturating_add(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pace() -> SkimPace {
        SkimPace {
            start_delay: Duration::from_millis(400),
            interval: Duration::from_millis(200),
        }
    }

    #[test]
    fn a_slow_tap_is_one_step_and_holding_skims_at_the_interval() {
        let pace = pace();
        let start = Instant::now();
        let ms = |value| start + Duration::from_millis(value);
        let mut skim = Skimmer::default();
        assert_eq!(skim.poll(start, None, &pace), SkimPoll::Wait(None));
        skim.press(true, start);
        assert_eq!(skim.held_direction(), Some(true));
        // Held for 390 ms, then released: the press was the only step.
        assert_eq!(
            skim.poll(ms(390), Some(start), &pace),
            SkimPoll::Wait(Some(Duration::from_millis(10)))
        );
        assert!(!skim.is_skimming(ms(390), &pace));
        assert!(!skim.release(ms(390), &pace));
        assert_eq!(skim.poll(ms(500), None, &pace), SkimPoll::Wait(None));

        // Held on: steps at 400, 600, 800 ms regardless of how often it is polled.
        skim.press(false, start);
        let mut steps = Vec::new();
        for now in (0..=850).step_by(10) {
            let drawn = steps.last().copied().unwrap_or(0);
            if skim.poll(ms(now), Some(ms(drawn)), &pace) == SkimPoll::Step(false) {
                steps.push(now);
            }
        }
        assert_eq!(steps, [400, 600, 800]);
        assert!(skim.is_skimming(ms(850), &pace));
        assert!(skim.release(ms(850), &pace));
        assert!(!skim.is_skimming(ms(850), &pace));
    }

    #[test]
    fn showing_every_photo_waits_for_each_presentation() {
        let pace = pace();
        let start = Instant::now();
        let ms = |value| start + Duration::from_millis(value);
        let mut skim = Skimmer::default();
        skim.press(true, start);
        // The tapped photo is still loading at the start delay: no step.
        assert_eq!(skim.poll(ms(500), None, &pace), SkimPoll::Wait(None));
        // An image presented before the press does not count.
        assert_eq!(
            skim.poll(ms(500), Some(start - Duration::from_millis(1)), &pace),
            SkimPoll::Wait(None)
        );
        // Even the first held step waits a full interval after a slow draw.
        assert_eq!(
            skim.poll(ms(700), Some(ms(700)), &pace),
            SkimPoll::Wait(Some(Duration::from_millis(200)))
        );
        assert_eq!(
            skim.poll(ms(900), Some(ms(700)), &pace),
            SkimPoll::Step(true)
        );
        // The next photo takes 300 ms to load; the interval counts from its presentation.
        assert_eq!(skim.poll(ms(950), None, &pace), SkimPoll::Wait(None));
        assert_eq!(
            skim.poll(ms(1_000), Some(ms(1_000)), &pace),
            SkimPoll::Wait(Some(Duration::from_millis(200)))
        );
        assert_eq!(
            skim.poll(ms(1_200), Some(ms(1_000)), &pace),
            SkimPoll::Step(true)
        );
        // A cached photo presented at the step itself keeps the plain interval.
        assert_eq!(
            skim.poll(ms(1_399), Some(ms(1_200)), &pace),
            SkimPoll::Wait(Some(Duration::from_millis(1)))
        );
        assert_eq!(
            skim.poll(ms(1_400), Some(ms(1_200)), &pace),
            SkimPoll::Step(true)
        );
    }

    #[test]
    fn long_intervals_and_session_steps_stay_valid() {
        let settings = NavigationSettings {
            skim_interval_ms: u32::MAX,
            ..NavigationSettings::default()
        };
        let long = SkimPace::from_settings(&settings, settings.skim_interval_ms);
        assert_eq!(long.interval, Duration::from_millis(u32::MAX.into()));
        let start = Instant::now();
        let mut skim = Skimmer::default();
        skim.press(true, start);
        assert_eq!(
            skim.poll(start + long.interval, Some(start), &long),
            SkimPoll::Step(true)
        );
        assert!(matches!(
            skim.poll(
                start + long.interval + Duration::from_secs(3_600),
                Some(start + long.interval),
                &long
            ),
            SkimPoll::Wait(Some(_))
        ));
        assert_eq!(
            SkimPace::from_settings(&settings, 10).interval.as_millis(),
            50
        );

        assert_eq!(adjust_interval(200, true), 160);
        assert_eq!(adjust_interval(200, false), 240);
        assert_eq!(adjust_interval(100, true), 75);
        assert_eq!(adjust_interval(60, true), 50);
        assert_eq!(adjust_interval(50, true), 50);
        assert_eq!(adjust_interval(50, false), 75);
        assert_eq!(adjust_interval(10_000, true), 8_000);
        assert_eq!(adjust_interval(u32::MAX, false), u32::MAX);
    }
}
