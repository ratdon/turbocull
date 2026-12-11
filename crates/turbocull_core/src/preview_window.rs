//! Headless policy for the scaled-preview sliding window (design Section 5.1): which
//! neighbours to prefetch and in what order, per-slot readiness, and a byte budget.
//! The desktop owns the decoded values (GPU textures); this module never touches pixels.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::time::{Duration, Instant};

/// Provisional retained-preview budget until Phase 3 profiling selects a default:
/// 21 slots of 2048 x 1365 RGBA need about 235 MB.
pub const DEFAULT_PREVIEW_WINDOW_BYTES: u64 = 256 * 1024 * 1024;

/// Quiet interval after rapid navigation before background preview work resumes, and before
/// analysis of a newly shown image (design Sections 2.1 and 5.4). Still provisional.
pub const DEFAULT_NAVIGATION_QUIET_MS: u32 = 150;

/// Navigation faster than this (inputs per second) is rapid (design Section 5.4 "exceeds a
/// configurable rate"). The 2026-10-01 profile showed that pausing neighbour prefetch at
/// the 12/s target left 8-14 of 60 photos unshown; prefetch kept up when not paused.
pub const DEFAULT_RAPID_NAVIGATION_HZ: u16 = 15;

/// Inputs averaged for the navigation rate.
const PACE_SAMPLES: usize = 4;

/// Recent navigation times, for the rapid-navigation signal that pauses background work.
#[derive(Clone, Debug, Default)]
pub struct NavigationPace {
    recent: VecDeque<Instant>,
}

impl NavigationPace {
    pub fn record(&mut self, now: Instant) {
        if self.recent.len() == PACE_SAMPLES {
            self.recent.pop_front();
        }
        self.recent.push_back(now);
    }

    pub fn last(&self) -> Option<Instant> {
        self.recent.back().copied()
    }

