//! **Tools > File operations...** (design 10.5): a whole-folder plain Copy, Move, Rename,
//! Copy + Rename or Move + Rename of a folder other than the open one (PLF-01, PLF-04,
//! PLF-06), its status-only window and job strip row (PLF-02), and **Interrupted file
//! operation** with **Finish** / **Roll Back** at the next start (PLF-16).

use super::conversion_window::{ConversionReport, StatusWindow};
use super::plain_queue::{PlainRequest, QueuedPlain, Waiting, queue_full};
use super::plain_text::{plain_error, report_text};
use crate::commands::Tool;
use crate::pickers::{PLAIN_SOURCE, PLAIN_TARGET};
use crate::*;
use std::collections::VecDeque;
use std::path::Path;
use turbocull_core::transfer::{CollisionPolicy, DecisionChoice};
use turbocull_egui::platform::locations::{display_name, plain_path, same_folder};
use turbocull_egui::platform::plain::{
    InterruptedJob, PlainCollision, PlainError, PlainEvent, PlainOperation, PlainReport, PlainWork,
    SourceDecisions, interrupted_jobs, lock_folders, lock_source, spawn_plain,
};
use turbocull_egui::platform::transfer::TransferProgress;

pub(crate) const DIALOG_TITLE: &str = "File operations";
pub(crate) const INTERRUPTED_TITLE: &str = "Interrupted file operation";
pub(crate) const EDITS_TITLE: &str = "Newer decisions on this computer";
pub(crate) const COLLISIONS_TITLE: &str = "Names already taken";
pub(crate) const TIES_TITLE: &str = "Different decisions found";

/// The job the **File operations** dialog runs (PLF-01; Convert has its own dialog).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PlainChoice {
    #[default]
    Copy,
    Move,
    Rename,
    CopyRename,
    MoveRename,
}

impl PlainChoice {
    pub(crate) const ALL: [Self; 5] = [
        Self::Copy,
        Self::Move,
        Self::Rename,
        Self::CopyRename,
        Self::MoveRename,
    ];

    pub(super) fn of(kind: TransferKind, renames: bool) -> Self {
        match (kind, renames) {
            (TransferKind::Rename, _) => Self::Rename,
            (TransferKind::Move, false) => Self::Move,
            (TransferKind::Move, true) => Self::MoveRename,
            (TransferKind::Copy, false) => Self::Copy,
            (TransferKind::Copy, true) => Self::CopyRename,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Move => "Move",
            Self::Rename => "Rename",
            Self::CopyRename => "Copy + Rename",
            Self::MoveRename => "Move + Rename",
        }
    }

    pub(super) fn kind(self) -> TransferKind {
        match self {
            Self::Copy | Self::CopyRename => TransferKind::Copy,
            Self::Move | Self::MoveRename => TransferKind::Move,
            Self::Rename => TransferKind::Rename,
        }
    }

    pub(super) fn renames(self) -> bool {
        !matches!(self, Self::Copy | Self::Move)
    }
}

/// The dialog's job, file-name template and sequence start (the Section 10.4 naming fields).
pub(crate) struct PlainForm {
    pub(crate) choice: PlainChoice,
    pub(crate) template: String,
    pub(crate) sequence_start: u64,
}

impl Default for PlainForm {
    fn default() -> Self {
        Self {
            choice: PlainChoice::Copy,
            template: "{date}_{seq:4}".into(),
            sequence_start: 1,
        }
    }
}

