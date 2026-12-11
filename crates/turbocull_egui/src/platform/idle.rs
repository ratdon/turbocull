//! Idle close of the direct-mode folder database (design Section 14.0 item 9). After a
//! period without database use the window closes its connection to `.turbocull.db`, so a
//! sleeping or removed drive does not hold an open database. The folder lock (local disk)
//! stays held. The next database use reopens the file with the identity and open-time checks.
//! A reopen that fails leaves the session usable without a database: every later use fails
//! with [`FolderSessionError::FolderDriveUnavailable`] and touches no drive, until the user
//! retries ([`FolderSession::retry_database`]).
//!
//! The reopen runs on its own thread (plan B5f-5a), so a drive that wakes slowly cannot hold
//! the window. The first use waits for it up to the session's reopen wait; a use after that
//! wait is refused with [`FolderSessionError::DatabaseNotResponding`] (nothing changed) until
//! the reopen ends. The window adopts a late end each frame ([`FolderSession::poll_reopen`]).

use std::cell::{Cell, Ref, RefCell};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use super::worker_reads::READ_WAIT;
use super::worker_start::SessionSeed;
use super::*;

/// Why the reopen after an idle close failed.
pub(super) struct Unavailable {
    reason: String,
    reported: bool,
}

type Reopened = Result<LocalDatabase, FolderSessionError>;

/// A reopen in flight on its own thread.
struct Reopen {
    answer: Receiver<Reopened>,
    started: Instant,
    /// The uses of the database wait for the answer until then; `None`: without a limit.
    deadline: Option<Instant>,
}

/// The reopen in flight, how long a database use waits for it, and why the last one failed.
pub(super) struct ReopenSlot {
    pending: RefCell<Option<Reopen>>,
    wait: Cell<Duration>,
    unavailable: RefCell<Option<Unavailable>>,
}

impl Default for ReopenSlot {
    fn default() -> Self {
        Self {
            pending: RefCell::default(),
            wait: Cell::new(READ_WAIT),
            unavailable: RefCell::default(),
        }
    }
}

/// How a reopen the window did not wait for ended ([`FolderSession::poll_reopen`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReopenEnd {
    Opened,
    /// The session is now without a database ([`FolderSession::database_unavailable`]).
    Failed,
}

/// The reopen itself, on the reopen thread: the identity check, the open-time checks, and
/// the identity check again.
fn reopen_from(seed: SessionSeed, durability: SqliteDurability) -> Reopened {
    let session = seed.open(durability)?;
    let checked = session.verify_lock_identity();
    let database = session
        .database
        .into_inner()
        .ok_or(FolderSessionError::DatabaseNotOpen)?;
    if let Err(error) = checked {
        let _ = database.close();
        return Err(error);
    }
    Ok(database)
}

