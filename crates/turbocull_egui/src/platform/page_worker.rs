//! The window's database worker (design Section 14.0 item 9, plan B5a). One thread per window
//! session owns a second connection to the session database and answers review-page loads, so
//! a slow or sleeping drive does not stop the window. The mailbox is bounded: it keeps only the
//! latest page request (an older one is superseded) plus the scan-listing changes, which must
//! all reach the worker's connection in order. Replies carry the request's generation; the
//! window ignores any other. The worker connection is closed whenever the session needs to be
//! the only connection (idle close, close, merge) and is opened again at the next page load.
//! It also answers the window's state reads (plan B5b, [`super::worker_reads`]): one at a
//! time, before any waiting page load; and commits the window's decision edits (plan B5c,
//! [`super::worker_edits`]): one at a time, before any waiting read, so the read sees it.
//! Last in each batch it answers the grid's listing request (plan B5f-2b,
//! [`super::worker_grid`]) and the per-frame reads (plan B5f-5b-2, [`super::worker_frame`]).

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use turbocull_core::db::{PageRequest, PhotoCursor, PhotoPage, ReviewablePhoto};
use turbocull_core::review::{PhotoRecordKey, PhotoView};
use turbocull_core::settings::SqliteDurability;

use super::FolderSessionError;
use super::page_answer;
use super::worker_edits::{self, CommitWait, DecisionEdit, EditAnswer, EditReply};
use super::worker_frame::{self, FrameAsk, FramePoll, FrameReply};
use super::worker_grid::{self, GridAsk, GridReply};
use super::worker_reads::{self, ReadReply, StateAnswer, StateRead};
use super::worker_start::SessionSeed;

/// Which page a load asks for. Owned, so it can cross to the worker thread.
#[derive(Clone, Debug)]
pub enum PageAsk {
    First,
    After(PhotoCursor),
    StartingAt(PhotoCursor),
    Before(PhotoCursor),
    /// The page starting at the cursor; when that is empty, the page before it.
    StartingAtOrBefore(PhotoCursor),
}

impl PageAsk {
    pub fn from_request(request: PageRequest<'_>) -> Self {
        match request {
            PageRequest::First => Self::First,
            PageRequest::After(cursor) => Self::After(cursor.clone()),
            PageRequest::StartingAt(cursor) => Self::StartingAt(cursor.clone()),
            PageRequest::Before(cursor) => Self::Before(cursor.clone()),
        }
    }

    pub(super) fn request(&self) -> PageRequest<'_> {
        match self {
            Self::First => PageRequest::First,
            Self::After(cursor) => PageRequest::After(cursor),
            Self::StartingAt(cursor) | Self::StartingAtOrBefore(cursor) => {
                PageRequest::StartingAt(cursor)
            }
            Self::Before(cursor) => PageRequest::Before(cursor),
        }
    }
}

/// The part of the grid's listed keys a page move needs: the page and its neighbours.
#[derive(Clone, Debug)]
pub struct ListedSlice {
    /// The listed keys from `page_start - extent` to `page_end + extent`.
    pub keys: Vec<PhotoRecordKey>,
    /// Where the page starts inside `keys`.
    pub start: usize,
    /// How many keys are in the page itself, excluding both sets of neighbours.
    pub len: usize,
    /// Where the page starts in the whole listing.
    pub page_start: usize,
    /// How many keys the whole listing has.
    pub listed: usize,
}

#[derive(Clone, Debug)]
pub struct PageJob {
    pub view: PhotoView,
    pub ask: PageAsk,
    /// Present when the grid's listing covers the page: resolved by key, no view query.
    pub listed: Option<ListedSlice>,
    /// Neighbouring records to load either side of the page.
    pub extent: usize,
}