/// Plain jobs, their dialog and the interrupted jobs found at this start.
#[derive(Default)]
pub(crate) struct PlainJobs {
    /// The plain-job journal (design ARC-35); `None` refuses plain jobs.
    pub(crate) journal: Option<PathBuf>,
    /// The journal was read for interrupted jobs at this start.
    checked: bool,
    pub(crate) dialog: bool,
    pub(crate) source: String,
    pub(crate) target: String,
    pub(crate) form: PlainForm,
    /// Why the dialog's job did not start.
    pub(crate) error: Option<String>,
    /// The read-only source with newer local edits that **Use Edits on This Computer** /
    /// **Use Folder Database** / **Cancel** asks about (PLF-10).
    pub(crate) edits_question: Option<PathBuf>,
    /// The answer the next start of the dialog's job uses.
    source_decisions: Option<SourceDecisions>,
    /// Taken names that **Skip** / **Overwrite** / **Rename** / **Cancel** asks about once
    /// for the whole job, with **Skip** / **Replace** for the same photos (PLF-11..PLF-13).
    pub(crate) collision_question: Option<Vec<PlainCollision>>,
    /// The same-photo choice shown while the question also lists other taken names.
    pub(crate) same_choice: CollisionPolicy,
    /// The collision answers the next start of the dialog's job uses.
    collisions: Option<CollisionPolicy>,
    same_photos: Option<CollisionPolicy>,
    /// Replaced same photos whose decisions differ at the same edit time: **Different
    /// decisions found** (PLF-13, WC-6).
    pub(crate) tie_question: Option<Vec<PlainCollision>>,
    /// The tie answer the next start of the dialog's job uses.
    decisions: Option<DecisionChoice>,
    /// The job that runs or asks now; an answer to its question runs it again.
    pub(crate) current: Option<PlainRequest>,
    /// Jobs that wait for the running one, oldest first (PLF-14).
    pub(crate) queue: VecDeque<QueuedPlain>,
    pub(crate) jobs: Vec<PlainJob>,
    /// Interrupted jobs that wait for **Finish** or **Roll Back**; **Later** asks again at
    /// the next start.
    pub(crate) interrupted: Vec<InterruptedJob>,
    /// How the last plain job ended, for the job strip.
    pub(crate) message: Option<String>,
    pub(crate) failure: Option<String>,
}

pub(crate) struct PlainJob {
    /// From the conversion ID counter, so status and report windows never share an ID.
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(super) source: PathBuf,
    pub(super) destination: PathBuf,
    receiver: Receiver<PlainEvent>,
    pub(crate) cancellation: CancellationToken,
    pub(crate) progress: TransferProgress,
    pub(super) clock: JobClock,
    pub(crate) window: StatusWindow,
    /// The interrupted job this Finish or Roll Back resolves; offered again if it is refused.
    resolving: Option<InterruptedJob>,
}

/// What the user asked of plain jobs this frame.
#[derive(Clone, Copy, Default)]
pub(crate) struct PlainActions {
    pub(super) start: bool,
    pub(super) close_dialog: bool,
    pub(super) cancel: Option<u64>,
    pub(super) pause: Option<u64>,
    /// **Cancel** of a waiting job.
    pub(super) cancel_queued: Option<u64>,
    pub(super) show: Option<u64>,
    pub(super) hide: Option<u64>,
    /// **Finish** (`true`) or **Roll Back** for the first interrupted job.
    pub(super) resolve: Option<bool>,
    pub(super) later: bool,
    /// The answer to the read-only source question; starts the dialog's job again.
    pub(super) source_decisions: Option<SourceDecisions>,
    /// The answers to the taken-names question; each starts the dialog's job again.
    pub(super) collisions: Option<CollisionPolicy>,
    pub(super) same_photos: Option<CollisionPolicy>,
    /// The answer to **Different decisions found**; starts the dialog's job again.
    pub(super) decisions: Option<DecisionChoice>,
    pub(super) cancel_question: bool,
}

/// One job strip row.
pub(crate) struct PlainRow {
    pub(super) cancellation: CancellationToken,
    pub(super) id: u64,
    pub(super) fraction: f32,
    pub(super) text: String,
    pub(super) hidden: bool,
}

