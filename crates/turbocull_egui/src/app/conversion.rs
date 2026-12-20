//! JPEG conversion beside culling.

use crate::*;
use std::path::Path;
use turbocull_egui::platform::export::ConversionSnapshot;

/// The job strip line while a conversion waits for the open folder's scan.
pub(crate) const QUEUED_LABEL: &str = "JPEG conversion queued (waits for the scan)";

/// One running conversion (design EXP-48).
pub(crate) struct ConversionJob {
    pub(crate) id: u64,
    pub(crate) receiver: Receiver<ConvertEvent>,
    /// The folder it reads: the open folder it started from, or another source folder. It
    /// stays set after a folder switch.
    pub(crate) folder: PathBuf,
    /// Its target folder, resolved as far as it exists (design EXP-49).
    pub(crate) destination: PathBuf,
    pub(crate) cancellation: CancellationToken,
    pub(crate) progress: ExportProgress,
    /// Active time, for its speed (new_bugs.txt items 2-3).
    pub(crate) clock: JobClock,
    /// Its status window (design EXP-51); only a conversion of another folder has one.
    pub(crate) window: crate::app::conversion_window::StatusWindow,
    selected_retry: Option<SelectedConversion>,
}

pub(crate) struct SelectedConversion {
    snapshot: Arc<ConversionSnapshot>,
    options: ExportOptions,
}

impl ConversionJob {
    /// True while this conversion reads `path`.
    pub(crate) fn reads(&self, path: &Path) -> bool {
        use turbocull_egui::platform::locations::same_folder;
        same_folder(&self.folder, path)
            || path
                .canonicalize()
                .is_ok_and(|resolved| same_folder(&self.folder, &resolved))
    }
}

impl DesktopApp {
    /// Adds a started conversion to the job list and returns its ID.
    pub(crate) fn add_conversion(
        &mut self,
        receiver: Receiver<ConvertEvent>,
        folder: PathBuf,
        destination: &Path,
        cancellation: CancellationToken,
    ) -> u64 {
        self.next_conversion_id += 1;
        let id = self.next_conversion_id;
        self.conversions.push(ConversionJob {
            id,
            receiver,
            folder,
            destination: resolved_folder(destination),
            cancellation,
            progress: ExportProgress::default(),
            clock: JobClock::start(Instant::now()),
            window: Default::default(),
            selected_retry: None,
        });
        id
    }

    pub(crate) fn converting(&self) -> bool {
        !self.conversions.is_empty()
    }

    /// Why a conversion of `source` into `root` may not start beside the running ones
    /// (design EXP-49): a running conversion reads the same source, or its target folder is
    /// the same as `root` or one is inside the other. The message names that job.
    pub(crate) fn conversion_overlap(&self, source: &Path, root: &Path) -> Option<String> {
        let root = resolved_folder(root);
        let name =
            |job: &ConversionJob| turbocull_egui::platform::locations::display_name(&job.folder);
        if let Some(job) = self.conversions.iter().find(|job| job.reads(source)) {
            return Some(format!(
                "The JPEG conversion of {} already reads this source folder; convert it after that job ends.",
                name(job)
            ));
        }
        self.conversions
            .iter()
            .find(|job| {
                turbocull_egui::platform::locations::folders_overlap(&job.destination, &root)
            })
            .map(|job| {
                format!(
                    "The JPEG conversion of {} writes to {}; choose a target folder outside it (and not containing it).",
                    name(job),
                    job.destination.display()
                )
            })
    }

    /// Cancels the running conversion `id`; finished JPEGs are kept.
    pub(crate) fn cancel_conversion(&self, id: u64) {
        if let Some(job) = self.conversions.iter().find(|job| job.id == id) {
            job.cancellation.cancel();
        }
    }

    pub(crate) fn begin_conversion(&mut self) {
        let Some(lock_directory) = self
            .lock_directory
            .clone()
            .or_else(platform::default_lock_directory)
        else {
            self.convert_error = Some(Self::folder_error(
                FolderSessionError::LocalStorageUnavailable,
            ));
            return;
        };
        self.start_conversion_in(lock_directory);
    }

