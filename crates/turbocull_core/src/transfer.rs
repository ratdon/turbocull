//! Headless transfer planning shared by copy, move, and in-folder rename: companion bundles,
//! naming, collision policy, and a versioned journal plan. Platform adapters execute plans;
//! this module never touches files.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::discovery::{CameraMetadata, Exposure, PhotoFormat, metadata_hash};
use crate::filesystem::RelativeLocator;
use crate::naming::{NameFields, NameTemplate, NamingError, validate_file_name};

mod json;
mod plain;
mod plan;

pub use plain::{
    PLAIN_UNREAD_KEY, PlainPlan, PlainRequest, plain_photos, plan_plain, with_capture_fields,
};
pub use plan::plan_transfer;

pub const TRANSFER_PLAN_VERSION: u32 = 6;
const MAX_BUNDLE_FILES: usize = 8;
const MAX_KEEP_BOTH_SUFFIX: usize = 999;
pub const STAGE_FILE_PUBLISHED: &str = "file_published";
/// Source-journal stage: this member left the source by a same-volume rename.
pub const STAGE_FILE_MOVED: &str = "file_moved";
/// Rename-journal stage: this member left its source name, to its temporary name or, for a
/// [`PlannedFile::direct`] file, straight to its new name.
pub const STAGE_FILE_TO_TEMPORARY: &str = "file_to_temporary";
pub const STAGE_DECISIONS_MERGED: &str = "decisions_merged";
pub const STAGE_DESTINATION_COMMITTED: &str = "destination_committed";
pub const STAGE_SOURCES_RETIRED: &str = "sources_retired";
pub const STAGE_RENAMES_COMMITTED: &str = "renames_committed";
pub const STAGE_COMPLETE: &str = "complete";
/// Same-stem companions of a RAW: its camera-rendered JPEG/HEIF files and its sidecar.
pub const RAW_COMPANION_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "hif", "heic", "heif", "xmp"];
/// Same-stem companions of a rendered (JPEG or HEIF) primary: only its sidecar.
const RENDERED_COMPANION_EXTENSIONS: [&str; 1] = ["xmp"];
const MAX_TEXT: usize = 4096;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransferKind {
    #[default]
    Copy,
    /// Copy, then remove each source only after the destination files and state are durable.
    Move,
    /// Rename within the source folder; a new name that is an old name in the same job
    /// goes through a job-owned temporary name.
    Rename,
}

impl TransferKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Rename => "rename",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "copy" => Some(Self::Copy),
            "move" => Some(Self::Move),
            "rename" => Some(Self::Rename),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CollisionPolicy {
    /// Refuse the whole operation and list every colliding name.
    #[default]
    Stop,
    /// Leave out any bundle with a colliding member; process the rest.
    Skip,
    /// Keep both (shown as Rename): give the incoming bundle a `-n` stem suffix.
    KeepBoth,
    /// Set the existing destination file aside under a job-owned name and discard it only
    /// after the replacement (and, for copy/move, its decisions) is committed. Conversion
    /// overwrites only an existing output, never one planned in the same job.
    Replace,
    /// Plan nothing while any bundle collides; list each colliding bundle in
    /// [`TransferError::NeedsChoice`] so the user can choose per photo (design Section 10.3).
    /// Conversion treats it as `Stop`.
    Ask,
}

/// How a copy or move settles a photo whose matched destination row holds a different
/// decision with the **same** edit time (owner decision 2026-10-21 (f)). A newer edit always
/// wins, whatever the choice; an unedited destination row always takes the source decision.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecisionChoice {
    /// The source decision, written as a new edit.
    UseSource,
    /// The destination row stays unchanged.
    KeepDestination,
    /// Both combined without loss: the higher rating, and Keep when either side has Keep,
    /// written as a new edit. Also the rule when no question was asked.
    #[default]
    KeepNewest,
}