pub(super) fn progress_line(
    title: &str,
    progress: TransferProgress,
    active: Duration,
) -> (f32, String) {
    use turbocull_egui::job_speed::{format_bytes, progress_text};
    if progress.files_total == 0 {
        return (0.0, format!("{title}: reading the source folder..."));
    }
    let fraction = if progress.bytes_total == 0 {
        progress.files_done as f32 / progress.files_total as f32
    } else {
        progress.bytes_done as f32 / progress.bytes_total as f32
    };
    let text = format!(
        "{title}: {} of {} files, {} of {} ({})",
        progress.files_done,
        progress.files_total,
        format_bytes(progress.bytes_done),
        format_bytes(progress.bytes_total),
        progress_text(crate::app::file_jobs::transfer_amount(progress), active)
    );
    (fraction, text)
}

pub(super) fn location(path: &Path) -> String {
    plain_path(path).display().to_string()
}

impl DesktopApp {
    pub(crate) fn plain_running(&self) -> bool {
        !self.plain.jobs.is_empty()
    }

    /// Cancels every plain job (a forced quit); finished files are kept.
    pub(crate) fn cancel_plain_jobs(&self) {
        for job in &self.plain.jobs {
            job.cancellation.cancel();
        }
    }

    /// Reads the journal once per start for jobs that did not end (PLF-16).
    pub(super) fn check_plain_journal(&mut self) {
        if std::mem::replace(&mut self.plain.checked, true) {
            return;
        }
        let Some(journal) = self.plain.journal.clone() else {
            return;
        };
        match interrupted_jobs(&journal) {
            Ok(jobs) => self.plain.interrupted = jobs,
            Err(error) => self.record_problem(
                ProblemKind::DatabaseFailed,
                format!(
                    "The file operation journal could not be read: {}",
                    plain_error(error)
                ),
                Some(journal.display().to_string()),
            ),
        }
    }

    /// Starts the dialog's job. For the open folder the culling command opens instead, so
    /// its decisions go with the photos (PLF-01).
    pub(crate) fn start_plain_job(&mut self) {
        self.plain.error = None;
        let choice = self.plain.form.choice;
        let renaming = choice == PlainChoice::Rename;
        let source = PathBuf::from(self.plain.source.trim());
        let target = PathBuf::from(self.plain.target.trim());
        if !source.is_absolute() || (!renaming && !target.is_absolute()) {
            self.plain.error = Some(if renaming {
                "Enter the full path of the source folder.".into()
            } else {
                "Enter the full path of both folders.".into()
            });
            return;
        }
        let open = self
            .folder
            .as_ref()
            .map(|folder| folder.folder().to_path_buf());
        if open.is_some_and(|open| {
            source
                .canonicalize()
                .is_ok_and(|source| same_folder(&source, &open))
        }) {
            self.plain.dialog = false;
            if choice.renames() {
                self.name_template = self.plain.form.template.clone();
                self.sequence_start = self.plain.form.sequence_start;
            }
            let tool = match choice.kind() {
                TransferKind::Rename => Tool::Rename,
                kind => {
                    self.destination_path = self.plain.target.trim().to_owned();
                    self.rename_during_transfer = choice.renames();
                    if kind == TransferKind::Move {
                        Tool::Move
                    } else {
                        Tool::Copy
                    }
                }
            };
            self.open_tool(tool);
            return;
        }
        if choice.renames()
            && let Err(error) = NameTemplate::parse(&self.plain.form.template)
        {
            self.plain.error = Some(naming_error(error));
            return;
        }
        let request = PlainRequest {
            choice,
            source: source.clone(),
            target: target.clone(),
            template: self.plain.form.template.clone(),
            sequence_start: self.plain.form.sequence_start,
            queued: false,
        };
        let accepted = if self.plain_must_wait(&Waiting::Run(request.clone())) {
            let queued = PlainRequest {
                queued: true,
                ..request
            };
            match self.queue_plain(Waiting::Run(queued)) {
                Ok(()) => true,
                Err(_) => {
                    self.plain.error = Some(queue_full());
                    false
                }
            }
        } else {
            self.forget_plain_answers();
            self.run_plain_request(request)
        };
        if accepted {
            self.remember_path(&PLAIN_SOURCE, &source);
            if !renaming {
                self.remember_path(&PLAIN_TARGET, &target);
            }
            if choice.renames() {
                let template = self.plain.form.template.clone();
                self.remember_templates(None, Some(&template));
            }
            self.plain.dialog = false;
        }
    }

