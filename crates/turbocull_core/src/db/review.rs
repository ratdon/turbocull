use std::collections::{HashMap, HashSet};

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, TransactionBehavior, named_params, params};

use super::{DatabaseError, LocalDatabase, ReviewablePhoto, utc_now_micros};
use crate::discovery::Exposure;
use crate::review::{
    FilterCombine, PhotoFilter, PhotoOrder, PhotoRecordKey, PhotoView, SortDirection, SortField,
    TagFilter, bulk_keep_value,
};

mod edits;
mod pages;

#[cfg(test)]
use pages::*;

pub const REVIEW_PAGE_LIMIT: usize = 128;
/// Record keys resolved per statement when the grid looks records up by key: 200 bound
/// parameters, well inside SQLite's limit, and one statement per batch instead of one per key.
pub const KEY_LOOKUP_BATCH: usize = 100;

/// Root photos of a supported format: the RAW list must equal `discovery::RAW_EXTENSIONS`
/// (every entry has three letters; checked by `review::tests`).
pub(super) const REVIEWABLE_ROOT: &str = concat!(
    "instr(photos.relative_path, '/') = 0
    AND (substr(lower(photos.relative_path), -4) IN ('.jpg', '.hif',
             '.3fr', '.ari', '.arq', '.arw', '.bay', '.cap', '.cr2', '.cr3', '.crw', '.cs1',
             '.dcr', '.dcs', '.dng', '.drf', '.eip', '.erf', '.fff', '.gpr', '.iiq', '.k25',
             '.kdc', '.mdc', '.mef', '.mos', '.mrw', '.nef', '.nrw', '.orf', '.ori', '.pef',
             '.ptx', '.pxn', '.raf', '.raw', '.rw2', '.rwl', '.sr2', '.srf', '.srw')
         OR substr(lower(photos.relative_path), -5) IN ('.jpeg', '.heic', '.heif'))
    AND photos.presence_state = 'present' AND photos.identity_status != 'insufficient'
    AND NOT EXISTS (SELECT 1 FROM local_photo_alternatives AS alternatives
                    WHERE alternatives.relative_path = photos.relative_path)
    AND NOT EXISTS (SELECT 1 FROM local_unidentified_files AS unidentified
                    WHERE unidentified.relative_path = photos.relative_path)
    AND ",
    scan_listed_sql!()
);

pub(super) const FILTER: &str = "((:combine = 0 AND (:tag = 0 OR photos.tagged = (:tag = 1))
        AND (:rating_on = 0 OR photos.rating BETWEEN :min AND :max))
    OR (:combine = 1 AND ((:tag = 0 AND :rating_on = 0)
        OR (:tag != 0 AND photos.tagged = (:tag = 1))
        OR (:rating_on = 1 AND photos.rating BETWEEN :min AND :max))))";

const CAPTURE_KEY: &str = "CASE WHEN photos.capture_time GLOB
        '[0-9][0-9][0-9][0-9]:[0-1][0-9]:[0-3][0-9] [0-2][0-9]:[0-5][0-9]:[0-6][0-9]'
        AND substr(photos.capture_time, 1, 4) != '0000'
    THEN photos.capture_time || '.' || CASE WHEN photos.capture_subsec GLOB '[0-9]*'
        AND photos.capture_subsec NOT GLOB '*[^0-9]*' THEN photos.capture_subsec ELSE '' END
    END";

// Fixed-width zero-padded text so keyset cursors compare numerically; non-positive or
// out-of-range values are Unknown.
const ISO_KEY: &str = "CASE WHEN typeof(photos.iso) = 'integer' AND photos.iso > 0
        AND photos.iso < 1000000000 THEN printf('%010d', photos.iso) END";
const APERTURE_KEY: &str = "CASE WHEN typeof(photos.aperture) = 'real' AND photos.aperture > 0
        AND photos.aperture < 100000 THEN printf('%015.6f', photos.aperture) END";
const SHUTTER_KEY: &str = "CASE WHEN typeof(photos.exposure_seconds) = 'real'
        AND photos.exposure_seconds > 0 AND photos.exposure_seconds < 100000
    THEN printf('%022.12f', photos.exposure_seconds) END";
const FOCAL_KEY: &str = "CASE WHEN typeof(photos.focal_length_mm) = 'real'
        AND photos.focal_length_mm > 0 AND photos.focal_length_mm < 100000
    THEN printf('%015.6f', photos.focal_length_mm) END";

/// Keyset position in one [`PhotoOrder`]; `sort_key` is `None` for Unknown values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PhotoCursor {
    pub sort_key: Option<String>,
    pub relative_path: String,
}

