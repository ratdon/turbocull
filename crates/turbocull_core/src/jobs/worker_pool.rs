use std::io;
use std::num::NonZeroUsize;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use super::{BoundedQueue, CancellationToken, Job, JobOutcome, QueueError};

struct Queued<T> {
    job: Job<T>,
    output: SyncSender<JobOutcome<T>>,
}

struct State<T> {
    pending: BoundedQueue<Queued<T>>,
    active: Vec<Option<CancellationToken>>,
    closing: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

pub struct WorkerPool<T> {
    shared: Arc<Shared<T>>,
    workers: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> WorkerPool<T> {
    pub fn new(worker_count: NonZeroUsize, max_pending: NonZeroUsize) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: BoundedQueue::new(max_pending),
                active: vec![None; worker_count.get()],
                closing: false,
            }),
            ready: Condvar::new(),
        });
        let mut pool = Self {
            shared,
            workers: Vec::with_capacity(worker_count.get()),
        };
        for index in 0..worker_count.get() {
            let shared = Arc::clone(&pool.shared);
            pool.workers.push(
                thread::Builder::new()
                    .name(format!("turbocull-job-{index}"))
                    .spawn(move || Self::worker(shared, index))?,
            );
        }
        Ok(pool)
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    pub fn submit(&self, job: Job<T>) -> Result<Receiver<JobOutcome<T>>, (QueueError, Job<T>)> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closing {
            return Err((QueueError::Closed, job));
        }
        let (output, receiver) = mpsc::sync_channel(1);
        let priority = job.priority;
        let displaced = state
            .pending
            .push(priority, Queued { job, output })
            .map_err(|(error, queued)| (error, queued.job))?;
        drop(state);
        if let Some(displaced) = displaced {
            let _ = displaced.output.send(JobOutcome::Displaced);
        }
        self.shared.ready.notify_one();
        Ok(receiver)
    }

    fn worker(shared: Arc<Shared<T>>, index: usize) {
        loop {
            let queued = {
                let mut state = shared
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                loop {
                    if let Some(queued) = state.pending.pop() {
                        state.active[index] = Some(queued.job.cancellation.clone());
                        break Some(queued);
                    }
                    if state.closing {
                        break None;
                    }
                    state = shared
                        .ready
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            };
            let Some(queued) = queued else { return };
            let _ = queued.output.send(queued.job.run());
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.active[index] = None;
        }
    }
}

impl<T> Drop for WorkerPool<T> {
    fn drop(&mut self) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closing = true;
        for token in state.active.iter().flatten() {
            token.cancel();
        }
        while let Some(queued) = state.pending.pop() {
            queued.job.cancellation.cancel();
            let _ = queued.output.send(JobOutcome::Cancelled);
        }
        drop(state);
        self.shared.ready.notify_all();
    }
}