    /// Runs `request` now; false when it could not start.
    pub(super) fn run_plain_request(&mut self, request: PlainRequest) -> bool {
        let naming = if request.choice.renames() {
            match NameTemplate::parse(&request.template) {
                Ok(template) => Some(template),
                Err(error) => {
                    self.refuse_plain(&request, naming_error(error));
                    return false;
                }
            }
        } else {
            None
        };
        let locks = self
            .lock_directory
            .clone()
            .or_else(platform::default_lock_directory);
        let (Some(journal), Some(locks)) = (self.plain.journal.clone(), locks) else {
            let text = "Cannot locate the application data folder; nothing was changed.";
            self.refuse_plain(&request, text.into());
            return false;
        };
        let locked = if request.choice == PlainChoice::Rename {
            lock_source(&request.source, &locks)
        } else {
            lock_folders(&request.source, &request.target, &locks)
        };
        let folders = match locked {
            Ok(folders) => folders,
            Err(error) => {
                self.refuse_plain(&request, plain_error(error));
                return false;
            }
        };
        let title = format!(
            "{} of {}",
            request.choice.label(),
            display_name(folders.source())
        );
        let (from, to) = (
            folders.source().to_path_buf(),
            folders.destination().to_path_buf(),
        );
        let operation = PlainOperation {
            kind: request.choice.kind(),
            naming,
            sequence_start: request.sequence_start,
            read_only_source: self.settings.read_only_source,
            source_decisions: self.plain.source_decisions,
            collisions: self.plain.collisions,
            same_photos: self.plain.same_photos,
            decisions: self.plain.decisions,
        };
        self.plain.current = Some(request);
        let started = self.start_plain(
            PlainWork::Run(folders, operation),
            title,
            (from, to),
            (journal, locks),
            None,
        );
        if !started {
            self.plain.current = None;
        }
        started
    }

    /// Why `request` did not start: in the dialog, or for a job from the queue in the job
    /// strip and the Problems log. Nothing was changed.
    fn refuse_plain(&mut self, request: &PlainRequest, text: String) {
        self.plain.current = None;
        self.forget_plain_answers();
        if request.queued {
            let text = format!("{} did not start: {text}", request.title());
            self.record_problem(ProblemKind::TransferRefused, text.clone(), None);
            self.plain.failure = Some(text);
        } else {
            self.plain.error = Some(text);
        }
    }

    /// Runs the job whose question was answered again, with the answers given so far.
    fn rerun_plain(&mut self) {
        let Some(request) = self.plain.current.clone() else {
            return;
        };
        // A refusal of the dialog's own job is shown in the dialog.
        if !self.run_plain_request(request) && self.plain.error.is_some() {
            self.plain.dialog = true;
        }
    }

    /// Runs `work` with a shown status window; false when no thread could start.
    fn start_plain(
        &mut self,
        work: PlainWork,
        title: String,
        (source, destination): (PathBuf, PathBuf),
        (journal, locks): (PathBuf, PathBuf),
        resolving: Option<InterruptedJob>,
    ) -> bool {
        let cancellation = CancellationToken::default();
        match spawn_plain(work, journal, locks, cancellation.clone()) {
            Ok(receiver) => {
                self.next_conversion_id += 1;
                self.plain.jobs.push(PlainJob {
                    id: self.next_conversion_id,
                    title,
                    source,
                    destination,
                    receiver,
                    cancellation,
                    progress: TransferProgress::default(),
                    clock: JobClock::start(Instant::now()),
                    window: StatusWindow::Shown,
                    resolving,
                });
                self.plain.message = None;
                self.plain.failure = None;
                true
            }
            Err(error) => {
                let text = format!("Cannot start the file operation: {error}");
                self.plain.error = Some(text.clone());
                self.plain.failure = Some(text);
                if let Some(job) = resolving {
                    self.plain.interrupted.insert(0, job);
                }
                false
            }
        }
    }

