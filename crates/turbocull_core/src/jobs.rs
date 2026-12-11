use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub mod worker_pool;

mod navigation;
mod plan;
mod reads;
mod slots;

pub use navigation::*;
pub use plan::*;
pub use reads::*;
pub use slots::*;

/// How often a waiting background read or conversion rechecks the foreground.
pub const FOREGROUND_POLL: Duration = Duration::from_millis(25);
/// Longest single conversion pause, so a conversion still advances one photo at a time if the
/// viewer stays busy (design Section 2.1: yield, never starve forever).
pub const MAX_NAVIGATION_YIELD: Duration = Duration::from_secs(2);
/// Longest a background read waits for an in-flight foreground read on the same device. The
/// wait is per turn, not per read, so a large embedded image still completes, and a busy device
/// slows background work but never stops it (design Section 2.1).
pub const MAX_READ_YIELD: Duration = Duration::from_secs(2);
/// Bytes a background read may take after it has waited once, before it checks the device
/// again: 512 KiB, which is 64 of the core reader's 8 KiB chunks but only one read of a
/// buffered copy. A foreground read that starts inside the turn still wins the next one, and
/// background work never pays a wait per read.
pub const BACKGROUND_READ_GRACE_BYTES: usize = 512 * 1024;

/// Cancels a job, and lets a job that supports it pause at its next safe boundary. A paused
/// job waits on a condition variable (no polling) until resumed or cancelled.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<TokenState>);

#[derive(Debug, Default)]
struct TokenState {
    cancelled: AtomicBool,
    paused: Mutex<bool>,
    changed: Condvar,
    navigation: Option<NavigationGate>,
    reads: Option<ReadThrottle>,
}

impl CancellationToken {
    /// A token for a job that reads the device behind `reads`. The job runs in parallel with
    /// the preview lanes; only its reads wait while the displayed photo is being read from
    /// the same device (design Section 2.1, owner decision 2026-10-26 (c)).
    pub fn with_reads(reads: ReadThrottle) -> Self {
        Self(Arc::new(TokenState {
            reads: Some(reads),
            ..TokenState::default()
        }))
    }

    /// A conversion token: like [`Self::with_reads`] (when `reads` is set), and the job also
    /// pauses before each photo while the gate's viewer decodes the displayed photo or its
    /// neighbours ([`Self::yield_to_navigation`]).
    pub fn with_navigation(gate: NavigationGate, reads: Option<ReadThrottle>) -> Self {
        Self(Arc::new(TokenState {
            navigation: Some(gate),
            reads,
            ..TokenState::default()
        }))
    }

    /// This token's device reads, or `None` for a token with no device behind it.
    pub fn reads(&self) -> Option<ReadThrottle> {
        self.0.reads.clone()
    }

    /// Waits before the next photo of a conversion while the viewer decodes for navigation or
    /// rapid navigation paused the background, for at most [`MAX_NAVIGATION_YIELD`]. Returns
    /// at once without a navigation gate or when cancelled. Returns the time waited.
    pub fn yield_to_navigation(&self) -> Duration {
        self.yield_to_navigation_within(MAX_NAVIGATION_YIELD)
    }

