use super::*;

#[test]
fn one_budget_hands_out_workers_in_the_design_priority_order() {
    // A many-core machine: the ranking takes what it asked for, and nothing exceeds the
    // cores left after the foreground reservation.
    let plan = BackgroundPlan::for_cores(16);
    assert_eq!(plan.logical_cores(), 16);
    assert_eq!(plan.reserved(), FOREGROUND_RESERVED_CORES);
    assert_eq!(plan.budget(), 14);
    assert_eq!(plan.workers(BackgroundClass::Nearby), 1);
    assert_eq!(
        plan.workers(BackgroundClass::ThumbnailView),
        crate::thumbnails::THUMBNAIL_WORKER_CAP
    );
    assert_eq!(plan.workers(BackgroundClass::Analysis), 1);
    // Conversion takes every idle core without reducing the ranked classes (design ARC-14).
    assert_eq!(plan.workers(BackgroundClass::Conversion), 14);
    assert_eq!(
        BackgroundPlan::for_cores(8).workers(BackgroundClass::Conversion),
        6
    );
    assert_eq!(
        BackgroundPlan::for_cores(8).workers(BackgroundClass::ThumbnailView),
        crate::thumbnails::THUMBNAIL_WORKER_CAP
    );
    assert_eq!(
        BackgroundPlan::for_cores(200).workers(BackgroundClass::Conversion),
        crate::export::MAX_CONVERSION_WORKERS
    );
    assert_eq!(plan.workers(BackgroundClass::Transfer), 1);
    // Whole-folder warming shares the thumbnail pool rather than adding to it.
    assert_eq!(
        plan.workers(BackgroundClass::ThumbnailWarming),
        plan.workers(BackgroundClass::ThumbnailView)
    );
    assert!(
        BackgroundClass::ALL
            .iter()
            .all(|class| !plan.limited(*class))
    );

    // The thumbnail pool no longer takes cores the neighbour lane already holds.
    assert_eq!(
        BackgroundPlan::for_cores(4).workers(BackgroundClass::ThumbnailView),
        1
    );
    assert_eq!(
        BackgroundPlan::for_cores(6).workers(BackgroundClass::ThumbnailView),
        3
    );

    // A machine too small for the ranking still runs every class with one worker rather
    // than starving the classes below it (design Section 2.1, small machines).
    for cores in [1, 2, 3] {
        let plan = BackgroundPlan::for_cores(cores);
        assert!(
            BackgroundClass::ALL
                .iter()
                .all(|class| plan.workers(*class) == 1),
            "{cores} cores"
        );
    }

    // More reserved cores than the machine has leaves every class at one worker.
    let reserved = BackgroundPlan::with_reservation(16, 20);
    assert_eq!(reserved.budget(), 0);
    assert!(
        BackgroundClass::ALL
            .iter()
            .all(|class| reserved.workers(*class) == 1)
    );
}

#[test]
fn the_plan_names_the_reservation_and_every_class_share() {
    let described = BackgroundPlan::for_cores(4).describe();
    assert!(described.contains("4 logical cores"), "{described}");
    assert!(
        described.contains(&format!(
            "{} reserved for culling",
            FOREGROUND_RESERVED_CORES
        )),
        "{described}"
    );
    for class in BackgroundClass::ALL {
        assert!(described.contains(class.label()), "{described}");
    }
    // A limited class says how many of the workers it asked for it actually has.
    assert!(described.contains(&format!(
        "{} 1 of {}",
        BackgroundClass::ThumbnailView.label(),
        crate::thumbnails::THUMBNAIL_WORKER_CAP
    )));
    // Conversion is never "limited": it says it runs on the idle cores.
    assert!(BackgroundPlan::for_cores(16).describe().contains(&format!(
        "{} 14 on idle cores",
        BackgroundClass::Conversion.label()
    )));
}

#[test]
fn restricted_parallelism_and_probe_failure_keep_the_worker_floor() {
    let restricted = BackgroundPlan::from_parallelism(Ok(1.try_into().unwrap()));
    let failed = BackgroundPlan::from_parallelism(Err(std::io::ErrorKind::Unsupported.into()));
    for plan in [restricted, failed] {
        assert_eq!(plan.budget(), 0);
        assert!(
            BackgroundClass::ALL
                .iter()
                .all(|class| plan.workers(*class) == 1)
        );
    }
    assert!(restricted.describe().contains("1 logical cores available"));
    assert!(
        failed
            .describe()
            .contains("fallback estimate; CPU probe failed")
    );
}

#[test]
fn this_machine_has_one_plan_every_class_can_read() {
    let plan = BackgroundPlan::here();
    assert!(plan.logical_cores() >= 1);
    assert!(
        BackgroundClass::ALL
            .iter()
            .all(|class| plan.workers(*class) >= 1)
    );
    assert!(std::ptr::eq(plan, BackgroundPlan::here()));
}

