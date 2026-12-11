//! The database worker's own start (plan B5f-4). The window thread only copies what a job
//! session needs ([`SessionSeed`]: no connection, no drive access). The worker thread checks
//! the folder identity and opens its connection, so a slow or sleeping drive cannot hold the
//! window while the worker starts. A start that fails is kept as text by the worker; every
//! request it held reports it ([`FolderSessionError::DatabaseWorkerOpen`]), and the next
//! request starts a worker again.

use std::cell::{Ref, RefCell};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::{Duration, Instant};

#[cfg(feature = "fault-injection")]
use super::page_worker::WorkerStopGate;
use super::page_worker::{PageJob, PageReply, PageWorker};
use super::*;

/// The window's database worker slot. Dereferences to the worker itself.
#[derive(Default)]
pub(super) struct WorkerSlot {
    worker: RefCell<Option<PageWorker>>,
    /// The latest per-frame answers (plan B5f-5b-2); they outlive a worker.
    pub(super) frames: super::worker_frame::FrameReads,
    /// Test hook: the gate the next worker's open waits at.
    #[cfg(feature = "fault-injection")]
    open_gate: RefCell<Option<Arc<fault_gate::OpenGate>>>,
}

impl Deref for WorkerSlot {
    type Target = RefCell<Option<PageWorker>>;

    fn deref(&self) -> &Self::Target {
        &self.worker
    }
}

impl DerefMut for WorkerSlot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.worker
    }
}

/// What a job session copies from the session it is made from: no connection, no I/O, so
/// the window thread can make it and the worker thread can open it.
pub(super) struct SessionSeed {
    lock: Arc<folder_lock::FolderLock>,
    local_directory: PathBuf,
    state_path: PathBuf,
    portable_present: bool,
    portable_deferred: bool,
    resumed: bool,
    direct: bool,
    not_writable: bool,
    moved_sources: Arc<AtomicBool>,
    page_queries: Arc<AtomicUsize>,
    #[cfg(feature = "fault-injection")]
    open_gate: Option<Arc<fault_gate::OpenGate>>,
}

impl FolderSession {
    pub(super) fn session_seed(&self) -> SessionSeed {
        SessionSeed {
            lock: Arc::clone(&self.lock),
            local_directory: self.local_directory.clone(),
            state_path: self.state_path.clone(),
            portable_present: self.portable_present,
            portable_deferred: self.portable_deferred,
            resumed: self.resumed,
            direct: self.direct,
            not_writable: self.not_writable,
            moved_sources: Arc::clone(&self.moved_sources),
            page_queries: Arc::clone(&self.page_queries),
            #[cfg(feature = "fault-injection")]
            open_gate: self.pages.open_gate.borrow().clone(),
        }
    }

    /// Test hook: stops the running worker; the next one waits before its open until the
    /// gate is released or dropped (a drive that is slow to answer the open).
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn stall_worker_open(&self) -> fault_gate::WorkerOpenGate {
        *self.pages.borrow_mut() = None;
        let gate = Arc::new(fault_gate::OpenGate::default());
        *self.pages.open_gate.borrow_mut() = Some(Arc::clone(&gate));
        fault_gate::WorkerOpenGate::new(gate)
    }
}

/// What a sync, scan or file job needs to open its own session (design SYN-25, TASK_135):
/// made on the window thread without drive access; [`Self::open`] runs on the job's thread.
pub struct JobSeed {
    seed: SessionSeed,
    durability: SqliteDurability,
}

impl JobSeed {
    /// The folder's read throttle, for the job's cancellation token. No drive access.
    pub fn reads(&self) -> ReadThrottle {
        self.seed.lock.reads()
    }

    /// Checks the folder identity and opens the job's connection: run it on the job's thread.
    pub fn open(self) -> Result<FolderSession, FolderSessionError> {
        self.seed.open(self.durability)
    }
}

impl FolderSession {
    /// A [`JobSeed`] for a background job; fails without drive access when the session has
    /// no database. The window must keep job targets busy and hold Sync Now until the job
    /// returns, as for [`Self::job_session`].
    pub fn job_seed(&self, durability: SqliteDurability) -> Result<JobSeed, FolderSessionError> {
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        Ok(JobSeed {
            seed: self.session_seed(),
            durability,
        })
    }
}

impl SessionSeed {
    /// Checks the folder identity and opens a connection of the seed's session: drive access
    /// in direct mode, so the database worker runs it on its own thread.
    pub(super) fn open(
        self,
        durability: SqliteDurability,
    ) -> Result<FolderSession, FolderSessionError> {
        #[cfg(feature = "fault-injection")]
        if let Some(gate) = &self.open_gate {
            gate.pass()?;
        }
        let session = FolderSession {
            database: RefCell::new(None),
            idle: Default::default(),
            last_use: std::cell::Cell::new(std::time::Instant::now()),
            reopen: Box::default(),
            lock: self.lock,
            local_directory: self.local_directory,
            state_path: self.state_path,
            portable_present: self.portable_present,
            portable_deferred: self.portable_deferred,
            resumed: self.resumed,
            direct: self.direct,
            not_writable: self.not_writable,
            moved_sources: self.moved_sources,
            remove_if_unused: false,
            page_queries: self.page_queries,
            pages: Box::default(),
        };
        session.verify_lock_identity()?;
        let database = if session.direct {
            session.open_direct_connection(durability)?
        } else {
            let mut database = LocalDatabase::open(&session.state_path, durability)
                .map_err(FolderSessionError::Database)?;
            database
                .bind_folder(&session.lock.identity())
                .map_err(FolderSessionError::Database)?;
            database
        };
        *session.database.borrow_mut() = Some(database);
        Ok(session)
    }
}

