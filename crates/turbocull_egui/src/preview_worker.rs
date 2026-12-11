use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use turbocull_core::db::ReviewablePhoto;
use turbocull_core::discovery::{CameraMetadata, PhotoFormat};
use turbocull_core::inspection::DEFAULT_INSPECTION_BYTES;
use turbocull_core::jobs::{
    BackgroundClass, BackgroundPlan, CancellationToken, NavigationDemand, NavigationGate,
    NavigationState, ReadClass,
};
use turbocull_core::preview::{CandidateSkip, PreviewPurpose, oriented_size};
use turbocull_core::preview_sources::SourceUse;
pub use turbocull_core::thumbnails::THUMBNAIL_WORKER_CAP;

use crate::platform::PreviewReader;
use crate::platform::priority::lower_current_thread;
use crate::preview_decode::{DecodedPreview, decode_skim, decode_thumbnail, thumbnail_from};

mod jpeg_reads;
mod lanes;

use lanes::*;

/// Grid thumbnails queued at once (the current and adjacent views, or one warming block).
pub const MAX_THUMBNAIL_REQUESTS: usize = 4096;
/// Twice the largest configurable neighbour extent (100 each side).
const MAX_NEARBY: usize = 200;
const MAX_PINNED_WORKERS: usize = 5;
/// Preview worker groups alive at once. A window holds one, for its open folder; the bound is
/// a guard against a bug spawning a group per frame, each of which would now start a
/// foreground thread, a neighbour thread and a thumbnail pool. The test suite runs up to five
/// groups at once (one per parallel window test), so 8 leaves headroom without allowing a leak.
const MAX_WORKER_GROUPS: usize = 8;
/// Largest edge a viewer-sized decode is scaled to, and the fallback fit before the viewer
/// reports its own.
pub const VIEWER_EDGE: usize = 2048;
/// Finished thumbnail results the pool may run ahead of the window. Bounded so a burst cannot
/// hold decoded tiles the cache would never store.
const THUMBNAIL_RESULT_BUFFER: usize = 64;
static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Thumbnail workers for a machine with `logical_cores` cores: this class's share of the one
/// background budget, which already left the neighbour lane and the foreground reservation
/// theirs (design Section 2.1). A machine with two or fewer logical cores still decodes one
/// thumbnail at a time, and one with four gives the sliding window its worker first.
pub fn thumbnail_workers(logical_cores: usize) -> usize {
    BackgroundPlan::for_cores(logical_cores).workers(BackgroundClass::ThumbnailView)
}

/// The same count for this machine, from the plan every background class shares.
pub fn thumbnail_workers_here() -> usize {
    BackgroundPlan::here().workers(BackgroundClass::ThumbnailView)
}

fn pinned_workers(plan: &BackgroundPlan) -> usize {
    (1 + plan.workers(BackgroundClass::ThumbnailView))
        .min(plan.budget().max(1))
        .min(MAX_PINNED_WORKERS)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    Visible,
    Review,
    /// A neighbour in the sliding window (design Section 5.1), decoded at viewer size.
    Nearby,
    /// A full-detail neighbour for the pinned viewer.
    PinnedNearby,
    /// A thumbnail of the grid's current or adjacent views (design Section 5.2).
    Thumbnail,
    /// A grid thumbnail resized from already decoded skim pixels.
    DerivedThumbnail,
    /// A thumbnail decoded ahead of time for the rest of the folder (optional whole-folder
    /// loading); lowest priority.
    Warming,
    /// The displayed photo at more detail than the skim preview (design Section 5.3).
    Inspection,
}

impl PreviewKind {
    /// The embedded image this decode needs (design Section 5.2): the tile for a thumbnail,
    /// the viewer fit for a sliding-window image, the largest one for inspection.
    fn purpose(self, size: [u32; 2], viewer_edge: u32) -> PreviewPurpose {
        match self {
            Self::Thumbnail | Self::DerivedThumbnail | Self::Warming => PreviewPurpose::Thumbnail {
                min_long_edge: size[0].max(size[1]).max(1),
            },
            Self::Inspection => PreviewPurpose::Inspection,
            Self::Visible | Self::Review | Self::Nearby | Self::PinnedNearby => {
                PreviewPurpose::Display {
                    min_long_edge: viewer_edge,
                }
            }
        }
    }

