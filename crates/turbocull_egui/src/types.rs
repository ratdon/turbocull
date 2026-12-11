// Common types used across the desktop application - extracted from main.rs during modularization

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::platform::export::{ExportProgress, ExportReport};
use crate::platform::transfer::{TransferOptions, TransferTarget};
use crate::platform::xmp::{XmpExportReport, XmpImportReport, XmpPurgeReport, XmpRebuildReport};
use crate::platform::{DiscoveryProgress, FolderSession, FolderSessionError};
use turbocull_core::analysis::LumaHistogram;
use turbocull_core::db::UnresolvedPhotoAlternative;
use turbocull_core::discovery::CameraMetadata;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::transfer::{CollisionPolicy, TransferKind};

/// Star filter comparison for the review view.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RatingMode {
    #[default]
    Any,
    Exactly,
    AtLeast,
    AtMost,
}

impl RatingMode {
    /// The comparisons offered once a star value is chosen.
    pub const COMPARISONS: [Self; 3] = [Self::Exactly, Self::AtMost, Self::AtLeast];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Exactly => "=",
            Self::AtLeast => ">=",
            Self::AtMost => "<=",
        }
    }

    /// The mode and star value the Filter menu shows for `range`; `None` when the menu has
    /// no such choice. A range shown by two modes (for example 0-5) takes the first match.
    pub fn from_range(range: turbocull_core::review::RatingRange) -> Option<(Self, u8)> {
        let (min, max) = (range.min(), range.max());
        if min == max {
            Some((Self::Exactly, min))
        } else if min == 0 {
            Some((Self::AtMost, max))
        } else if max == 5 {
            Some((Self::AtLeast, min))
        } else {
            None
        }
    }

    pub fn range(self, stars: u8) -> Option<turbocull_core::review::RatingRange> {
        let stars = stars.min(5);
        match self {
            Self::Any => None,
            Self::Exactly => turbocull_core::review::RatingRange::exactly(stars).ok(),
            Self::AtLeast => turbocull_core::review::RatingRange::new(stars, 5).ok(),
            Self::AtMost => turbocull_core::review::RatingRange::new(0, stars).ok(),
        }
    }
}

/// Where a page move names its page relative to the listed photo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageTarget {
    First,
    Last,
    Keep,
}

/// Where a page move names its page relative to the listed photo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageSide {
    /// The page starts at that photo.
    At,
    /// The page starts after it.
    After,
    /// The full page ends at it.
    Before,
}

/// Group actions for selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroupAction {
    /// Group the selected photos and groups by hand.
    Group,
    /// Take the selected photos (and all members of selected groups) out of their groups.
    Ungroup,
    UngroupBursts,
    /// Group ungrouped photos by capture-time gap.
    Bursts,
}

/// The user's choice for handling viewer fits that exceed the medium preview.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LargePreviewSessionChoice {
    /// Show medium preview and ask before decoding full preview.
    #[default]
    Ask,
    /// Always use medium preview; never decode full preview for viewer-sized images.
    MediumOnly,
    /// Always decode full preview when viewer fit exceeds medium preview.
    FullPreview,
}

impl LargePreviewSessionChoice {
    pub fn from_mode(mode: turbocull_core::settings::viewer::LargePreviewMode) -> Self {
        match mode {
            turbocull_core::settings::viewer::LargePreviewMode::Ask => Self::Ask,
            turbocull_core::settings::viewer::LargePreviewMode::MediumOnly => Self::MediumOnly,
            turbocull_core::settings::viewer::LargePreviewMode::FullPreview => Self::FullPreview,
        }
    }

    pub fn to_mode(self) -> turbocull_core::settings::viewer::LargePreviewMode {
        match self {
            Self::Ask => turbocull_core::settings::viewer::LargePreviewMode::Ask,
            Self::MediumOnly => turbocull_core::settings::viewer::LargePreviewMode::MediumOnly,
            Self::FullPreview => turbocull_core::settings::viewer::LargePreviewMode::FullPreview,
        }
    }
}

