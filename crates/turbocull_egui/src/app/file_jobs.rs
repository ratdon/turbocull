//! Running file jobs, collisions and the destination-unavailable prompt.

use crate::app::detached_job::JobStart;
use crate::*;

impl DesktopApp {
    /// Runs a copy, move or rename on the selected photos and every member of the selected
    /// groups, whatever the filter shows.
    pub(crate) fn start_job(&mut self, job: FileJob, label: &'static str, marks_busy: bool) {
        let targets = match self.job_targets() {
            Ok(targets) => targets,
            Err(error) => {
                self.database_failure(ErrorField::Job, Self::folder_error(error));
                return;
            }
        };
        self.start_job_for(job, label, marks_busy, targets);
    }

    pub(crate) fn start_job_for(
        &mut self,
        job: FileJob,
        label: &'static str,
        marks_busy: bool,
        targets: Vec<PhotoRecordKey>,
    ) {
        if self.refuse_during_file_job() {
            return;
        }
        if self.pending_sync.is_some() {
            self.job_error = Some(SYNC_BUSY_MESSAGE.into());
            return;
        }
        if self.folder.is_none() {
            return;
        }
        self.reset_job_state();
        let Some(folder) = &self.folder else {
            return;
        };
        let seed = match folder.job_seed(self.settings.sqlite_durability) {
            Ok(seed) => seed,
            Err(error) => {
                self.report_open_failure(label, error);
                return;
            }
        };
        self.launch_job(JobStart::Seed(seed), job, label, marks_busy, targets);
    }

    pub(crate) fn reset_job_state(&mut self) {
        self.collision_prompt = None;
        self.decision_prompt = None;
        self.job_error = None;
        self.job_message = None;
        self.job_progress = None;
    }

    pub(crate) fn launch_job(
        &mut self,
        start: JobStart,
        job: FileJob,
        label: &'static str,
        marks_busy: bool,
        targets: Vec<PhotoRecordKey>,
    ) {
        self.job_label = label;
        self.job_pausable = matches!(job, FileJob::Transfer { .. });
        let kind = self.job_problem_kind(&job);
        let reads = match &start {
            JobStart::Seed(seed) => seed.reads(),
            JobStart::Session(session) => session.reads(),
        };
        // The job runs in parallel with the preview lanes; its reads wait only while the
        // displayed photo is read from this folder's device (design Section 2.1).
        let cancellation = CancellationToken::with_reads(reads);
        self.last_job = Some((job.clone(), targets.clone(), label, marks_busy));
        // The job's thread opens its session (TASK_135), so a slow drive does not hold the
        // window; a failed open comes back as `JobEvent::StartFailed`.
        let rerun = matches!(start, JobStart::Session(_));
        let spawned = match start {
            JobStart::Seed(seed) => {
                spawn_file_job(seed, job, targets.clone(), cancellation.clone())
            }
            JobStart::Session(session) => turbocull_egui::spawn::spawn_file_job_on(
                session,
                job,
                targets.clone(),
                cancellation.clone(),
            ),
        };
        match spawned {
            Ok(receiver) => {
                self.pending_job = Some(receiver);
                self.job_clock = Some(JobClock::start(Instant::now()));
                self.job_cancellation = Some(cancellation);
                if marks_busy {
                    self.job_busy = targets.into_iter().collect();
                }
            }
            Err(error) => {
                // The closed folder's session went with the thread that could not start.
                if rerun {
                    self.drop_detached();
                }
                let text = self.problem(
                    kind,
                    format!(
                        "Cannot start {}: {error}. Nothing was changed.",
                        label.to_lowercase()
                    ),
                    None,
                );
                self.report_start_failure(label, text.clone());
                self.job_error = Some(text);
            }
        }
    }

    /// A job that could not start is shown with OK unless its Tools dialog still shows it.
    fn report_start_failure(&mut self, label: &str, text: String) {
        if self.tool_dialog.is_none() {
            self.report_blocking(failed_title(label), text);
        }
    }

    /// The job's session could not be opened: nothing was changed.
    fn report_open_failure(&mut self, label: &str, error: FolderSessionError) {
        let text = format!(
            "Cannot start {}: {}",
            label.to_lowercase(),
            Self::folder_error(error)
        );
        self.database_failure(ErrorField::Job, text.clone());
        self.report_start_failure(label, text);
    }

