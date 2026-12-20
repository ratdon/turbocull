//! Virtualized thumbnail grid over the whole filtered view (design Section 5.2): the view's
//! ordered record keys are listed once and records resolved by key, visible rows plus
//! overscan are drawn, thumbnails of the current view and the views next to it (sized from
//! the largest grid layout on this monitor) are loaded into a byte-budgeted CPU cache, GPU
//! textures exist only for drawn rows, and the rest of the folder loads only when the user
//! turned that on. Tiles act on the record they show, never an index.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use turbocull_core::db::{PageRequest, PhotoCursor, ReviewablePhoto};
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::thumbnails::{
    Thumbnail, ThumbnailCache, WARM_BLOCK, grid_columns, loading_views, overscan_rows, row_count,
    row_indices, thumbnail_budget, thumbnail_capacity, view_tiles, warm_blocks,
    whole_folder_capacity, within_memory_headroom,
};
use turbocull_egui::decode_memory;
use turbocull_egui::platform::memory;
use turbocull_egui::preview_decode::DecodedPreview;
use turbocull_egui::preview_worker::{MAX_THUMBNAIL_REQUESTS, PreviewKind, PreviewResult};

use super::{DesktopApp, PageTarget};
use turbocull_egui::types::{PreviewKey, group_state_text, preview_key, record_key};

mod draw;
mod index;
mod listing;

use listing::GridPending;

const GRID_GAP: f32 = 8.0;
/// Height of each of the two rows under a tile (group header, name), in text units
/// (20.15 points at 100 %; design 13.4, owner decision 2026-10-31 (e)).
const LINE_UNITS: f32 = 1.55;
/// Radius of the rating star painted at a tile's top right.
const TILE_MARK_RADIUS: f32 = 10.0;
/// Whole-folder loading blocks fetched per frame when their thumbnails are already cached.
const WARM_BLOCKS_PER_FRAME: usize = 4;

/// View keys listed per frame while the grid builds its index: enough to fill the visible
/// views at once, small enough that one frame never pays for a whole large folder (a single
/// 100,000-key listing measured 781 ms on the development machine).
const INDEX_PAGE: usize = 512;
/// How often reported available memory is re-read (a probe, not a per-frame syscall).
pub(crate) const MEMORY_PROBE_INTERVAL: Duration = Duration::from_secs(2);

pub(super) struct CachedThumbnail {
    image: Arc<egui::ColorImage>,
    trace_id: Option<turbocull_egui::scan_grid_trace::TileTraceId>,
}

/// What a view size was computed from: monitor size, display scale and name-row height
/// (bits) plus tile.
type ViewBasis = ([u32; 4], [u16; 2]);

/// Height of one row under a tile: [`LINE_UNITS`] text units, never less than one button
/// row, because the group header holds a selectable label.
pub(super) fn line_height(ui: &egui::Ui) -> f32 {
    crate::appearance::text_units(ui.ctx(), LINE_UNITS).max(ui.spacing().interact_size.y)
}

struct ScanRows {
    count: usize,
    start: usize,
    records: Vec<ReviewablePhoto>,
    covers: HashSet<String>,
}

impl ScanRows {
    fn record(&self, index: usize) -> Option<&ReviewablePhoto> {
        self.records.get(index.checked_sub(self.start)?)
    }
}

#[derive(Default)]
struct GroupPositions {
    covers: HashMap<String, String>,
    groups: HashMap<String, (usize, usize)>,
    // Locator -> (flat photo index, zero-based index within its group).
    members: HashMap<String, (usize, usize)>,
    // Each hidden child shifts subsequent tile indices by one.
    hidden_at: Vec<usize>,
}