impl DecisionChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UseSource => "use_source",
            Self::KeepDestination => "keep_destination",
            Self::KeepNewest => "keep_newest",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "use_source" => Some(Self::UseSource),
            "keep_destination" => Some(Self::KeepDestination),
            "keep_newest" => Some(Self::KeepNewest),
            _ => None,
        }
    }
}

/// How a job spells each primary photo file's extension (owner decision 2026-11-18 (c)).
/// Only the name changes, never the file bytes. Same-stem companions keep their own
/// extensions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ExtensionChange {
    #[default]
    Keep,
    Lower,
    Upper,
    /// Exactly this text after the dot, letter case kept. It applies only to primaries of the
    /// same kind (RAW, JPEG or HEIF); other primaries keep their extension.
    Custom(String),
}

impl ExtensionChange {
    /// A custom extension from user text; one leading dot is allowed. It must be a supported
    /// photo extension, so a photo never gets a name of another kind.
    pub fn custom(text: &str) -> Result<Self, TransferError> {
        let trimmed = text.trim();
        let extension = trimmed.strip_prefix('.').unwrap_or(trimmed);
        match PhotoFormat::of(&format!("x.{extension}")) {
            Some((_, length)) if length == extension.len() + 1 => {
                Ok(Self::Custom(extension.to_owned()))
            }
            _ => Err(TransferError::InvalidExtension(trimmed.to_owned())),
        }
    }

    /// The extension, with its dot, that a primary with `extension` (with its dot) gets.
    pub fn apply(&self, extension: &str) -> String {
        match self {
            Self::Keep => extension.to_owned(),
            Self::Lower => extension.to_ascii_lowercase(),
            Self::Upper => extension.to_ascii_uppercase(),
            Self::Custom(custom) => {
                let kind = |name: &str| PhotoFormat::of(name).map(|(format, _)| format);
                let replacement = format!(".{custom}");
                if kind(&format!("x{extension}")).is_some()
                    && kind(&format!("x{extension}")) == kind(&format!("x{replacement}"))
                {
                    replacement
                } else {
                    extension.to_owned()
                }
            }
        }
    }
}

/// A bundle that collides under [`CollisionPolicy::Ask`] and needs the user's choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleCollision {
    /// Source ARW name; the key for [`PlanRequest::choices`].
    pub source: String,
    /// Destination names that are already taken.
    pub names: Vec<String>,
    /// Replace would be accepted: every name is in [`PlanRequest::replaceable`].
    pub replaceable: bool,
}

/// An existing destination file that a planned file replaces.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplacedFile {
    pub set_aside_name: String,
    pub size: u64,
    pub version: Vec<u8>,
}

/// A source photo's group placement and the group's settings, carried to a destination.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferStack {
    pub id: String,
    pub order: i64,
    pub collapsed: bool,
    pub user_modified: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One source photo record and its portable decision subset.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferPhoto {
    pub metadata_hash: String,
    pub relative_path: String,
    pub original_filename: Option<String>,
    pub capture_time: Option<String>,
    pub capture_subsec: Option<String>,
    pub capture_offset: Option<String>,
    pub camera_model: Option<String>,
    pub camera_serial: Option<String>,
    pub file_size: Option<i64>,
    pub iso: Option<i64>,
    pub aperture: Option<f64>,
    pub exposure_seconds: Option<f64>,
    pub focal_length_mm: Option<f64>,
    pub rating: u8,
    pub tagged: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub file_version: Vec<u8>,
    pub stack: Option<TransferStack>,
}

/// A regular file in the source root, as observed while planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceEntry {
    pub name: String,
    pub size: u64,
    pub version: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedFile {
    pub source_name: String,
    pub destination_name: String,
    pub staged_name: String,
    pub size: u64,
    pub source_version: Vec<u8>,
    pub replaces: Option<ReplacedFile>,
    /// Rename only: the new name is not the old name of any file in the job, so the file
    /// is renamed in one step without its temporary name. Swaps, cycles and letter-case-only
    /// changes keep the temporary name. Plans before version 6 read as `false`.
    pub direct: bool,
}