    /// Rapid within `quiet` of the last input when the recent inputs averaged faster than
    /// `max_rate_hz` (design Section 5.4: background loading pauses on rate only, so paced
    /// skimming below the rate keeps prefetching). `None` treats any recent input as rapid
    /// (small machines, where background decoding competes with the visible one).
    pub fn is_rapid(&self, now: Instant, max_rate_hz: Option<u16>, quiet: Duration) -> bool {
        let Some(last) = self.last() else {
            return false;
        };
        if now.saturating_duration_since(last) >= quiet {
            return false;
        }
        let Some(rate) = max_rate_hz else {
            return true;
        };
        let (Some(first), intervals) = (self.recent.front(), self.recent.len() - 1) else {
            return false;
        };
        intervals > 0
            && last.saturating_duration_since(*first) * u32::from(rate.max(1))
                < Duration::from_secs(1) * intervals as u32
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    #[default]
    Forward,
    Backward,
}

/// Neighbours kept each side: the `configured` extent, or none while reported `available`
/// memory no longer leaves `reserved` bytes, so the window holds only the current photo
/// (design PRV-126). The thumbnail cache falls to its floor by the same rule.
pub fn neighbour_extent(configured: usize, available: Option<u64>, reserved: u64) -> usize {
    if crate::thumbnails::within_memory_headroom(available, reserved) {
        configured
    } else {
        0
    }
}

/// Neighbour indices of a window of `extent` previous and `extent` next photos around
/// `current`, clipped to `0..len`, excluding `current`, nearest first. The travel
/// direction gets two slots for each one behind it until that side runs out.
pub fn prefetch_order(
    len: usize,
    current: usize,
    extent: usize,
    direction: Direction,
) -> Vec<usize> {
    if current >= len {
        return Vec::new();
    }
    let ahead: Vec<usize> = (1..=extent)
        .map_while(|step| current.checked_add(step))
        .filter(|index| *index < len)
        .collect();
    let behind: Vec<usize> = (1..=extent)
        .map_while(|step| current.checked_sub(step))
        .collect();
    let (lead, trail) = match direction {
        Direction::Forward => (ahead, behind),
        Direction::Backward => (behind, ahead),
    };
    let mut order = Vec::with_capacity(lead.len() + trail.len());
    let (mut lead, mut trail) = (lead.into_iter(), trail.into_iter());
    loop {
        let mut progressed = false;
        for index in lead.by_ref().take(2) {
            order.push(index);
            progressed = true;
        }
        if let Some(index) = trail.next() {
            order.push(index);
            progressed = true;
        }
        if !progressed {
            return order;
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum SlotState<'a, V> {
    Queued,
    Loading,
    Ready(&'a V),
    Failed(&'a str),
    /// Decoded but not retained because nearer slots fill the byte budget.
    OverBudget,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowCounts {
    pub queued: usize,
    pub loading: usize,
    pub ready: usize,
    pub failed: usize,
    pub over_budget: usize,
    pub bytes: u64,
}

enum Stored<V> {
    Queued,
    Loading,
    Ready { value: V, bytes: u64 },
    Failed(String),
    OverBudget,
}

struct Slot<V> {
    rank: usize,
    stored: Stored<V>,
}

/// Slots for the current photo (rank 0) and its neighbours (rank = prefetch position + 1).
/// Results for keys outside the window, or already settled, are rejected as stale.
pub struct PreviewWindow<K, V> {
    budget: u64,
    used: u64,
    slots: HashMap<K, Slot<V>>,
}

impl<K: Clone + Eq + Hash, V> PreviewWindow<K, V> {
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            budget: budget_bytes,
            used: 0,
            slots: HashMap::new(),
        }
    }

    /// Moves the window: evicts every slot not listed, re-ranks the rest, queues new keys,
    /// and returns the neighbours still waiting for a request, in priority order.
    pub fn retain(&mut self, current: &K, neighbours: &[K]) -> Vec<K> {
        let mut ranks: HashMap<&K, usize> = HashMap::with_capacity(neighbours.len() + 1);
        ranks.insert(current, 0);
        for (position, key) in neighbours.iter().enumerate() {
            ranks.entry(key).or_insert(position + 1);
        }
        let mut released = 0;
        self.slots.retain(|key, slot| match ranks.get(key) {
            Some(rank) => {
                slot.rank = *rank;
                true
            }
            None => {
                if let Stored::Ready { bytes, .. } = slot.stored {
                    released += bytes;
                }
                false
            }
        });
        self.used -= released;
        for (key, rank) in ranks {
            self.slots.entry(key.clone()).or_insert(Slot {
                rank,
                stored: Stored::Queued,
            });
        }
        neighbours
            .iter()
            .filter(|key| *key != current)
            .filter(|key| {
                matches!(
                    self.slots.get(*key).map(|slot| &slot.stored),
                    Some(Stored::Queued)
                )
            })
            .cloned()
            .collect()
    }

    pub fn state(&self, key: &K) -> Option<SlotState<'_, V>> {
        self.slots.get(key).map(|slot| match &slot.stored {
            Stored::Queued => SlotState::Queued,
            Stored::Loading => SlotState::Loading,
            Stored::Ready { value, .. } => SlotState::Ready(value),
            Stored::Failed(message) => SlotState::Failed(message),
            Stored::OverBudget => SlotState::OverBudget,
        })
    }

    pub fn ready(&self, key: &K) -> Option<&V> {
        match self.state(key) {
            Some(SlotState::Ready(value)) => Some(value),
            _ => None,
        }
    }

    pub fn mark_loading(&mut self, key: &K) -> bool {
        match self.slots.get_mut(key) {
            Some(slot) if matches!(slot.stored, Stored::Queued) => {
                slot.stored = Stored::Loading;
                true
            }
            _ => false,
        }
    }

    /// Stores a decoded result for a waiting slot. Farther ready slots are evicted to fit
    /// the budget; if nothing farther can make room, this slot becomes `OverBudget`.
    pub fn insert_ready(&mut self, key: &K, value: V, bytes: u64) -> bool {
        let Some(rank) = self.waiting_rank(key) else {
            return false;
        };
        while self.used + bytes > self.budget {
            let farthest = self
                .slots
                .iter()
                .filter(|(_, slot)| slot.rank > rank && matches!(slot.stored, Stored::Ready { .. }))
                .max_by_key(|(_, slot)| slot.rank)
                .map(|(key, _)| key.clone());
            let Some(farthest) = farthest else {
                self.slots.get_mut(key).unwrap().stored = Stored::OverBudget;
                return false;
            };
            let slot = self.slots.get_mut(&farthest).unwrap();
            if let Stored::Ready { bytes, .. } = slot.stored {
                self.used -= bytes;
            }
            slot.stored = Stored::OverBudget;
        }
        self.used += bytes;
        self.slots.get_mut(key).unwrap().stored = Stored::Ready { value, bytes };
        true
    }

    pub fn insert_failed(&mut self, key: &K, message: impl Into<String>) -> bool {
        if self.waiting_rank(key).is_none() {
            return false;
        }
        self.slots.get_mut(key).unwrap().stored = Stored::Failed(message.into());
        true
    }

    fn waiting_rank(&self, key: &K) -> Option<usize> {
        self.slots
            .get(key)
            .filter(|slot| matches!(slot.stored, Stored::Queued | Stored::Loading))
            .map(|slot| slot.rank)
    }

    pub fn counts(&self) -> WindowCounts {
        let mut counts = WindowCounts {
            bytes: self.used,
            ..WindowCounts::default()
        };
        for slot in self.slots.values() {
            match slot.stored {
                Stored::Queued => counts.queued += 1,
                Stored::Loading => counts.loading += 1,
                Stored::Ready { .. } => counts.ready += 1,
                Stored::Failed(_) => counts.failed += 1,
                Stored::OverBudget => counts.over_budget += 1,
            }
        }
        counts
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.used = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_memory_keeps_only_the_current_photo_at_the_reserve_bound() {
        let reserved = 1 << 30;
        assert_eq!(neighbour_extent(5, Some(reserved + 1), reserved), 5);
        assert_eq!(neighbour_extent(5, Some(reserved), reserved), 0);
        assert_eq!(neighbour_extent(5, Some(0), reserved), 0);
        // Unknown free memory never shrinks the window.
        assert_eq!(neighbour_extent(5, None, reserved), 5);
        assert_eq!(
            prefetch_order(10, 4, 0, Direction::Forward),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn navigation_is_rapid_only_above_the_rate() {
        let start = Instant::now();
        let quiet = Duration::from_millis(150);
        let rate = Some(DEFAULT_RAPID_NAVIGATION_HZ);
        let mut pace = NavigationPace::default();
        assert!(!pace.is_rapid(start, rate, quiet));
        // One input is never a rate, except on a small machine.
        pace.record(start);
        assert!(!pace.is_rapid(start, rate, quiet));
        assert!(pace.is_rapid(start, None, quiet));
        assert!(!pace.is_rapid(start + quiet, None, quiet));
        // Twelve inputs per second (a paced skim at 83 ms) stay below the default rate.
        let step = Duration::from_secs(1) / 12;
        let mut now = start;
        for _ in 0..6 {
            now += step;
            pace.record(now);
            assert!(!pace.is_rapid(now, rate, quiet));
        }
        // Thirty per second is rapid, until the quiet interval after the last input.
        let step = Duration::from_secs(1) / 30;
        for _ in 0..PACE_SAMPLES {
            now += step;
            pace.record(now);
        }
        assert!(pace.is_rapid(now, rate, quiet));
        assert!(pace.is_rapid(now + quiet / 2, rate, quiet));
        assert!(!pace.is_rapid(now + quiet, rate, quiet));
        assert_eq!(pace.last(), Some(now));
    }

    #[test]
    fn the_window_is_clipped_nearest_first_and_leans_toward_travel() {
        assert_eq!(
            prefetch_order(0, 0, 10, Direction::Forward),
            Vec::<usize>::new()
        );
        assert_eq!(
            prefetch_order(30, 0, 10, Direction::Forward),
            (1..=10).collect::<Vec<_>>()
        );
        assert_eq!(
            prefetch_order(30, 0, 10, Direction::Backward),
            (1..=10).collect::<Vec<_>>()
        );
        let middle = prefetch_order(30, 15, 10, Direction::Forward);
        assert_eq!(middle.len(), 20);
        assert_eq!(&middle[..6], &[16, 17, 14, 18, 19, 13]);
        assert_eq!(&middle[15..], &[9, 8, 7, 6, 5]);
        assert_eq!(
            &prefetch_order(30, 15, 10, Direction::Backward)[..3],
            &[14, 13, 16]
        );
        assert_eq!(prefetch_order(3, 2, 10, Direction::Forward), vec![1, 0]);
        assert_eq!(prefetch_order(30, 10, 10, Direction::Forward).len(), 20);
        assert!(prefetch_order(30, 5, 0, Direction::Forward).is_empty());
        assert!(prefetch_order(3, 3, 10, Direction::Forward).is_empty());
    }

    #[test]
    fn moving_the_window_evicts_old_slots_and_requeues_only_waiting_neighbours() {
        let mut window: PreviewWindow<u32, &str> = PreviewWindow::new(100);
        assert_eq!(window.retain(&0, &[1, 2, 3]), vec![1, 2, 3]);
        assert!(window.mark_loading(&1));
        assert!(!window.mark_loading(&1));
        assert!(window.insert_ready(&2, "two", 10));
        assert!(window.insert_failed(&3, "corrupt"));
        assert_eq!(window.retain(&0, &[1, 2, 3, 4]), vec![4]);
        assert_eq!(window.state(&1), Some(SlotState::Loading));
        assert_eq!(window.state(&3), Some(SlotState::Failed("corrupt")));

        assert_eq!(window.retain(&4, &[5, 3]), vec![5]);
        assert_eq!(window.state(&2), None);
        assert_eq!(window.counts().bytes, 0);
        assert!(!window.insert_ready(&2, "late", 10), "evicted key is stale");
        assert!(
            !window.insert_ready(&3, "late", 10),
            "settled slot is not replaced"
        );
        assert!(window.insert_ready(&4, "current", 10));
        assert_eq!(window.ready(&4), Some(&"current"));
        let counts = window.counts();
        assert_eq!(
            (counts.queued, counts.ready, counts.failed, counts.bytes),
            (1, 1, 1, 10)
        );
        window.clear();
        assert_eq!(window.counts(), WindowCounts::default());
    }

    #[test]
    fn the_budget_evicts_farther_previews_before_nearer_ones() {
        let mut window: PreviewWindow<u32, u32> = PreviewWindow::new(25);
        window.retain(&0, &[1, 2, 3]);
        assert!(window.insert_ready(&3, 3, 10));
        assert!(window.insert_ready(&2, 2, 10));
        assert!(window.insert_ready(&0, 0, 10));
        assert_eq!(window.state(&3), Some(SlotState::OverBudget));
        assert_eq!(window.counts().bytes, 20);
        assert!(window.insert_ready(&1, 1, 10));
        assert_eq!(window.state(&2), Some(SlotState::OverBudget));
        assert_eq!(window.ready(&0), Some(&0));
        assert_eq!(window.counts().bytes, 20);

        let mut small: PreviewWindow<u32, u32> = PreviewWindow::new(15);
        small.retain(&0, &[1]);
        assert!(small.insert_ready(&0, 0, 10));
        assert!(
            !small.insert_ready(&1, 1, 10),
            "a farther slot never evicts a nearer one"
        );
        assert_eq!(small.state(&1), Some(SlotState::OverBudget));
        assert!(
            !small.insert_ready(&1, 1, 1),
            "over-budget slots stay settled"
        );
        assert_eq!(small.retain(&0, &[1]), Vec::<u32>::new());
    }
}