pub(super) struct GridState {
    /// Ordered record keys of the whole filtered view; `None` until listed again, and still
    /// growing while `index_ready` is false.
    index: Option<Vec<PhotoRecordKey>>,
    positions: GroupPositions,
    /// Cursor for the next index page, so listing continues where it stopped.
    index_cursor: Option<PhotoCursor>,
    /// The whole view is listed; the index needs no further pages.
    index_ready: bool,
    /// Identifies each listing request sent to the database worker (plan B5f-2b).
    generation: u64,
    /// The one listing request the worker has not answered yet, and what it was for.
    pending: Option<(u64, GridPending)>,
    /// Records for view indices `start..start + records.len()`.
    start: usize,
    records: Vec<ReviewablePhoto>,
    /// Paint-only rows while a scan batch or disclosure change relists the view.
    scan_rows: Option<ScanRows>,
    pub(super) cache: ThumbnailCache<PreviewKey, CachedThumbnail>,
    /// Uploaded textures, only for the rows drawn in the last frame.
    pub(super) textures: HashMap<PreviewKey, egui::TextureHandle>,
    requested: HashSet<PreviewKey>,
    /// Tiles per view and what they were computed from.
    view_size: Option<(ViewBasis, usize)>,
    /// Index ranges loaded now: the current view first, then adjacent views.
    views: Vec<Range<usize>>,
    /// Last scroll movement was toward later photos.
    forward: bool,
    first_visible: usize,
    /// Thumbnails the last frame needed from the loaded views (incomplete views first).
    views_missing: usize,
    warm: VecDeque<Range<usize>>,
    warm_planned: bool,
    /// Bytes kept for the system, scaled previews, the inspection image and jobs.
    reserved_bytes: u64,
    /// Reported available memory, re-read every [`MEMORY_PROBE_INTERVAL`].
    available: Option<u64>,
    probed_at: Option<Instant>,
    /// Reported available memory still covers the reservation.
    headroom_ok: bool,
    /// Progress or stop reason for optional whole-folder loading.
    pub(super) notice: Option<String>,
    /// Scroll the grid to this record when it is drawn next.
    follow: Option<PhotoRecordKey>,
    /// Tiles per row when the grid was drawn last; the row keys move by this many photos.
    columns: Option<usize>,
    visible_rows: Range<usize>,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct GridActions {
    pub(super) show: Option<ReviewablePhoto>,
    pub(super) select: Option<(ReviewablePhoto, SelectMode)>,
    pub(super) group_toggle: Option<String>,
    pub(super) group_collapse: Option<(String, bool)>,
    pub(super) group_drop: Option<GroupDrop>,
    pub(super) command: Option<super::commands::Command>,
    /// Where each drawn tile's image is (tests drive real pointer drags with it).
    #[cfg(test)]
    pub(super) tiles: Vec<(String, egui::Rect)>,
}

/// How a tile click changes the selection (Explorer style).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SelectMode {
    /// Plain click: this photo only.
    Only,
    /// Ctrl/Cmd+click: add or remove this photo.
    Toggle,
    /// Shift+click: every listed photo from the anchor to this one.
    Range,
}

/// Drag payload of a grid tile.
pub(super) struct TileDrag(pub(super) ReviewablePhoto);

/// Drag and drop into and out of groups (design Section 7.2); a selected dragged photo
/// carries the selection.
pub(super) enum GroupDrop {
    /// Join the target's group, or form a new group with an ungrouped target.
    Onto {
        dragged: Box<ReviewablePhoto>,
        target: Box<ReviewablePhoto>,
    },
    /// Become standalone.
    Out(Box<ReviewablePhoto>),
}

impl GridState {
    pub(super) fn new(settings: &turbocull_core::settings::Settings) -> Self {
        let reserved_bytes = reserved_memory(settings);
        let cache = ThumbnailCache::new(
            thumbnail_budget(
                settings.thumbnail_memory_bytes,
                memory::available_bytes(),
                reserved_bytes,
            ),
            settings.thumbnail_limit as usize,
        );
        Self {
            index: None,
            positions: GroupPositions::default(),
            index_cursor: None,
            index_ready: false,
            generation: 0,
            pending: None,
            start: 0,
            records: Vec::new(),
            scan_rows: None,
            cache,
            textures: HashMap::new(),
            requested: HashSet::new(),
            view_size: None,
            views: Vec::new(),
            forward: true,
            first_visible: 0,
            views_missing: 0,
            warm: VecDeque::new(),
            warm_planned: false,
            reserved_bytes,
            available: None,
            probed_at: None,
            headroom_ok: true,
            notice: None,
            follow: None,
            columns: None,
            visible_rows: 0..0,
            error: None,
        }
    }

