//! A copy, move or rename that continues on its folder after a folder switch (TASK_138; design
//! XFR-01). The job keeps its own session, so the folder stays locked. The folder's close
//! cleanup (direct-mode checkpoint, local-copy final sync and removal) runs when the job ends.
//! Its questions stay reachable from the folder open now. Its source and destination cannot be
//! opened until it ends. Rotate, XMP and identity jobs still keep their folder open
//! (**Wait and Close**).

use crate::*;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::JobSeed;
use turbocull_egui::platform::locations::{display_name, same_folder};

pub(crate) const JOB_USES_FOLDER: &str = "A copy, move or rename is still using this folder; open it when the job finishes, or cancel the job.";
const CLEANUP_INTERRUPTED: &str = "The close stopped before it finished; every committed decision stays saved, and the next open checks the folder database.";

/// The file job of a folder that is no longer open.
pub(crate) struct DetachedJob {
    /// The folder the job started from (stored resolved).
    pub(crate) folder: PathBuf,
    /// Publish local edits at the job end, as the folder close would have (local-copy mode,
    /// writes on, no open conflict or identity question).
    final_sync: bool,
    /// The job's session while one of its questions waits for the user.
    session: Option<FolderSession>,
    /// The folder's close cleanup running on its thread.
    cleanup: Option<Receiver<String>>,
}

/// Where a file job gets its session: a new connection, or the one an earlier run returned.
pub(crate) enum JobStart {
    Seed(JobSeed),
    Session(FolderSession),
}

fn continues_after_switch(job: &FileJob) -> bool {
    matches!(job, FileJob::Transfer { .. } | FileJob::Rename { .. })
}

/// The final sync (when allowed and needed) and the close cleanup of the job's folder.
fn final_close(
    mut session: FolderSession,
    final_sync: bool,
    durability: SqliteDurability,
) -> String {
    let mut sync = String::new();
    if final_sync
        && session.sync_status().is_ok_and(|status| status.pending)
        && let Err(error) = session.sync_now(false, &CancellationToken::default())
    {
        sync = format!("Final sync: {}. ", DesktopApp::folder_error(error));
    }
    sync + &crate::app::closing::close_notice(session, durability)
}

impl DesktopApp {
    /// A file job runs on the open folder, not on a folder closed during it.
    pub(crate) fn folder_job_running(&self) -> bool {
        self.pending_job.is_some() && self.detached_job.is_none()
    }

    /// The running file job need not end before its folder closes.
    pub(crate) fn job_outlives_folder(&self) -> bool {
        self.detached_job.is_some()
            || self
                .last_job
                .as_ref()
                .is_some_and(|(job, ..)| continues_after_switch(job))
    }

    /// The close of a folder whose copy, move or rename runs: the job keeps its session and
    /// finishes on its own thread. Its busy marks belong to the closed folder.
    pub(crate) fn detach_job(&mut self) {
        if self.detached_job.is_some() || self.pending_job.is_none() || !self.job_outlives_folder()
        {
            return;
        }
        let Some(folder) = &self.folder else {
            return;
        };
        self.detached_job = Some(DetachedJob {
            folder: folder.folder().to_path_buf(),
            final_sync: !folder.is_direct()
                && self.folder_write_enabled
                && self.conflict_count == 0
                && self.pending_review.is_empty(),
            session: None,
            cleanup: None,
        });
        self.job_busy.clear();
    }

    /// True while a running or waiting copy, move or rename uses `path`: the closed folder it
    /// started from, or its destination root and any folder under it.
    pub(crate) fn job_uses_folder(&self, path: &Path) -> bool {
        if self.pending_job.is_none() && self.detached_job.is_none() {
            return false;
        }
        let resolved = path.canonicalize().ok();
        let source = self.detached_job.as_ref().is_some_and(|job| {
            same_folder(&job.folder, path)
                || resolved
                    .as_deref()
                    .is_some_and(|resolved| same_folder(&job.folder, resolved))
        });
        let destination = match &self.last_job {
            Some((FileJob::Transfer { target, .. }, ..)) => Some(&target.root),
            _ => None,
        };
        source
            || destination.is_some_and(|root| {
                let root = root.canonicalize().unwrap_or_else(|_| root.clone());
                resolved.as_deref().unwrap_or(path).starts_with(root)
            })
    }

    /// "<folder>: " before a message of the job of a closed folder.
    pub(crate) fn name_detached_message(&mut self) {
        if let Some(job) = &self.detached_job {
            let name = display_name(&job.folder);
            self.job_message = self
                .job_message
                .take()
                .map(|text| format!("{name}: {text}"));
            self.job_error = self.job_error.take().map(|text| format!("{name}: {text}"));
        }
    }