    /// The failure kind for a file job's own failure, so a copy, move or rename is a transfer
    /// refusal and a sidecar job is a background-job failure.
    pub(crate) fn job_problem_kind(&self, job: &FileJob) -> ProblemKind {
        match job {
            FileJob::Transfer { .. } | FileJob::Rename { .. } => ProblemKind::TransferRefused,
            FileJob::Xmp { .. } | FileJob::Rotate { .. } | FileJob::RecoverIdentities { .. } => {
                ProblemKind::BackgroundJobFailed
            }
        }
    }

    pub(crate) fn check_job(&mut self, ui: &eframe::egui::Ui) {
        let paused = self
            .job_cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_paused);
        if let Some(clock) = &mut self.job_clock {
            clock.observe(paused, Instant::now());
        }
        let Some(receiver) = &self.pending_job else {
            return;
        };
        loop {
            match receiver.try_recv() {
                Ok(JobEvent::Progress(progress)) => self.job_progress = Some(progress),
                Ok(JobEvent::DestinationUnavailable(path)) => {
                    self.destination_unavailable_path = Some(path);
                    if let Some(t) = self.job_cancellation.as_ref() {
                        t.pause();
                    }
                }
                Ok(JobEvent::DestinationAvailable) => {
                    self.destination_unavailable_path = None;
                }
                Ok(JobEvent::StartFailed(error)) => {
                    self.pending_job = None;
                    self.job_busy.clear();
                    self.job_cancellation = None;
                    self.job_clock = None;
                    self.job_progress = None;
                    self.drop_detached();
                    self.report_open_failure(self.job_label, error);
                    return;
                }
                Ok(JobEvent::Finished(finished)) => {
                    let (job_session, result) = *finished;
                    // A job of a closed folder keeps its session for its question or its
                    // folder's close cleanup (TASK_138).
                    let mut job_session = Some(job_session);
                    if self.detached_job.is_none() {
                        if let (Some(folder), Some(session)) = (&mut self.folder, &job_session) {
                            folder.adopt_portable_state(session);
                        }
                        job_session = None;
                    }
                    let selected = self.selected_photo.clone();
                    self.pending_job = None;
                    self.job_busy.clear();
                    self.job_cancellation = None;
                    let took = self
                        .job_clock
                        .take()
                        .zip(self.finished_amount(&result))
                        .map(|(clock, amount)| {
                            turbocull_egui::job_speed::completion_text(
                                amount,
                                clock.active(Instant::now()),
                            )
                        });
                    // A JPEG that may not be saved turns on screen only; the file is unchanged,
                    // so the viewer keeps its decoded image.
                    if let Ok(JobOutcome::Rotate(RotateOutcome::DisplayOnly(reason))) = &result {
                        if let Some((FileJob::Rotate { photo, .. }, ..)) = &self.last_job {
                            self.turn_display(preview_key(photo));
                        }
                        self.job_error = None;
                        self.job_message = Some(display_only_rotation(*reason));
                        return;
                    }
                    let rotated = matches!(&result, Ok(JobOutcome::Rotate(RotateOutcome::Saved)));
                    let identity_recovery = matches!(&result, Ok(JobOutcome::RecoverIdentities(_)));
                    if let Ok(JobOutcome::RecoverIdentities(report)) = &result
                        && let Some((FileJob::RecoverIdentities { alternatives, .. }, ..)) =
                            &self.last_job
                    {
                        for entry in alternatives.iter().take(report.resolved) {
                            self.problems.resolve(
                                ProblemKind::IdentityUnresolved,
                                Some(&entry.relative_path),
                            );
                        }
                    }
                    let transfer_outcome = matches!(
                        &result,
                        Ok(JobOutcome::Transfer { .. } | JobOutcome::Rename(_))
                    );
                    // A job that ran but stopped short of its plan, not one with per-photo
                    // problems, is shown with OK (owner decision 2026-10-19).
                    let mut blocking = match &result {
                        Ok(JobOutcome::Transfer { report, .. }) => transfer_stopped(report),
                        Ok(JobOutcome::RecoverIdentities(report)) => report.stopped.is_some(),
                        Ok(_) => false,
                        Err(_) => true,
                    };
                    let mut question = false;
                    let (message, error) = match result {
                        Ok(outcome) => job_summary(outcome),
                        Err(JobFailure::Session(FolderSessionError::CollisionChoices(
                            questions,
                        ))) if self.last_job.is_some() => {
                            blocking = false;
                            question = true;
                            let text = collision_question_text(questions.len());
                            self.ask_collisions(questions);
                            (Some(text), None)
                        }
                        Err(JobFailure::Session(FolderSessionError::DecisionChoices(ties)))
                            if self.last_job.is_some() =>
                        {
                            blocking = false;
                            question = true;
                            let text = decision_question_text(ties.len());
                            self.ask_decisions(ties);
                            (Some(text), None)
                        }
                        Err(JobFailure::Session(
                            FolderSessionError::DestinationStateFromOtherFolder(folders),
                        )) if self.last_job.is_some() => {
                            blocking = false;
                            question = true;
                            let text = other_folder_text(&folders);
                            self.ask_earlier_state(None, text.clone());
                            (Some(text), None)
                        }
                        Err(JobFailure::CreateFolder(path, error)) => (
                            None,
                            Some(format!(
                                "Could not create {}: {error}. Nothing was changed.",
                                path.display()
                            )),
                        ),
                        Err(JobFailure::Session(error)) => (
                            None,
                            Some(format!(
                                "Nothing was changed: {}",
                                Self::folder_error(error)
                            )),
                        ),
                    };
                    self.job_message = match (message, took) {
                        (Some(message), Some(took)) => Some(message + &took),
                        (message, _) => message,
                    };
                    // Whatever the job could not finish is recorded as well as shown, so a
                    // partial result is still there after the job strip is gone (bugs.md 9).
                    if let Some(error) = error {
                        let kind = match transfer_outcome {
                            true => ProblemKind::TransferRefused,
                            false => ProblemKind::BackgroundJobFailed,
                        };
                        let subject = match transfer_outcome {
                            true => None,
                            false => Some(self.job_label.to_string()),
                        };
                        let text = self.problem(kind, error, subject);
                        if blocking {
                            self.report_blocking(failed_title(self.job_label), text.clone());
                        }
                        self.job_error = Some(text);
                    } else {
                        self.job_error = None;
                    }
                    if let Some(session) = job_session {
                        // The open folder is another one: nothing there changed.
                        self.name_detached_message();
                        self.finish_detached(session, question);
                        return;
                    }
                    self.refresh_photos(ui.ctx());
                    if identity_recovery {
                        self.refresh_review();
                    }
                    if rotated {
                        self.restore_rotated(selected);
                    } else {
                        self.restore_displayed(selected);
                    }
                    self.refresh_selection_summary();
                    return;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending_job = None;
                    self.job_busy.clear();
                    self.job_cancellation = None;
                    self.job_clock = None;
                    let detached = self.detached_job.is_some();
                    self.drop_detached();
                    let text = "The operation stopped unexpectedly. Sync Now in each affected folder to finish its journal; files and decisions are kept.";
                    self.refuse_transfer(text);
                    self.report_blocking(failed_title(self.job_label), text.into());
                    if !detached {
                        self.refresh_photos(ui.ctx());
                    }
                    return;
                }
            }
        }
    }

    /// What a finished copy, move or rename did, for its completion speed; other jobs show
    /// none.
    fn finished_amount(&self, result: &Result<JobOutcome, JobFailure>) -> Option<JobAmount> {
        match result {
            Ok(JobOutcome::Transfer { .. }) => {
                Some(transfer_amount(self.job_progress.unwrap_or_default()))
            }
            Ok(JobOutcome::Rename(report)) => Some(JobAmount {
                items: report.renamed.len(),
                unit: "photos",
                bytes: None,
            }),
            _ => None,
        }
    }

    pub(crate) fn refuse_during_file_job(&mut self) -> bool {
        self.refuse_during_job(self.pending_job.is_some() || self.detached_job.is_some())
    }

    /// A scan or sync of the open folder waits only for a file job of this folder; one that
    /// continues on a closed folder does not block it (TASK_138).
    pub(crate) fn refuse_during_folder_job(&mut self) -> bool {
        self.refuse_during_job(self.folder_job_running())
    }

    fn refuse_during_job(&mut self, running: bool) -> bool {
        if self.pending_scan.is_some() {
            self.job_error = Some(crate::app::scan::SCAN_RUNNING.into());
            return true;
        }
        if let Some(text) = self.queued_job_text() {
            self.job_error = Some(format!("{text}; cancel it first."));
            return true;
        }
        if running {
            self.job_error = Some(format!(
                "{} is still running; wait for it to finish or cancel it first.",
                self.job_label
            ));
        }
        running
    }

    /// An invalid numeric entry keeps its last valid value but blocks the job (Section 13.4).
    pub(crate) fn refuse_invalid_entries(&mut self) -> bool {
        if !self.file_job_invalid.is_empty() {
            self.job_error = Some(format!(
                "Correct these entries first: {}.",
                self.file_job_invalid.join(", ")
            ));
        }
        !self.file_job_invalid.is_empty()
    }

    /// Shows the per-photo collision questions for the job that just stopped, keeping the
    /// choices it already carried.
    pub(crate) fn ask_collisions(&mut self, questions: Vec<FolderCollision>) {
        let Some((job, targets, label, marks_busy)) = self.last_job.clone() else {
            return;
        };
        self.collision_prompt = Some(CollisionPrompt {
            answers: vec![None; questions.len()],
            job,
            label,
            marks_busy,
            targets,
            questions,
        });
    }

    /// Runs the prompted job again with every answered choice.
    pub(crate) fn continue_after_collisions(&mut self) {
        let Some(prompt) = self.collision_prompt.take() else {
            return;
        };
        if !prompt.complete() {
            self.collision_prompt = Some(prompt);
            return;
        }
        let CollisionPrompt {
            mut job,
            label,
            marks_busy,
            targets,
            questions,
            answers,
        } = prompt;
        let mut choices = job.choices_mut();
        for (question, answer) in questions.into_iter().zip(answers) {
            if let (Some(answer), Some(choices)) = (answer, choices.as_mut()) {
                choices.insert(question.collision.source, answer);
            }
        }
        self.rerun_job(job, label, marks_busy, targets);
    }

    /// One choice for every taken name of the job (owner decision 2026-10-14): Skip,
    /// Overwrite (copy/move: plain files only; the others are renamed), Rename (adds `-n`) or
    /// Cancel, which alone stops the job.
    pub(crate) fn collision_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &mut self.collision_prompt else {
            return;
        };
        let renaming = prompt.renaming();
        let names: Vec<String> = prompt
            .questions
            .iter()
            .map(|question| {
                format!(
                    "{} -> {}{}",
                    question.collision.source,
                    list_names(&question.collision.names),
                    if question.different_file {
                        "  (a different file with the same name)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        let different = prompt
            .questions
            .iter()
            .filter(|question| question.different_file)
            .count();
        let mut choice = None;
        let shown = crate::native_window::Dialog::new("Names already taken", [620.0, 380.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                if different > 0 {
                    ui.label(format!(
                        "{different} of them hold a different file with the same name. \
                         TurboCull cannot match it to the incoming photo."
                    ));
                }
                choice = collision_choice(ui, &names, !renaming);
            });
        if shown.close {
            choice = Some(CollisionChoice::Cancel);
        }
        match choice {
            Some(CollisionChoice::Apply(policy)) => {
                prompt.answer_remaining(policy);
                // Overwrite is allowed only for a plain file; the rest are renamed.
                prompt.answer_remaining(CollisionPolicy::KeepBoth);
                self.continue_after_collisions();
            }
            Some(CollisionChoice::Cancel) => {
                self.collision_prompt = None;
                self.job_message = Some("Cancelled; nothing was changed.".into());
            }
            None => {}
        }
    }
}

/// The answer to a job-wide name-collision prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CollisionChoice {
    Apply(CollisionPolicy),
    Cancel,
}

/// True when a copy or move stopped before finishing, other than by Cancel.
fn transfer_stopped(report: &turbocull_egui::platform::transfer::RoutedTransferReport) -> bool {
    let cancelled = |error: &FolderSessionError| {
        matches!(
            error,
            FolderSessionError::Provider(turbocull_core::filesystem::ProviderError::Cancelled)
        )
    };
    report.failed.is_some()
        || report.folders.iter().any(|folder| {
            folder
                .report
                .stopped
                .as_ref()
                .is_some_and(|error| !cancelled(error))
        })
}

/// Title of the OK dialog for a file job that stopped.
fn failed_title(label: &str) -> &'static str {
    match label {
        "Copying" => "Copy failed",
        "Moving" => "Move failed",
        "Renaming" => "Rename failed",
        _ => "Job failed",
    }
}