/// The photo's primary file (ARW or JPEG) is always `files[0]`; companions follow in
/// source-name order.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedBundle {
    pub photo: TransferPhoto,
    pub files: Vec<PlannedFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransferPlan {
    pub operation_id: String,
    pub kind: TransferKind,
    pub bundles: Vec<PlannedBundle>,
    pub skipped: Vec<String>,
    /// The user's answer for equal-time decision differences, journalled so recovery
    /// settles them the same way. Plans before version 5 read as the default.
    pub decisions: DecisionChoice,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferError {
    EmptySelection,
    InvalidOperationId,
    NotRootArw(String),
    DuplicateSelection(String),
    SourceMissing(String),
    SourceChanged(String),
    AmbiguousCompanion(String),
    Collision(Vec<String>),
    /// Bundles that collide under [`CollisionPolicy::Ask`], in capture order; nothing planned.
    NeedsChoice(Vec<BundleCollision>),
    /// Replace is offered for copy and move only.
    ReplaceUnsupported,
    /// A destination file to be replaced changed after planning.
    DestinationChanged(String),
    Naming(NamingError),
    /// A custom file extension that is not a supported photo extension.
    InvalidExtension(String),
    InvalidPlan,
}

pub struct PlanRequest<'a> {
    pub operation_id: &'a str,
    pub kind: TransferKind,
    pub photos: Vec<TransferPhoto>,
    /// Every regular file in the source root; only selected bundles need real size/version.
    pub source: &'a [SourceEntry],
    /// [`fold_name`] values present at the destination (the source folder for rename).
    pub occupied: &'a HashSet<String>,
    pub policy: CollisionPolicy,
    /// Per-photo choices by source ARW name, overriding `policy` for that bundle.
    pub choices: &'a HashMap<String, CollisionPolicy>,
    pub naming: Option<&'a NameTemplate>,
    pub sequence_start: u64,
    /// Job-wide numbers by source name from [`sequence_numbers`], so photos routed to several
    /// leaf folders keep one sequence; `None` numbers this request from `sequence_start`.
    pub sequence_numbers: Option<&'a HashMap<String, u64>>,
    /// For [`CollisionPolicy::Replace`]: exact destination names that may be replaced, with
    /// the size and version observed while planning. Any other occupied name still collides.
    pub replaceable: &'a HashMap<String, (u64, Vec<u8>)>,
    /// When true, include sidecars (`.xmp`) and rendered companions (same-stem
    /// `.jpg`/`.jpeg`/`.hif`/`.heic`/`.heif`) with RAW primaries, and sync the local database.
    /// When false, only the primary RAW/JPEG/HEIF files and their decisions are transferred.
    pub sync_decisions_sidecars_companions: bool,
    /// The primary file's extension spelling; companions keep theirs.
    pub extension: &'a ExtensionChange,
}

/// Case-folded name used for collision and companion checks on case-insensitive media.
pub fn fold_name(name: &str) -> String {
    name.to_lowercase()
}

pub fn is_arw(name: &str) -> bool {
    matches!(PhotoFormat::of(name), Some((PhotoFormat::Raw, _)))
}

/// A supported primary photo name: ARW, plain JPEG or HEIF.
pub fn is_primary(name: &str) -> bool {
    PhotoFormat::of(name).is_some()
}

fn valid_name(name: &str) -> bool {
    name.len() <= MAX_TEXT && RelativeLocator::new(vec![name.to_owned()]).is_ok()
}

pub fn valid_operation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Journal id for the source-folder side of a move.
pub fn source_journal_id(operation_id: &str) -> String {
    format!("{operation_id}-src")
}