impl FolderSession {
    /// Sends a page load to the database worker, starting it (with its own connection) when
    /// none runs. Wait for the answer with [`Self::page_reply`].
    pub fn request_page(&self, generation: u64, job: PageJob) -> Result<(), FolderSessionError> {
        self.page_worker()?.request(generation, job);
        Ok(())
    }

    /// The answer to the page load `generation`, waiting up to `wait` (zero: only look).
    pub fn page_reply(&self, generation: u64, wait: Duration) -> Option<PageReply> {
        self.pages.borrow().as_ref()?.reply(generation, wait)
    }

    /// How long at `now` the oldest request the database worker has not answered has waited
    /// (plan B5d), or the reopen after an idle close (plan B5f-5a); `None` when nothing waits.
    /// Starts no worker.
    pub fn database_waiting(&self, now: Instant) -> Option<Duration> {
        let worker = self
            .pages
            .borrow()
            .as_ref()
            .and_then(PageWorker::waiting_since);
        let since = match (worker, self.reopen_started()) {
            (Some(worker), Some(reopen)) => worker.min(reopen),
            (since, None) | (None, since) => since?,
        };
        Some(now.saturating_duration_since(since))
    }

    pub(super) fn page_worker(&self) -> Result<Ref<'_, PageWorker>, FolderSessionError> {
        if self
            .pages
            .borrow()
            .as_ref()
            .is_some_and(|worker| worker.is_gone())
        {
            *self.pages.borrow_mut() = None;
        }
        if self.pages.borrow().is_none() {
            // The window's connection: the limit lives only there, in `temp`, so no drive is
            // read. After a failed idle reopen it fails without touching the drive.
            let listed = self
                .db()?
                .scan_listed_paths()
                .map_err(FolderSessionError::Database)?;
            // The identity check and the open run on the worker thread (plan B5f-4).
            let worker = PageWorker::spawn(self.session_seed(), listed)
                .map_err(FolderSessionError::StateIo)?;
            // Per-frame requests sent to a stopped worker get no answer: send them again.
            self.pages.frames.lose(None);
            *self.pages.borrow_mut() = Some(worker);
        }
        Ref::filter_map(self.pages.borrow(), Option::as_ref)
            .map_err(|_| FolderSessionError::DatabaseNotOpen)
    }

    /// Stops the database worker and closes its connection; the next page load starts it
    /// again. Called before anything that needs the session's connection to be the only one.
    pub(super) fn stop_page_worker(&mut self) {
        *self.pages.get_mut() = None;
    }

    /// Test hook: while held, the worker answers nothing (a stalled drive).
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn hold_page_worker(&self, held: bool) -> Result<(), FolderSessionError> {
        self.page_worker()?.hold(held);
        Ok(())
    }

    /// Test hook: while stalled, the worker takes a decision commit and does not run it yet.
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn stall_worker_commits(&self, stalled: bool) -> Result<(), FolderSessionError> {
        self.page_worker()?.stall_edits(stalled);
        Ok(())
    }

    /// Test hook: the worker does not stop until the gate is dropped (a worker stuck on the
    /// drive), so a folder close that stops it waits.
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn stall_worker_stop(&self) -> Result<WorkerStopGate, FolderSessionError> {
        Ok(self.page_worker()?.stall_stop())
    }
}

#[cfg(feature = "fault-injection")]
pub mod fault_gate {
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::time::Duration;

    use super::FolderSessionError;

    /// Bounds a stall the test forgot to release.
    const LONGEST_STALL: Duration = Duration::from_secs(30);

    #[derive(Default)]
    struct GateState {
        released: bool,
        /// The next open fails (once).
        fail: bool,
        /// Every open fails, until a new stall replaces the gate.
        fail_all: bool,
    }

    #[derive(Default)]
    pub(in crate::platform) struct OpenGate {
        state: Mutex<GateState>,
        changed: Condvar,
    }

    impl OpenGate {
        /// Waits until released; then fails once if asked to.
        pub(in crate::platform) fn pass(&self) -> Result<(), FolderSessionError> {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let (mut state, _) = self
                .changed
                .wait_timeout_while(state, LONGEST_STALL, |state| !state.released)
                .unwrap_or_else(PoisonError::into_inner);
            if state.fail_all || std::mem::take(&mut state.fail) {
                return Err(FolderSessionError::StateIo(std::io::Error::other(
                    "injected open failure",
                )));
            }
            Ok(())
        }

        fn release(&self, fail: bool, fail_all: bool) {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.released = true;
            state.fail = fail;
            state.fail_all = fail_all;
            self.changed.notify_all();
        }
    }

    /// Test hook result: the stalled worker opens when this is released or dropped.
    #[doc(hidden)]
    pub struct WorkerOpenGate {
        gate: Arc<OpenGate>,
    }

    impl WorkerOpenGate {
        pub(super) fn new(gate: Arc<OpenGate>) -> Self {
            Self { gate }
        }

        /// The stalled open fails, as an open on a drive that went away.
        pub fn fail(self) {
            self.gate.release(true, false);
        }

        /// Every open waiting at this gate fails (the database worker's and a job's), so a
        /// test does not depend on which thread opens first.
        pub fn fail_every_open(self) {
            self.gate.release(false, true);
        }
    }

    impl Drop for WorkerOpenGate {
        fn drop(&mut self) {
            let mut state = self
                .gate
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.released = true;
            self.gate.changed.notify_all();
        }
    }
}