/// A copy's or move's files and bytes so far, for its speed.
pub(crate) fn transfer_amount(progress: TransferProgress) -> JobAmount {
    JobAmount {
        items: progress.files_done,
        unit: "files",
        bytes: Some(progress.bytes_done),
    }
}

/// Ask / Skip / Overwrite / Rename for a job's taken names; `overwrite` is false for rename.
pub(crate) fn collision_policy_combo(
    ui: &mut eframe::egui::Ui,
    salt: &str,
    policy: &mut CollisionPolicy,
    overwrite: bool,
) {
    let label = |policy: CollisionPolicy| match policy {
        CollisionPolicy::Ask | CollisionPolicy::Stop => "Ask once",
        CollisionPolicy::Skip => "Skip",
        CollisionPolicy::Replace => "Overwrite",
        CollisionPolicy::KeepBoth => "Rename (-1, -2 ...)",
    };
    eframe::egui::ComboBox::from_id_salt(salt)
        .selected_text(label(*policy))
        .show_ui(ui, |ui| {
            let mut choices = vec![
                CollisionPolicy::Ask,
                CollisionPolicy::Skip,
                CollisionPolicy::KeepBoth,
            ];
            if overwrite {
                choices.insert(2, CollisionPolicy::Replace);
            }
            for choice in choices {
                ui.selectable_value(policy, choice, label(choice));
            }
        });
}