/// The one higher-resolution image of the displayed photo.
#[derive(Clone)]
pub struct InspectionImage {
    pub key: PreviewKey,
    pub texture: eframe::egui::TextureHandle,
}

/// A sliding-window slot belongs to one record at one native file version.
pub type PreviewKey = (PhotoRecordKey, Vec<u8>);

pub fn preview_key(photo: &turbocull_core::db::ReviewablePhoto) -> PreviewKey {
    (record_key(photo), photo.file_version.clone())
}

#[derive(Clone)]
pub struct CachedPreview<T = eframe::egui::TextureHandle> {
    pub texture: T,
    pub source_size: [usize; 2],
    pub histogram: Option<Arc<LumaHistogram>>,
    pub caveats: crate::preview_decode::ImageCaveats,
}

/// One image waiting to be asked for again.
#[derive(Clone)]
pub struct PendingAnalysis {
    pub request: crate::analysis_lane::AnalysisRequest,
    pub attempts: u8,
}

/// A presented review alternative.
pub struct PresentedReview {
    pub alternative: UnresolvedPhotoAlternative,
    pub texture: eframe::egui::TextureHandle,
    pub source_size: [usize; 2],
    pub metadata: CameraMetadata,
}

/// Scan event from background thread.
pub enum ScanEvent {
    Progress(DiscoveryProgress),
    /// Root photos the scan confirmed; the window lists them (design Section 8.2).
    Listed(Vec<String>),
    Copies(Result<crate::platform::scan_copies::ScanCopies, FolderSessionError>),
    /// The scan's own job session, which the window drops, or adopts when it has none.
    Finished(FolderSession, Result<DiscoveryProgress, FolderSessionError>),
    /// The scan's job session could not be opened; nothing was scanned.
    StartFailed(FolderSessionError),
}

/// Database sync action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyncAction {
    Publish,
    /// Save a dated copy of the decisions in another folder.
    SaveCopy(PathBuf),
    /// Merge matching decisions from a chosen database file.
    MergeFile(PathBuf),
}

impl SyncAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Publish => "Database sync",
            Self::SaveCopy(_) => "Saving a decisions copy",
            Self::MergeFile(_) => "Merging decisions",
        }
    }
}

/// Sync event from background thread.
pub enum SyncEvent {
    Finished(
        FolderSession,
        SyncAction,
        Result<String, FolderSessionError>,
    ),
    /// The action's job session could not be opened; nothing was changed.
    StartFailed(SyncAction, FolderSessionError),
}

/// Shared naming options: off-by-default **Convert timezone** and on-by-default
/// **Don't repeat parts already in the name**.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimezoneForm {
    pub enabled: bool,
    pub from: String,
    pub to: String,
    pub avoid_repeats: bool,
}

impl Default for TimezoneForm {
    fn default() -> Self {
        Self {
            enabled: false,
            from: String::new(),
            to: String::new(),
            avoid_repeats: true,
        }
    }
}

impl TimezoneForm {
    pub fn apply(
        &self,
        template: turbocull_core::naming::NameTemplate,
    ) -> Result<turbocull_core::naming::NameTemplate, turbocull_core::naming::NamingError> {
        let shift = if self.enabled {
            Some(turbocull_core::naming::TimeShift::parse(
                &self.from, &self.to,
            )?)
        } else {
            None
        };
        Ok(template
            .with_time_shift(shift)
            .with_repeat_guard(self.avoid_repeats))
    }

    /// Switched on for the first time, offer the photo's own EXIF offset as the **from** zone.
    pub fn prefill_from(&mut self, exif_offset: Option<&str>) {
        if let Some(zone) = turbocull_core::naming::exif_offset_timezone(exif_offset) {
            self.from = zone.label();
        }
    }

