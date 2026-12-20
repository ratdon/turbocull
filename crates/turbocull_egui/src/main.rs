// Release builds open no console window on Windows; debug builds keep it for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use turbocull_core::analysis::LumaHistogram;
use turbocull_core::db::{
    BulkEdit, ConflictChoice, DatabaseError, GroupOutcome, MAX_STACK_REQUEST,
    PORTABLE_CONFLICT_PAGE_LIMIT, PageRequest, PhotoCursor, PhotoDecision, PhotoPage,
    PortableConflict, REVIEW_PAGE_LIMIT, ReviewablePhoto, StackSummary, UngroupOutcome,
    UnresolvedPhotoAlternative,
};
use turbocull_core::export::{
    DEFAULT_MAX_EDGE, DEFAULT_QUALITY, ExportSettings, MAX_CONVERSION_WORKERS, MAX_MAX_EDGE,
    MIN_MAX_EDGE, resolve_leaves,
};
use turbocull_core::inspection::{
    DEFAULT_INSPECTION_BYTES, InspectionLimits, Triggers, View, Zoom, inspection_size, is_upgrade,
};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::{NameTemplate, PLACEHOLDER_HELP};
use turbocull_core::preview_sources::SourceStatistics;
use turbocull_core::preview_window::{
    DEFAULT_NAVIGATION_QUIET_MS, DEFAULT_PREVIEW_WINDOW_BYTES, DEFAULT_RAPID_NAVIGATION_HZ,
    Direction, NavigationPace, PreviewWindow, SlotState, prefetch_order,
};
use turbocull_core::problems::{ProblemKind, ProblemLog};
use turbocull_core::review::{
    PhotoFilter, PhotoRecordKey, PhotoSelection, PhotoView, SelectionSummary, SortDirection,
    TagFilter,
};
use turbocull_core::rotation::QuarterTurns;
use turbocull_core::settings::shortcuts::ShortcutAction;
use turbocull_core::settings::viewer::InitialView;
use turbocull_core::skimming::{SkimPace, SkimPoll, Skimmer, adjust_interval};
use turbocull_core::stacking::MAX_STACK_GAP_MS;
use turbocull_core::transfer::{CollisionPolicy, TransferError, TransferKind};
use turbocull_egui::analysis_lane::{
    AnalysisKey, AnalysisLane, AnalysisPriority, AnalysisRequest, Requested,
};
use turbocull_egui::job_speed::{JobAmount, JobClock};
use turbocull_egui::platform::export::{ExportOptions, ExportProgress, ExportReport, export_photo};
use turbocull_egui::platform::rotate::RotateOutcome;
use turbocull_egui::platform::sessions::{
    RetainedSession, delete_inactive_session, inactive_sessions,
};
use turbocull_egui::platform::transfer::{
    FolderCollision, TransferOptions, TransferProgress, TransferTarget,
};
use turbocull_egui::platform::{
    self, DiscoveryProgress, FolderSession, FolderSessionError, LocalStateAccess,
    PhotoRecoveryChoice, SessionCleanup, folder_lock::FolderLockError,
};
use turbocull_egui::preview_worker::{PreviewKind, PreviewWorker, VIEWER_EDGE};

mod analysis_view;
mod app;
mod appearance;
mod badges;
mod browser;
mod commands;
mod grid;
mod native_window;
mod numeric;
mod panes;
mod pickers;
#[cfg(all(test, feature = "profiling"))]
mod profile;
mod settings_window;
#[cfg(test)]
mod window_tests;

