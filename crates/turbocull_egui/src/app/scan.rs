//! The folder scan beside culling (design Section 8.2 "Listing during a scan"). The scan runs
//! on a job session; the window keeps its own session and lists the photos the scan confirmed,
//! in batches, with the displayed photo kept. A rating made meanwhile commits on the window's
//! connection.

use turbocull_egui::scan_grid_trace::TraceTimer;

use crate::*;

pub(crate) const SCAN_RUNNING: &str =
    "The folder scan is still running; wait for it to finish or cancel it first.";
/// After a cancelled or failed scan, a whole-folder action would miss the unchecked photos.
pub(crate) const SCAN_INCOMPLETE: &str =
    "Only the photos the last scan checked are listed; scan the folder to the end first.";
/// A conversion queued during a scan that did not complete.
const QUEUED_NOT_STARTED: &str =
    "The queued JPEG conversion did not start: the scan did not check every photo.";

impl DesktopApp {
    pub(crate) fn begin_scan(&mut self, context: &eframe::egui::Context) {
        if self.refuse_during_folder_job() {
            return;
        }
        if self.pending_sync.is_some() {
            self.folder_error = Some(SYNC_BUSY_MESSAGE.into());
            return;
        }
        let durability = self.settings.sqlite_durability;
        let Some(folder) = &mut self.folder else {
            return;
        };
        let started = folder
            .begin_scan_listing()
            .and_then(|()| folder.job_seed(durability));
        let path = folder.folder().to_path_buf();
        self.folder_error = None;
        self.scan_copies = None;
        self.scan_copies_clean_missing = false;
        self.pending_review.clear();
        self.group_decision_prompt = None;
        self.bulk_identity_prompt = None;
        self.pending_review_error = None;
        self.review_after = None;
        self.review_history.clear();
        self.review_has_more = false;
        let cancellation = CancellationToken::default();
        // A filter that hides photos lists its stored matches first.
        let first = self
            .photo_view
            .filter
            .is_active()
            .then_some(self.photo_view.filter);
        // The scan's thread opens its session (TASK_135); a failed open comes back as
        // `ScanEvent::StartFailed`.
        let spawned = started.and_then(|seed| {
            spawn_root_scan(seed, cancellation.clone(), self.folder_write_enabled, first)
                .map_err(FolderSessionError::StateIo)
        });
        match spawned {
            Ok(receiver) => {
                self.pending_scan = Some(receiver);
                self.scan_cancellation = Some(cancellation);
                self.scanning_path = Some(path);
                self.scan_progress = Some(DiscoveryProgress::default());
            }
            Err(error) => {
                if let Some(folder) = &mut self.folder {
                    let _ = folder.end_scan_listing();
                }
                self.report_scan_start_failure(error);
            }
        }
        self.refresh_photos(context);
    }

    fn report_scan_start_failure(&mut self, error: FolderSessionError) {
        self.database_failure(
            ErrorField::Folder,
            format!(
                "Cannot start source scan: {}. Local decisions remain saved.",
                Self::folder_error(error)
            ),
        );
    }

    /// Takes every waiting scan event: confirmed photos are listed once per frame, and the
    /// finished scan's session is released.
    pub(crate) fn check_scan(&mut self, ui: &eframe::egui::Ui) {
        let mut confirmed = Vec::new();
        while let Some(receiver) = &self.pending_scan {
            match receiver.try_recv() {
                Ok(ScanEvent::Progress(progress)) => self.scan_progress = Some(progress),
                Ok(ScanEvent::Listed(paths)) => confirmed.extend(paths),
                Ok(ScanEvent::Copies(result)) => match result {
                    Ok(report) => self.scan_copies = Some(report),
                    Err(error) => self.database_failure(
                        ErrorField::Folder,
                        format!(
                            "Could not merge renamed databases: {}",
                            Self::folder_error(error)
                        ),
                    ),
                },
                Ok(ScanEvent::Finished(session, result)) => {
                    let trace = TraceTimer::start();
                    if let Some(folder) = &mut self.folder {
                        let _ = folder.list_scanned_photos(&confirmed);
                    }

                    self.finish_scan(session, result, ui.ctx());
                    if let Some(trace) = trace {
                        trace.finish(
                            "scan.ui_finish",
                            format_args!("confirmed={}", confirmed.len()),
                        );
                    }
                    return;
                }
                Ok(ScanEvent::StartFailed(error)) => {
                    self.pending_scan = None;
                    self.scanning_path = None;
                    self.scan_cancellation = None;
                    self.drop_queued_conversion(QUEUED_NOT_STARTED);
                    let target = self.switch.after_scan.take();
                    if target.is_none()
                        && let Some(folder) = &mut self.folder
                    {
                        let _ = folder.end_scan_listing();
                    }
                    self.report_scan_start_failure(error);
                    match target {
                        // A folder chosen meanwhile waits for the usual close.
                        Some(target) => self.close_after_scan(target, ui.ctx()),
                        None => self.refresh_photos(ui.ctx()),
                    }
                    return;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending_scan = None;
                    self.scanning_path = None;
                    self.scan_cancellation = None;
                    self.drop_queued_conversion(QUEUED_NOT_STARTED);
                    // A folder chosen meanwhile waits for the usual close.
                    if let Some(target) = self.switch.after_scan.take() {
                        self.close_after_scan(target, ui.ctx());
                    }
                    self.database_failure(
                        ErrorField::Folder,
                        "Source scan stopped unexpectedly; only the photos checked so far are listed. Scan again to list the rest.",
                    );
                    return;
                }
            }
        }
        if !confirmed.is_empty() {
            self.list_confirmed(&confirmed);
        }
    }