    pub fn show(&mut self, ui: &mut eframe::egui::Ui, exif_offset: Option<&str>) {
        ui.checkbox(&mut self.avoid_repeats, "Don't repeat parts already in the name")
            .on_hover_text("Keeps an already applied name, and does not add a prefix, suffix, or this photo's own capture date/time again when the name already has it");
        let mut enabled = self.enabled;
        ui.checkbox(&mut enabled, "Convert timezone (dates and times in names only)")
            .on_hover_text("Changes generated names and folders only; EXIF and saved capture times are never changed");
        let first_switch_on = enabled && !self.enabled;
        self.enabled = enabled;
        if self.enabled {
            crate::zone_picker::zone_row(
                ui,
                "from",
                &mut self.from,
                turbocull_core::naming::NAME_TIMEZONE_HINT,
            );
            crate::zone_picker::zone_row(
                ui,
                "to",
                &mut self.to,
                "Zone to name the photos in, the same kinds of value",
            );
            if first_switch_on
                && turbocull_core::naming::exif_offset_timezone(exif_offset).is_some()
            {
                self.prefill_from(exif_offset);
            }
            ui.weak(format!(
                "Timezone database {}. Type to search, or pick from the list.",
                turbocull_core::naming::TIME_ZONE_DATABASE
            ));
        }
    }
}

/// Size mode for conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizeMode {
    LongestEdge,
    Width,
    Height,
    Percent,
    KeepPreview,
}

impl SizeMode {
    pub const ALL: [Self; 5] = [
        Self::LongestEdge,
        Self::Width,
        Self::Height,
        Self::Percent,
        Self::KeepPreview,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LongestEdge => "Longest edge (px)",
            Self::Width => "Width (px)",
            Self::Height => "Height (px)",
            Self::Percent => "Percentage of preview",
            Self::KeepPreview => "Keep preview size",
        }
    }
}

/// Conversion choices, kept for the whole app session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConvertForm {
    /// Empty means the folder open for culling.
    pub source: String,
    pub root: String,
    pub leaf: String,
    pub naming: String,
    pub sequence_start: u64,
    pub policy: CollisionPolicy,
    pub size_mode: SizeMode,
    pub full_resolution: bool,
    pub size_pixels: u32,
    pub size_percent: u32,
    pub quality: u8,
    pub timezone: TimezoneForm,
    /// The template help adds a clicked placeholder to the folder name, not the file name.
    pub help_adds_to_folder: bool,
}

impl Default for ConvertForm {
    fn default() -> Self {
        Self {
            source: String::new(),
            root: String::new(),
            leaf: turbocull_core::export::DEFAULT_LEAF_TEMPLATE.into(),
            naming: turbocull_core::export::DEFAULT_NAME_TEMPLATE.into(),
            sequence_start: 1,
            policy: CollisionPolicy::Ask,
            size_mode: SizeMode::LongestEdge,
            full_resolution: false,
            size_pixels: turbocull_core::export::DEFAULT_MAX_EDGE,
            size_percent: 50,
            quality: turbocull_core::export::DEFAULT_QUALITY,
            timezone: TimezoneForm::default(),
            help_adds_to_folder: false,
        }
    }
}

impl ConvertForm {
    pub fn templates(
        &self,
    ) -> Result<
        (
            Option<turbocull_core::naming::NameTemplate>,
            turbocull_core::naming::NameTemplate,
        ),
        turbocull_core::naming::NamingError,
    > {
        Ok((
            (!self.leaf.trim().is_empty())
                .then(|| {
                    self.timezone
                        .apply(turbocull_core::naming::NameTemplate::parse(&self.leaf)?)
                })
                .transpose()?,
            self.timezone
                .apply(turbocull_core::naming::NameTemplate::parse(&self.naming)?)?,
        ))
    }