use turbocull_egui::constants::{
    ANALYSIS_ATTEMPTS, ANALYSIS_PENDING_LIMIT, ANALYSIS_RETRIES_PER_FRAME,
    ANALYSIS_RETRY_WHEN_QUEUED, BUSY_MESSAGE, CONTROLS_MIN_HEIGHT, CONVERT_SCOPE, FILE_JOB_SCOPE,
    FINAL_SYNC_WAIT, FOLDER_NOT_WRITABLE_NOTE, GRID_MIN_HEIGHT, HISTOGRAM_HISTORY,
    READ_ONLY_SETTING_NOTE, REPLACE_HELP, RETAINED_LIMIT_STEP, REVIEW_PAGE_SIZE, SORT_FIELDS,
    SYNC_BUSY_MESSAGE,
};
use turbocull_egui::spawn::{
    OpenStorage, spawn_conversion, spawn_file_job, spawn_folder_open, spawn_portable_sync,
    spawn_root_scan,
};
use turbocull_egui::summaries::{
    collision_question_text, conversion_summary, decision_question_text, display_only_rotation,
    earlier_state_text, export_error, job_summary, list_names, naming_error, other_folder_text,
    sort_label, transfer_error,
};
use turbocull_egui::types::{
    CachedPreview, CloseTarget, CollisionPrompt, ConvertEvent, ConvertForm, ConvertSource,
    ErrorField, FileJob, GroupAction, InspectionImage, JobEvent, JobFailure, JobOutcome,
    LargePreviewSessionChoice, PageSide, PageTarget, PendingAnalysis, PresentedReview, PreviewKey,
    RatingMode, ScanEvent, SizeMode, SyncAction, SyncEvent, TimezoneForm, XmpAction, preview_key,
    record_key, removed_note, same_record, texture_bytes,
};

#[derive(Clone)]
struct PresentedPhoto {
    photo: ReviewablePhoto,
    texture: app::pinned_upload::ViewerTexture,
    viewport: Option<app::pinned_viewport::Region>,
    /// Oriented embedded-preview size; zoom geometry uses it, never the texture size.
    source_size: [usize; 2],
    histogram: Option<std::sync::Arc<LumaHistogram>>,
    /// Decoded pixels for histogram analysis and adaptive pinned viewports.
    pixels: Option<std::sync::Arc<Vec<u8>>>,
    caveats: turbocull_egui::preview_decode::ImageCaveats,
}

