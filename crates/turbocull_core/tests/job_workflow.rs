use std::num::NonZeroUsize;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use turbocull_core::jobs::worker_pool::WorkerPool;
use turbocull_core::jobs::{
    CancellationToken, Generation, Job, JobOutcome, JobPriority, QueueError,
};

const TIMEOUT: Duration = Duration::from_secs(3);

#[test]
fn worker_runs_off_caller_and_visible_work_displaces_queued_export() {
    let pool =
        WorkerPool::new(NonZeroUsize::new(1).unwrap(), NonZeroUsize::new(2).unwrap()).unwrap();
    let caller = thread::current().id();
    let (entered_sender, entered_receiver) = mpsc::channel();
    let (release_sender, release_receiver) = mpsc::channel();
    let running = pool
        .submit(Job::new(
            JobPriority::Visible,
            CancellationToken::default(),
            None,
            move |_| {
                entered_sender.send(()).unwrap();
                let _ = release_receiver.recv_timeout(TIMEOUT);
                assert_ne!(thread::current().id(), caller);
                0_u8
            },
        ))
        .ok()
        .unwrap();
    entered_receiver.recv_timeout(TIMEOUT).unwrap();

    let order = Arc::new(Mutex::new(Vec::new()));
    let export_order = Arc::clone(&order);
    let export = pool
        .submit(Job::new(
            JobPriority::Export,
            CancellationToken::default(),
            None,
            move |_| {
                export_order.lock().unwrap().push("export");
                1
            },
        ))
        .ok()
        .unwrap();
    let displaced = pool
        .submit(Job::new(
            JobPriority::Export,
            CancellationToken::default(),
            None,
            |_| 2,
        ))
        .ok()
        .unwrap();
    let visible_order = Arc::clone(&order);
    let visible = pool
        .submit(Job::new(
            JobPriority::Visible,
            CancellationToken::default(),
            None,
            move |_| {
                visible_order.lock().unwrap().push("visible");
                3
            },
        ))
        .ok()
        .unwrap();
    assert_eq!(
        displaced.recv_timeout(TIMEOUT).unwrap(),
        JobOutcome::Displaced
    );
    assert!(matches!(
        pool.submit(Job::new(
            JobPriority::Export,
            CancellationToken::default(),
            None,
            |_| 4
        )),
        Err((QueueError::Full, _))
    ));
    release_sender.send(()).unwrap();
    assert_eq!(
        running.recv_timeout(TIMEOUT).unwrap(),
        JobOutcome::Completed(0)
    );
    assert_eq!(
        visible.recv_timeout(TIMEOUT).unwrap(),
        JobOutcome::Completed(3)
    );
    assert_eq!(
        export.recv_timeout(TIMEOUT).unwrap(),
        JobOutcome::Completed(1)
    );
    assert_eq!(*order.lock().unwrap(), ["visible", "export"]);
}

#[test]
fn old_generation_results_and_shutdown_queued_work_are_not_reported_complete() {
    let pool =
        WorkerPool::new(NonZeroUsize::new(1).unwrap(), NonZeroUsize::new(1).unwrap()).unwrap();
    let generation = Generation::default();
    let (entered_sender, entered_receiver) = mpsc::channel();
    let (release_sender, release_receiver) = mpsc::channel();
    let running = pool
        .submit(Job::new(
            JobPriority::Visible,
            CancellationToken::default(),
            Some(generation.current()),
            move |_| {
                entered_sender.send(()).unwrap();
                let _ = release_receiver.recv_timeout(TIMEOUT);
                7
            },
        ))
        .ok()
        .unwrap();
    entered_receiver.recv_timeout(TIMEOUT).unwrap();
    let queued = pool
        .submit(Job::new(
            JobPriority::Export,
            CancellationToken::default(),
            None,
            |_| 8,
        ))
        .ok()
        .unwrap();
    generation.advance();
    drop(pool);
    assert_eq!(queued.recv_timeout(TIMEOUT).unwrap(), JobOutcome::Cancelled);
    release_sender.send(()).unwrap();
    assert_eq!(
        running.recv_timeout(TIMEOUT).unwrap(),
        JobOutcome::Cancelled
    );
}