    /// How [`SourceUse`] counts this decode's source size.
    fn source_use(self) -> SourceUse {
        match self {
            Self::Thumbnail | Self::DerivedThumbnail | Self::Warming => SourceUse::Thumbnail,
            Self::Inspection => SourceUse::Inspection,
            Self::Visible | Self::Review | Self::Nearby | Self::PinnedNearby => SourceUse::Display,
        }
    }

    /// Which lane this decode's reads belong to (design Section 2.1): only the photo the user
    /// is waiting for holds the folder's device while it reads, so a neighbour, a grid tile
    /// or whole-folder warming throttles behind it instead of queueing on the same device.
    pub fn read_class(self) -> ReadClass {
        match self {
            Self::Visible | Self::Review | Self::Inspection => ReadClass::Foreground,
            Self::Nearby
            | Self::PinnedNearby
            | Self::Thumbnail
            | Self::DerivedThumbnail
            | Self::Warming => ReadClass::Background,
        }
    }
}

pub struct PreviewResult {
    pub kind: PreviewKind,
    #[doc(hidden)]
    pub tile_trace: Option<crate::scan_grid_trace::TileTraceId>,
    pub generation: u64,
    pub photo: ReviewablePhoto,
    pub image: Result<DecodedPreview, String>,
    pub metadata: Option<CameraMetadata>,
    /// Oriented size of the embedded image this result was decoded from, when one loaded.
    /// The window counts these so a user can see which resolutions their tile and viewer
    /// settings really pull from a camera (design Section 5.2).
    pub source: Option<(u32, u32)>,
    /// Which decode asked for it, matching `source` to a count.
    pub source_use: SourceUse,
    /// A smaller embedded image was passed over, so this decode used a larger one.
    pub skipped: Option<CandidateSkip>,
    /// A viewer decode that had to use the largest embedded image: the oriented size of the
    /// largest smaller one, which the large-preview choice falls back to (design Section 5.5).
    pub medium: Option<(u32, u32)>,
    /// A viewer decode served by a smaller image: the oriented size of the largest embedded
    /// image, so zoom geometry and inspection reach it (design Section 5.3).
    pub largest: Option<(u32, u32)>,
}

struct PreviewRequest {
    kind: PreviewKind,
    generation: u64,
    photo: ReviewablePhoto,
    cancellation: CancellationToken,
    /// Oriented output size of an inspection request, or the tile of a thumbnail.
    size: [u32; 2],
    visible_mode: VisibleMode,
    pinned_byte_limit: u64,
}