    /// Lists photos the running scan confirmed, keeping the displayed photo and its place.
    fn list_confirmed(&mut self, paths: &[String]) {
        let Some(folder) = &mut self.folder else {
            return;
        };
        let trace = TraceTimer::start();
        if let Err(error) = folder.list_scanned_photos(paths) {
            if let Some(trace) = trace {
                trace.finish(
                    "scan.ui_batch",
                    format_args!("confirmed={} outcome=failed", paths.len()),
                );
            }
            self.image_error = Some(format!(
                "Cannot list checked photos: {}",
                Self::folder_error(error)
            ));
            return;
        }
        self.grid.invalidate_preserving_rows();
        self.relist_page_in_place();
        if let Some(trace) = trace {
            trace.finish(
                "scan.ui_batch",
                format_args!("confirmed={} outcome=listed", paths.len()),
            );
        }
    }

    /// Lists the view again without moving away from the displayed photo.
    pub(crate) fn relist_in_place(&mut self) {
        self.grid.invalidate();
        self.relist_page_in_place();
    }

    fn relist_page_in_place(&mut self) {
        if self.selected_photo.is_some() {
            self.reload_around_displayed();
        } else {
            self.load_photo_page(PageRequest::First, PageTarget::First);
        }
        self.refresh_selection_summary();
    }

    fn finish_scan(
        &mut self,
        session: FolderSession,
        result: Result<DiscoveryProgress, FolderSessionError>,
        context: &eframe::egui::Context,
    ) {
        self.pending_scan = None;
        self.scanning_path = None;
        self.scan_cancellation = None;
        // The scan wrote photo evidence on its own connection (plan B5f-5b-2).
        if let Some(folder) = &self.folder {
            folder.forget_frame_reads();
        }
        // The scan's own session is closed here; a window without one (a scan started from
        // a closed folder) keeps it.
        if self.folder.is_none() {
            self.folder = Some(session);
        } else {
            drop(session);
        }
        if let Some(target) = self.switch.after_scan.take() {
            self.drop_queued_conversion(QUEUED_NOT_STARTED);
            self.close_after_scan(target, context);
            return;
        }
        match result {
            Ok(progress) => {
                self.scan_progress = Some(progress);
                self.record_scan_problems(progress);
                if let Some(folder) = &mut self.folder
                    && let Err(error) = folder.end_scan_listing()
                {
                    self.image_error = Some(format!(
                        "Cannot list every photo: {}",
                        Self::folder_error(error)
                    ));
                }
                // Through the database worker (plan B5f-2): a check that fails or does not
                // answer in time lists the first page again, as a photo the folder lost does.
                let shown = self
                    .selected_photo
                    .as_ref()
                    .is_some_and(|photo| matches!(self.read_is_listed(photo), Ok(true)));
                if shown && self.photo_worker.is_some() {
                    self.relist_in_place();
                } else {
                    self.refresh_photos(context);
                }
                self.start_queued_conversion();
            }
            Err(FolderSessionError::Provider(
                turbocull_core::filesystem::ProviderError::Cancelled,
            )) => {
                self.folder_error = Some(
                    "Scan cancelled; only the photos checked so far are listed. Scan again to list the rest. Local decisions remain saved.".into(),
                );
                self.relist_in_place();
            }
            Err(error @ FolderSessionError::InterruptedOperations(_)) => {
                self.database_failure(ErrorField::Folder, Self::folder_error(error));
                if let Some(folder) = &mut self.folder {
                    let _ = folder.end_scan_listing();
                }
                self.refresh_photos(context);
            }
            Err(error) => {
                self.database_failure(
                    ErrorField::Folder,
                    format!(
                        "Source scan incomplete: {}. Only the photos checked so far are listed.",
                        Self::folder_error(error)
                    ),
                );
                self.relist_in_place();
            }
        }
        // Any outcome other than a complete scan leaves photos unchecked.
        self.drop_queued_conversion(QUEUED_NOT_STARTED);
        self.refresh_review();
    }

    fn record_scan_problems(&mut self, progress: DiscoveryProgress) {
        if progress.unknown != 0 {
            self.record_problem(
                ProblemKind::IdentityUnresolved,
                format!(
                    "{} file(s) in this folder could not be identified; they carry no decisions and are not culled",
                    progress.unknown
                ),
                None,
            );
        }
        if progress.name_keyed != 0 {
            // Unchanged files are not re-read, so only files read in this scan can be
            // counted as unreadable.
            let unreadable = if progress.invalid == 0 {
                String::new()
            } else {
                format!(" ({} with unreadable metadata)", progress.invalid)
            };
            self.record_problem(
                ProblemKind::IdentityUnresolved,
                format!(
                    "{} photo(s) have no capture time or camera model{unreadable}; they are listed by file name, so a reused file name cannot be told apart",
                    progress.name_keyed
                ),
                None,
            );
        }
        if progress.recovered != 0 {
            self.sync_message = Some(format!(
                "Finished {} interrupted file {} before scanning.",
                progress.recovered,
                if progress.recovered == 1 {
                    "operation"
                } else {
                    "operations"
                }
            ));
        }
    }

    /// While a scan runs: how many photos are still being checked, for the folder bar.
    pub(crate) fn scan_note(&self) -> Option<String> {
        self.pending_scan.as_ref()?;
        let progress = self.scan_progress.unwrap_or_default();
        let waiting = progress.photos.saturating_sub(progress.checked);
        Some(if progress.photos == 0 {
            "Checking photos".to_owned()
        } else {
            format!(
                "{waiting} photo(s) still being checked; new ones may appear earlier in the order."
            )
        })
    }
}