#[test]
fn a_conversion_pauses_for_navigation_but_never_forever() {
    #[derive(Default)]
    struct Demand {
        state: Mutex<NavigationState>,
        observed: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    }
    impl NavigationDemand for Demand {
        fn navigation_state(&self) -> NavigationState {
            let state = *self.state.lock().unwrap();
            if let Some(observed) = self.observed.lock().unwrap().take() {
                observed.send(()).unwrap();
            }
            state
        }
    }
    let gate = NavigationGate::default();
    let token = CancellationToken::with_navigation(gate.clone(), None);
    assert!(
        token.reads().is_none(),
        "no device behind a gate-only token"
    );
    assert_eq!(gate.hold(Instant::now()), None);
    assert_eq!(
        CancellationToken::default().yield_to_navigation(),
        Duration::ZERO
    );

    let demand = Arc::new(Demand::default());
    demand.state.lock().unwrap().decoding = true;
    let source: Arc<dyn NavigationDemand> = demand.clone();
    gate.register(&source);
    let now = Instant::now();
    assert_eq!(gate.hold(now), Some(FOREGROUND_POLL));
    // Navigation decoding holds the conversion only up to the bound.
    let waited = token.yield_to_navigation_within(Duration::from_millis(120));
    assert!(waited >= Duration::from_millis(120), "{waited:?}");

    *demand.state.lock().unwrap() = NavigationState {
        decoding: false,
        paused_until: Some(now + Duration::from_secs(1)),
    };
    assert_eq!(gate.hold(now), Some(Duration::from_secs(1)));
    assert_eq!(gate.hold(now + Duration::from_secs(2)), None);

    // The conversion runs again as soon as the viewer is idle, and a cancel ends the wait.
    *demand.state.lock().unwrap() = NavigationState {
        decoding: true,
        paused_until: None,
    };
    let (observed, waiting) = std::sync::mpsc::sync_channel(1);
    *demand.observed.lock().unwrap() = Some(observed);
    let releaser = {
        let demand = Arc::clone(&demand);
        std::thread::spawn(move || {
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            *demand.state.lock().unwrap() = NavigationState::default();
        })
    };
    let waited = token.yield_to_navigation_within(Duration::from_secs(5));
    releaser.join().unwrap();
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    *demand.state.lock().unwrap() = NavigationState {
        decoding: false,
        paused_until: Some(Instant::now() + Duration::from_secs(60)),
    };
    let (observed, waiting) = std::sync::mpsc::sync_channel(1);
    *demand.observed.lock().unwrap() = Some(observed);
    let canceller = {
        let token = token.clone();
        std::thread::spawn(move || {
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            token.cancel();
        })
    };
    let waited = token.yield_to_navigation_within(Duration::from_secs(30));
    canceller.join().unwrap();
    assert!(waited < Duration::from_secs(5), "{waited:?}");

    // A dropped source no longer holds anything.
    drop(source);
    drop(demand);
    assert_eq!(gate.hold(Instant::now()), None);
}

#[test]
fn a_job_read_waits_for_the_device_and_gets_a_bounded_turn() {
    let throttle = ReadThrottle::default();
    let token = CancellationToken::with_reads(throttle.clone());
    assert!(CancellationToken::default().reads().is_none());
    // Nothing in flight: a background read does not wait at all.
    assert_eq!(throttle.hold(), None);
    assert_eq!(throttle.reading(), 0);
    let mut background = throttle.background_read();
    background.wait_before_read(8192, &token);
    assert!(throttle.stats().idle());
    assert_eq!(throttle.stats().background_bytes, 8192);
    assert_eq!(throttle.stats().foreground_reads, 0);
    // The turn it just took covers the next 512 KiB without checking again.
    let reading = throttle.foreground_read();
    for _ in 1..BACKGROUND_READ_GRACE_BYTES / 8192 {
        assert_eq!(background.wait_before_read(8192, &token), Duration::ZERO);
    }

    // A foreground read in flight holds the device, and a background chunk waits for it.
    assert_eq!(throttle.reading(), 1);
    assert_eq!(throttle.hold(), Some(FOREGROUND_POLL));
    let (waiting, started) = std::sync::mpsc::sync_channel(1);
    let reader = {
        let token = token.clone();
        std::thread::spawn(move || {
            let mut background = token.reads().unwrap().background_read();
            background.waiting = Some(waiting);
            background.wait_before_read(8192, &token)
        })
    };
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(reading);
    assert_eq!(throttle.reading(), 0);
    let waited = reader.join().unwrap();
    let stats = throttle.stats();
    assert_eq!(stats.foreground_reads, 1);
    assert_eq!(stats.waits, 1);
    assert_eq!(stats.waited, waited);
    assert_eq!(stats.longest_wait, waited);
    assert_eq!(stats.timed_out, 0);
    assert_eq!(throttle.hold(), None);

    // A cancelled read stops waiting at once and leaves nothing behind.
    let held = throttle.foreground_read();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let mut background = throttle.background_read();
    background.wait_before_read(8192, &cancelled);
    assert_eq!(throttle.stats().waits, 1);
    assert_eq!(throttle.stats().timed_out, 0);
    drop(held);
    assert_eq!(throttle.reading(), 0);
}