/// Body of a job-wide collision prompt: the taken names and one button per choice.
pub(crate) fn collision_choice(
    ui: &mut eframe::egui::Ui,
    names: &[String],
    overwrite: bool,
) -> Option<CollisionChoice> {
    ui.label(format!(
        "{} name(s) already exist. Nothing has been changed. Choose once for all of them:",
        names.len()
    ));
    eframe::egui::ScrollArea::vertical()
        .id_salt("collision-names")
        .max_height(crate::native_window::pane_height(ui, 15.5, 3.0))
        .show_rows(ui, 18.0, names.len(), |ui, rows| {
            for index in rows {
                ui.label(&names[index]);
            }
        });
    let mut choice = None;
    ui.horizontal(|ui| {
        if ui
            .button("Skip")
            .on_hover_text("Leave these photos out")
            .clicked()
        {
            choice = Some(CollisionChoice::Apply(CollisionPolicy::Skip));
        }
        if overwrite
            && ui
                .button("Overwrite")
                .on_hover_text("Replace the existing file after the new one is complete")
                .clicked()
        {
            choice = Some(CollisionChoice::Apply(CollisionPolicy::Replace));
        }
        if ui
            .button("Rename")
            .on_hover_text("Add -1, -2 ... to the new name")
            .clicked()
        {
            choice = Some(CollisionChoice::Apply(CollisionPolicy::KeepBoth));
        }
        if ui
            .button("Cancel")
            .on_hover_text("Stop; nothing is changed")
            .clicked()
        {
            choice = Some(CollisionChoice::Cancel);
        }
    });
    choice
}

