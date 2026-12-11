// Shared constants for the desktop application.

use std::time::Duration;

/// The pending-review and sync-conflict panel above the grid keeps at least this height, in
/// text units (design 13.4), and the grid at least its own, in points (it holds tiles).
pub const CONTROLS_MIN_HEIGHT: f32 = 6.0;
pub const GRID_MIN_HEIGHT: f32 = 160.0;

/// Longest wait for the final database sync on close before closing anyway.
pub const FINAL_SYNC_WAIT: Duration = Duration::from_secs(30);

/// Direct mode: the folder database closes after this long without input (design 14.0 item 9).
pub const IDLE_DATABASE_CLOSE: Duration = Duration::from_secs(180);

/// Shown when the folder database cannot be reopened after an idle close (design 14.0 item 9).
pub const FOLDER_DRIVE_UNAVAILABLE: &str = "Folder drive not available";

/// Shown while a request to the folder database has waited [`DRIVE_NOT_RESPONDING_AFTER`] or
/// longer (design 14.0 item 10, plan B5d).
pub const DRIVE_NOT_RESPONDING: &str = "Drive not responding";
pub const DRIVE_NOT_RESPONDING_AFTER: Duration = Duration::from_secs(2);

/// Message shown when a sync is in progress.
pub const SYNC_BUSY_MESSAGE: &str = "The folder database is being synced in the background; try again when it finishes. Ratings and Keep can still be changed.";

/// Message shown when a photo is busy with a file job.
pub const BUSY_MESSAGE: &str =
    "This photo is being moved or renamed; edit it after the operation finishes.";

/// Numeric text fields of the conversion form and the copy/move/rename row.
pub const CONVERT_SCOPE: &str = "convert-form-numbers";
pub const FILE_JOB_SCOPE: &str = "file-job-numbers";

/// Increase Limit raises the retained-session prompt threshold in steps of this size.
pub const RETAINED_LIMIT_STEP: u64 = 500 * 1024 * 1024;

/// Help text for the Replace collision policy.
pub const REPLACE_HELP: &str = "Replace: an existing destination file with the same name is set aside and deleted only after the incoming copy and its decisions are committed; if anything fails it is put back. The replaced photo's decisions in the destination are retired.";

/// Why a change to the open folder is refused while folders open read-only.
pub const READ_ONLY_FOLDER: &str = "Folders open read-only: turn off \"Open folders read-only\" in Settings > Advanced > Folders and files";

/// Status note when a folder refused its database and opened in local-copy mode (design
/// Section 14.0 item 2).
pub const FOLDER_NOT_WRITABLE_NOTE: &str =
    "This folder cannot be written; decisions are kept on this computer until Sync";

/// Status note when **Open folders read-only** put the folder in local-copy mode, so the
/// missing `.turbocull.db` is explained (owner decision 2026-10-23 (b)).
pub const READ_ONLY_SETTING_NOTE: &str = "\"Open folders read-only\" is on: decisions are kept on this computer until Sync Now (Settings > Advanced > Folders and files)";

/// A HEIF photo with no loaded libheif decoder (design Section 5.7). It stays listed and
/// rateable; only its pixels are unavailable.
pub const HEIF_DECODER_UNAVAILABLE: &str = "HEIF decoder not available (libheif is not installed or did not load); the photo can still be rated";
/// A RAW file with no embedded JPEG preview: TurboCull never decodes sensor data.
pub const NO_EMBEDDED_PREVIEW: &str =
    "This RAW file has no embedded JPEG preview; the photo can still be rated";

/// An HLG or PQ HEIF shown or converted without tone mapping (design 5.7, option C).
pub const HDR_UNMAPPED_WARNING: &str = "HDR shown without tone mapping; colours are not correct";
/// A JPEG whose colour-space tag is not sRGB and that has no ICC profile (owner decision
/// 2026-11-24 (b) (3)).
pub const COLOUR_UNVERIFIED_WARNING: &str =
    "Colour unverified: the colour space is not sRGB and has no profile; shown as sRGB";
/// An EXIF Orientation tag outside 1-8 (owner decision 2026-11-24 (b) (3)).
pub const ORIENTATION_IGNORED_WARNING: &str = "Orientation tag is not valid; shown unrotated";

/// Why copy and move are refused while target folders are read-only.
pub const READ_ONLY_TARGETS: &str = "Target folders are read-only: turn off \"Never write to copy and move targets\" in Settings > Advanced > Folders and files";

/// Sort fields for the review view.
pub const SORT_FIELDS: [turbocull_core::review::SortField; 7] = [
    turbocull_core::review::SortField::Filename,
    turbocull_core::review::SortField::CaptureTime,
    turbocull_core::review::SortField::CameraModel,
    turbocull_core::review::SortField::Iso,
    turbocull_core::review::SortField::Aperture,
    turbocull_core::review::SortField::ShutterSpeed,
    turbocull_core::review::SortField::FocalLength,
];

/// Review page size.
pub const REVIEW_PAGE_SIZE: usize = 128;

/// Luma histograms kept from finished analysis, bounded.
pub const HISTOGRAM_HISTORY: usize = 64;

/// Images the analysis lane could not take when they were decoded. Each holds a viewer-sized
/// buffer (up to 16 MiB at 2048 px), so four caps the extra memory at about 64 MiB.
pub const ANALYSIS_PENDING_LIMIT: usize = 4;

/// How often one image may be posted to the analysis lane before it is presented without a
/// histogram for the rest of the session. One retry covers a burst; more would queue old
/// photos behind the one the user is looking at.
pub const ANALYSIS_ATTEMPTS: u8 = 2;

/// Requests the window re-posts each frame while the lane has room. At 60 frames per second
/// this drains the pending list in two frames without a burst that refills the lane.
pub const ANALYSIS_RETRIES_PER_FRAME: usize = 2;

/// Queued requests above which nothing new is posted: the one worker then already has its
/// next image, so a retry would only wait in the queue.
pub const ANALYSIS_RETRY_WHEN_QUEUED: usize = 2;
