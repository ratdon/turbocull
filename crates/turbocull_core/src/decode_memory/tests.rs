use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use super::*;

const MIB: u64 = 1024 * 1024;

#[test]
fn limits_follow_the_memory_probe() {
    assert_eq!(DecodeLimits::for_probe(None), DecodeLimits::MEMORY);
    assert_eq!(DecodeLimits::for_probe(Some(0)), DecodeLimits::MEMORY);
    assert_eq!(DecodeLimits::FIXED.jpeg_bytes, 32 * MIB);
    assert_eq!(DecodeLimits::FIXED.heif_pixels, 120_000_000);
}

#[test]
fn the_share_splits_what_the_reserve_leaves_between_workers() {
    assert_eq!(decode_share(1000 * MIB, 200 * MIB, 4), 200 * MIB);
    assert_eq!(decode_share(1000 * MIB, 200 * MIB, 0), 800 * MIB);
    assert_eq!(decode_share(100 * MIB, 200 * MIB, 2), 0);
    assert_eq!(
        reserved_memory(None),
        MEMORY_HEADROOM_BYTES + DEFAULT_PREVIEW_WINDOW_BYTES + DEFAULT_INSPECTION_BYTES
    );
    assert_eq!(
        reserved_memory(Some(MIB)),
        MEMORY_HEADROOM_BYTES + MIB + DEFAULT_INSPECTION_BYTES
    );
}

#[test]
fn a_decode_at_its_share_is_shared_and_one_byte_more_is_exclusive() {
    let gate = DecodeGate::new();
    let _slots = [gate.register_worker(), gate.register_worker()];
    assert_eq!(gate.workers(), 2);
    let never = || false;
    let at_share = gate.admit(50, Some(300), 200, &never).unwrap();
    assert!(!at_share.is_exclusive());
    let second = gate.admit(50, Some(300), 200, &never).unwrap();
    assert!(!second.is_exclusive());
    drop((at_share, second));
    let over = gate.admit(51, Some(300), 200, &never).unwrap();
    assert!(over.is_exclusive());
    drop(over);
    let unknown = gate.admit(u64::MAX, None, 200, &never).unwrap();
    assert!(!unknown.is_exclusive());
}

#[test]
fn an_exclusive_decode_waits_for_shared_ones_and_holds_new_ones_back() {
    let gate = Arc::new(DecodeGate::new());
    let shared = gate.admit(1, Some(u64::MAX), 0, &|| false).unwrap();
    let (waiting, started) = std::sync::mpsc::sync_channel(1);
    let exclusive = thread::spawn({
        let gate = Arc::clone(&gate);
        move || {
            let admission = gate
                .admit(u64::MAX, Some(10), 0, &|| {
                    let _ = waiting.try_send(());
                    false
                })
                .unwrap();
            assert!(admission.is_exclusive());
        }
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(gate.lock().exclusive_waiting, 1);
    // Only cancel on the second poll: immediate admission would bypass the waiting exclusive.
    let polled = std::cell::Cell::new(false);
    assert!(
        gate.admit(1, Some(u64::MAX), 0, &|| polled.replace(true))
            .is_none()
    );
    drop(shared);
    exclusive.join().unwrap();
    assert!(gate.admit(1, Some(u64::MAX), 0, &|| false).is_some());
}

#[test]
fn a_cancelled_exclusive_wait_lets_shared_decodes_in_again() {
    let gate = DecodeGate::new();
    let shared = gate.admit(1, Some(u64::MAX), 0, &|| false).unwrap();
    assert!(gate.admit(u64::MAX, Some(10), 0, &|| true).is_none());
    let next = gate.admit(1, Some(u64::MAX), 0, &|| false);
    assert!(next.is_some_and(|admission| !admission.is_exclusive()));
    drop(shared);
}

#[test]
fn a_cancelled_decode_is_not_admitted_when_the_gate_is_free() {
    let gate = DecodeGate::new();
    assert!(gate.admit(1, None, 0, &|| true).is_none());
    assert!(gate.admit(2, Some(1), 0, &|| true).is_none());
    assert!(gate.admit(1, None, 0, &|| false).is_some());
}

#[test]
fn a_waiting_decode_leaves_before_the_running_decode_finishes() {
    let gate = Arc::new(DecodeGate::new());
    let shared = gate.admit(1, None, 0, &|| false).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let waiter = thread::spawn({
        let gate = Arc::clone(&gate);
        let cancelled = Arc::clone(&cancelled);
        move || {
            let result = gate
                .admit(2, Some(1), 0, &|| {
                    let _ = waiting_tx.send(());
                    cancelled.load(Ordering::SeqCst)
                })
                .is_none();
            done_tx.send(result).unwrap();
        }
    });
    waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    cancelled.store(true, Ordering::SeqCst);
    assert!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap());
    waiter.join().unwrap();
    drop(shared);
    assert!(gate.admit(1, None, 0, &|| false).is_some());
}

#[test]
fn cancellation_wins_when_a_waiting_decode_becomes_free() {
    let gate = Arc::new(DecodeGate::new());
    let shared = gate.admit(1, None, 0, &|| false).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    let waiter = thread::spawn({
        let gate = Arc::clone(&gate);
        let cancelled = Arc::clone(&cancelled);
        move || {
            gate.admit(2, Some(1), 0, &|| {
                let _ = waiting_tx.send(());
                cancelled.load(Ordering::SeqCst)
            })
            .is_none()
        }
    });
    waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // Make cancellation and gate release visible together before the waiter can reacquire it.
    let mut state = gate.lock();
    cancelled.store(true, Ordering::SeqCst);
    state.shared = 0;
    drop(state);
    gate.changed.notify_all();
    assert!(waiter.join().unwrap());
    drop(shared);
    assert!(gate.admit(1, None, 0, &|| false).is_some());
}
