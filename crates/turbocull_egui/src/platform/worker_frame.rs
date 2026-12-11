//! Per-frame reads through the database worker (plan B5f-5b-2): the job targets' naming
//! fields for the name and leaf examples of the file-job tools, and the local-copy sync status
//! of the folder bar, the idle sync and the discard prompt. They are read every frame, so the
//! window never waits for them longer than a short bounded time: the session keeps the latest
//! answer of each read, the caller says when it wants a fresh one, and a later frame adopts
//! the answer. At most one request of each read is in the worker's mailbox. Replies carry
//! the request's generation; [`FolderSession::forget_frame_reads`] (a commit through the
//! worker, an adopted sync or job state) drops every answer and every request in flight.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use turbocull_core::db::SyncStatus;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::transfer::TransferPhoto;

use super::{FolderSession, FolderSessionError};

#[derive(Debug)]
pub(super) enum FrameAsk {
    SyncStatus,
    TransferPreview(Vec<PhotoRecordKey>),
}

impl FrameAsk {
    /// Requests of the same read replace each other in the mailbox.
    pub(super) fn same_read(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

#[derive(Debug)]
pub(super) enum FrameAnswer {
    SyncStatus(SyncStatus),
    TransferPreview(Vec<TransferPhoto>),
}

pub(super) struct FrameReply {
    pub(super) generation: u64,
    pub(super) result: Result<FrameAnswer, FolderSessionError>,
}

/// What a look for a per-frame answer found.
pub(super) enum FramePoll {
    Reply(FrameReply),
    Waiting,
    /// The worker left its loop: why it failed to open, if it did.
    Lost(Option<String>),
}

/// Runs on the worker thread, on the worker's connection.
pub(super) fn answer(
    session: &FolderSession,
    ask: FrameAsk,
) -> Result<FrameAnswer, FolderSessionError> {
    match ask {
        FrameAsk::SyncStatus => session.sync_status().map(FrameAnswer::SyncStatus),
        FrameAsk::TransferPreview(keys) => session
            .transfer_preview(&keys)
            .map(FrameAnswer::TransferPreview),
    }
}

/// The latest answer of one per-frame read.
#[derive(Clone, Debug)]
pub struct Fetched<T> {
    /// The answer, or the error as text.
    pub value: Result<T, String>,
    /// When it arrived.
    pub at: Instant,
}

struct Slot<K, T> {
    asked: Option<(u64, K)>,
    answer: Option<(K, Fetched<T>)>,
}

impl<K, T> Default for Slot<K, T> {
    fn default() -> Self {
        Self {
            asked: None,
            answer: None,
        }
    }
}

impl<K, T> Slot<K, T> {
    fn forget(&mut self) {
        self.asked = None;
        self.answer = None;
    }

    /// Takes `reply` when it answers this slot's request.
    fn adopt(
        &mut self,
        reply: &mut Option<FrameReply>,
        take: impl FnOnce(FrameAnswer) -> Option<T>,
    ) {
        let Some((generation, _)) = &self.asked else {
            return;
        };
        if reply
            .as_ref()
            .is_none_or(|reply| reply.generation != *generation)
        {
            return;
        }
        let (Some((_, key)), Some(reply)) = (self.asked.take(), reply.take()) else {
            return;
        };
        let value = reply
            .result
            .and_then(|answer| take(answer).ok_or(FolderSessionError::DatabaseNotOpen))
            .map_err(crate::summaries::folder_error);
        self.answer = Some((
            key,
            Fetched {
                value,
                at: Instant::now(),
            },
        ));
    }

    /// The worker is gone: a failed open answers the request; otherwise it is sent again.
    fn lose(&mut self, reason: Option<&String>) {
        let Some((_, key)) = self.asked.take() else {
            return;
        };
        if let Some(reason) = reason {
            let error = FolderSessionError::DatabaseWorkerOpen(reason.clone());
            self.answer = Some((
                key,
                Fetched {
                    value: Err(crate::summaries::folder_error(error)),
                    at: Instant::now(),
                },
            ));
        }
    }
}

/// The session's per-frame reads; lives in the worker slot.
#[derive(Default)]
pub(super) struct FrameReads {
    generation: Cell<u64>,
    sync: RefCell<Slot<(), SyncStatus>>,
    preview: RefCell<Slot<Vec<PhotoRecordKey>, Vec<TransferPhoto>>>,
}

impl FrameReads {
    fn adopt(&self, reply: FrameReply) {
        let mut reply = Some(reply);
        self.sync
            .borrow_mut()
            .adopt(&mut reply, |answer| match answer {
                FrameAnswer::SyncStatus(status) => Some(status),
                FrameAnswer::TransferPreview(_) => None,
            });
        self.preview
            .borrow_mut()
            .adopt(&mut reply, |answer| match answer {
                FrameAnswer::TransferPreview(photos) => Some(photos),
                FrameAnswer::SyncStatus(_) => None,
            });
    }

    pub(super) fn lose(&self, reason: Option<&String>) {
        self.sync.borrow_mut().lose(reason);
        self.preview.borrow_mut().lose(reason);
    }

    fn waiting(&self) -> bool {
        self.sync.borrow().asked.is_some() || self.preview.borrow().asked.is_some()
    }
}

impl FolderSession {
    /// The latest local-copy sync status the worker answered. Asks again when none is known
    /// or `refresh` wants a fresh one and none is on its way; waits up to `wait` only when
    /// nothing is known yet. `None`: not answered yet.
    pub fn frame_sync_status(
        &self,
        refresh: impl FnOnce(&Fetched<SyncStatus>) -> bool,
        wait: Duration,
    ) -> Option<Fetched<SyncStatus>> {
        self.frame_read(
            |reads| &reads.sync,
            &(),
            || FrameAsk::SyncStatus,
            refresh,
            wait,
        )
    }

    /// [`Self::transfer_preview`] of `keys` as a per-frame read (see
    /// [`Self::frame_sync_status`]). An answer for other keys is never returned. Not a use of
    /// the database for the idle close: a shown example does not keep the drive awake.
    pub fn frame_transfer_preview(
        &self,
        keys: &[PhotoRecordKey],
        refresh: impl FnOnce(&Fetched<Vec<TransferPhoto>>) -> bool,
        wait: Duration,
    ) -> Option<Fetched<Vec<TransferPhoto>>> {
        self.frame_read(
            |reads| &reads.preview,
            &keys.to_vec(),
            || FrameAsk::TransferPreview(keys.to_vec()),
            refresh,
            wait,
        )
    }

    /// Drops every per-frame answer and request in flight: the database changed.
    pub fn forget_frame_reads(&self) {
        let reads = &self.pages.frames;
        reads.sync.borrow_mut().forget();
        reads.preview.borrow_mut().forget();
    }

    /// True while a per-frame read waits for the worker, so the window repaints to adopt it.
    /// Adopts the answers that arrived first.
    pub fn frame_read_waiting(&self) -> bool {
        self.collect_frame_replies(None, Duration::ZERO);
        self.pages.frames.waiting()
    }

    fn frame_read<K: Clone + PartialEq, T: Clone>(
        &self,
        slot: impl Fn(&FrameReads) -> &RefCell<Slot<K, T>>,
        key: &K,
        ask: impl FnOnce() -> FrameAsk,
        refresh: impl FnOnce(&Fetched<T>) -> bool,
        wait: Duration,
    ) -> Option<Fetched<T>> {
        let reads = &self.pages.frames;
        self.collect_frame_replies(None, Duration::ZERO);
        let (send, known) = {
            let slot = slot(reads).borrow();
            let known = slot
                .answer
                .as_ref()
                .filter(|(answered, _)| answered == key)
                .map(|(_, fetched)| fetched.clone());
            let on_its_way = slot.asked.as_ref().is_some_and(|(_, asked)| asked == key);
            (!on_its_way && known.as_ref().is_none_or(refresh), known)
        };
        if send {
            let generation = reads.generation.get() + 1;
            reads.generation.set(generation);
            match self.page_worker() {
                Ok(worker) => {
                    worker.request_frame(generation, ask());
                    slot(reads).borrow_mut().asked = Some((generation, key.clone()));
                }
                Err(error) => {
                    let fetched = Fetched {
                        value: Err(crate::summaries::folder_error(error)),
                        at: Instant::now(),
                    };
                    let mut slot = slot(reads).borrow_mut();
                    slot.asked = None;
                    slot.answer = Some((key.clone(), fetched.clone()));
                    return Some(fetched);
                }
            }
            if known.is_none() {
                self.collect_frame_replies(Some(generation), wait);
            }
        }
        let slot = slot(reads).borrow();
        slot.answer
            .as_ref()
            .filter(|(answered, _)| answered == key)
            .map(|(_, fetched)| fetched.clone())
    }

    /// Adopts the replies that arrived; with `until`, waits up to `wait` for that one.
    fn collect_frame_replies(&self, until: Option<u64>, wait: Duration) {
        let reads = &self.pages.frames;
        let deadline = Instant::now() + wait;
        loop {
            let poll = match self.pages.borrow().as_ref() {
                Some(worker) => {
                    worker.frame_reply(deadline.saturating_duration_since(Instant::now()))
                }
                None => FramePoll::Lost(None),
            };
            match poll {
                FramePoll::Reply(reply) => {
                    let done = until == Some(reply.generation);
                    reads.adopt(reply);
                    if done {
                        return;
                    }
                }
                FramePoll::Waiting => return,
                FramePoll::Lost(reason) => {
                    reads.lose(reason.as_ref());
                    return;
                }
            }
        }
    }
}
