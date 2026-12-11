//! Rename and Move queued behind a JPEG conversion of the open folder.

use crate::*;

/// The reason shown when a failed conversion drops the queued job.
pub(crate) const CONVERSION_FAILED: &str =
    "the JPEG conversion failed. Start it again when you are ready.";
/// The reason shown when a folder close drops the queued job.
pub(crate) const FOLDER_CLOSED: &str = "the folder was closed.";

/// A rename or move asked for while a conversion reads the open folder: the job with the
/// choices and targets it was asked for with.
pub(crate) struct QueuedJob {
    job: FileJob,
    label: &'static str,
    targets: Vec<PhotoRecordKey>,
}

impl DesktopApp {
    /// Freezes a job that changes the open folder until the conversion that reads it ends.
    pub(crate) fn queue_behind_conversion(&mut self, job: FileJob, label: &'static str) {
        match self.job_targets() {
            Ok(targets) => {
                self.job_error = None;
                self.job_message = None;
                self.job_queued = Some(QueuedJob {
                    job,
                    label,
                    targets,
                });
            }
            Err(error) => self.database_failure(ErrorField::Job, Self::folder_error(error)),
        }
    }

    /// The job strip line of the queued job.
    pub(crate) fn queued_job_text(&self) -> Option<String> {
        self.job_queued.as_ref().map(|queued| {
            format!(
                "{} queued (starts when the JPEG conversion of this folder ends)",
                queued.label
            )
        })
    }

    /// Starts the queued job once nothing it must wait for is left: the conversion of the
    /// open folder, its collision question, a sync or an identity review.
    pub(crate) fn check_queued_job(&mut self) {
        if self.job_queued.is_none()
            || self.converting_open_folder()
            || self.convert_collisions.is_some()
            || self.pending_sync.is_some()
            || self.selected_review.is_some()
        {
            return;
        }
        if let Some(queued) = self.job_queued.take() {
            self.start_job_for(queued.job, queued.label, true, queued.targets);
        }
    }

    /// Drops the queued job with the reason; nothing was changed.
    pub(crate) fn drop_queued_job(&mut self, reason: &str) {
        if let Some(queued) = self.job_queued.take() {
            self.job_message = Some(format!(
                "{} did not start; nothing was changed: {reason}",
                queued.label
            ));
        }
    }
}