impl DesktopApp {
    pub(crate) fn destination_unavailable_window(&mut self, context: &eframe::egui::Context) {
        let Some(path) = self.destination_unavailable_path.clone() else {
            return;
        };
        let mut continue_waiting = false;
        let mut cancel = false;
        crate::native_window::Dialog::new("Destination unavailable", [560.0, 260.0])
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "The destination folder became unavailable during transfer:\n{}",
                    path.display()
                ));
                ui.label(
                    "This can happen if the drive was disconnected, went offline, or permissions were revoked.",
                );
                ui.separator();
                ui.horizontal(|ui| {
                    continue_waiting = ui.button("Continue waiting").clicked();
                    cancel = ui.button("Cancel transfer").clicked();
                });
                ui.weak(
                    "\"Continue waiting\" retries the destination every few seconds and resumes when accessible.",
                );
                ui.weak(
                    "\"Cancel transfer\" stops at a recoverable boundary; completed files and sources stay intact.",
                );
            });
        if continue_waiting {
            if let Some(t) = self.job_cancellation.as_ref() {
                t.resume();
            }
        } else if cancel {
            if let Some(t) = self.job_cancellation.as_ref() {
                t.cancel();
            }
            self.destination_unavailable_path = None;
        }
    }

    pub(crate) fn converting_open_folder(&self) -> bool {
        self.folder
            .as_ref()
            .is_some_and(|folder| self.conversion_reads(folder.folder()))
    }
}