#[derive(Clone, Copy, Debug)]
pub enum PageRequest<'a> {
    First,
    After(&'a PhotoCursor),
    StartingAt(&'a PhotoCursor),
    Before(&'a PhotoCursor),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PhotoPage {
    pub photos: Vec<ReviewablePhoto>,
    pub first: Option<PhotoCursor>,
    pub last: Option<PhotoCursor>,
    pub has_previous: bool,
    pub has_next: bool,
}

/// One page of a listed view with the neighbouring records either side of it, all resolved
/// from a listed key index ([`LocalDatabase::reviewable_root_photo_window`]).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PageWindow {
    pub page: PhotoPage,
    pub before: Vec<ReviewablePhoto>,
    pub after: Vec<ReviewablePhoto>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BulkEdit {
    Rating(u8),
    ToggleKeep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BulkEditOutcome {
    Unchanged,
    Changed {
        photos: usize,
        updated_at: i64,
        generation: i64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedPhotoState {
    pub key: PhotoRecordKey,
    pub rating: u8,
    pub tagged: bool,
    pub created_at: i64,
    /// Microsecond stamp written on first observation and advanced by edits.
    pub updated_at: i64,
}

impl SelectedPhotoState {
    /// Fresh scan defaults are not an edit and must not block restoration from XMP.
    pub fn is_unedited_observation(&self) -> bool {
        self.rating == 0 && !self.tagged && self.created_at == self.updated_at
    }
}

/// A grid index entry, including matching children hidden by a collapsed stack.
#[derive(Debug)]
pub struct GridIndexEntry {
    pub key: PhotoRecordKey,
    pub cursor: PhotoCursor,
    pub stack_id: Option<String>,
    pub visible: bool,
    pub collapsed: bool,
}

/// A stacked photo is listed unless stack presentation is on, its group is collapsed and an
/// earlier member (by `stack_order`, then locator) is also reviewable and matches the filter.
fn stack_presentation_sql() -> String {
    format!(
        "(:stacks = 0 OR photos.stack_id IS NULL
          OR NOT EXISTS (SELECT 1 FROM stacks WHERE stacks.id = photos.stack_id
                         AND stacks.collapsed = 1)
          OR NOT EXISTS (SELECT 1 FROM photos AS members
                         JOIN local_photo_versions AS member_versions
                           ON member_versions.relative_path = members.relative_path
                         WHERE members.stack_id = photos.stack_id AND {reviewable} AND {filter}
                           AND (members.stack_order < photos.stack_order
                                OR (members.stack_order = photos.stack_order
                                    AND members.relative_path < photos.relative_path))))",
        reviewable = REVIEWABLE_ROOT.replace("photos.", "members."),
        filter = FILTER.replace("photos.", "members."),
    )
}

fn sort_key_sql(field: SortField) -> &'static str {
    match field {
        SortField::Filename => "photos.relative_path",
        SortField::CaptureTime => CAPTURE_KEY,
        SortField::CameraModel => "NULLIF(trim(photos.camera_model), '')",
        SortField::Iso => ISO_KEY,
        SortField::Aperture => APERTURE_KEY,
        SortField::ShutterSpeed => SHUTTER_KEY,
        SortField::FocalLength => FOCAL_KEY,
    }
}

pub(super) fn filter_params(filter: &PhotoFilter) -> (i64, i64, i64, i64, i64) {
    let tag = match filter.tag {
        TagFilter::All => 0,
        TagFilter::Tagged => 1,
        TagFilter::Untagged => 2,
    };
    let (rating_on, min, max) = filter.rating.map_or((0, 0, 5), |range| {
        (1, i64::from(range.min()), i64::from(range.max()))
    });
    let combine = match filter.combine {
        FilterCombine::And => 0,
        FilterCombine::Or => 1,
    };
    (tag, rating_on, min, max, combine)
}

/// The record columns [`photo_from_row`] reads, **in order**: the qualified expression used
/// when selecting straight from the tables, and the name the view's subquery exposes. One
/// definition, so a column cannot be added to one statement and forgotten in the other
/// (bugs.md finding 6). `sort_key` is the ordering expression of the view, and `NULL` when the
/// record is resolved by key, where there is no ordering position to report.
const RECORD_COLUMNS: [(&str, &str); 16] = [
    ("photos.metadata_hash", "metadata_hash"),
    ("photos.relative_path", "path"),
    ("photos.rating", "rating"),
    ("photos.tagged", "tagged"),
    ("versions.version", "version"),
    ("photos.capture_time", "capture_time"),
    ("photos.capture_subsec", "capture_subsec"),
    ("photos.camera_model", "camera_model"),
    ("{sort_key}", "sort_key"),
    ("photos.iso", "iso"),
    ("photos.aperture", "aperture"),
    ("photos.exposure_seconds", "exposure_seconds"),
    ("photos.focal_length_mm", "focal_length_mm"),
    ("photos.stack_id", "stack_id"),
    ("photos.original_filename", "original_filename"),
    ("photos.capture_offset", "capture_offset"),
];

/// `columns` as a SELECT list, each aliased to its name: `None` selects `NULL` for the
/// ordering column, which a record resolved by key has no position for.
fn record_columns(sort_key: Option<&str>) -> String {
    RECORD_COLUMNS
        .iter()
        .map(|(expression, name)| match (*expression, sort_key) {
            ("{sort_key}", Some(key)) => format!("{key} AS {name}"),
            ("{sort_key}", None) => format!("NULL AS {name}"),
            _ => format!("{expression} AS {name}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The same columns by the names the view's subquery exposes.
fn record_names() -> String {
    RECORD_COLUMNS
        .iter()
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn photo_from_row(row: &Row<'_>) -> rusqlite::Result<(ReviewablePhoto, PhotoCursor)> {
    let photo = ReviewablePhoto {
        metadata_hash: row.get(0)?,
        relative_path: row.get(1)?,
        rating: row.get(2)?,
        tagged: row.get(3)?,
        file_version: row.get(4)?,
        capture_time: row.get(5)?,
        capture_subsec: row.get(6)?,
        camera_model: row.get(7)?,
        exposure: Exposure::from_stored(row.get(9)?, row.get(10)?, row.get(11)?, row.get(12)?),
        stack_id: row.get(13)?,
        original_filename: row.get(14)?,
        capture_offset: row.get(15)?,
    };
    let cursor = PhotoCursor {
        sort_key: row.get(8)?,
        relative_path: photo.relative_path.clone(),
    };
    Ok((photo, cursor))
}

#[cfg(test)]
mod tests;