#[test]
fn a_continuously_busy_device_counts_the_read_that_reached_the_bound() {
    let throttle = ReadThrottle::default();
    let token = CancellationToken::default();

    // The bound is a counted turn, not a silent one, and resetting clears the counters
    // without handing the device back.
    let held = throttle.foreground_read();
    throttle.reset_stats();
    assert_eq!(throttle.reading(), 1);
    let mut background = throttle.background_read();
    background.wait_before_read(8192, &token);
    drop(held);
    let stats = throttle.stats();
    assert_eq!(stats.foreground_reads, 0);
    assert_eq!(stats.waits, 1);
    assert_eq!(stats.timed_out, 1);
    assert!(stats.waited >= MAX_READ_YIELD, "{stats:?}");
    let described = stats.describe();
    assert!(described.contains("1 time(s)"), "{described}");
    assert!(
        described.contains(&format!("{:.1} ms", MAX_READ_YIELD.as_secs_f64() * 1000.0)),
        "{described}"
    );
}

#[test]
fn cancellation_reaches_every_clone() {
    let token = CancellationToken::default();
    let worker_token = token.clone();
    assert!(!worker_token.is_cancelled());
    token.cancel();
    assert!(worker_token.is_cancelled());
}

#[test]
fn queue_prioritizes_visible_work_and_refuses_overflow() {
    let mut queue = BoundedQueue::new(NonZeroUsize::new(2).unwrap());
    assert_eq!(queue.push(JobPriority::Export, "export"), Ok(None));
    assert_eq!(queue.push(JobPriority::Visible, "visible"), Ok(None));
    assert_eq!(
        queue.push(JobPriority::Visible, "current"),
        Ok(Some("export"))
    );
    assert_eq!(
        queue.push(JobPriority::Visible, "another"),
        Err((QueueError::Full, "another"))
    );
    assert_eq!(
        queue.push(JobPriority::Decision, "edit"),
        Ok(Some("current"))
    );
    assert_eq!(queue.pop(), Some("edit"));
    assert_eq!(queue.pop(), Some("visible"));
    assert!(queue.is_empty());
}

#[test]
fn generation_advancement_rejects_stale_work() {
    let generation = Generation::default();
    let old = generation.current();
    assert!(old.is_current());
    let new = generation.advance();
    assert!(!old.is_current());
    assert!(new.is_current());
}

#[test]
fn stale_and_cancelled_jobs_skip_work() {
    let generation = Generation::default();
    let stale = Job::new(
        JobPriority::Visible,
        CancellationToken::default(),
        Some(generation.current()),
        |_| 1,
    );
    generation.advance();
    assert_eq!(stale.run(), JobOutcome::Stale);

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let job = Job::new(JobPriority::Analysis, cancelled, None, |_| 2);
    assert_eq!(job.run(), JobOutcome::Cancelled);

    let generation = Generation::default();
    let next_generation = generation.clone();
    let job = Job::new(
        JobPriority::Visible,
        CancellationToken::default(),
        Some(generation.current()),
        move |_| {
            next_generation.advance();
            3
        },
    );
    assert_eq!(job.run(), JobOutcome::Stale);
}

#[test]
fn progress_notifications_coalesce() {
    let slot = ProgressSlot::default();
    slot.report(JobProgress {
        completed: 1,
        total: Some(2),
        stage: "reading",
    });
    slot.report(JobProgress {
        completed: 2,
        total: Some(2),
        stage: "reading",
    });
    assert_eq!(slot.take().unwrap().completed, 2);
    assert!(slot.take().is_none());
}

#[test]
fn a_paused_job_waits_until_resumed_or_cancelled() {
    use std::sync::mpsc;
    use std::time::Duration;

    for cancel in [false, true] {
        let token = CancellationToken::default();
        token.wait_while_paused();
        token.pause();
        assert!(token.is_paused());
        let (sender, receiver) = mpsc::channel();
        let worker = {
            let token = token.clone();
            std::thread::spawn(move || {
                token.wait_while_paused();
                sender.send(token.is_cancelled()).unwrap();
            })
        };
        assert!(
            receiver.recv_timeout(Duration::from_millis(100)).is_err(),
            "still paused"
        );
        if cancel {
            token.cancel();
        } else {
            token.resume();
        }
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
            cancel
        );
        worker.join().unwrap();
    }
}
