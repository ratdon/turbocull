//! A counting limit that several jobs share (design EXP-50): every conversion takes one slot
//! per photo, so a second job does not double the load.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::FOREGROUND_POLL;

#[derive(Debug)]
struct SlotState {
    capacity: usize,
    in_use: usize,
}

/// At most `capacity` holders at once, whichever job they belong to.
#[derive(Debug)]
pub struct SlotPool {
    state: Mutex<SlotState>,
    changed: Condvar,
}

/// One held slot; dropping it lets a waiting worker in.
#[derive(Debug)]
pub struct Slot<'a>(&'a SlotPool);

impl SlotPool {
    /// A pool of `capacity` slots (at least one).
    pub const fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(SlotState {
                capacity: if capacity == 0 { 1 } else { capacity },
                in_use: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies the latest worker setting (at least one). Held slots above a lower capacity
    /// finish their photo; no new slot is given out until the count is below it.
    pub fn set_capacity(&self, capacity: usize) {
        self.lock().capacity = capacity.max(1);
        self.changed.notify_all();
    }

    pub fn capacity(&self) -> usize {
        self.lock().capacity
    }

    /// Slots held now.
    pub fn in_use(&self) -> usize {
        self.lock().in_use
    }

    /// Waits for a free slot. `None` once `cancelled` reports true while waiting.
    pub fn acquire(&self, cancelled: &dyn Fn() -> bool) -> Option<Slot<'_>> {
        let mut state = self.lock();
        while state.in_use >= state.capacity {
            if cancelled() {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, FOREGROUND_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.in_use += 1;
        Some(Slot(self))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.in_use = state.in_use.saturating_sub(1);
        drop(state);
        self.0.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn holders_of_several_jobs_never_exceed_the_capacity() {
        let pool = Arc::new(SlotPool::new(2));
        let held = [
            pool.acquire(&|| true).unwrap(),
            pool.acquire(&|| true).unwrap(),
        ];
        assert!(pool.acquire(&|| true).is_none());
        drop(held);
        let (running, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (pool, running, peak) = (pool.clone(), running.clone(), peak.clone());
                thread::spawn(move || {
                    for _ in 0..5 {
                        let _slot = pool.acquire(&|| false).unwrap();
                        let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        thread::yield_now();
                        running.fetch_sub(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(pool.in_use(), 0);
    }

    #[test]
    fn a_waiting_worker_stops_on_cancel_and_a_raised_capacity_lets_it_in() {
        let pool = SlotPool::new(0);
        assert_eq!(pool.capacity(), 1);
        let held = pool.acquire(&|| false).unwrap();
        assert!(pool.acquire(&|| true).is_none(), "cancelled while full");
        assert_eq!(pool.in_use(), 1);

        let (waiting, started) = std::sync::mpsc::sync_channel(1);
        thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                pool.acquire(&|| {
                    let _ = waiting.try_send(());
                    false
                })
                .is_some()
            });
            let ready = started.recv_timeout(Duration::from_secs(5));
            pool.set_capacity(2);
            ready.unwrap();
            assert!(
                waiter.join().unwrap(),
                "the raised capacity admits the waiter"
            );
        });
        assert_eq!(
            pool.in_use(),
            1,
            "the second slot was dropped with the waiter"
        );

        pool.set_capacity(1);
        drop(held);
        assert!(pool.acquire(&|| false).is_some());
    }
}