struct DesktopApp {
    settings: turbocull_core::settings::Settings,
    /// Everything that failed this run, grouped and bounded, shown behind **Problems** and
    /// appended to `problem_log` (owner decision 2026-10-03: nothing fails silently).
    problems: ProblemLog,
    /// Open settings window with its unsaved draft.
    settings_dialog: Option<settings_window::SettingsDialog>,
    /// Where Increase Limit saves settings; `None` keeps changes in memory (tests).
    settings_path: Option<PathBuf>,
    /// OS-local state directory checked for retained sessions; `None` skips the check.
    local_directory: Option<PathBuf>,
    retained_checked: bool,
    retained_prompt: bool,
    retained_dismissed: bool,
    retained_sessions: Vec<RetainedSession>,
    retained_selected: HashSet<PathBuf>,
    retained_confirm: bool,
    retained_status: Option<String>,
    retained_error: Option<String>,
    folder: Option<FolderSession>,
    folder_path: String,
    folder_error: Option<String>,
    pending_folder_path: Option<PathBuf>,
    /// Saved decisions of an earlier folder at a path being opened or written, waiting for
    /// Keep Aside, Delete or Cancel.
    earlier_prompt: Option<app::saved_state::EarlierPrompt>,
    /// Unpublished decisions of this same folder on this computer, found by a direct-mode
    /// open, waiting for Merge Into Folder or Cancel (design Section 14.0 item 4).
    unpublished_prompt: Option<app::unpublished::UnpublishedPrompt>,
    /// Discard Saved State was pressed and waits for confirmation.
    discard_prompt: bool,
    pending_folder: Option<Receiver<Result<FolderSession, FolderSessionError>>>,
    pending_scan: Option<Receiver<ScanEvent>>,
    pending_sync: Option<Receiver<SyncEvent>>,
    scanning_path: Option<PathBuf>,
    syncing_path: Option<PathBuf>,
    folder_write_enabled: bool,
    decisions_copy_folder: String,
    merge_decisions_path: String,
    /// XMP jobs act on the whole folder instead of the selection.
    xmp_whole_folder: bool,
    /// An XMP export or purge waiting for Continue, with its frozen photo scope.
    xmp_confirm: Option<(XmpAction, Vec<PhotoRecordKey>)>,
    sync_error: Option<String>,
    sync_message: Option<String>,
    sync_cancellation: Option<CancellationToken>,
    scan_cancellation: Option<CancellationToken>,
    scan_progress: Option<DiscoveryProgress>,
    scan_copies: Option<platform::scan_copies::ScanCopies>,
    scan_copies_clean_missing: bool,
    pending_review: Vec<UnresolvedPhotoAlternative>,
    pending_review_error: Option<String>,
    review_after: Option<(String, String)>,
    review_history: Vec<Option<(String, String)>>,
    review_has_more: bool,
    selected_review: Option<UnresolvedPhotoAlternative>,
    presented_review: Option<PresentedReview>,
    review_choice: Option<PhotoRecoveryChoice>,
    bulk_identity_prompt: Option<(PhotoRecoveryChoice, Vec<UnresolvedPhotoAlternative>)>,
    review_generation: u64,
    review_error: Option<String>,
    review_status: Option<String>,
    conflicts: Vec<PortableConflict>,
    conflict_count: i64,
    conflict_after: Option<String>,
    conflict_error: Option<String>,
    conflict_status: Option<String>,
    photo_page: Vec<ReviewablePhoto>,
    photo_page_first: Option<PhotoCursor>,
    photo_page_last: Option<PhotoCursor>,
    photo_page_has_previous: bool,
    photo_page_has_next: bool,
    page_load: app::page_load::PageLoad,
    /// Photos in the folder when the active filter matches none of them; `None` otherwise.
    filter_hidden_photos: Option<usize>,
    photo_view: PhotoView,
    rating_mode: RatingMode,
    /// Star value of the filter; unused while `rating_mode` is `Any`.
    rating_stars: u8,
    selection: PhotoSelection,
    /// Where a Shift+click or Shift+arrow range starts; `None` uses the displayed photo.
    selection_anchor: Option<PhotoRecordKey>,
    /// Open Tools dialog (Rename, Copy, Move, Convert Timezone).
    tool_dialog: Option<commands::Tool>,
    /// A click in the Tools dialog's template help adds to the folder name, not the file name.
    tool_help_adds_to_folder: bool,
    /// Whole groups selected (design Section 7.2); unlike record selection, a filter change
    /// never drops them, and actions reach members the filter hides.
    selected_groups: BTreeSet<String>,
    group_decision_prompt: Option<app::selection::GroupDecisionPrompt>,
    /// Summaries of the groups on this page and the selected groups.
    group_summaries: HashMap<String, StackSummary>,
    /// Capture-time gap in milliseconds for Group Bursts; empty until chosen.
    group_gap: String,
    selection_summary: SelectionSummary,
    selection_status: Option<String>,
    selection_error: Option<String>,
    destination_path: String,
    /// Leaf-folder template under the target root; empty puts photos in the root itself.
    leaf_template: String,
    collision_policy: CollisionPolicy,
    /// Per-photo collision questions from the last file job, answered before it runs again.
    collision_prompt: Option<CollisionPrompt>,
    /// Equal-time decision differences at a copy/move destination, answered once for the job
    /// before it runs again (design Section 10.3).
    decision_prompt: Option<app::decision_prompt::DecisionPrompt>,
    /// The last started file job, kept so a collision question can run it again.
    last_job: Option<(FileJob, Vec<PhotoRecordKey>, &'static str, bool)>,
    /// Failures that stopped a whole job, shown one at a time until the user presses OK.
    blocking_failures: VecDeque<(&'static str, String)>,
    transfer_kind: TransferKind,
    rename_during_transfer: bool,
    sync_decisions_sidecars_companions: bool,
    /// File-extension option of Copy, Move and Rename; reset at each folder close.
    extension_form: app::extension_form::ExtensionForm,
    name_template: String,
    name_timezone: TimezoneForm,
    sequence_start: u64,
    /// Invalid numeric entries of the copy/move/rename row and the conversion form, from the
    /// last drawn frame; they block the job that uses them.
    file_job_invalid: Vec<String>,
    convert_invalid: Vec<String>,
    /// A job's missing target folder waiting for Create or Cancel.
    create_folder_prompt: Option<app::create_folder::CreateFolderPrompt>,
    /// The next conversion start may create its missing target folder.
    convert_create_root: bool,
    convert: ConvertForm,
    convert_dialog: bool,
    convert_selection_only: bool,
    /// Running conversions, oldest first (design EXP-48).
    conversions: Vec<app::conversion::ConversionJob>,
    /// The worker pool every conversion shares (design EXP-50).
    conversion_slots: std::sync::Arc<turbocull_core::jobs::SlotPool>,
    /// The last conversion ID handed out.
    next_conversion_id: u64,
    /// Final reports of conversions that ended with their status window shown (EXP-51).
    conversion_reports: Vec<app::conversion_window::ConversionReport>,
    /// **File operations** jobs, their dialog and interrupted jobs (design 10.5).
    plain: app::plain_jobs::PlainJobs,
    /// A conversion of the open folder asked for during its scan: the lock directory it
    /// starts with when the scan completes.
    convert_queued: Option<PathBuf>,
    /// A rename or move asked for while a conversion reads the open folder.
    job_queued: Option<app::job_queue::QueuedJob>,
    convert_message: Option<String>,
    convert_error: Option<String>,
    /// Output names already taken under the Ask policy, waiting for one job-wide choice.
    convert_collisions: Option<Vec<String>>,
    convert_selected_retry: Option<app::conversion::SelectedConversion>,
    /// The job-wide choice for the next conversion start only.
    convert_run_policy: Option<CollisionPolicy>,
    close_request: Option<CloseTarget>,
    close_after_jobs: Option<CloseTarget>,
    /// A final database sync is running; close this target when it returns.
    close_after_sync: Option<(CloseTarget, bool, Instant)>,
    /// The window close was already allowed; do not intercept it again.
    app_closing: bool,
    last_activity: Instant,
    /// Generation of the last idle sync attempt, so a failing sync is not retried until edits.
    idle_sync_generation: Option<i64>,
    job_label: &'static str,
    /// The running file job can pause (copy/move; a rename is not paused between its phases).
    job_pausable: bool,
    pending_job: Option<Receiver<JobEvent>>,
    job_busy: HashSet<PhotoRecordKey>,
    job_cancellation: Option<CancellationToken>,
    job_progress: Option<TransferProgress>,
    /// Active time of the running file job, for its speed (new_bugs.txt items 2-3).
    job_clock: Option<JobClock>,
    job_message: Option<String>,
    job_error: Option<String>,
    /// Path of the destination folder that became unavailable during transfer.
    destination_unavailable_path: Option<PathBuf>,
    /// A copy, move or rename that continues on a folder closed during it (TASK_138).
    detached_job: Option<app::detached_job::DetachedJob>,
    selected_photo: Option<ReviewablePhoto>,
    presented_photo: Option<PresentedPhoto>,
    /// A display-only clockwise turn of the photo with this key; it ends when another photo
    /// is shown and is never saved (design Section 13.5).
    display_turn: Option<(PreviewKey, QuarterTurns)>,
    image_error: Option<String>,
    /// Which embedded-image resolutions this session actually decoded, by purpose, so the
    /// settings window can show what a tile or viewer size really pulls from a camera
    /// (design Section 5.2).
    preview_sources: SourceStatistics,
    /// The analysis class's own lane (design Section 2.1): the luma histogram, never on the
    /// path that presents a photo.
    analysis_lane: Option<AnalysisLane>,
    /// Finished histograms from the analysis lane, by photo and file version, so a neighbour
    /// presented from cache draws its own histogram (design Section 6.2). Bounded; never
    /// persisted and never carried to another folder.
    histograms: HashMap<AnalysisKey, Arc<LumaHistogram>>,
    /// Keys in [`Self::histograms`], oldest first, so the history stays bounded.
    histogram_order: VecDeque<AnalysisKey>,
    /// Images the analysis lane skipped or had displaced, asked for again once it drains.
    pending_analysis: VecDeque<PendingAnalysis>,
    /// A cached photo shown without pixels was decoded again once for its histogram.
    histogram_redecode: Option<PreviewKey>,
    photo_worker: Option<PreviewWorker>,
    stopping_workers: Vec<PreviewWorker>,
    visible_generation: u64,
    /// JPEG conversions pause for the preview lanes' navigation work before each photo.
    navigation_gate: turbocull_core::jobs::NavigationGate,
    /// Member displayed when its group was collapsed, shown again on expansion (session).
    group_children: HashMap<String, PhotoRecordKey>,
    /// Virtualized thumbnail grid of the whole view and its thumbnail cache.
    grid: grid::GridState,
    nearby: PreviewWindow<PreviewKey, CachedPreview>,
    neighbours_before: Vec<ReviewablePhoto>,
    neighbours_after: Vec<ReviewablePhoto>,
    /// Reported free memory was below the reserve at the last check (design PRV-126).
    low_memory: bool,
    /// The low-memory message was shown in this folder; it is shown once per folder.
    low_memory_warned: bool,
    low_memory_message: Option<String>,
    /// A very large photo was found in this folder; the dialog shows once per folder (PRV-127).
    very_large_warned: bool,
    /// The very-large-photo dialog waits for OK or close.
    very_large_prompt: bool,
    navigation_direction: Direction,
    /// Recent navigation times; rapid navigation pauses background preview work.
    pace: NavigationPace,
    /// Held previous/next key, paced by TurboCull (design Section 13.2).
    skimmer: Skimmer,
    /// Skim interval for this session; Skim faster/slower change it, Save resets it.
    skim_interval_ms: u32,
    /// When the displayed photo was presented or reported unavailable.
    shown_at: Option<Instant>,
    /// A held key is skimming: no inspection decoding (design Section 5.3).
    skimming: bool,
    zoom: Zoom,
    /// While set, `zoom` follows this view at every viewer size (a new photo's initial view,
    /// Fit or 100 %); the user's own zoom or pan clears it.
    zoom_follow: Option<InitialView>,
    pinned_zoom: Option<Zoom>,
    pinned_previews: app::pinned_preview::PinnedPreviews,
    pinned_upload: app::pinned_upload::PinnedUpload,
    pinned_preview_prompt: bool,
    inspection: Option<InspectionImage>,
    inspection_pending: Option<(PreviewKey, [u32; 2])>,
    inspection_generation: u64,
    inspection_failed: Option<(PreviewKey, String)>,
    /// The user asked for full preview detail of the displayed photo.
    inspection_full: bool,
    /// Displayed photo the inspection state belongs to, and since when it is displayed.
    inspected_key: Option<PreviewKey>,
    presented_since: Instant,
    /// Viewer size in points and display scale from the last drawn frame.
    viewer_viewport: Option<([f32; 2], f32)>,
    /// The oriented size of the medium (display-tier) embedded preview for the current camera,
    /// learned from the first successfully decoded photo. Used to detect when the viewer fit
    /// exceeds the medium preview (design Section 5.5, option 1).
    medium_preview_size: Option<[u32; 2]>,
    /// Whether the large-preview prompt has been shown this session. Once shown, the user's
    /// choice is remembered for the session unless they choose to make it permanent.
    large_preview_prompted: bool,
    /// The user's choice for large-preview handling this session. Updated from the prompt or
    /// from the permanent setting on startup.
    large_preview_session_choice: LargePreviewSessionChoice,
    /// Whether the user chose to remember their choice permanently (updates the setting).
    large_preview_remember_choice: bool,
    help_page: Option<commands::HelpPage>,
    /// What the last **Copy Diagnostic Info** put on the clipboard, shown in its window.
    diagnostic_text: String,
    /// Graphics adapter and backend, read when the window starts; `None` in tests.
    graphics: Option<String>,
    no_dedicated_gpu: bool,
    /// Open **Problems** list; opening it marks everything read.
    problems_open: bool,
    /// Where failures are appended, beside the settings file; `None` keeps them in the app.
    problem_log: Option<PathBuf>,
    /// Recently used paths shared by every path field (newest first, at most 15).
    recent_paths: turbocull_core::recent_paths::RecentPaths,
    /// Where `recent_paths` is saved, beside the settings file; `None` keeps it in memory.
    recent_paths_file: Option<PathBuf>,
    /// Name templates used recently in any copy, move, rename or conversion dialog.
    recent_templates: turbocull_core::recent_templates::RecentTemplates,
    /// Where `recent_templates` is saved; `None` keeps it in memory.
    recent_templates_file: Option<PathBuf>,
    /// Where the last filter and sort order are saved; `None` keeps them in memory.
    last_view_file: Option<PathBuf>,
    /// The extension of the open folder's first photo by name, shown after file-name fields.
    folder_extension: Option<String>,
    /// Side panes, detached preview and fullscreen state for this session.
    layout: panes::LayoutState,
    browser: browser::BrowserState,
    /// A folder chosen in the browser, opened once the current one is closed.
    open_after_close: Option<PathBuf>,
    /// Folder switches that wait for a file job or a scan.
    switch: app::switch::FolderSwitch,
    /// Folder-lock directory for Open Folder and jobs; `None` uses the OS-local default (tests
    /// set it).
    lock_directory: Option<PathBuf>,
    /// Focus peaking and histogram toggles and the prepared peaking overlay.
    analysis: analysis_view::AnalysisState,
}

impl DesktopApp {
    fn new(settings: turbocull_core::settings::Settings) -> Self {
        let window_bytes = settings
            .profiled
            .preview_cache_bytes
            .unwrap_or(DEFAULT_PREVIEW_WINDOW_BYTES);
        let group_gap = settings
            .profiled
            .stack_gap_ms
            .map_or_else(String::new, |gap| gap.to_string());
        let collision_policy = settings_window::collision_default(settings.collision_action);
        let convert = ConvertForm {
            size_pixels: settings_window::conversion_edge(&settings),
            ..ConvertForm::default()
        };
        Self {
            grid: grid::GridState::new(&settings),
            nearby: PreviewWindow::new(window_bytes),
            neighbours_before: Vec::new(),
            neighbours_after: Vec::new(),
            low_memory: false,
            low_memory_warned: false,
            low_memory_message: None,
            very_large_warned: false,
            very_large_prompt: false,
            navigation_direction: Direction::Forward,
            pace: NavigationPace::default(),
            skimmer: Skimmer::default(),
            skim_interval_ms: settings.navigation.skim_interval_ms,
            shown_at: None,
            skimming: false,
            zoom: Zoom::FIT,
            zoom_follow: Some(settings.viewer.initial_view),
            pinned_zoom: None,
            pinned_previews: app::pinned_preview::PinnedPreviews::new(
                settings.viewer.pinned_cache_slots,
            ),
            pinned_upload: Default::default(),
            pinned_preview_prompt: false,
            inspection: None,
            inspection_pending: None,
            inspection_generation: 0,
            inspection_failed: None,
            inspection_full: false,
            inspected_key: None,
            presented_since: Instant::now(),
            viewer_viewport: None,
            medium_preview_size: None,
            large_preview_prompted: false,
            large_preview_session_choice: LargePreviewSessionChoice::from_mode(
                settings.viewer.large_preview_mode,
            ),
            large_preview_remember_choice: false,
            help_page: None,
            diagnostic_text: String::new(),
            graphics: None,
            no_dedicated_gpu: false,
            problems_open: false,
            problem_log: None,
            recent_paths: Default::default(),
            recent_paths_file: None,
            recent_templates: Default::default(),
            recent_templates_file: None,
            last_view_file: None,
            folder_extension: None,
            layout: panes::LayoutState::new(&settings.layout),
            browser: browser::BrowserState::default(),
            open_after_close: None,
            switch: Default::default(),
            lock_directory: None,
            analysis: analysis_view::AnalysisState::default(),
            settings,
            settings_dialog: None,
            settings_path: None,
            local_directory: None,
            retained_checked: false,
            retained_prompt: false,
            retained_dismissed: false,
            retained_sessions: Vec::new(),
            retained_selected: HashSet::new(),
            retained_confirm: false,
            retained_status: None,
            retained_error: None,
            folder: None,
            folder_path: String::new(),
            folder_error: None,
            pending_folder_path: None,
            earlier_prompt: None,
            unpublished_prompt: None,
            discard_prompt: false,
            pending_folder: None,
            pending_scan: None,
            pending_sync: None,
            scanning_path: None,
            syncing_path: None,
            folder_write_enabled: false,
            decisions_copy_folder: String::new(),
            merge_decisions_path: String::new(),
            xmp_whole_folder: false,
            xmp_confirm: None,
            sync_error: None,
            sync_message: None,
            sync_cancellation: None,
            scan_cancellation: None,
            scan_progress: None,
            scan_copies: None,
            scan_copies_clean_missing: false,
            pending_review: Vec::new(),
            pending_review_error: None,
            review_after: None,
            review_history: Vec::new(),
            review_has_more: false,
            selected_review: None,
            presented_review: None,
            review_choice: None,
            bulk_identity_prompt: None,
            review_generation: 0,
            review_error: None,
            review_status: None,
            conflicts: Vec::new(),
            conflict_count: 0,
            conflict_after: None,
            conflict_error: None,
            conflict_status: None,
            photo_page: Vec::new(),
            photo_page_first: None,
            photo_page_last: None,
            photo_page_has_previous: false,
            photo_page_has_next: false,
            page_load: Default::default(),
            filter_hidden_photos: None,
            photo_view: PhotoView {
                stacks: true,
                ..PhotoView::default()
            },
            rating_mode: RatingMode::Any,
            rating_stars: 0,
            selection: PhotoSelection::default(),
            selection_anchor: None,
            tool_dialog: None,
            tool_help_adds_to_folder: false,
            selected_groups: BTreeSet::new(),
            group_decision_prompt: None,
            group_summaries: HashMap::new(),
            group_gap,
            selection_summary: SelectionSummary::default(),
            selection_status: None,
            selection_error: None,
            destination_path: String::new(),
            leaf_template: String::new(),
            collision_policy,
            collision_prompt: None,
            decision_prompt: None,
            last_job: None,
            blocking_failures: VecDeque::new(),
            transfer_kind: TransferKind::Copy,
            rename_during_transfer: false,
            sync_decisions_sidecars_companions: true,
            extension_form: Default::default(),
            name_template: "{date}_{seq:4}".into(),
            name_timezone: TimezoneForm::default(),
            sequence_start: 1,
            file_job_invalid: Vec::new(),
            convert_invalid: Vec::new(),
            create_folder_prompt: None,
            convert_create_root: false,
            convert,
            convert_dialog: false,
            convert_selection_only: false,
            conversions: Vec::new(),
            conversion_slots: turbocull_egui::platform::export::conversion_slots(),
            next_conversion_id: 0,
            conversion_reports: Vec::new(),
            plain: Default::default(),
            convert_queued: None,
            job_queued: None,
            convert_message: None,
            convert_error: None,
            convert_collisions: None,
            convert_selected_retry: None,
            convert_run_policy: None,
            close_request: None,
            close_after_jobs: None,
            close_after_sync: None,
            app_closing: false,
            last_activity: Instant::now(),
            idle_sync_generation: None,
            job_label: "Copying",
            job_pausable: false,
            pending_job: None,
            job_busy: HashSet::new(),
            job_cancellation: None,
            job_progress: None,
            job_clock: None,
            job_message: None,
            job_error: None,
            destination_unavailable_path: None,
            detached_job: None,
            selected_photo: None,
            presented_photo: None,
            display_turn: None,
            image_error: None,
            preview_sources: SourceStatistics::default(),
            analysis_lane: None,
            histograms: HashMap::new(),
            histogram_order: VecDeque::new(),
            pending_analysis: VecDeque::new(),
            histogram_redecode: None,
            problems: ProblemLog::default(),
            photo_worker: None,
            stopping_workers: Vec::new(),
            visible_generation: 0,
            navigation_gate: Default::default(),
            group_children: HashMap::new(),
        }
    }
}

fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Reports a startup failure and exits. A release Windows build has no console, so the
/// message is also shown in a dialog.
fn exit_with(message: &str) -> ! {
    eprintln!("{message}");
    #[cfg(all(windows, not(debug_assertions)))]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(message), wide("TurboCull"));
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
    }
    std::process::exit(1);
}

fn main() {
    if std::env::args_os().any(|argument| argument == "--version") {
        println!("TurboCull {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().any(|argument| argument == "--export-icon") {
        if let Err(error) = native_window::export_icon() {
            exit_with(&format!("TurboCull cannot export its icon: {error}"));
        }
        return;
    }
    let Some(path) = platform::default_settings_path() else {
        exit_with("TurboCull cannot locate a user-local settings directory.");
    };
    let loaded = platform::load_settings_with_report(&path).unwrap_or_else(|error| {
        exit_with(&format!(
            "TurboCull cannot load settings at {}: {error:?}",
            path.display()
        ))
    });
    if std::env::args_os().any(|argument| argument == "--check-settings") {
        return;
    }
    let options = eframe::NativeOptions {
        viewport: native_window::main_viewport(),
        wgpu_options: turbocull_egui::graphics::wgpu_options(loaded.settings.graphics_adapter),
        ..Default::default()
    };
    let mut app = DesktopApp::new(loaded.settings);
    app.pinned_upload.trace_enabled = std::env::var_os("TURBOCULL_TRACE_PINNED").is_some();
    app.pinned_previews.trace = app.pinned_upload.trace_enabled.then(Default::default);
    app.settings_path = Some(path);
    app.local_directory = platform::default_lock_directory();
    app.plain.journal = platform::default_plain_journal_path();
    app.problem_log = platform::default_problem_log_path();
    app.record_shortcut_conflicts(&loaded.shortcut_conflicts);
    app.recent_paths_file = platform::default_recent_paths_path();
    if let Some(file) = app.recent_paths_file.clone() {
        match platform::load_recent_paths(&file) {
            Ok(recent) => app.recent_paths = recent,
            Err(error) => app.record_problem(
                ProblemKind::SettingsNotSaved,
                format!("Recent paths could not be read and start empty: {error}"),
                Some(file.display().to_string()),
            ),
        }
    }
    app.recent_templates_file = platform::default_recent_templates_path();
    if let Some(file) = app.recent_templates_file.clone() {
        match platform::load_recent_templates(&file) {
            Ok(recent) => app.recent_templates = recent,
            Err(error) => app.record_problem(
                ProblemKind::SettingsNotSaved,
                format!("Recent name templates could not be read and start empty: {error}"),
                Some(file.display().to_string()),
            ),
        }
    }
    app.load_last_view(platform::default_last_view_path());
    let text_scale = app.settings.appearance.text_scale();
    let start = move |creation: &eframe::CreationContext<'_>| {
        #[cfg(target_os = "macos")]
        appearance::setup_shortcut_symbols(&creation.egui_ctx, &mut app);
        appearance::apply_text_scale(&creation.egui_ctx, text_scale);
        if let Some(state) = &creation.wgpu_render_state {
            let info = state.adapter.get_info();
            app.no_dedicated_gpu = turbocull_egui::graphics::no_dedicated_gpu(
                info.device_type,
                state
                    .available_adapters
                    .iter()
                    .map(|adapter| adapter.get_info().device_type),
            );
            app.graphics = Some(format!(
                "{} ({:?}, driver {} {})",
                info.name, info.backend, info.driver, info.driver_info
            ));
        }
        Ok(Box::new(app) as Box<dyn eframe::App>)
    };
    if let Err(error) = eframe::run_native("TurboCull", options, Box::new(start)) {
        exit_with(&turbocull_egui::graphics::startup_error(&error));
    }
}
