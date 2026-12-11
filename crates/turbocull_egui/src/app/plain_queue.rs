//! The plain-job queue (design PLF-14, PLF-18): one plain copy, move or rename runs at a
//! time; up to [`MAX_WAITING`] more wait in the job strip with **Cancel** and start in order.
//! Culling copy/move/rename jobs do not use it; they run beside plain jobs (OWN-2026-12-01-f).

use super::plain_jobs::PlainChoice;
use crate::*;
use std::path::Path;
use turbocull_egui::platform::locations::display_name;
use turbocull_egui::platform::plain::InterruptedJob;

/// At most this many plain jobs wait; the next one is refused (queues must be bounded).
pub(crate) const MAX_WAITING: usize = 100;

/// Why a job asked for with a full queue does not start.
pub(crate) fn queue_full() -> String {
    format!(
        "{MAX_WAITING} file operations already wait; start this one when one of them ends. Nothing was changed."
    )
}

/// A plain job asked for in the **File operations** dialog, frozen with its fields, so a
/// later start and the answers to its questions run the same job.
#[derive(Clone, Debug)]
pub(crate) struct PlainRequest {
    pub(crate) choice: PlainChoice,
    pub(crate) source: PathBuf,
    pub(crate) target: PathBuf,
    pub(crate) template: String,
    pub(crate) sequence_start: u64,
    /// Started from the queue: a refusal goes to the job strip, not to the dialog.
    pub(crate) queued: bool,
}

/// What a waiting entry runs.
pub(crate) enum Waiting {
    Run(PlainRequest),
    /// **Finish** (`true`) or **Roll Back** of an interrupted job.
    Resolve(InterruptedJob, bool),
}

pub(crate) struct QueuedPlain {
    /// From the conversion ID counter, like running jobs.
    pub(crate) id: u64,
    pub(crate) work: Waiting,
}

impl PlainRequest {
    pub(crate) fn title(&self) -> String {
        format!("{} of {}", self.choice.label(), display_name(&self.source))
    }
}

impl Waiting {
    fn kind(&self) -> TransferKind {
        match self {
            Self::Run(request) => request.choice.kind(),
            Self::Resolve(job, _) => job.kind,
        }
    }

    fn source(&self) -> &Path {
        match self {
            Self::Run(request) => &request.source,
            Self::Resolve(job, _) => &job.source,
        }
    }

    pub(crate) fn title(&self) -> String {
        match self {
            Self::Run(request) => request.title(),
            Self::Resolve(job, finish) => format!(
                "{} the {} of {}",
                if *finish { "Finishing" } else { "Rolling back" },
                PlainChoice::of(job.kind, job.renames).label(),
                display_name(&job.source)
            ),
        }
    }
}

impl DesktopApp {
    /// A plain job runs, or one of its questions waits for an answer.
    pub(crate) fn plain_busy(&self) -> bool {
        self.plain_running()
            || self.plain.edits_question.is_some()
            || self.plain.collision_question.is_some()
            || self.plain.tie_question.is_some()
    }

    pub(crate) fn plain_queued(&self) -> bool {
        !self.plain.queue.is_empty()
    }

    /// `work` must wait: another plain job runs or asks, older jobs wait, or it is a Move or
    /// Rename whose source a conversion reads (EXP-38).
    pub(crate) fn plain_must_wait(&self, work: &Waiting) -> bool {
        self.plain_busy() || self.plain_queued() || self.waits_for_conversion(work)
    }

    fn waits_for_conversion(&self, work: &Waiting) -> bool {
        work.kind() != TransferKind::Copy && self.conversion_reads(work.source())
    }

    /// Adds `work` to the queue; gives it back when the queue is full.
    pub(crate) fn queue_plain(&mut self, work: Waiting) -> Result<(), Waiting> {
        if self.plain.queue.len() >= MAX_WAITING {
            return Err(work);
        }
        self.next_conversion_id += 1;
        self.plain.queue.push_back(QueuedPlain {
            id: self.next_conversion_id,
            work,
        });
        Ok(())
    }

    /// Each frame: starts the oldest waiting job once no plain job runs or asks. Jobs start
    /// in the order asked; a Move or Rename at the head waits for the conversion of its
    /// source, and the jobs after it wait too.
    pub(crate) fn check_plain_queue(&mut self) {
        if self.plain_busy() {
            return;
        }
        let Some(head) = self.plain.queue.front() else {
            return;
        };
        if self.waits_for_conversion(&head.work) {
            return;
        }
        let Some(next) = self.plain.queue.pop_front() else {
            return;
        };
        match next.work {
            Waiting::Run(request) => {
                self.forget_plain_answers();
                self.run_plain_request(request);
            }
            Waiting::Resolve(job, finish) => self.run_resolve(job, finish),
        }
    }

    /// **Cancel** in the job strip: the job leaves the queue; nothing was changed. An
    /// interrupted job stays in the journal and is offered again at the next start.
    pub(crate) fn cancel_queued_plain(&mut self, id: u64) {
        let Some(index) = self.plain.queue.iter().position(|queued| queued.id == id) else {
            return;
        };
        if let Some(queued) = self.plain.queue.remove(index) {
            self.plain.message = Some(format!(
                "{} was removed from the queue; nothing was changed.",
                queued.work.title()
            ));
        }
    }

    /// Drops every waiting job (an app close that does not wait for them).
    pub(crate) fn drop_plain_queue(&mut self) {
        self.plain.queue.clear();
    }

    /// Job strip rows of the waiting jobs: `(id, text)`.
    pub(crate) fn queued_plain_rows(&self) -> Vec<(u64, String)> {
        self.plain
            .queue
            .iter()
            .enumerate()
            .map(|(index, queued)| {
                let reason = if index == 0 && self.waits_for_conversion(&queued.work) {
                    "waits for the JPEG conversion of its source folder"
                } else {
                    "waits for the file operation before it"
                };
                (queued.id, format!("{}: {reason}", queued.work.title()))
            })
            .collect()
    }
}