    /// Freezes the requested photos and converts them while culling continues.
    pub(crate) fn start_conversion_in(&mut self, lock_directory: PathBuf) {
        if self.convert_queued.is_some() {
            return;
        }
        // Consent to create the target folder holds for this start only.
        let create_root = std::mem::take(&mut self.convert_create_root);
        self.convert_error = None;
        self.convert_message = None;
        if !self.convert_invalid.is_empty() {
            self.convert_error = Some(format!(
                "Correct these entries first: {}.",
                self.convert_invalid.join(", ")
            ));
            return;
        }
        let other_source = match self.conversion_source() {
            Ok(source) => source,
            Err(error) => {
                self.conversion_failure(error);
                return;
            }
        };
        let selection_only = self.convert_selection_only && other_source.is_none();
        if selection_only && !self.has_job_targets() {
            self.conversion_failure("Select at least one image in the grid to convert.");
            return;
        }
        if other_source.is_none() && !self.job_busy.is_empty() {
            self.conversion_failure(format!(
                "{} is changing files in this folder; convert after it finishes.",
                self.job_label
            ));
            return;
        }
        let root = PathBuf::from(self.convert.root.trim());
        if !root.is_absolute() {
            self.conversion_failure("Enter the target folder's full path.");
            return;
        }
        let reads = other_source.clone().or_else(|| {
            self.folder
                .as_ref()
                .map(|folder| folder.folder().to_path_buf())
        });
        if let Some(refusal) = reads.and_then(|source| self.conversion_overlap(&source, &root)) {
            self.conversion_failure(refusal);
            return;
        }
        let (leaf, naming) = match self.convert.templates() {
            Ok(templates) => templates,
            Err(error) => {
                self.conversion_failure(naming_error(error));
                return;
            }
        };
        let settings = ExportSettings {
            size: self.convert.size(),
            quality: self.convert.quality,
        };
        if let Err(error) = settings.validate() {
            self.conversion_failure(export_error(error));
            return;
        }
        if !create_root
            && !self.target_ready(crate::app::create_folder::CreateFor::Conversion, &root)
        {
            return;
        }
        let source = match other_source {
            Some(folder) => ConvertSource::Folder(folder),
            None if selection_only => match self.selected_conversion_source() {
                Ok(source) => source,
                Err(error) => {
                    self.conversion_failure(error);
                    return;
                }
            },
            None => {
                // The open folder's photo list is complete only after its scan, so the
                // conversion waits for it with the same choices.
                if self.pending_scan.is_some() {
                    self.convert_create_root = create_root;
                    self.convert_queued = Some(lock_directory);
                    self.convert_dialog = false;
                    return;
                }
                let Some(folder) = self.folder.as_ref() else {
                    self.conversion_failure("Open a folder or enter a source folder first.");
                    return;
                };
                if folder.scan_listing_limited() {
                    self.convert_error = Some(crate::app::scan::SCAN_INCOMPLETE.into());
                    return;
                }
                match folder
                    .export_snapshot(self.photo_view.order)
                    .and_then(|photos| Ok((photos, folder.preview_reader()?)))
                {
                    Ok((photos, reader)) => ConvertSource::Session { reader, photos },
                    Err(error) => {
                        self.conversion_failure(Self::folder_error(error));
                        return;
                    }
                }
            }
        };
        let options = ExportOptions {
            root,
            create_root,
            leaf,
            naming,
            sequence_start: self.convert.sequence_start,
            policy: self
                .convert_run_policy
                .take()
                .unwrap_or(self.convert.policy),
            settings,
            lock_directory,
            workers: self.conversion_workers(),
            slots: self.conversion_slots.clone(),
        };
        self.launch_conversion(source, options);
    }

    fn selected_conversion_source(&self) -> Result<ConvertSource, String> {
        let folder = self.folder.as_ref().ok_or("Open a folder first.")?;
        let keys = self.job_targets().map_err(Self::folder_error)?;
        let mut photos = folder
            .reviewable_photos_by_keys(&keys)
            .map_err(Self::folder_error)?;
        if photos.is_empty() || photos.len() != keys.len() {
            return Err("The selected images changed. Select them again before converting.".into());
        }
        photos.sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
        let reader = folder.preview_reader().map_err(Self::folder_error)?;
        Ok(ConvertSource::Selected(Arc::new(
            ConversionSnapshot::selected(&reader, photos),
        )))
    }