#[derive(Clone, Debug, Default)]
pub struct PageAnswer {
    pub page: PhotoPage,
    pub before: Vec<ReviewablePhoto>,
    pub after: Vec<ReviewablePhoto>,
    /// An active filter left the page empty: how many photos it hides.
    pub filter_hidden: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum PageOutcome {
    Page(PageAnswer),
    /// An `After` request found nothing.
    NoneAfter,
    /// A `Before` request found nothing.
    NoneBefore,
}

pub struct PageReply {
    pub generation: u64,
    pub result: Result<PageOutcome, FolderSessionError>,
}

enum Control {
    Begin,
    List(Vec<String>),
    End,
}

#[derive(Default)]
struct Mailbox {
    controls: VecDeque<Control>,
    /// The decision edit to commit; the window waits for it before it sends another.
    edit: Option<(u64, DecisionEdit)>,
    /// The latest state read; an older one was given up by its caller.
    read: Option<(u64, StateRead)>,
    page: Option<(u64, PageJob)>,
    /// The latest grid listing request (plan B5f-2b); answered after the page load.
    grid: Option<(u64, GridAsk)>,
    /// The latest request of each per-frame read (plan B5f-5b-2); answered last.
    frames: Vec<(u64, FrameAsk)>,
    /// When the oldest request the worker has not taken yet was sent (plan B5d).
    posted: Option<Instant>,
    /// When the oldest request of the batch the worker is running was sent.
    taken: Option<Instant>,
    stop: bool,
    /// The worker left its loop (stopped or a listing change failed).
    gone: bool,
    /// The worker's open failed (plan B5f-4): why, as text.
    failed: Option<String>,
    #[cfg(feature = "fault-injection")]
    held: bool,
    /// The worker takes a commit, then waits before it runs it (a drive that stalls mid-write).
    #[cfg(feature = "fault-injection")]
    stall_edits: bool,
    /// The worker ignores a stop (a worker stuck on the drive when the folder closes).
    #[cfg(feature = "fault-injection")]
    stall_stop: bool,
}

impl Mailbox {
    fn has_work(&self) -> bool {
        !self.controls.is_empty()
            || self.edit.is_some()
            || self.read.is_some()
            || self.page.is_some()
            || self.grid.is_some()
            || !self.frames.is_empty()
    }

    /// Records that a request was sent; an older one not taken yet keeps its time.
    fn post(&mut self) {
        self.posted.get_or_insert_with(Instant::now);
    }
}

type Shared = Arc<(Mutex<Mailbox>, Condvar)>;

pub(super) struct PageWorker {
    shared: Shared,
    replies: Receiver<PageReply>,
    read_replies: Receiver<ReadReply>,
    read_generation: Cell<u64>,
    edit_replies: Receiver<EditReply>,
    grid_replies: Receiver<GridReply>,
    frame_replies: Receiver<FrameReply>,
    /// The last commit sent to this worker and not withdrawn.
    last_commit: Cell<Option<u64>>,
    thread: Option<JoinHandle<()>>,
}

impl PageWorker {
    /// Starts the worker from `seed` (a job session of the window's, opened on the worker
    /// thread), first copying the window's scan-listing limit to it. The open counts as a
    /// request the worker has not answered, so a stalled open shows "Drive not responding".
    pub(super) fn spawn(seed: SessionSeed, listed: Option<Vec<String>>) -> std::io::Result<Self> {
        let shared: Shared = Arc::default();
        {
            let mut mailbox = lock(&shared);
            if let Some(paths) = listed {
                mailbox.controls.push_back(Control::Begin);
                mailbox.controls.push_back(Control::List(paths));
            }
            mailbox.post();
        }
        let (sender, replies) = mpsc::channel();
        let (read_sender, read_replies) = mpsc::channel();
        let (edit_sender, edit_replies) = mpsc::channel();
        let (grid_sender, grid_replies) = mpsc::channel();
        let (frame_sender, frame_replies) = mpsc::channel();
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("turbocull-database".into())
            .spawn(move || {
                let senders = Senders {
                    pages: sender,
                    reads: read_sender,
                    edits: edit_sender,
                    grid: grid_sender,
                    frames: frame_sender,
                };
                run(seed, &worker, &senders);
            })?;
        Ok(Self {
            shared,
            replies,
            read_replies,
            read_generation: Cell::new(0),
            edit_replies,
            grid_replies,
            frame_replies,
            last_commit: Cell::new(None),
            thread: Some(thread),
        })
    }