    /// **Finish** or **Roll Back** for the first interrupted job. It waits in the queue
    /// while another plain job runs or asks (PLF-14).
    fn resolve_interrupted(&mut self, finish: bool) {
        if self.plain.interrupted.is_empty() {
            return;
        }
        let job = self.plain.interrupted.remove(0);
        let work = Waiting::Resolve(job, finish);
        if !self.plain_must_wait(&work) {
            let Waiting::Resolve(job, finish) = work else {
                return;
            };
            self.run_resolve(job, finish);
        } else if let Err(Waiting::Resolve(job, _)) = self.queue_plain(work) {
            self.plain.interrupted.insert(0, job);
            self.plain.failure = Some(queue_full());
        }
    }

    pub(super) fn run_resolve(&mut self, job: InterruptedJob, finish: bool) {
        let locks = self
            .lock_directory
            .clone()
            .or_else(platform::default_lock_directory);
        let (Some(journal), Some(locks)) = (self.plain.journal.clone(), locks) else {
            self.plain.interrupted.insert(0, job);
            return;
        };
        let (work, verb) = if finish {
            (PlainWork::Finish(job.id.clone()), "Finishing")
        } else {
            (PlainWork::RollBack(job.id.clone()), "Rolling back")
        };
        let label = PlainChoice::of(job.kind, job.renames).label();
        let title = format!("{verb} the {label} of {}", display_name(&job.source));
        let folders = (job.source.clone(), job.destination.clone());
        self.start_plain(work, title, folders, (journal, locks), Some(job));
    }

    pub(crate) fn check_plain_jobs(&mut self, context: &eframe::egui::Context) {
        let mut ended = Vec::new();
        for job in &mut self.plain.jobs {
            job.clock
                .observe(job.cancellation.is_paused(), Instant::now());
            loop {
                match job.receiver.try_recv() {
                    Ok(PlainEvent::Progress(progress)) => job.progress = progress,
                    Ok(PlainEvent::Finished(result)) => {
                        ended.push((job.id, Some(*result)));
                        break;
                    }
                    Err(TryRecvError::Empty) => {
                        context.request_repaint_after(Duration::from_millis(100));
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        ended.push((job.id, None));
                        break;
                    }
                }
            }
        }
        for (id, result) in ended {
            self.end_plain(id, result);
        }
    }

    fn end_plain(&mut self, id: u64, result: Option<Result<PlainReport, PlainError>>) {
        let Some(index) = self.plain.jobs.iter().position(|job| job.id == id) else {
            return;
        };
        let job = self.plain.jobs.remove(index);
        let dialog_job = job.resolving.is_none();
        let took = turbocull_egui::job_speed::completion_text(
            crate::app::file_jobs::transfer_amount(job.progress),
            job.clock.active(Instant::now()),
        );
        let (message, error) = match result {
            // Nothing changed: ask, then start the dialog's job again with the answer. The
            // answers given so far stay for that start.
            Some(Err(PlainError::NewerLocalEdits(folder))) => {
                self.plain.edits_question = Some(folder);
                return;
            }
            Some(Err(PlainError::Collisions(list))) => {
                self.plain.same_choice = CollisionPolicy::Skip;
                self.plain.collision_question = Some(list);
                return;
            }
            Some(Err(PlainError::DecisionTies(list))) => {
                self.plain.tie_question = Some(list);
                return;
            }
            Some(Ok(report)) => report_text(report, &took),
            Some(Err(error)) => {
                if let Some(interrupted) = job.resolving {
                    self.plain.interrupted.insert(0, interrupted);
                }
                (None, Some(format!("Nothing was changed: {}", plain_error(error))))
            }
            None => (None, Some("The file operation stopped unexpectedly. Files already copied are kept; the next start offers Finish and Roll Back.".into())),
        };
        if dialog_job {
            // The job ended without a question: its answers are used up.
            self.forget_plain_answers();
            self.plain.current = None;
        }
        if let Some(error) = &error {
            self.record_problem(
                ProblemKind::TransferRefused,
                error.clone(),
                Some(job.title.clone()),
            );
        }
        if job.window == StatusWindow::Shown {
            self.push_report(ConversionReport {
                id,
                title: job.title,
                message: message.clone(),
                error: error.clone(),
            });
        }
        self.plain.message = message;
        self.plain.failure = error;
    }