struct ThumbnailDerivation {
    kind: PreviewKind,
    generation: u64,
    photo: ReviewablePhoto,
    image: DecodedPreview,
    tile: [u32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisibleMode {
    Skim,
    Pinned,
}

#[derive(Default)]
struct RequestQueue {
    visible: Option<PreviewRequest>,
    review: Option<PreviewRequest>,
    inspection: Option<PreviewRequest>,
    nearby: VecDeque<PreviewRequest>,
    thumbnails: VecDeque<PreviewRequest>,
    derivations: VecDeque<ThumbnailDerivation>,
    warming: VecDeque<PreviewRequest>,
    foreground_busy: bool,
    /// Background work waits until then (rapid navigation, design Section 2.1).
    paused_until: Option<Instant>,
    nearby_in_flight: Option<ReviewablePhoto>,
    pinned_in_flight: usize,
    pinned_draining: bool,
    pinned_peak_in_flight: usize,
    pinned_requests: Vec<(u64, CancellationToken)>,
    /// Grid-view thumbnails decoding in the thumbnail pool. Whole-folder warming is not
    /// counted: it is the lowest thumbnail priority and must not hold a background job
    /// (design Section 2.1 ranking).
    view_thumbnails_in_flight: usize,
    stopped: bool,
    /// The display's texture limit; `None` until the viewer reports it (egui's default then).
    max_texture_side: Option<usize>,
    /// The viewer's fit in physical pixels, which is what a viewer-sized decode must cover;
    /// `VIEWER_EDGE` until the viewer reports a smaller one.
    viewer_edge: Option<usize>,
    /// The grid's tile; skim results can then supply pixels for a derived thumbnail.
    thumbnail_tile: Option<[u32; 2]>,
    jpeg_reads: Arc<jpeg_reads::JpegReads>,
}

impl RequestQueue {
    fn start_pinned(&mut self) {
        self.pinned_in_flight += 1;
        self.pinned_peak_in_flight = self.pinned_peak_in_flight.max(self.pinned_in_flight);
    }

    fn max_texture_side(&self) -> usize {
        self.max_texture_side.unwrap_or(VIEWER_EDGE)
    }

    /// The long edge a viewer-sized source must cover: the actual fit, bounded by the decode
    /// cap and the display's texture limit (design Section 5.3, "smallest embedded image that
    /// covers the fit").
    fn viewer_edge(&self) -> u32 {
        self.viewer_edge
            .unwrap_or(VIEWER_EDGE)
            .min(self.max_texture_side())
            .clamp(1, VIEWER_EDGE) as u32
    }

    fn foreground_waiting(&self) -> bool {
        self.foreground_busy
            || self.visible.is_some()
            || self.review.is_some()
            || self.inspection.is_some()
    }
}

type Shared = Arc<(Mutex<RequestQueue>, Condvar)>;

/// A conversion pauses while the visible photo or its neighbours are loading, and while rapid
/// navigation pauses the background lanes. Grid thumbnails and warming do not hold it (owner
/// decision 2026-10-26 (c)).
struct NavigationProbe(Shared);

impl NavigationDemand for NavigationProbe {
    fn navigation_state(&self) -> NavigationState {
        let pending = self
            .0
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.stopped {
            return NavigationState::default();
        }
        NavigationState {
            decoding: pending.foreground_waiting()
                || !pending.nearby.is_empty()
                || pending.nearby_in_flight.is_some()
                || pending.pinned_in_flight > 0,
            paused_until: pending.paused_until,
        }
    }
}

struct WorkerPermit;

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        ACTIVE_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Three pools per open folder (design Sections 2.1 and 5.2): a normal-priority foreground
/// thread for the visible photo, changed-key review and the inspection image; one
/// lower-priority neighbour thread for the sliding window; and a bounded thumbnail pool sized
/// from the logical cores left after the foreground reservation. Every background lane waits
/// while foreground work is queued or running and while the viewer reports rapid navigation
/// ([`PreviewWorker::pause_background`]); neighbours take the sliding window, while the
/// thumbnail pool keeps the grid's views filling whenever nothing is being displayed.
pub struct PreviewWorker {
    queue: Shared,
    navigation: Arc<dyn NavigationDemand>,
    visible_results: Option<Receiver<PreviewResult>>,
    nearby_results: Option<Receiver<PreviewResult>>,
    thumbnail_results: Option<Receiver<PreviewResult>>,
    threads: Vec<std::thread::JoinHandle<()>>,
    stop_cancellation: CancellationToken,
    visible_cancellation: CancellationToken,
    review_cancellation: CancellationToken,
    inspection_cancellation: CancellationToken,
    pinned_workers: usize,
    visible_generation: u64,
    review_generation: u64,
    inspection_generation: u64,
    nearby_generation: u64,
}

impl PreviewWorker {
    /// Starts the foreground lane, the neighbour lane and the bounded thumbnail pool. A
    /// failure part-way through stops what started and leaves no lane behind.
    pub fn spawn(reader: PreviewReader, context: eframe::egui::Context) -> io::Result<Self> {
        let thumbnail_workers = thumbnail_workers_here();
        let pinned_workers = pinned_workers(BackgroundPlan::here());
        ACTIVE_WORKERS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_WORKER_GROUPS).then_some(count + 1)
            })
            .map_err(|_| {
                io::Error::new(io::ErrorKind::WouldBlock, "preview worker groups are busy")
            })?;
        let permit = Arc::new(WorkerPermit);
        let queue: Shared = Arc::new((Mutex::new(RequestQueue::default()), Condvar::new()));
        let (visible_sender, visible_results) = mpsc::sync_channel(2);
        let (nearby_sender, nearby_results) = mpsc::sync_channel(2);
        let (thumbnail_sender, thumbnail_results) = mpsc::sync_channel(THUMBNAIL_RESULT_BUFFER);
        let mut worker = Self {
            queue: Arc::clone(&queue),
            navigation: Arc::new(NavigationProbe(Arc::clone(&queue))),
            visible_results: Some(visible_results),
            nearby_results: Some(nearby_results),
            thumbnail_results: Some(thumbnail_results),
            threads: Vec::with_capacity(2 + thumbnail_workers),
            stop_cancellation: CancellationToken::default(),
            visible_cancellation: CancellationToken::default(),
            review_cancellation: CancellationToken::default(),
            inspection_cancellation: CancellationToken::default(),
            pinned_workers,
            visible_generation: 0,
            review_generation: 0,
            inspection_generation: 0,
            nearby_generation: 0,
        };
        let foreground = {
            let (queue, reader, context, permit) = (
                Arc::clone(&queue),
                reader.clone(),
                context.clone(),
                Arc::clone(&permit),
            );
            std::thread::Builder::new()
                .name("turbocull-preview".into())
                .spawn(move || {
                    let _permit = permit;
                    let _slot = crate::decode_memory::register_worker();
                    foreground_lane(queue, reader, visible_sender, context);
                })
        };
        let background = foreground.and_then(|thread| {
            worker.threads.push(thread);
            std::thread::Builder::new()
                .name("turbocull-preview-nearby".into())
                .spawn({
                    let sender = nearby_sender.clone();
                    let (queue, reader, context, permit) = (
                        Arc::clone(&queue),
                        reader.clone(),
                        context.clone(),
                        Arc::clone(&permit),
                    );
                    move || {
                        let _permit = permit;
                        let _slot = crate::decode_memory::register_worker();
                        neighbour_lane(queue, reader, sender, context);
                    }
                })
        });
        let pooled = background.and_then(|thread| {
            worker.threads.push(thread);
            for index in 0..thumbnail_workers {
                let handle = std::thread::Builder::new()
                    .name(format!("turbocull-thumbnail-{index}"))
                    .spawn({
                        let (queue, reader, context, permit) = (
                            Arc::clone(&queue),
                            reader.clone(),
                            context.clone(),
                            Arc::clone(&permit),
                        );
                        let sender = thumbnail_sender.clone();
                        let pinned_sender =
                            (index + 1 < pinned_workers).then(|| nearby_sender.clone());
                        move || {
                            let _permit = permit;
                            let _slot = crate::decode_memory::register_worker();
                            thumbnail_lane(
                                queue,
                                reader,
                                sender,
                                pinned_sender,
                                index + 1 == thumbnail_workers,
                                context,
                            );
                        }
                    })?;
                worker.threads.push(handle);
            }
            Ok(())
        });
        match pooled {
            Ok(()) => Ok(worker),
            Err(error) => {
                worker.stop();
                Err(error)
            }
        }
    }

    fn pending(&self) -> MutexGuard<'_, RequestQueue> {
        self.queue.0.lock().unwrap()
    }

    fn notify(&self) {
        self.queue.1.notify_all();
    }

    pub fn request_visible(&mut self, photo: ReviewablePhoto) -> u64 {
        self.request_visible_with_mode(photo, VisibleMode::Skim)
    }

    pub fn request_visible_pinned(&mut self, photo: ReviewablePhoto) -> u64 {
        self.request_visible_with_mode(photo, VisibleMode::Pinned)
    }

    fn request_visible_with_mode(
        &mut self,
        photo: ReviewablePhoto,
        visible_mode: VisibleMode,
    ) -> u64 {
        self.visible_cancellation.cancel();
        self.visible_cancellation = CancellationToken::default();
        self.visible_generation = self.visible_generation.wrapping_add(1);
        let generation = self.visible_generation;
        {
            let mut pending = self.pending();
            pending.visible = Some(PreviewRequest {
                kind: PreviewKind::Visible,
                generation,
                photo,
                cancellation: self.visible_cancellation.clone(),
                size: [0; 2],
                visible_mode,
                pinned_byte_limit: 0,
            });
        }
        self.notify();
        generation
    }

    /// Holds background work (neighbours, thumbnails, warming) until `until`; a decode
    /// already running finishes. An earlier deadline never shortens a pause.
    pub fn pause_background(&mut self, until: Instant) {
        let mut pending = self.pending();
        if pending.paused_until.is_none_or(|current| current < until) {
            pending.paused_until = Some(until);
        }
    }

    pub fn background_paused_until(&self) -> Option<Instant> {
        self.pending().paused_until
    }

    /// Lets conversions holding `gate` pause for this worker's navigation work while the
    /// worker exists.
    pub fn join_navigation_gate(&self, gate: &NavigationGate) {
        gate.register(&self.navigation);
    }

    /// The display's largest texture side; skim images never exceed it.
    pub fn set_max_texture_side(&mut self, side: usize) {
        self.pending().max_texture_side = Some(side);
    }

    /// The viewer's fit in physical pixels. A viewer-sized decode takes the smallest embedded
    /// image covering it, so this is what decides between a camera's small preview and its
    /// full one (design Section 5.3, item 1).
    pub fn set_viewer_edge(&mut self, pixels: u32) {
        self.pending().viewer_edge = Some(pixels as usize);
    }

    pub fn set_jpeg_read_budget(&self, spare: Option<u64>) {
        self.pending().jpeg_reads.set_budget(spare);
    }

    /// Drops the pending visible request when the viewer presented a cached neighbour.
    pub fn cancel_visible(&mut self) -> u64 {
        self.visible_cancellation.cancel();
        self.visible_cancellation = CancellationToken::default();
        self.visible_generation = self.visible_generation.wrapping_add(1);
        self.pending().visible = None;
        self.notify();
        self.visible_generation
    }

    /// Replaces queued eligible neighbours with `photos` in priority order. A neighbour already
    /// decoding finishes; the viewer discards it if it has left the window.
    pub fn request_nearby(&mut self, photos: &[ReviewablePhoto]) {
        let requests = photos
            .iter()
            .take(MAX_NEARBY)
            // HEIF neighbours use only the memory-budgeted full-detail lane.
            .filter(|photo| {
                !matches!(
                    PhotoFormat::of(&photo.relative_path),
                    Some((PhotoFormat::Heif, _))
                )
            })
            .cloned()
            .map(|photo| PreviewRequest {
                kind: PreviewKind::Nearby,
                generation: 0,
                photo,
                cancellation: self.stop_cancellation.clone(),
                size: [0; 2],
                visible_mode: VisibleMode::Skim,
                pinned_byte_limit: 0,
            });
        let mut pending = self.pending();
        pending
            .nearby
            .retain(|request| request.kind == PreviewKind::PinnedNearby);
        pending.nearby.extend(requests);
        drop(pending);
        self.notify();
    }

    pub fn pinned_worker_count(&self) -> usize {
        self.pinned_workers
    }

    /// Active decodes, queued requests and peak active decodes since the previous sample.
    pub fn sample_pinned_activity(&self) -> (usize, usize, usize) {
        let mut pending = self.pending();
        let active = pending.pinned_in_flight;
        let peak = std::mem::replace(&mut pending.pinned_peak_in_flight, active);
        let queued = pending
            .nearby
            .iter()
            .filter(|request| request.kind == PreviewKind::PinnedNearby)
            .count();
        (active, queued, peak)
    }

    /// Queues a full-detail neighbour, bounded through result delivery.
    pub fn request_pinned_nearby(
        &mut self,
        photo: ReviewablePhoto,
        byte_limit: u64,
    ) -> Option<u64> {
        self.nearby_generation = self.nearby_generation.wrapping_add(1);
        let generation = self.nearby_generation;
        let mut pending = self.pending();
        if pending.pinned_in_flight == 0 {
            pending.pinned_draining = false;
        }
        if pending.pinned_requests.len() >= self.pinned_workers
            || pending.stopped
            || pending.pinned_draining
        {
            return None;
        }
        let index = pending
            .nearby
            .iter()
            .position(|request| request.kind != PreviewKind::PinnedNearby)
            .unwrap_or(pending.nearby.len());
        let cancellation = CancellationToken::default();
        pending
            .pinned_requests
            .push((generation, cancellation.clone()));
        pending.nearby.insert(
            index,
            PreviewRequest {
                kind: PreviewKind::PinnedNearby,
                generation,
                photo,
                cancellation,
                size: [0; 2],
                visible_mode: VisibleMode::Pinned,
                pinned_byte_limit: byte_limit,
            },
        );
        drop(pending);
        self.notify();
        Some(generation)
    }

    pub fn cancel_pinned_nearby(&self, generation: u64) {
        let mut pending = self.pending();
        if let Some(index) = pending
            .pinned_requests
            .iter()
            .position(|(id, _)| *id == generation)
        {
            pending.pinned_requests.swap_remove(index).1.cancel();
            let before = pending.nearby.len();
            pending.nearby.retain(|request| {
                request.kind != PreviewKind::PinnedNearby || request.generation != generation
            });
            // A running decode may still hold its reservation until it sees cancellation.
            if pending.nearby.len() == before && pending.pinned_in_flight > 0 {
                pending.pinned_draining = true;
            }
        }
    }

    pub fn nearby_in_flight(&self) -> Option<ReviewablePhoto> {
        self.pending().nearby_in_flight.clone()
    }

    /// Replaces queued grid thumbnails with `photos` (visible first), fitted inside `tile`.
    /// A thumbnail already decoding finishes; the grid keeps it if it still fits. Later
    /// skim results can also supply pixels for a thumbnail of this tile.
    pub fn request_thumbnails(&mut self, photos: &[ReviewablePhoto], tile: [u32; 2]) {
        let requests = self.thumbnail_requests(PreviewKind::Thumbnail, photos, tile);
        let mut pending = self.pending();
        pending.thumbnails = requests;
        pending.thumbnail_tile = Some(tile);
        drop(pending);
        self.notify();
    }

    /// Replaces queued whole-folder thumbnails; they run only when no neighbour or grid
    /// thumbnail waits.
    pub fn request_warming(&mut self, photos: &[ReviewablePhoto], tile: [u32; 2]) {
        let requests = self.thumbnail_requests(PreviewKind::Warming, photos, tile);
        let mut pending = self.pending();
        pending.warming = requests;
        pending.thumbnail_tile = Some(tile);
        drop(pending);
        self.notify();
    }

    /// True when no warming thumbnail is queued, so the next block can be requested.
    pub fn warming_idle(&self) -> bool {
        self.pending().warming.is_empty()
    }

    fn thumbnail_requests(
        &self,
        kind: PreviewKind,
        photos: &[ReviewablePhoto],
        tile: [u32; 2],
    ) -> VecDeque<PreviewRequest> {
        photos
            .iter()
            .take(MAX_THUMBNAIL_REQUESTS)
            .cloned()
            .map(|photo| PreviewRequest {
                kind,
                generation: 0,
                photo,
                cancellation: self.stop_cancellation.clone(),
                size: tile,
                visible_mode: VisibleMode::Skim,
                pinned_byte_limit: 0,
            })
            .collect()
    }

    pub fn request_review(&mut self, photo: ReviewablePhoto) -> u64 {
        self.cancel_review();
        self.review_generation = self.review_generation.wrapping_add(1);
        let generation = self.review_generation;
        self.pending().review = Some(PreviewRequest {
            kind: PreviewKind::Review,
            generation,
            photo,
            cancellation: self.review_cancellation.clone(),
            size: [0; 2],
            visible_mode: VisibleMode::Skim,
            pinned_byte_limit: 0,
        });
        self.notify();
        generation
    }

    /// Replaces any earlier inspection request; runs after visible and review work.
    pub fn request_inspection(&mut self, photo: ReviewablePhoto, size: [u32; 2]) -> u64 {
        self.cancel_inspection();
        self.inspection_generation = self.inspection_generation.wrapping_add(1);
        let generation = self.inspection_generation;
        self.pending().inspection = Some(PreviewRequest {
            kind: PreviewKind::Inspection,
            generation,
            photo,
            cancellation: self.inspection_cancellation.clone(),
            size,
            visible_mode: VisibleMode::Skim,
            pinned_byte_limit: 0,
        });
        self.notify();
        generation
    }

    /// Drops a queued inspection; one already decoding is discarded when it finishes.
    pub fn cancel_inspection(&mut self) {
        self.inspection_cancellation.cancel();
        self.inspection_cancellation = CancellationToken::default();
        self.pending().inspection = None;
        self.notify();
    }

    pub fn cancel_review(&mut self) {
        self.review_cancellation.cancel();
        self.review_cancellation = CancellationToken::default();
        self.pending().review = None;
        self.notify();
    }

    /// Reads the next result in foreground, neighbour, then thumbnail order.
    pub fn try_recv(&self) -> Result<PreviewResult, TryRecvError> {
        self.try_recv_with_nearby(true)
    }

    /// Keeps foreground first, but skips the neighbour channel after its UI pass budget.
    pub fn try_recv_with_nearby(&self, allow_nearby: bool) -> Result<PreviewResult, TryRecvError> {
        let mut empty = None;
        for (enabled, receiver) in [
            (true, &self.visible_results),
            (allow_nearby, &self.nearby_results),
            (true, &self.thumbnail_results),
        ] {
            if !enabled {
                continue;
            }
            let Some(receiver) = receiver else {
                return Err(TryRecvError::Disconnected);
            };
            match receiver.try_recv() {
                Ok(result) => {
                    if result.kind == PreviewKind::PinnedNearby {
                        self.pending()
                            .pinned_requests
                            .retain(|(generation, _)| *generation != result.generation);
                    }
                    return Ok(result);
                }
                Err(error) => empty = empty.or(Some(error)),
            }
        }
        Err(empty.unwrap_or(TryRecvError::Empty))
    }

    pub fn stop(&mut self) {
        self.stop_cancellation.cancel();
        self.visible_cancellation.cancel();
        self.review_cancellation.cancel();
        self.inspection_cancellation.cancel();
        self.visible_results = None;
        self.nearby_results = None;
        self.thumbnail_results = None;
        {
            let mut pending = self.pending();
            pending.stopped = true;
            for (_, token) in pending.pinned_requests.drain(..) {
                token.cancel();
            }
            pending.visible = None;
            pending.review = None;
            pending.inspection = None;
            pending.nearby.clear();
            pending.thumbnails.clear();
            pending.derivations.clear();
            pending.warming.clear();
        }
        self.notify();
    }

    /// True once every lane has exited and dropped its folder-lock references.
    pub fn is_stopped(&self) -> bool {
        !self.threads.is_empty()
            && self
                .threads
                .iter()
                .all(std::thread::JoinHandle::is_finished)
    }
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests;