    fn launch_conversion(&mut self, source: ConvertSource, options: ExportOptions) {
        let read_folder = match &source {
            ConvertSource::Folder(folder) => {
                folder.canonicalize().unwrap_or_else(|_| folder.clone())
            }
            ConvertSource::Session { .. } => self
                .folder
                .as_ref()
                .map_or_else(PathBuf::new, |folder| folder.folder().to_path_buf()),
            ConvertSource::Selected(snapshot) => snapshot.folder().to_path_buf(),
        };
        let used_source = match &source {
            ConvertSource::Folder(folder) => Some(folder.clone()),
            _ => None,
        };
        let selected_retry = match &source {
            ConvertSource::Selected(snapshot) if options.policy == CollisionPolicy::Ask => {
                Some(SelectedConversion {
                    snapshot: snapshot.clone(),
                    options: options.clone(),
                })
            }
            _ => None,
        };
        let cancellation = match &source {
            ConvertSource::Session { reader, .. } => CancellationToken::with_navigation(
                self.navigation_gate.clone(),
                Some(reader.reads()),
            ),
            ConvertSource::Selected(snapshot) => CancellationToken::with_navigation(
                self.navigation_gate.clone(),
                Some(snapshot.reads()),
            ),
            // A separate source folder is opened by the conversion thread itself, so its own
            // device reads are not throttled against the open folder's foreground reads.
            ConvertSource::Folder(_) => {
                CancellationToken::with_navigation(self.navigation_gate.clone(), None)
            }
        };
        let used_root = options.root.clone();
        match spawn_conversion(source, options, cancellation.clone()) {
            Ok(receiver) => {
                let other_folder = used_source.is_some();
                if let Some(folder) = used_source {
                    self.remember_path(&crate::pickers::CONVERT_SOURCE, &folder);
                }
                self.remember_path(&crate::pickers::CONVERT_TARGET, &used_root);
                let (leaf, naming) = (self.convert.leaf.clone(), self.convert.naming.clone());
                self.remember_templates(Some(&leaf), Some(&naming));
                let id = self.add_conversion(receiver, read_folder, &used_root, cancellation);
                if let Some(job) = self.conversions.last_mut() {
                    job.selected_retry = selected_retry;
                }
                if other_folder {
                    self.give_status_window(id);
                }
                self.convert_dialog = false;
            }
            Err(error) => {
                self.conversion_failure(format!("Cannot start JPEG conversion: {error}"));
            }
        }
    }

    /// Starts the conversion queued during the scan, now that the scan listed every photo.
    pub(crate) fn start_queued_conversion(&mut self) {
        if let Some(lock_directory) = self.convert_queued.take() {
            self.start_conversion_in(lock_directory);
        }
    }

    /// Drops a queued conversion whose scan did not list every photo, or on Cancel.
    pub(crate) fn drop_queued_conversion(&mut self, message: &str) {
        if self.convert_queued.take().is_some() {
            self.convert_create_root = false;
            self.convert_message = Some(message.to_owned());
        }
    }

    /// Conversion workers for this machine (design ARC-14): every idle core (logical cores
    /// minus the foreground reservation, at least one), or the value the user set in
    /// Settings > Performance. At most [`MAX_CONVERSION_WORKERS`] are ever used, whatever
    /// the setting says.
    pub(crate) fn conversion_workers(&self) -> usize {
        let budgeted = turbocull_core::jobs::BackgroundPlan::here()
            .workers(turbocull_core::jobs::BackgroundClass::Conversion);
        self.settings
            .profiled
            .worker_count
            .map_or(budgeted, usize::from)
            .clamp(1, MAX_CONVERSION_WORKERS)
    }