    /// The view or the folder contents changed: list it again and plan the views anew.
    /// Cached thumbnails stay valid because their key includes the file version. A listing
    /// answer still on its way is ignored.
    pub(super) fn invalidate(&mut self) {
        self.scan_rows = None;
        self.index = None;
        self.positions = GroupPositions::default();
        self.index_cursor = None;
        self.index_ready = false;
        self.pending = None;
        self.records.clear();
        self.requested.clear();
        self.views.clear();
        self.warm.clear();
        self.warm_planned = false;
        self.notice = None;
        self.error = None;
    }

    pub(super) fn invalidate_preserving_rows(&mut self) {
        let count = self.count().unwrap_or_default();
        let previous = self.scan_rows.take().or_else(|| {
            (!self.records.is_empty()).then(|| ScanRows {
                count,
                start: self.start,
                covers: self
                    .records
                    .iter()
                    .filter(|photo| self.positions.covers.contains_key(&photo.relative_path))
                    .map(|photo| photo.relative_path.clone())
                    .collect(),
                records: std::mem::take(&mut self.records),
            })
        });
        self.invalidate();
        self.scan_rows = previous;
    }

    /// The view-loading settings changed: plan the loaded views again on the next frame.
    pub(super) fn replan_views(&mut self) {
        self.views.clear();
        self.requested.clear();
        self.warm.clear();
        self.warm_planned = false;
    }

    /// Decisions changed: list the records again for their ratings and Keep. The view index
    /// stays until the records prove it stale. Records on their way may predate the change,
    /// so their answer is ignored.
    pub(super) fn refresh_records(&mut self) {
        self.records.clear();
        self.forget_records_request();
    }

    fn forget_records_request(&mut self) {
        if matches!(
            self.pending,
            Some((_, GridPending::Records { .. } | GridPending::Warm))
        ) {
            self.pending = None;
        }
    }

    /// Applies the effective thumbnail budget and the whole-folder limit override for the
    /// current settings and reported memory (design Section 5.2 "Budget").
    pub(super) fn apply_budget(&mut self, settings: &turbocull_core::settings::Settings) {
        self.reserved_bytes = reserved_memory(settings);
        decode_memory::set_reserved(self.reserved_bytes);
        let now = Instant::now();
        if self
            .probed_at
            .is_none_or(|read| now.duration_since(read) >= MEMORY_PROBE_INTERVAL)
        {
            self.available = memory::available_bytes();
            self.probed_at = Some(now);
        }
        self.headroom_ok = within_memory_headroom(self.available, self.reserved_bytes);
        // While the limits are ignored the cache may still hold what memory leaves after the
        // same reservation, so the override spends the room but never the reservation.
        self.cache.set_limits(
            thumbnail_budget(
                settings.thumbnail_memory_bytes,
                self.available,
                self.reserved_bytes,
            ),
            settings.thumbnail_limit as usize,
            settings.navigation.load_all_thumbnails && settings.navigation.ignore_thumbnail_limits,
            thumbnail_budget(u64::MAX, self.available, self.reserved_bytes),
        );
    }

    /// Reported free memory is below the reserve (design PRV-126), as of the last probe.
    pub(super) fn low_memory(&self) -> bool {
        !self.headroom_ok
    }

    pub(super) fn spare_memory(&self) -> Option<u64> {
        self.available
            .map(|available| available.saturating_sub(self.reserved_bytes))
    }

    pub(super) fn memory_probe_warning(&self) -> bool {
        self.probed_at.is_some() && self.available.is_none()
    }

    pub(super) fn recheck_memory(&mut self) {
        self.probed_at = None;
    }

    /// Neighbour previews kept each side for the last probe (design PRV-126).
    pub(super) fn neighbour_extent(&self, configured: usize) -> usize {
        turbocull_core::preview_window::neighbour_extent(
            configured,
            self.available,
            self.reserved_bytes,
        )
    }

    /// Replaces the reported free memory until the test ends; no probe overwrites it.
    #[cfg(test)]
    pub(super) fn set_available_memory(&mut self, available: Option<u64>) {
        self.available = available;
        self.probed_at = Some(Instant::now() + Duration::from_secs(3600));
    }

    #[cfg(test)]
    pub(super) fn memory_probe_due(&self) -> bool {
        self.probed_at.is_none()
    }

    pub(super) fn clear(&mut self) {
        self.invalidate();
        self.cache.clear();
        self.textures.clear();
        self.follow = None;
    }

