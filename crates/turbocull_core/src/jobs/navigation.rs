//! The viewer's navigation work that a JPEG conversion pauses for (design Section 2.1, owner
//! decision 2026-10-26 (c)). Copy, move, rename and XMP jobs do not use it.

use super::*;

/// What the viewer is doing for navigation right now.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NavigationState {
    /// The displayed photo, its review candidate, its inspection image or a neighbour in the
    /// sliding window is queued or decoding. Grid thumbnails and warming do not count.
    pub decoding: bool,
    /// Background work waits until then (rapid navigation, design Section 5.4).
    pub paused_until: Option<Instant>,
}

/// A source of navigation work, such as one folder's preview lanes.
pub trait NavigationDemand: Send + Sync {
    fn navigation_state(&self) -> NavigationState;
}

/// Shared by the window's preview lanes and its conversion jobs: a conversion asks it before
/// each photo whether to wait. Sources are held weakly, so a stopped preview worker drops out.
#[derive(Clone, Default)]
pub struct NavigationGate(Arc<Mutex<Vec<Weak<dyn NavigationDemand>>>>);

impl fmt::Debug for NavigationGate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("NavigationGate")
    }
}

impl NavigationGate {
    pub fn register(&self, source: &Arc<dyn NavigationDemand>) {
        let mut sources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        sources.retain(|source| source.strong_count() > 0);
        sources.push(Arc::downgrade(source));
    }

    /// How long a conversion should still wait at `now`; `None` when it may run.
    pub fn hold(&self, now: Instant) -> Option<Duration> {
        let sources: Vec<_> = {
            let mut sources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            sources.retain(|source| source.strong_count() > 0);
            sources.iter().filter_map(Weak::upgrade).collect()
        };
        let mut hold: Option<Duration> = None;
        let mut wait = |duration: Duration| {
            hold = Some(hold.map_or(duration, |current| current.min(duration)));
        };
        for source in sources {
            let state = source.navigation_state();
            if state.decoding {
                wait(FOREGROUND_POLL);
            }
            if let Some(until) = state.paused_until.filter(|until| *until > now) {
                wait(until - now);
            }
        }
        hold
    }
}