    /// The conversion's message, recording every photo it could not convert first, so the
    /// reason outlives the conversion dialog and can be reported.
    pub(crate) fn conversion_summary(&mut self, report: ExportReport) -> (String, Option<String>) {
        for (name, reason) in &report.failed {
            self.record_problem(
                ProblemKind::ConversionFailed,
                reason.clone(),
                Some(name.clone()),
            );
        }
        for name in &report.fallback {
            self.record_problem(
                ProblemKind::ConversionFailed,
                "no capture metadata for the name template; converted under its source name",
                Some(name.clone()),
            );
        }
        for name in &report.colour_unverified {
            self.note_caveats(
                name,
                turbocull_egui::preview_decode::ImageCaveats {
                    colour_unverified: true,
                    ..Default::default()
                },
            );
        }
        for name in &report.orientation_ignored {
            self.note_caveats(
                name,
                turbocull_egui::preview_decode::ImageCaveats {
                    orientation_ignored: true,
                    ..Default::default()
                },
            );
        }
        conversion_summary(report)
    }

    /// `None` for the open folder (an empty field, or a path naming that folder).
    pub(crate) fn conversion_source(&self) -> Result<Option<PathBuf>, String> {
        Self::resolve_conversion_source(
            &self.convert.source,
            self.folder.as_ref().map(|folder| folder.folder()),
        )
    }