    /// Commits `edit`, waiting up to `wait`. A commit the worker has not taken by then is
    /// withdrawn and refused; one it took stays [`CommitWait::Pending`].
    pub(super) fn commit(&self, generation: u64, edit: DecisionEdit, wait: Duration) -> CommitWait {
        self.last_commit.set(Some(generation));
        {
            let mut mailbox = lock(&self.shared);
            mailbox.edit = Some((generation, edit));
            mailbox.post();
        }
        self.shared.1.notify_all();
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.edit_replies.recv_timeout(left) {
                Ok(reply) if reply.generation == generation => {
                    return CommitWait::Done(reply.result);
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => break,
                // The worker left its loop before it took the commit.
                Err(RecvTimeoutError::Disconnected) => return CommitWait::Done(Err(self.lost())),
            }
        }
        let mut mailbox = lock(&self.shared);
        if mailbox
            .edit
            .as_ref()
            .is_some_and(|(waiting, _)| *waiting == generation)
        {
            mailbox.edit = None;
            if !mailbox.has_work() {
                mailbox.posted = None;
            }
            self.last_commit.set(None);
            return CommitWait::Done(Err(FolderSessionError::DatabaseNotResponding(wait)));
        }
        CommitWait::Pending
    }

    /// True when `generation` is the last commit this worker took.
    pub(super) fn took_commit(&self, generation: u64) -> bool {
        self.last_commit.get() == Some(generation)
    }

    /// The answer to the commit `generation`, without waiting.
    pub(super) fn commit_reply(
        &self,
        generation: u64,
    ) -> Option<Result<EditAnswer, FolderSessionError>> {
        loop {
            match self.edit_replies.try_recv() {
                Ok(reply) if reply.generation == generation => return Some(reply.result),
                Ok(_) => {}
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(Err(self.lost())),
            }
        }
    }