    pub fn size(&self) -> turbocull_core::export::OutputSize {
        if self.full_resolution {
            return turbocull_core::export::OutputSize::FullResolution;
        }
        match self.size_mode {
            SizeMode::LongestEdge => {
                turbocull_core::export::OutputSize::LongestEdge(self.size_pixels)
            }
            SizeMode::Width => turbocull_core::export::OutputSize::Width(self.size_pixels),
            SizeMode::Height => turbocull_core::export::OutputSize::Height(self.size_pixels),
            SizeMode::Percent => turbocull_core::export::OutputSize::Percent(self.size_percent),
            SizeMode::KeepPreview => turbocull_core::export::OutputSize::KeepPreview,
        }
    }
}

/// Conversion event from background thread.
pub enum ConvertEvent {
    Progress(ExportProgress),
    Finished(Box<Result<ExportReport, FolderSessionError>>),
}

/// Conversion source.
pub enum ConvertSource {
    /// The open folder's frozen reviewable ARWs; its plain JPEGs are added by the worker.
    Session {
        reader: crate::platform::PreviewReader,
        photos: Vec<turbocull_core::db::ReviewablePhoto>,
    },
    Selected(Arc<crate::platform::export::ConversionSnapshot>),
    /// Another folder, try-locked and inventoried read-only by the worker.
    Folder(PathBuf),
}

/// Close target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseTarget {
    Folder,
    App,
}

/// Which of the window's own message fields shows a failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorField {
    Folder,
    Sync,
    Conflict,
    Review,
    PendingReview,
    Retained,
    Job,
    Conversion,
}

/// File job type.
#[derive(Clone)]
pub enum FileJob {
    RecoverIdentities {
        alternatives: Vec<UnresolvedPhotoAlternative>,
        choice: crate::platform::PhotoRecoveryChoice,
    },
    Transfer {
        target: TransferTarget,
        create_destination: bool,
        options: TransferOptions,
    },
    Rename {
        template: turbocull_core::naming::NameTemplate,
        sequence_start: u64,
        policy: CollisionPolicy,
        choices: HashMap<String, CollisionPolicy>,
        writes_allowed: bool,
        sync_decisions_sidecars_companions: bool,
        extension: turbocull_core::transfer::ExtensionChange,
    },
    /// Ratings-only XMP export, ownership-checked purge, or confirmed rating import.
    Xmp {
        action: XmpAction,
        writes_allowed: bool,
    },
    /// Rotate the displayed JPEG a quarter clockwise and save it losslessly when the owner's
    /// rule allows it (design Section 13.5).
    Rotate {
        photo: Box<turbocull_core::db::ReviewablePhoto>,
        writes_allowed: bool,
    },
}

/// XMP action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum XmpAction {
    Export,
    Purge,
    Import,
    Rebuild,
}

impl FileJob {
    pub fn choices_mut(&mut self) -> Option<&mut HashMap<String, CollisionPolicy>> {
        match self {
            Self::Transfer { options, .. } => Some(&mut options.choices),
            Self::Rename { choices, .. } => Some(choices),
            Self::Xmp { .. } | Self::Rotate { .. } | Self::RecoverIdentities { .. } => None,
        }
    }
}

/// A file job that stopped before changing anything because names were taken under the Ask
/// collision policy; it runs again with the user's per-photo choices.
pub struct CollisionPrompt {
    pub job: FileJob,
    pub label: &'static str,
    pub marks_busy: bool,
    pub targets: Vec<PhotoRecordKey>,
    pub questions: Vec<crate::platform::transfer::FolderCollision>,
    /// Index-aligned with `questions`; `None` until chosen.
    pub answers: Vec<Option<CollisionPolicy>>,
}

impl CollisionPrompt {
    pub fn renaming(&self) -> bool {
        matches!(self.job, FileJob::Rename { .. })
    }