/// The matching key the record would have under `name`; the filename is part of the key.
pub fn metadata_hash_for_name(photo: &TransferPhoto, name: &str) -> Option<String> {
    let locator = RelativeLocator::new(vec![name.to_owned()]).ok()?;
    metadata_hash(
        &locator,
        &CameraMetadata {
            make: None,
            model: photo.camera_model.clone(),
            capture_time: photo.capture_time.clone(),
            capture_subsec: photo.capture_subsec.clone(),
            capture_offset: photo.capture_offset.clone(),
            camera_serial: photo.camera_serial.clone(),
            exposure: Exposure::default(),
        },
    )
}

pub fn staged_name(kind: TransferKind, operation_id: &str, bundle: usize, file: usize) -> String {
    let prefix = match kind {
        TransferKind::Rename => "rename",
        TransferKind::Copy | TransferKind::Move => "copy",
    };
    format!(".turbocull-{prefix}-{operation_id}-{bundle}-{file}.tmp")
}

/// Job-owned name holding a replaced destination file until the replacement is committed.
pub fn set_aside_name(operation_id: &str, bundle: usize, file: usize) -> String {
    format!(".turbocull-replaced-{operation_id}-{bundle}-{file}.tmp")
}

/// Fractional subseconds compare correctly once right-padded.
fn capture_order(photo: &TransferPhoto) -> (bool, String, String, String) {
    let subsec = photo.capture_subsec.clone().unwrap_or_default();
    (
        photo.capture_time.is_none(),
        photo.capture_time.clone().unwrap_or_default(),
        format!("{subsec:0<9}"),
        photo.relative_path.clone(),
    )
}

pub fn name_fields(photo: &TransferPhoto) -> NameFields<'_> {
    NameFields {
        current_name: &photo.relative_path,
        original_name: photo.original_filename.as_deref(),
        capture_time: photo.capture_time.as_deref(),
        capture_subsec: photo.capture_subsec.as_deref(),
        camera_model: photo.camera_model.as_deref(),
        exposure: Exposure::from_stored(
            photo.iso,
            photo.aperture,
            photo.exposure_seconds,
            photo.focal_length_mm,
        ),
    }
}

/// Sequence number of each photo (by source name) in capture order, Unknown last, then name.
pub fn sequence_numbers(photos: &[TransferPhoto], start: u64) -> HashMap<String, u64> {
    let mut ordered: Vec<&TransferPhoto> = photos.iter().collect();
    ordered.sort_by_key(|photo| capture_order(photo));
    ordered
        .into_iter()
        .enumerate()
        .map(|(index, photo)| {
            (
                photo.relative_path.clone(),
                start.saturating_add(index as u64),
            )
        })
        .collect()
}

/// Groups photos by the leaf folder `leaf` renders for each, using the job-wide sequence.
/// Returns `(leaf, indices into photos)` sorted by case-folded leaf, the order in which the
/// folders are locked; a leaf is spelled as first seen in capture order.
pub fn route_leaves(
    photos: &[TransferPhoto],
    leaf: &NameTemplate,
    sequence_start: u64,
) -> Result<Vec<(String, Vec<usize>)>, TransferError> {
    if photos.is_empty() {
        return Err(TransferError::EmptySelection);
    }
    let numbers = sequence_numbers(photos, sequence_start);
    let mut order: Vec<usize> = (0..photos.len()).collect();
    order.sort_by_key(|index| capture_order(&photos[*index]));
    let mut groups: std::collections::BTreeMap<String, (String, Vec<usize>)> =
        std::collections::BTreeMap::new();
    for index in order {
        let photo = &photos[index];
        let number = numbers
            .get(&photo.relative_path)
            .copied()
            .unwrap_or(sequence_start);
        let name = leaf
            .render(&name_fields(photo), number)
            .map_err(TransferError::Naming)?;
        validate_file_name(&name).map_err(TransferError::Naming)?;
        groups
            .entry(fold_name(&name))
            .or_insert_with(|| (name, Vec::new()))
            .1
            .push(index);
    }
    Ok(groups.into_values().collect())
}

#[cfg(test)]
mod tests;
