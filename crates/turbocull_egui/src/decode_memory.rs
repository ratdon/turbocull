//! The process-wide decode gate and limits (design PRV-122..PRV-125). Memory is one resource
//! for the whole process, so every window, preview lane and conversion worker shares one gate,
//! as they share the one libheif instance.

use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::decode_memory::{
    Admission, DecodeGate, DecodeLimits, WorkerSlot, reserved_memory,
};

use crate::platform::memory;

static GATE: DecodeGate = DecodeGate::new();
/// The reserve from the latest applied settings; `u64::MAX` until a window sets one.
static RESERVED: AtomicU64 = AtomicU64::new(u64::MAX);

/// The limits for a read or decode starting now.
pub fn limits() -> DecodeLimits {
    DecodeLimits::MEMORY
}

/// Records the reserve that the current settings hold back (the thumbnail budget's rule).
pub fn set_reserved(bytes: u64) {
    RESERVED.store(bytes, Ordering::Relaxed);
}

fn reserved() -> u64 {
    match RESERVED.load(Ordering::Relaxed) {
        u64::MAX => reserved_memory(None),
        bytes => bytes,
    }
}

/// Counts the calling thread as a decode worker until the slot is dropped.
pub fn register_worker() -> WorkerSlot<'static> {
    GATE.register_worker()
}

/// Waits until a decode of `needed` bytes may start: within its share at once, over it alone.
/// `None` once `cancelled` reports true before admission.
pub fn admit(needed: u64, cancelled: &dyn Fn() -> bool) -> Option<Admission<'static>> {
    GATE.admit(needed, memory::available_bytes(), reserved(), cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_probe_admits_jpegs_above_the_unknown_memory_limit() {
        assert!(memory::available_bytes().is_some());
        assert!(limits().jpeg_bytes > DecodeLimits::FIXED.jpeg_bytes);
    }

    #[test]
    fn pinned_decode_cancels_while_waiting_for_the_process_gate() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::mpsc;
        use std::time::Duration;

        let pixels = vec![120_u8; 8 * 4 * 3];
        let jpeg = turbojpeg::Compressor::new()
            .unwrap()
            .compress_to_vec(turbojpeg::Image {
                pixels: &pixels,
                width: 8,
                height: 4,
                pitch: 8 * 3,
                format: turbojpeg::PixelFormat::RGB,
            })
            .unwrap();
        let preview = turbocull_core::preview::EmbeddedPreview {
            jpeg,
            width: 8,
            height: 4,
            orientation: 1,
            orientation_ignored: false,
            icc_profile: None,
            source_srgb: true,
            skipped: None,
            medium: None,
            largest: None,
            pixels: None,
        };
        let held = GATE.admit(1, Some(0), 0, &|| false).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (waiting_tx, waiting_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let thread = std::thread::spawn({
            let cancelled = Arc::clone(&cancelled);
            move || {
                let checks = AtomicUsize::new(0);
                let result = crate::preview_decode::decode_preview_exact_cancellable(
                    &preview,
                    [8, 4],
                    1024,
                    &|| {
                        if checks.fetch_add(1, Ordering::SeqCst) == 2 {
                            waiting_tx.send(()).unwrap();
                        }
                        cancelled.load(Ordering::SeqCst)
                    },
                );
                done_tx.send(result).unwrap();
            }
        });
        waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        cancelled.store(true, Ordering::SeqCst);
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err(crate::preview_decode::DecodeError::Allocation)
        ));
        thread.join().unwrap();
        drop(held);
    }
}