    /// Applies `choice` to every unanswered question it is allowed for.
    pub fn answer_remaining(&mut self, choice: CollisionPolicy) {
        for (question, answer) in self.questions.iter().zip(&mut self.answers) {
            if answer.is_none()
                && (choice != CollisionPolicy::Replace || question.collision.replaceable)
            {
                *answer = Some(choice);
            }
        }
    }

    pub fn complete(&self) -> bool {
        self.answers.iter().all(Option::is_some)
    }
}

/// Job outcome from background thread.
pub enum JobOutcome {
    RecoverIdentities(crate::platform::identity_recovery::IdentityRecoveryReport),
    Transfer {
        destination: PathBuf,
        kind: TransferKind,
        report: Box<crate::platform::transfer::RoutedTransferReport>,
    },
    Rename(crate::platform::transfer::RenameReport),
    XmpExport(XmpExportReport),
    XmpPurge(XmpPurgeReport),
    XmpImport(XmpImportReport),
    XmpRebuild(XmpRebuildReport),
    Rotate(crate::platform::rotate::RotateOutcome),
}

/// Job failure.
pub enum JobFailure {
    CreateFolder(PathBuf, std::io::Error),
    Session(FolderSessionError),
}

impl From<FolderSessionError> for JobFailure {
    fn from(error: FolderSessionError) -> Self {
        Self::Session(error)
    }
}

/// Job event from background thread.
pub enum JobEvent {
    Progress(TransferProgress),
    DestinationUnavailable(PathBuf),
    DestinationAvailable,
    Finished(Box<(FolderSession, Result<JobOutcome, JobFailure>)>),
    /// The job's session could not be opened; nothing was changed.
    StartFailed(FolderSessionError),
}

type TransferProgress = crate::platform::transfer::TransferProgress;

/// Converts a `PhotoRecordKey` from a `ReviewablePhoto`.
pub fn record_key(photo: &turbocull_core::db::ReviewablePhoto) -> PhotoRecordKey {
    PhotoRecordKey {
        metadata_hash: photo.metadata_hash.clone(),
        relative_path: photo.relative_path.clone(),
    }
}

/// Checks if two `ReviewablePhoto`s are the same record.
pub fn same_record(
    left: &turbocull_core::db::ReviewablePhoto,
    right: &turbocull_core::db::ReviewablePhoto,
) -> bool {
    left.metadata_hash == right.metadata_hash && left.relative_path == right.relative_path
}

/// Returns the texture size in bytes.
pub fn texture_bytes(image: &crate::preview_decode::DecodedPreview) -> u64 {
    (image.width as u64) * (image.height as u64) * 4
}

/// Removed note for naming.
pub fn removed_note(removed: &[String]) -> String {
    if removed.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = removed.iter().map(|part| format!("\"{part}\"")).collect();
        format!(" (not repeated: {})", parts.join(", "))
    }
}

/// Rating and Keep state of a whole group, for its header.
pub fn group_state_text(summary: &turbocull_core::db::StackSummary) -> String {
    let members = summary.members;
    let stars = members
        .uniform_rating()
        .map_or("mixed stars".to_owned(), |value| format!("{value} stars"));
    format!("{stars}, {}/{} kept", members.tagged, members.found)
}

/// Sort field label.
pub fn sort_label(field: turbocull_core::review::SortField) -> &'static str {
    match field {
        turbocull_core::review::SortField::Filename => "Filename",
        turbocull_core::review::SortField::CaptureTime => "Capture time",
        turbocull_core::review::SortField::CameraModel => "Camera model",
        turbocull_core::review::SortField::Iso => "ISO",
        turbocull_core::review::SortField::Aperture => "Aperture",
        turbocull_core::review::SortField::ShutterSpeed => "Shutter speed",
        turbocull_core::review::SortField::FocalLength => "Focal length",
    }
}

/// List names helper.
pub fn list_names(names: &[String]) -> String {
    let mut text = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 5 {
        text.push_str(&format!(" and {} more", names.len() - 5));
    }
    text
}