    pub(super) fn follow(&mut self, photo: &ReviewablePhoto) {
        self.follow = Some(record_key(photo));
    }

    pub(super) fn columns(&self) -> Option<usize> {
        self.columns
    }

    /// Grid rows fully visible in the last frame.
    #[cfg(test)]
    pub(super) fn visible_rows(&self) -> Range<usize> {
        self.visible_rows.clone()
    }

    pub(super) fn count(&self) -> Option<usize> {
        self.index.as_ref().map(Vec::len)
    }

    pub(super) fn photo_count(&self) -> Option<usize> {
        self.count()
            .map(|tiles| tiles + self.positions.hidden_at.len())
    }

    pub(super) fn photo_position(&self, path: &str) -> Option<usize> {
        if !self.index_ready {
            return None;
        }
        if let Some(&(index, _)) = self.positions.members.get(path) {
            return Some(index);
        }
        let tile = self.index_position(path)?;
        Some(tile + self.positions.hidden_at.partition_point(|&at| at <= tile))
    }

    pub(super) fn group_position(
        &self,
        photo: &ReviewablePhoto,
    ) -> Option<(usize, usize, usize, usize)> {
        if !self.index_ready || self.error.is_some() {
            return None;
        }
        let &(number, size) = self.positions.groups.get(photo.stack_id.as_ref()?)?;
        let &(_, member) = self.positions.members.get(&photo.relative_path)?;
        Some((member, size, number, self.positions.groups.len()))
    }

    #[cfg(all(test, feature = "fault-injection"))]
    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The listed keys, in view order, once any part of the view is listed.
    pub(super) fn index_keys(&self) -> Option<&[PhotoRecordKey]> {
        self.index.as_deref()
    }

    pub(super) fn cover_group(&self, key: &PhotoRecordKey) -> Option<&String> {
        self.positions.covers.get(&key.relative_path)
    }

    /// The listed index position of a locator, but only once the whole view is listed: a
    /// listing still being paged in cannot say whether anything follows it, so the caller
    /// must ask the database instead.
    pub(super) fn index_position(&self, relative_path: &str) -> Option<usize> {
        if !self.index_ready || self.index.is_none() {
            return None;
        }
        // The loaded records are usually the ones a page move names, and they are already
        // resolved by index position.
        if let Some(offset) = self
            .records
            .iter()
            .position(|record| record.relative_path == relative_path)
        {
            return Some(self.start + offset);
        }
        self.index
            .as_ref()?
            .iter()
            .position(|key| key.relative_path == relative_path)
    }

    /// Records listed for the rows drawn and the views loaded last.
    pub(super) fn listed(&self) -> impl Iterator<Item = &ReviewablePhoto> {
        self.records.iter()
    }

    /// Index ranges of the loaded views (current first).
    #[cfg(test)]
    pub(super) fn views(&self) -> &[Range<usize>] {
        &self.views
    }

    /// Tiles per view, once the grid has been drawn.
    pub(super) fn view_size(&self) -> Option<usize> {
        self.view_size.map(|(_, tiles)| tiles)
    }

    /// The current and adjacent views have every thumbnail (profiling).
    #[cfg(all(test, feature = "profiling"))]
    pub(super) fn views_loaded(&self) -> bool {
        !self.views.is_empty() && self.views_missing == 0
    }

    pub(super) fn record(&self, index: usize) -> Option<&ReviewablePhoto> {
        index
            .checked_sub(self.start)
            .and_then(|offset| self.records.get(offset))
    }

    /// Updates a listed record after a single-photo edit. Records on their way may predate
    /// the edit, so their answer is ignored and they are listed again.
    pub(super) fn update(&mut self, photo: &ReviewablePhoto) {
        self.forget_records_request();
        if let Some(listed) = self
            .records
            .iter_mut()
            .find(|listed| listed.relative_path == photo.relative_path)
        {
            listed.rating = photo.rating;
            listed.tagged = photo.tagged;
        }
    }
}

/// Bytes held back from reported available memory before thumbnails may use it (design
/// Section 5.2 "Budget"); the same rule bounds a decode's share (PRV-123). Never
/// configurable, so the safety bound cannot be saved away.
fn reserved_memory(settings: &turbocull_core::settings::Settings) -> u64 {
    turbocull_core::decode_memory::reserved_memory(settings.profiled.preview_cache_bytes)
}