    /// The job of a closed folder returned: its session waits for the answer when a question
    /// is shown, otherwise the folder's close cleanup starts. Returns false for a job of the
    /// open folder, which keeps `session`.
    pub(crate) fn finish_detached(&mut self, session: FolderSession, question: bool) -> bool {
        let Some(job) = &mut self.detached_job else {
            return false;
        };
        if question {
            job.session = Some(session);
        } else {
            self.clean_up_detached(session);
        }
        true
    }

    /// The job of a closed folder could not run or stopped unexpectedly: its session is gone.
    pub(crate) fn drop_detached(&mut self) {
        self.detached_job = None;
    }

    /// Runs the folder's close cleanup on its own thread (plan B5e pattern).
    fn clean_up_detached(&mut self, session: FolderSession) {
        let Some(job) = &mut self.detached_job else {
            return;
        };
        let final_sync = job.final_sync;
        let durability = self.settings.sqlite_durability;
        let slot = Arc::new(Mutex::new(Some(session)));
        let theirs = Arc::clone(&slot);
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("turbocull-close".into())
            .spawn(move || {
                let session = theirs.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(session) = session {
                    let _ = sender.send(final_close(session, final_sync, durability));
                }
            });
        if spawned.is_err() {
            let (sender, inline) = mpsc::channel();
            if let Some(session) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = sender.send(final_close(session, final_sync, durability));
            }
            job.cleanup = Some(inline);
        } else {
            job.cleanup = Some(receiver);
        }
    }

    /// Runs a job again after its question: on the held session of a closed folder's job,
    /// otherwise on the open folder.
    pub(crate) fn rerun_job(
        &mut self,
        job: FileJob,
        label: &'static str,
        marks_busy: bool,
        targets: Vec<PhotoRecordKey>,
    ) {
        match self
            .detached_job
            .as_mut()
            .and_then(|held| held.session.take())
        {
            Some(session) => {
                self.reset_job_state();
                self.launch_job(JobStart::Session(session), job, label, false, targets);
            }
            None => self.start_job_for(job, label, marks_busy, targets),
        }
    }

    /// Each frame: adopts the finished cleanup of a closed folder's job, or starts it when
    /// that job's question was cancelled or dropped.
    pub(crate) fn check_detached_job(&mut self, context: &eframe::egui::Context) {
        let question = self.job_question_waiting();
        let Some(job) = &mut self.detached_job else {
            return;
        };
        if let Some(receiver) = &job.cleanup {
            let notice = match receiver.try_recv() {
                Ok(notice) => notice,
                Err(TryRecvError::Disconnected) => CLEANUP_INTERRUPTED.into(),
                Err(TryRecvError::Empty) => {
                    context.request_repaint_after(Duration::from_millis(100));
                    return;
                }
            };
            let notice = format!("{}: {notice}", display_name(&job.folder));
            self.detached_job = None;
            self.job_message = Some(match self.job_message.take() {
                Some(message) => format!("{message}\n{notice}"),
                None => notice,
            });
            self.check_retained_sessions();
            return;
        }
        if !question && let Some(session) = job.session.take() {
            self.clean_up_detached(session);
            context.request_repaint();
        }
    }

    fn job_question_waiting(&self) -> bool {
        self.collision_prompt.is_some()
            || self.decision_prompt.is_some()
            || self.job_earlier_prompt()
    }

    fn job_earlier_prompt(&self) -> bool {
        self.earlier_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.open.is_none())
    }

    /// Clears the earlier-state question at a folder open, except one of a closed folder's job.
    pub(crate) fn drop_open_earlier_prompt(&mut self) {
        if self.detached_job.is_none() || !self.job_earlier_prompt() {
            self.earlier_prompt = None;
        }
    }

    /// Jobs of a closed folder still hold it: its cleanup runs.
    pub(crate) fn detached_cleanup_running(&self) -> bool {
        self.detached_job
            .as_ref()
            .is_some_and(|job| job.cleanup.is_some())
    }
}

/// The job strip line of a closed folder's job.
pub(crate) fn detached_job_row(ui: &mut eframe::egui::Ui, job: Option<&DetachedJob>, label: &str) {
    let Some(job) = job else {
        return;
    };
    let name = display_name(&job.folder);
    if job.cleanup.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("Closing {name}..."));
        });
    } else if job.session.is_some() {
        ui.weak(format!("{label} on {name} waits for your answer."));
    } else {
        ui.weak(format!(
            "{label} continues on {name}; that folder closes when it finishes."
        ));
    }
}