    pub(super) fn forget_plain_answers(&mut self) {
        self.plain.source_decisions = None;
        self.plain.collisions = None;
        self.plain.same_photos = None;
        self.plain.decisions = None;
    }

    pub(crate) fn apply_plain(&mut self, act: PlainActions) {
        if act.close_dialog {
            self.plain.dialog = false;
            self.plain.error = None;
        }
        if act.start {
            // A job started from the dialog asks every question again; one that waits keeps
            // the answers of the job asking now.
            self.start_plain_job();
        }
        if act.cancel_question {
            let asked = self.plain.collision_question.take().is_some()
                | self.plain.tie_question.take().is_some();
            if asked {
                self.plain.message = Some("Cancelled; nothing was changed.".into());
            }
            self.plain.edits_question = None;
            self.plain.current = None;
            self.forget_plain_answers();
        }
        let rerun = act.source_decisions.is_some()
            || act.collisions.is_some()
            || act.same_photos.is_some()
            || act.decisions.is_some();
        if let Some(answer) = act.source_decisions {
            self.plain.edits_question = None;
            self.plain.source_decisions = Some(answer);
        }
        if act.collisions.is_some() || act.same_photos.is_some() {
            self.plain.collision_question = None;
            self.plain.collisions = act.collisions;
            self.plain.same_photos = act.same_photos;
        }
        if let Some(answer) = act.decisions {
            self.plain.tie_question = None;
            self.plain.decisions = Some(answer);
        }
        if rerun {
            self.rerun_plain();
        }
        if let Some(id) = act.cancel_queued {
            self.cancel_queued_plain(id);
        }
        let closing = self.close_after_jobs.is_some();
        for job in &mut self.plain.jobs {
            if act.cancel == Some(job.id) {
                job.cancellation.cancel();
            } else if act.pause == Some(job.id) && !closing {
                super::frame::toggle_pause(&job.cancellation);
            }
            if act.show == Some(job.id) {
                job.window = StatusWindow::Shown;
            }
            if act.hide == Some(job.id) && job.window == StatusWindow::Shown {
                job.window = StatusWindow::Hidden;
            }
        }
        if let Some(finish) = act.resolve {
            self.resolve_interrupted(finish);
        } else if act.later && !self.plain.interrupted.is_empty() {
            self.plain.interrupted.remove(0);
        }
    }

    /// Job strip rows of the running plain jobs.
    pub(crate) fn plain_rows(&self) -> Vec<PlainRow> {
        let now = Instant::now();
        self.plain
            .jobs
            .iter()
            .map(|job| {
                let (fraction, text) =
                    progress_line(&job.title, job.progress, job.clock.active(now));
                PlainRow {
                    cancellation: job.cancellation.clone(),
                    id: job.id,
                    fraction,
                    text: if job.cancellation.is_paused() {
                        format!("{text} (paused)")
                    } else {
                        text
                    },
                    hidden: job.window == StatusWindow::Hidden,
                }
            })
            .collect()
    }
}