    pub(crate) fn resolve_conversion_source(
        text: &str,
        open: Option<&Path>,
    ) -> Result<Option<PathBuf>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let path = PathBuf::from(text);
        if !path.is_absolute() {
            return Err(
                "Enter the source folder's full path, or leave it empty for the open folder."
                    .into(),
            );
        }
        if open.is_some() && path.canonicalize().ok().as_deref() == open {
            return Ok(None);
        }
        Ok(Some(path))
    }

    pub(crate) fn check_conversion(&mut self, ui: &eframe::egui::Ui) {
        let ids: Vec<u64> = self.conversions.iter().map(|job| job.id).collect();
        for id in ids {
            self.check_conversion_job(id, ui);
        }
    }

    /// Removes the conversion `id` from the job list.
    fn take_conversion(&mut self, id: u64) -> Option<ConversionJob> {
        let index = self.conversions.iter().position(|job| job.id == id)?;
        Some(self.conversions.remove(index))
    }

    fn check_conversion_job(&mut self, id: u64, ui: &eframe::egui::Ui) {
        loop {
            let Some(job) = self.conversions.iter_mut().find(|job| job.id == id) else {
                return;
            };
            job.clock
                .observe(job.cancellation.is_paused(), Instant::now());
            match job.receiver.try_recv() {
                Ok(ConvertEvent::Progress(progress)) => job.progress = progress,
                Ok(ConvertEvent::Finished(result)) => {
                    let mut job = self.take_conversion(id);
                    let took = job.as_ref().map(|job| {
                        turbocull_egui::job_speed::completion_text(
                            conversion_amount(job.progress),
                            job.clock.active(Instant::now()),
                        )
                    });
                    let report = match *result {
                        Ok(report) => {
                            let (message, problems) = self.conversion_summary(report);
                            self.convert_message = Some(message + took.as_deref().unwrap_or(""));
                            self.convert_error = problems;
                            Some((self.convert_message.clone(), self.convert_error.clone()))
                        }
                        Err(FolderSessionError::Provider(
                            turbocull_core::filesystem::ProviderError::Cancelled,
                        )) => {
                            self.convert_error = Some(
                                "JPEG conversion was cancelled before it started; nothing was converted."
                                    .into(),
                            );
                            Some((None, self.convert_error.clone()))
                        }
                        Err(FolderSessionError::Export(
                            turbocull_core::export::ExportError::Collision(names),
                        )) if self.convert.policy == CollisionPolicy::Ask
                            || job.as_ref().is_some_and(|job| job.selected_retry.is_some()) =>
                        {
                            self.convert_selected_retry =
                                job.as_mut().and_then(|job| job.selected_retry.take());
                            self.convert_collisions = Some(names);
                            None
                        }
                        Err(error) => {
                            let text =
                                format!("Nothing was converted: {}", Self::folder_error(error));
                            self.drop_queued_job(crate::app::job_queue::CONVERSION_FAILED);
                            self.conversion_failure(text.clone());
                            self.report_blocking("JPEG conversion failed", text.clone());
                            Some((None, Some(text)))
                        }
                    };
                    self.keep_report(job.as_ref(), report);
                    return;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    let job = self.take_conversion(id);
                    let text = "JPEG conversion stopped unexpectedly; originals and finished JPEGs are kept.";
                    self.drop_queued_job(crate::app::job_queue::CONVERSION_FAILED);
                    self.conversion_failure(text);
                    self.report_blocking("JPEG conversion failed", text.into());
                    self.keep_report(job.as_ref(), Some((None, Some(text.into()))));
                    return;
                }
            }
        }
    }

    /// The one job-wide question when output names are already taken (owner decision
    /// 2026-10-14). A choice starts the conversion again with it; Cancel converts nothing.
    pub(crate) fn conversion_collision_window(&mut self, context: &eframe::egui::Context) {
        let Some(names) = &self.convert_collisions else {
            return;
        };
        let mut choice = None;
        let shown = crate::native_window::Dialog::new("JPEG names already taken", [620.0, 380.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                choice = crate::app::file_jobs::collision_choice(ui, names, true);
            });
        if shown.close {
            choice = Some(crate::app::file_jobs::CollisionChoice::Cancel);
        }
        match choice {
            Some(crate::app::file_jobs::CollisionChoice::Apply(policy)) => {
                self.convert_collisions = None;
                self.retry_conversion(policy);
            }
            Some(crate::app::file_jobs::CollisionChoice::Cancel) => {
                self.convert_collisions = None;
                self.convert_selected_retry = None;
                self.convert_message = Some("Cancelled; nothing was converted.".into());
            }
            None => {}
        }
    }

    pub(crate) fn retry_conversion(&mut self, policy: CollisionPolicy) {
        let Some(mut pending) = self.convert_selected_retry.take() else {
            self.convert_run_policy = Some(policy);
            self.begin_conversion();
            return;
        };
        let source = pending.snapshot.folder();
        if let Some(error) = self.conversion_overlap(source, &pending.options.root) {
            self.conversion_failure(error);
        } else if !self.job_busy.is_empty()
            && self
                .folder
                .as_ref()
                .is_some_and(|folder| folder.folder() == source)
        {
            self.conversion_failure(format!(
                "{} is changing files in this folder; convert after it finishes.",
                self.job_label
            ));
        } else {
            pending.options.policy = policy;
            self.launch_conversion(ConvertSource::Selected(pending.snapshot), pending.options);
        }
    }

    /// `first photo -> leaf/name.jpg` for the current conversion choices.
    pub(crate) fn conversion_example(&self) -> Result<Option<String>, String> {
        let (leaf, naming) = self.convert.templates().map_err(naming_error)?;
        if self.convert_selection_only || !matches!(self.conversion_source(), Ok(None)) {
            return Ok(None);
        }
        let Some(photo) = self.photo_page.first() else {
            return Ok(None);
        };
        let input = export_photo(photo);
        let folder = resolve_leaves(
            std::slice::from_ref(&input),
            leaf.as_ref(),
            self.convert.sequence_start,
        )
        .map_err(export_error)?
        .names
        .remove(0);
        let rendered = match naming.render_detailed(&input.fields(), self.convert.sequence_start) {
            Err(turbocull_core::naming::NamingError::MissingField { field, .. }) => {
                let stem = input
                    .relative_path
                    .rsplit_once('.')
                    .map_or(input.relative_path.as_str(), |(stem, _)| stem);
                return Ok(Some(format!(
                    "{} -> {} (no {field}: keeps its name)",
                    input.relative_path,
                    turbocull_core::export::output_relative_name(&folder, &format!("{stem}.jpg"))
                )));
            }
            result => result.map_err(naming_error)?,
        };
        Ok(Some(format!(
            "{} -> {}{}",
            input.relative_path,
            turbocull_core::export::output_relative_name(
                &folder,
                &format!("{}.jpg", rendered.stem)
            ),
            removed_note(&rendered.removed)
        )))
    }
}

/// `path` with its longest existing ancestor resolved, so a target folder that the job
/// creates later compares with the same folder entered another way.
fn resolved_folder(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(resolved) = existing.canonicalize() {
            let mut resolved = turbocull_egui::platform::locations::plain_path(&resolved);
            resolved.extend(missing.iter().rev());
            return resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// A conversion's photos so far, for its speed. Conversion counts no bytes.
pub(crate) fn conversion_amount(progress: ExportProgress) -> JobAmount {
    JobAmount {
        items: progress.done,
        unit: "photos",
        bytes: None,
    }
}
