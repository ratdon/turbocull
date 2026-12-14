//! Per-device read throttling between the foreground and background lanes.

use super::*;

/// Which lane a read belongs to on one device (design Section 2.1: background work throttles
/// its reads while a visible preview read is in flight on the same device).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadClass {
    /// The displayed photo, its changed-key review candidate and its inspection image: the
    /// reads the user is waiting for.
    Foreground,
    /// Neighbours, grid thumbnails, whole-folder warming, conversion, transfers and sync.
    Background,
}

/// What a device's read throttle has done, so the claim that background reads wait can be
/// measured rather than asserted (design Section 2.1, plan Phase 3 item 8). Counters only:
/// nothing here changes what a read does.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReadStats {
    /// Foreground reads that took the device.
    pub foreground_reads: u64,
    /// Background turns that waited for an in-flight foreground read.
    pub waits: u64,
    /// Total time background turns spent waiting for the device.
    pub waited: Duration,
    /// The longest single wait.
    pub longest_wait: Duration,
    /// Background turns that hit [`MAX_READ_YIELD`] with a foreground read still in flight,
    /// which is the bound keeping background work advancing rather than stopping.
    pub timed_out: u64,
    /// Bytes background turns took on the device.
    pub background_bytes: u64,
}

impl ReadStats {
    /// True when no background read ever waited, so the throttle changed nothing here.
    pub fn idle(&self) -> bool {
        self.waits == 0
    }

    /// One line naming what the throttle did, for the profiling report.
    pub fn describe(&self) -> String {
        format!(
            "{} foreground read(s) took the device; background turns waited {} time(s) for {} in total (longest {}, {} at the {} bound) and took {} MiB",
            self.foreground_reads,
            self.waits,
            ms(self.waited),
            ms(self.longest_wait),
            self.timed_out,
            ms(MAX_READ_YIELD),
            self.background_bytes / (1024 * 1024),
        )
    }
}

pub(super) fn ms(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.0)
}

/// One device's foreground reads, shared by every read stream opened against it. A folder
/// session holds one, so the lanes, the jobs and any other session on the same folder lock
/// throttle against the same reads; nothing here is persistent or global.
#[derive(Clone, Default)]
pub struct ReadThrottle(Arc<ReadGate>);

#[derive(Default)]
pub(super) struct ReadGate {
    /// Foreground reads actually reading from the device right now, and what the throttle has
    /// done so far. Queued foreground work is not counted: the lanes already give way to a
    /// queued visible request.
    state: Mutex<ReadState>,
    finished: Condvar,
}

#[derive(Default)]
pub(super) struct ReadState {
    reading: usize,
    stats: ReadStats,
}

impl fmt::Debug for ReadThrottle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ReadThrottle")
    }
}

impl ReadThrottle {
    /// Marks a foreground read as in flight until the returned guard is dropped. A background
    /// read waits for it, so the displayed photo's read is never queued behind a thumbnail's.
    pub fn foreground_read(&self) -> ForegroundRead {
        let mut state = self.lock();
        state.reading += 1;
        state.stats.foreground_reads += 1;
        drop(state);
        ForegroundRead {
            throttle: self.clone(),
        }
    }

    /// Starts a background read's turn on this device.
    pub fn background_read(&self) -> BackgroundRead {
        BackgroundRead {
            throttle: self.clone(),
            grace: 0,
            #[cfg(test)]
            waiting: None,
        }
    }

    /// Foreground reads in flight, for tests and the settings readout.
    pub fn reading(&self) -> usize {
        self.lock().reading
    }

    /// How many foreground reads took the device and what background reads waited for them.
    pub fn stats(&self) -> ReadStats {
        self.lock().stats
    }

    /// Starts the counters again, so a measurement window can be read on its own.
    pub fn reset_stats(&self) {
        self.lock().stats = ReadStats::default();
    }

    /// How long background work should wait before reading again: while a foreground read is
    /// in flight, one poll interval; otherwise nothing.
    pub fn hold(&self) -> Option<Duration> {
        (self.reading() > 0).then_some(FOREGROUND_POLL)
    }

    fn lock(&self) -> MutexGuard<'_, ReadState> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A foreground read in flight; dropping it hands the device back.
pub struct ForegroundRead {
    throttle: ReadThrottle,
}

impl Drop for ForegroundRead {
    fn drop(&mut self) {
        let mut state = self.throttle.lock();
        state.reading = state.reading.saturating_sub(1);
        drop(state);
        self.throttle.0.finished.notify_all();
    }
}

/// A background read's turn on a device: it checks for an in-flight foreground read, then may
/// read [`BACKGROUND_READ_GRACE_BYTES`] before checking again.
pub struct BackgroundRead {
    throttle: ReadThrottle,
    grace: usize,
    #[cfg(test)]
    pub(super) waiting: Option<std::sync::mpsc::SyncSender<()>>,
}

impl BackgroundRead {
    /// Waits for an in-flight foreground read when this turn has spent its grace, then spends
    /// `bytes` of the next one; returns the time waited. Bounded by [`MAX_READ_YIELD`], so a
    /// continuous foreground read slows background work rather than stopping it (design
    /// Section 2.1).
    pub fn wait_before_read(&mut self, bytes: usize, cancellation: &CancellationToken) -> Duration {
        if self.grace > 0 {
            self.grace = self.grace.saturating_sub(bytes);
            self.throttle.lock().stats.background_bytes += bytes as u64;
            return Duration::ZERO;
        }
        let start = Instant::now();
        let gate = Arc::clone(&self.throttle.0);
        let mut state = gate.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut waited_for_reads = 0;
        let mut timed_out = false;
        while state.reading > 0 && !cancellation.is_cancelled() {
            let waited = start.elapsed();
            if waited >= MAX_READ_YIELD {
                timed_out = true;
                break;
            }
            waited_for_reads += 1;
            #[cfg(test)]
            if let Some(waiting) = self.waiting.take() {
                waiting.send(()).unwrap();
            }
            state = gate
                .finished
                .wait_timeout(state, (MAX_READ_YIELD - waited).min(FOREGROUND_POLL))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let waited = start.elapsed();
        if waited_for_reads > 0 {
            state.stats.waits += 1;
            state.stats.waited += waited;
            state.stats.longest_wait = state.stats.longest_wait.max(waited);
        }
        if timed_out {
            state.stats.timed_out += 1;
        }
        state.stats.background_bytes += bytes as u64;
        drop(state);
        self.grace = BACKGROUND_READ_GRACE_BYTES.saturating_sub(bytes);
        waited
    }
}