    /// Answers a state read, waiting up to `wait`. A late answer is dropped by the next read.
    pub(super) fn read(
        &self,
        read: StateRead,
        wait: Duration,
    ) -> Result<StateAnswer, FolderSessionError> {
        let generation = self.read_generation.get() + 1;
        self.read_generation.set(generation);
        {
            let mut mailbox = lock(&self.shared);
            mailbox.read = Some((generation, read));
            mailbox.post();
        }
        self.shared.1.notify_one();
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.read_replies.recv_timeout(left) {
                Ok(reply) if reply.generation == generation => return reply.result,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(FolderSessionError::DatabaseNotResponding(wait));
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.lost()),
            }
        }
    }

    pub(super) fn is_gone(&self) -> bool {
        lock(&self.shared).gone
    }

    /// Why no answer will come: the worker's failed open, or the worker stopped.
    fn lost(&self) -> FolderSessionError {
        match &lock(&self.shared).failed {
            Some(reason) => FolderSessionError::DatabaseWorkerOpen(reason.clone()),
            None => stopped(),
        }
    }

    /// A grid request the worker will not answer: an answer with the failed open, so the grid
    /// shows it instead of sending again every frame; otherwise lost (`Err`).
    fn grid_lost(&self, generation: u64) -> Result<GridReply, ()> {
        match lock(&self.shared).failed.clone() {
            Some(reason) => Ok(GridReply {
                generation,
                result: Err(FolderSessionError::DatabaseWorkerOpen(reason)),
            }),
            None => Err(()),
        }
    }

    /// When the oldest request the worker has not answered was sent; `None` when it has
    /// answered everything (or left its loop).
    pub(super) fn waiting_since(&self) -> Option<Instant> {
        let mailbox = lock(&self.shared);
        if mailbox.gone {
            return None;
        }
        mailbox.taken.or(mailbox.posted)
    }

    /// Replaces any page request still waiting.
    pub(super) fn request(&self, generation: u64, job: PageJob) {
        {
            let mut mailbox = lock(&self.shared);
            mailbox.page = Some((generation, job));
            mailbox.post();
        }
        self.shared.1.notify_one();
    }

    /// Replaces any grid request still waiting.
    pub(super) fn request_grid(&self, generation: u64, ask: GridAsk) {
        {
            let mut mailbox = lock(&self.shared);
            mailbox.grid = Some((generation, ask));
            mailbox.post();
        }
        self.shared.1.notify_one();
    }

    /// The grid reply for `generation`, waiting up to `wait`; older replies are dropped.
    /// `Err` when the worker left its loop, so no answer will come.
    pub(super) fn grid_reply(
        &self,
        generation: u64,
        wait: Duration,
    ) -> Option<Result<GridReply, ()>> {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.grid_replies.recv_timeout(left) {
                Ok(reply) if reply.generation == generation => return Some(Ok(reply)),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return self.is_gone().then(|| self.grid_lost(generation));
                }
                Err(RecvTimeoutError::Disconnected) => return Some(self.grid_lost(generation)),
            }
        }
    }

    /// Replaces a request of the same per-frame read still waiting.
    pub(super) fn request_frame(&self, generation: u64, ask: FrameAsk) {
        {
            let mut mailbox = lock(&self.shared);
            mailbox
                .frames
                .retain(|(_, waiting)| !waiting.same_read(&ask));
            mailbox.frames.push((generation, ask));
            mailbox.post();
        }
        self.shared.1.notify_one();
    }

    /// The next per-frame reply, waiting up to `wait`.
    pub(super) fn frame_reply(&self, wait: Duration) -> FramePoll {
        match self.frame_replies.recv_timeout(wait) {
            Ok(reply) => FramePoll::Reply(reply),
            Err(RecvTimeoutError::Timeout) if !self.is_gone() => FramePoll::Waiting,
            Err(_) => FramePoll::Lost(lock(&self.shared).failed.clone()),
        }
    }

    pub(super) fn begin_scan_listing(&self) {
        self.control(Control::Begin);
    }

    pub(super) fn list_scanned(&self, paths: &[String]) {
        self.control(Control::List(paths.to_vec()));
    }

    pub(super) fn end_scan_listing(&self) {
        self.control(Control::End);
    }

    fn control(&self, control: Control) {
        {
            let mut mailbox = lock(&self.shared);
            mailbox.controls.push_back(control);
            mailbox.post();
        }
        self.shared.1.notify_one();
    }

    /// The reply for `generation`, waiting up to `wait`; older replies are dropped. A worker
    /// that stopped answers with an error.
    pub(super) fn reply(&self, generation: u64, wait: Duration) -> Option<PageReply> {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.replies.recv_timeout(left) {
                Ok(reply) if reply.generation == generation => return Some(reply),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {
                    return Some(PageReply {
                        generation,
                        result: Err(self.lost()),
                    });
                }
            }
        }
    }

    #[cfg(feature = "fault-injection")]
    pub(super) fn hold(&self, held: bool) {
        lock(&self.shared).held = held;
        self.shared.1.notify_all();
    }

    #[cfg(feature = "fault-injection")]
    pub(super) fn stall_edits(&self, stalled: bool) {
        lock(&self.shared).stall_edits = stalled;
        self.shared.1.notify_all();
    }

    #[cfg(feature = "fault-injection")]
    pub(super) fn stall_stop(&self) -> WorkerStopGate {
        lock(&self.shared).stall_stop = true;
        WorkerStopGate {
            shared: Arc::clone(&self.shared),
        }
    }
}

/// Test hook result: while this gate lives, the worker does not stop, so whatever stops it
/// (a folder close) waits. Dropping the gate lets it stop.
#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub struct WorkerStopGate {
    shared: Shared,
}