    pub fn yield_to_navigation_within(&self, max: Duration) -> Duration {
        let start = Instant::now();
        let Some(gate) = &self.0.navigation else {
            return Duration::ZERO;
        };
        loop {
            let now = Instant::now();
            let waited = now.saturating_duration_since(start);
            if self.is_cancelled() || waited >= max {
                break;
            }
            let Some(hold) = gate.hold(now) else { break };
            let paused = self.lock_paused();
            if self.is_cancelled() {
                break;
            }
            drop(
                self.0
                    .changed
                    .wait_timeout(paused, hold.min(max - waited))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
        start.elapsed()
    }

    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        let _paused = self.lock_paused();
        self.0.changed.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    pub fn pause(&self) {
        *self.lock_paused() = true;
    }

    pub fn resume(&self) {
        *self.lock_paused() = false;
        self.0.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self.lock_paused()
    }

    /// Blocks while paused; returns at once when not paused or cancelled.
    pub fn wait_while_paused(&self) {
        let mut paused = self.lock_paused();
        while *paused && !self.is_cancelled() {
            paused = self
                .0
                .changed
                .wait(paused)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn lock_paused(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.paused.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Generation(Arc<AtomicU64>);

impl Generation {
    pub fn current(&self) -> GenerationToken {
        GenerationToken {
            source: Arc::clone(&self.0),
            expected: self.0.load(Ordering::Acquire),
        }
    }

    pub fn advance(&self) -> GenerationToken {
        let expected = self.0.fetch_add(1, Ordering::AcqRel) + 1;
        GenerationToken {
            source: Arc::clone(&self.0),
            expected,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GenerationToken {
    source: Arc<AtomicU64>,
    expected: u64,
}

impl GenerationToken {
    pub fn is_current(&self) -> bool {
        self.source.load(Ordering::Acquire) == self.expected
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobPriority {
    Decision,
    Visible,
    Nearby,
    Thumbnail,
    Analysis,
    Export,
}

impl JobPriority {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum QueueError {
    Full,
    Closed,
}

pub struct BoundedQueue<T> {
    pending: [VecDeque<T>; 6],
    capacity: NonZeroUsize,
    length: usize,
}

impl<T> BoundedQueue<T> {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            pending: std::array::from_fn(|_| VecDeque::new()),
            capacity,
            length: 0,
        }
    }

    pub fn push(&mut self, priority: JobPriority, job: T) -> Result<Option<T>, (QueueError, T)> {
        let mut displaced = None;
        if self.length == self.capacity.get() {
            for lower_priority in ((priority.index() + 1)..self.pending.len()).rev() {
                if let Some(pending) = self.pending[lower_priority].pop_back() {
                    displaced = Some(pending);
                    self.length -= 1;
                    break;
                }
            }
            if displaced.is_none() {
                return Err((QueueError::Full, job));
            }
        }
        self.pending[priority.index()].push_back(job);
        self.length += 1;
        Ok(displaced)
    }

    pub fn pop(&mut self) -> Option<T> {
        for queue in &mut self.pending {
            if let Some(job) = queue.pop_front() {
                self.length -= 1;
                return Some(job);
            }
        }
        None
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

pub struct Job<T> {
    pub priority: JobPriority,
    pub cancellation: CancellationToken,
    pub generation: Option<GenerationToken>,
    work: Box<dyn FnOnce(&CancellationToken) -> T + Send + 'static>,
}

impl<T> Job<T> {
    pub fn new(
        priority: JobPriority,
        cancellation: CancellationToken,
        generation: Option<GenerationToken>,
        work: impl FnOnce(&CancellationToken) -> T + Send + 'static,
    ) -> Self {
        Self {
            priority,
            cancellation,
            generation,
            work: Box::new(work),
        }
    }

    pub fn run(self) -> JobOutcome<T> {
        if self.cancellation.is_cancelled() {
            return JobOutcome::Cancelled;
        }
        if self
            .generation
            .as_ref()
            .is_some_and(|generation| !generation.is_current())
        {
            return JobOutcome::Stale;
        }
        let result = (self.work)(&self.cancellation);
        if self.cancellation.is_cancelled() {
            return JobOutcome::Cancelled;
        }
        if self
            .generation
            .as_ref()
            .is_some_and(|generation| !generation.is_current())
        {
            return JobOutcome::Stale;
        }
        JobOutcome::Completed(result)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum JobOutcome<T> {
    Completed(T),
    Cancelled,
    Stale,
    Displaced,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobProgress {
    pub completed: u64,
    pub total: Option<u64>,
    pub stage: &'static str,
}

#[derive(Default)]
pub struct ProgressSlot(Mutex<Option<JobProgress>>);

impl ProgressSlot {
    pub fn report(&self, progress: JobProgress) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(progress);
    }

    pub fn take(&self) -> Option<JobProgress> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }
}

#[cfg(test)]
mod tests;
