//! Memory bounds for reading and decoding one photo (design PRV-122..PRV-125). Where the
//! platform reports free memory, no fixed file-size or megapixel bound refuses a photo: only
//! the format's 65,535 px edge and a real allocation failure do. A decode that needs more than
//! its share of the spare memory still runs, but alone. Unknown memory does not add bounds.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::inspection::DEFAULT_INSPECTION_BYTES;
use crate::preview_window::DEFAULT_PREVIEW_WINDOW_BYTES;
use crate::thumbnails::MEMORY_HEADROOM_BYTES;

/// How often a waiting decode checks its cancellation.
const WAIT_STEP: Duration = Duration::from_millis(50);

/// Size bounds for one photo read and decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecodeLimits {
    /// Largest plain JPEG, rotation source or RAW-embedded JPEG read whole.
    pub jpeg_bytes: u64,
    /// Largest JPEG frame, in pixels.
    pub jpeg_pixels: u64,
    /// Largest HEIF file read whole.
    pub heif_bytes: u64,
    /// Largest HEIF image, in pixels, checked before the decoder allocates.
    pub heif_pixels: u64,
    /// Largest decoded RGBA image (viewer, grid, conversion).
    pub decoded_bytes: u64,
}

impl DecodeLimits {
    /// Fixed bounds for callers that explicitly choose them.
    pub const FIXED: Self = Self {
        jpeg_bytes: 32 * 1024 * 1024,
        jpeg_pixels: 200_000_000,
        heif_bytes: 256 * 1024 * 1024,
        // Covers current 100 MP medium-format cameras; 8-bit RGB is then at most 360 MB.
        heif_pixels: 120_000_000,
        decoded_bytes: 32 * 1024 * 1024,
    };
    /// No fixed bound: the format's edge limit and the allocator decide.
    pub const MEMORY: Self = Self {
        jpeg_bytes: u64::MAX,
        jpeg_pixels: u64::MAX,
        heif_bytes: u64::MAX,
        heif_pixels: u64::MAX,
        decoded_bytes: u64::MAX,
    };

    /// Photo-size bounds do not depend on whether available memory can be probed.
    pub fn for_probe(_available: Option<u64>) -> Self {
        Self::MEMORY
    }
}

/// Bytes held back from reported free memory before thumbnails or a decode may use it: the
/// fixed headroom, the scaled-preview window (`None`: its default) and the inspection image
/// (design Section 5.2 "Budget"). One rule for both users.
pub fn reserved_memory(preview_cache_bytes: Option<u64>) -> u64 {
    MEMORY_HEADROOM_BYTES
        .saturating_add(preview_cache_bytes.unwrap_or(DEFAULT_PREVIEW_WINDOW_BYTES))
        .saturating_add(DEFAULT_INSPECTION_BYTES)
}

/// One decode worker's share of the spare memory: what `available` leaves after `reserved`,
/// split by the `workers` that can decode at once.
pub fn decode_share(available: u64, reserved: u64, workers: usize) -> u64 {
    available.saturating_sub(reserved) / workers.max(1) as u64
}

#[derive(Debug, Default)]
struct GateState {
    workers: usize,
    shared: usize,
    exclusive: bool,
    exclusive_waiting: usize,
}

/// Admits decodes: any number within their share at once, or one over its share alone. An
/// exclusive request waits for running decodes to end and holds new ones back meanwhile.
#[derive(Debug, Default)]
pub struct DecodeGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

/// A registered decode worker; dropping it unregisters.
#[derive(Debug)]
pub struct WorkerSlot<'a>(&'a DecodeGate);

/// A running decode; dropping it lets waiting decodes in.
#[derive(Debug)]
pub struct Admission<'a> {
    gate: &'a DecodeGate,
    exclusive: bool,
}

impl Admission<'_> {
    /// True when the decode runs alone.
    pub fn is_exclusive(&self) -> bool {
        self.exclusive
    }
}

impl DecodeGate {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                workers: 0,
                shared: 0,
                exclusive: false,
                exclusive_waiting: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one thread that can decode until the slot is dropped.
    pub fn register_worker(&self) -> WorkerSlot<'_> {
        self.lock().workers += 1;
        WorkerSlot(self)
    }

    /// Registered decode workers.
    pub fn workers(&self) -> usize {
        self.lock().workers
    }

    /// Waits until a decode of `needed` bytes may start. `available` is the reported free
    /// memory (`None`: unknown, so every decode is within its share). Returns `None` when
    /// `cancelled` reports true before admission.
    pub fn admit(
        &self,
        needed: u64,
        available: Option<u64>,
        reserved: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Admission<'_>> {
        let mut state = self.lock();
        let exclusive = available
            .is_some_and(|available| needed > decode_share(available, reserved, state.workers));
        if exclusive {
            state.exclusive_waiting += 1;
        }
        loop {
            if cancelled() {
                if exclusive {
                    state.exclusive_waiting -= 1;
                    self.changed.notify_all();
                }
                return None;
            }
            let free = if exclusive {
                !state.exclusive && state.shared == 0
            } else {
                !state.exclusive && state.exclusive_waiting == 0
            };
            if free {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, WAIT_STEP)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if exclusive {
            state.exclusive_waiting -= 1;
            state.exclusive = true;
        } else {
            state.shared += 1;
        }
        Some(Admission {
            gate: self,
            exclusive,
        })
    }
}

impl Drop for WorkerSlot<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.workers = state.workers.saturating_sub(1);
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        if self.exclusive {
            state.exclusive = false;
        } else {
            state.shared = state.shared.saturating_sub(1);
        }
        drop(state);
        self.gate.changed.notify_all();
    }
}

#[cfg(test)]
mod tests;