#[cfg(feature = "fault-injection")]
impl Drop for WorkerStopGate {
    fn drop(&mut self) {
        lock(&self.shared).stall_stop = false;
        self.shared.1.notify_all();
    }
}

impl Drop for PageWorker {
    /// Stops the thread and waits for it, so its connection is closed on return.
    fn drop(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.1.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, Mailbox> {
    shared.0.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn stopped() -> FolderSessionError {
    FolderSessionError::StateIo(std::io::Error::other("the database worker stopped"))
}

struct Senders {
    pages: Sender<PageReply>,
    reads: Sender<ReadReply>,
    edits: Sender<EditReply>,
    grid: Sender<GridReply>,
    frames: Sender<FrameReply>,
}

fn run(seed: SessionSeed, shared: &Shared, senders: &Senders) {
    // The worker only reads; its connection writes nothing but `temp`.
    let mut session = match seed.open(SqliteDurability::Full) {
        Ok(session) => session,
        Err(error) => {
            let mut mailbox = lock(shared);
            mailbox.failed = Some(crate::summaries::folder_error(error));
            mailbox.gone = true;
            return;
        }
    };
    loop {
        let (controls, edit, read, page, grid, frames) = {
            let mut mailbox = lock(shared);
            // The batch taken last is answered.
            mailbox.taken = None;
            loop {
                #[cfg(feature = "fault-injection")]
                let held = mailbox.held;
                #[cfg(not(feature = "fault-injection"))]
                let held = false;
                #[cfg(feature = "fault-injection")]
                let stop = mailbox.stop && !mailbox.stall_stop;
                #[cfg(not(feature = "fault-injection"))]
                let stop = mailbox.stop;
                if stop {
                    mailbox.gone = true;
                    return;
                }
                let work = mailbox.has_work();
                if !held && work {
                    break;
                }
                if !work {
                    mailbox.posted = None;
                }
                mailbox = shared
                    .1
                    .wait(mailbox)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            mailbox.taken = mailbox.posted.take();
            (
                std::mem::take(&mut mailbox.controls),
                mailbox.edit.take(),
                mailbox.read.take(),
                mailbox.page.take(),
                mailbox.grid.take(),
                std::mem::take(&mut mailbox.frames),
            )
        };
        for control in controls {
            let applied = match control {
                Control::Begin => session.begin_scan_listing(),
                Control::List(paths) => session.list_scanned_photos(&paths),
                Control::End => session.end_scan_listing(),
            };
            // Listing photos the window does not list would show unchecked photos: stop, and
            // the next page load starts a worker with the window's limit.
            if applied.is_err() {
                lock(shared).gone = true;
                return;
            }
        }
        if let Some((generation, edit)) = edit {
            #[cfg(feature = "fault-injection")]
            {
                let mut mailbox = lock(shared);
                while mailbox.stall_edits && !mailbox.stop {
                    mailbox = shared
                        .1
                        .wait(mailbox)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            let result = worker_edits::answer(&mut session, edit);
            if senders
                .edits
                .send(EditReply { generation, result })
                .is_err()
            {
                lock(shared).gone = true;
                return;
            }
        }
        if let Some((generation, read)) = read {
            let result = worker_reads::answer(&session, read);
            if senders
                .reads
                .send(ReadReply { generation, result })
                .is_err()
            {
                lock(shared).gone = true;
                return;
            }
        }
        if let Some((generation, job)) = page {
            let result = page_answer::answer(&session, &job);
            if senders
                .pages
                .send(PageReply { generation, result })
                .is_err()
            {
                lock(shared).gone = true;
                return;
            }
        }
        if let Some((generation, ask)) = grid {
            let result = worker_grid::answer(&session, ask);
            if senders.grid.send(GridReply { generation, result }).is_err() {
                lock(shared).gone = true;
                return;
            }
        }
        for (generation, ask) in frames {
            let result = worker_frame::answer(&session, ask);
            if senders
                .frames
                .send(FrameReply { generation, result })
                .is_err()
            {
                lock(shared).gone = true;
                return;
            }
        }
    }
}