impl FolderSession {
    /// The open database. After an idle close, reopens it first.
    pub(super) fn db(&self) -> Result<Ref<'_, LocalDatabase>, FolderSessionError> {
        self.ensure_open()?;
        Ref::filter_map(self.database.borrow(), Option::as_ref)
            .map_err(|_| FolderSessionError::DatabaseNotOpen)
    }

    /// The open database for a write. After an idle close, reopens it first.
    pub(super) fn db_mut(&mut self) -> Result<&mut LocalDatabase, FolderSessionError> {
        self.ensure_open()?;
        self.database
            .get_mut()
            .as_mut()
            .ok_or(FolderSessionError::DatabaseNotOpen)
    }

    /// True when a database is open or closed only for idleness.
    pub(super) fn has_database(&self) -> bool {
        self.idle.get().is_some() || self.database.borrow().is_some()
    }

    /// Removes the database from the session, reopening it first after an idle close.
    pub(super) fn take_database(&mut self) -> Result<LocalDatabase, FolderSessionError> {
        self.stop_page_worker();
        self.db_mut()?;
        self.database
            .get_mut()
            .take()
            .ok_or(FolderSessionError::DatabaseNotOpen)
    }

    pub(super) fn put_database(&mut self, database: LocalDatabase) {
        *self.database.get_mut() = Some(database);
        self.idle.set(None);
        *self.reopen.unavailable.get_mut() = None;
        *self.reopen.pending.get_mut() = None;
    }

    /// True while the folder database is closed for idleness.
    pub fn database_idle_closed(&self) -> bool {
        self.idle.get().is_some()
    }

    /// How long before `now` this session last used its database.
    pub fn database_unused_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_use.get())
    }

    /// Direct mode: checkpoints the folder database and closes this session's connection,
    /// keeping the folder lock. Returns `false` and changes nothing in local-copy mode, when
    /// no database is open, while an unfinished scan limits the listing (that limit lives
    /// only on this connection), or while the database worker has an unanswered request. A
    /// failed close is reported; the connection is gone either
    /// way and the next use reopens the file (SQLite replays a WAL left behind).
    pub fn close_idle_database(
        &mut self,
        durability: SqliteDurability,
    ) -> Result<bool, FolderSessionError> {
        if !self.direct || self.idle.get().is_some() {
            return Ok(false);
        }
        let Some(database) = self.database.get_mut() else {
            return Ok(false);
        };
        if database.scan_listing_limited().unwrap_or(true) {
            return Ok(false);
        }
        // A worker with an unanswered request may be stalled on the drive: joining it would
        // stop the window (plan B5d). The next frame tries again.
        if self.database_waiting(Instant::now()).is_some() {
            return Ok(false);
        }
        // The worker's connection closes first, so the checkpoint can leave no WAL behind.
        self.stop_page_worker();
        let database = self
            .database
            .get_mut()
            .take()
            .ok_or(FolderSessionError::DatabaseNotOpen)?;
        self.idle.set(Some(durability));
        database.close().map_err(FolderSessionError::Database)?;
        Ok(true)
    }

    /// After a failed reopen: why the folder database is not available. `None` otherwise.
    pub fn database_unavailable(&self) -> Option<String> {
        self.reopen
            .unavailable
            .borrow()
            .as_ref()
            .map(|failed| failed.reason.clone())
    }

    /// The reason of a failed reopen the window has not reported yet; reports it once.
    pub fn take_unreported_unavailable(&self) -> Option<String> {
        let mut failed = self.reopen.unavailable.borrow_mut();
        let failed = failed.as_mut().filter(|failed| !failed.reported)?;
        failed.reported = true;
        Some(failed.reason.clone())
    }

    /// After a failed reopen, tries the reopen again (the user pressed Retry). Another
    /// failure keeps the session without a database and is returned.
    pub fn retry_database(&mut self) -> Result<(), FolderSessionError> {
        *self.reopen.unavailable.get_mut() = None;
        self.ensure_open()
    }

    pub(super) fn ensure_open(&self) -> Result<(), FolderSessionError> {
        self.last_use.set(Instant::now());
        if let Some(failed) = self.reopen.unavailable.borrow().as_ref() {
            return Err(FolderSessionError::FolderDriveUnavailable(
                failed.reason.clone(),
            ));
        }
        let Some(durability) = self.idle.get() else {
            return Ok(());
        };
        self.start_reopen(durability);
        match self.reopen_answer() {
            Some(reopened) => self.adopt_reopen(reopened),
            None => Err(FolderSessionError::DatabaseNotResponding(
                self.reopen.wait.get(),
            )),
        }
    }

    /// How long a database use waits for a reopen after an idle close before it is refused
    /// (the window's read wait; [`READ_WAIT`] until set).
    pub fn set_reopen_wait(&self, wait: Duration) {
        self.reopen.wait.set(wait);
    }

    /// When the reopen in flight started; `None` when none is in flight.
    pub(super) fn reopen_started(&self) -> Option<Instant> {
        self.reopen
            .pending
            .borrow()
            .as_ref()
            .map(|reopen| reopen.started)
    }

    /// Each frame: adopts a reopen that ended after its uses stopped waiting. `None` when
    /// none ended. Touches no drive.
    pub fn poll_reopen(&self) -> Option<ReopenEnd> {
        let reopened = {
            let pending = self.reopen.pending.borrow();
            match pending.as_ref()?.answer.try_recv() {
                Ok(reopened) => reopened,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err(lost_reopen()),
            }
        };
        *self.reopen.pending.borrow_mut() = None;
        Some(match self.adopt_reopen(reopened) {
            Ok(()) => ReopenEnd::Opened,
            Err(_) => ReopenEnd::Failed,
        })
    }

    /// Starts the reopen thread unless one is in flight.
    fn start_reopen(&self, durability: SqliteDurability) {
        if self.reopen.pending.borrow().is_some() {
            return;
        }
        let (sender, answer) = mpsc::channel();
        let seed = self.session_seed();
        let started = Instant::now();
        let spawned = std::thread::Builder::new()
            .name("turbocull-reopen".to_owned())
            .spawn({
                let sender = sender.clone();
                move || {
                    let _ = sender.send(reopen_from(seed, durability));
                }
            });
        if spawned.is_err() {
            // No thread: the reopen runs here, as before plan B5f-5a.
            let _ = sender.send(reopen_from(self.session_seed(), durability));
        }
        *self.reopen.pending.borrow_mut() = Some(Reopen {
            answer,
            started,
            deadline: started.checked_add(self.reopen.wait.get()),
        });
    }

    /// The answer of the reopen in flight, waiting until its deadline. `None`: not yet.
    fn reopen_answer(&self) -> Option<Reopened> {
        let reopened = {
            let pending = self.reopen.pending.borrow();
            let reopen = pending.as_ref()?;
            let received = match reopen.deadline {
                Some(deadline) => reopen
                    .answer
                    .recv_timeout(deadline.saturating_duration_since(Instant::now())),
                None => reopen
                    .answer
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(reopened) => reopened,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => Err(lost_reopen()),
            }
        };
        *self.reopen.pending.borrow_mut() = None;
        Some(reopened)
    }

    /// Keeps the reopened connection, or keeps the session without a database (plan B4b).
    fn adopt_reopen(&self, reopened: Reopened) -> Result<(), FolderSessionError> {
        let error = match reopened {
            Ok(database) => {
                *self.database.borrow_mut() = Some(database);
                self.idle.set(None);
                return Ok(());
            }
            Err(error) => error,
        };
        let reason = match error {
            FolderSessionError::Lock(folder_lock::FolderLockError::IdentityChanged) => {
                "the folder is missing or is now a different folder".to_owned()
            }
            FolderSessionError::Lock(folder_lock::FolderLockError::Io(error))
            | FolderSessionError::StateIo(error) => error.to_string(),
            error => crate::summaries::folder_error(error),
        };
        *self.reopen.unavailable.borrow_mut() = Some(Unavailable {
            reason: reason.clone(),
            reported: false,
        });
        Err(FolderSessionError::FolderDriveUnavailable(reason))
    }

    /// The folder close runs on its own thread (plan B5e): there a reopen may wait as long as
    /// the drive needs.
    pub(super) fn wait_for_reopen_without_limit(&self) {
        self.reopen.wait.set(Duration::MAX);
        if let Some(reopen) = self.reopen.pending.borrow_mut().as_mut() {
            reopen.deadline = None;
        }
    }
}

fn lost_reopen() -> FolderSessionError {
    FolderSessionError::StateIo(std::io::Error::other(
        "the reopen of the folder database stopped without an answer",
    ))
}
