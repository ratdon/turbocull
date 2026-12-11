//! The luma histogram on its own bounded lane (design Sections 2.1, 5.4 and 6).
//!
//! Analysis used to be one pass over the decoded preview *inside* the visible and neighbour
//! decode lanes. Measured on the development machine at 5.5 ms for a 2048 x 1365 skim image
//! (release, `analysis::tests::probe_histogram_pass_cost`), that pass was a fifth of the
//! fastest decode on the lane and a fifth of the measured input-to-image p95, paid for every
//! neighbour in the sliding window and for every photo whether or not the histogram was ever
//! shown. It is now the `Analysis` class of the shared background budget with its own queue,
//! its own worker and its own priority, so a decode is presented as soon as it is decoded and
//! analysis fills in afterwards.

use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use turbocull_core::analysis::LumaHistogram;
use turbocull_core::jobs::CancellationToken;

/// Finished histograms the lane may run ahead of the window before a send blocks it.
const RESULT_BUFFER: usize = 8;

/// Requests waiting for the worker, one per viewer-sized image whose pixels are still held.
const MAX_PENDING: usize = 8;

/// Which image a request belongs to. A displayed image may displace a waiting neighbour's
/// request, because the neighbour can be presented later without a histogram while the
/// displayed one is the photo the user is looking at now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnalysisPriority {
    /// The photo being displayed now.
    Displayed,
    /// A neighbour in the sliding window.
    Neighbour,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AnalysisKey {
    pub relative_path: String,
    pub file_version: Vec<u8>,
}

impl AnalysisKey {
    pub fn new(relative_path: &str, file_version: &[u8]) -> Self {
        Self {
            relative_path: relative_path.to_owned(),
            file_version: file_version.to_vec(),
        }
    }
}

/// One viewer-sized image waiting to be analysed. The request owns nothing the decode does not
/// already hold: `pixels` is shared with it, so queueing an image costs no copy.
#[derive(Clone)]
pub struct AnalysisRequest {
    pub key: AnalysisKey,
    pub priority: AnalysisPriority,
    /// Shared with the decode, so no pixels are copied to analyse them.
    pub pixels: Arc<Vec<u8>>,
}

impl std::fmt::Debug for AnalysisRequest {
    /// Never prints the pixels themselves: one is a viewer-sized RGBA buffer.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnalysisRequest")
            .field("key", &self.key)
            .field("priority", &self.priority)
            .field("pixels", &self.pixels.len())
            .finish()
    }
}

impl AnalysisRequest {
    pub fn new(key: AnalysisKey, priority: AnalysisPriority, pixels: Arc<Vec<u8>>) -> Self {
        Self {
            key,
            priority,
            pixels,
        }
    }
}

/// What the lane did with a request. A request it could not queue is handed back rather than
/// lost, so the window can ask again once the lane has drained instead of presenting that photo
/// with no histogram for the rest of the session.
#[derive(Debug)]
pub enum Requested {
    /// The image is queued (or was already running).
    Queued,
    /// The queue was full and this image was skipped.
    Skipped,
    /// This image was queued, and it displaced a waiting request, which is returned here.
    Displaced(Box<AnalysisRequest>),
}

#[derive(Debug)]
pub struct AnalysisResult {
    pub key: AnalysisKey,
    pub histogram: Option<LumaHistogram>,
}

#[derive(Default)]
struct Lane {
    pending: std::collections::VecDeque<AnalysisRequest>,
    paused_until: Option<Instant>,
    stopped: bool,
    decoded: u64,
    dropped: u64,
}

type Shared = Arc<(Mutex<Lane>, Condvar)>;

/// The analysis class's own bounded pool: one worker, one coalescing queue, one result
/// channel. Nothing here is on the path that presents a photo.
pub struct AnalysisLane {
    queue: Shared,
    results: Option<Receiver<AnalysisResult>>,
    thread: Option<std::thread::JoinHandle<()>>,
    cancellation: CancellationToken,
}

impl AnalysisLane {
    /// Starts the worker. A failure part-way through leaves no thread behind.
    pub fn spawn(context: eframe::egui::Context) -> io::Result<Self> {
        let queue: Shared = Arc::new((Mutex::new(Lane::default()), Condvar::new()));
        let (sender, results) = mpsc::sync_channel(RESULT_BUFFER);
        let cancellation = CancellationToken::default();
        let thread = std::thread::Builder::new()
            .name("turbocull-analysis".into())
            .spawn({
                let (queue, cancellation) = (Arc::clone(&queue), cancellation.clone());
                move || analysis_lane(queue, sender, cancellation, context)
            })?;
        Ok(Self {
            queue,
            results: Some(results),
            thread: Some(thread),
            cancellation,
        })
    }

    /// Workers this class holds on this machine, from the shared background budget.
    pub fn workers_here() -> usize {
        turbocull_core::jobs::BackgroundPlan::here()
            .workers(turbocull_core::jobs::BackgroundClass::Analysis)
    }

    fn lane(&self) -> MutexGuard<'_, Lane> {
        self.queue
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues one viewer-sized image for analysis without waiting for it. A request the lane
    /// cannot take now comes back as [`Requested::Skipped`] or as the request a displayed photo
    /// displaced, so the window can post it again later rather than losing it.
    pub fn request(&self, request: AnalysisRequest) -> Requested {
        let mut lane = self.lane();
        if lane.stopped {
            return Requested::Skipped;
        }
        let mut displaced = None;
        if lane.pending.len() >= MAX_PENDING {
            if request.priority == AnalysisPriority::Neighbour {
                lane.dropped += 1;
                return Requested::Skipped;
            }
            // The displayed photo displaces the oldest waiting request.
            displaced = lane.pending.pop_front().map(Box::new);
            lane.dropped += 1;
        }
        lane.pending.push_back(request);
        drop(lane);
        self.queue.1.notify_all();
        match displaced {
            Some(displaced) => Requested::Displaced(displaced),
            None => Requested::Queued,
        }
    }

    /// Holds analysis until `until`, like the preview lanes' rapid-navigation pause; an
    /// earlier deadline never shortens a pause.
    pub fn pause_until(&self, until: Instant) {
        let mut lane = self.lane();
        if lane.paused_until.is_none_or(|current| current < until) {
            lane.paused_until = Some(until);
        }
        drop(lane);
        self.queue.1.notify_all();
    }

    pub fn paused_until(&self) -> Option<Instant> {
        self.lane().paused_until
    }

    /// Next finished histogram, if one is waiting.
    pub fn try_recv(&self) -> Result<AnalysisResult, TryRecvError> {
        match &self.results {
            Some(results) => results.try_recv(),
            None => Err(TryRecvError::Disconnected),
        }
    }

    /// Requests skipped because the queue was full; a skipped image is presented without a
    /// histogram rather than delayed.
    pub fn dropped(&self) -> u64 {
        self.lane().dropped
    }

    /// Requests analysed since this lane started.
    pub fn decoded(&self) -> u64 {
        self.lane().decoded
    }

    /// Queued requests still waiting.
    pub fn queued(&self) -> usize {
        self.lane().pending.len()
    }

    /// Drops every waiting request; the one already running finishes.
    pub fn clear_queued(&self) {
        self.lane().pending.clear();
    }

    pub fn stop(&mut self) {
        self.cancellation.cancel();
        self.results = None;
        {
            let mut lane = self.lane();
            lane.stopped = true;
            lane.pending.clear();
            lane.paused_until = None;
        }
        self.queue.1.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// True once the worker has exited.
    pub fn is_stopped(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }
}

impl Drop for AnalysisLane {
    fn drop(&mut self) {
        self.stop();
    }
}

fn analysis_lane(
    queue: Shared,
    sender: SyncSender<AnalysisResult>,
    cancellation: CancellationToken,
    context: eframe::egui::Context,
) {
    crate::platform::priority::lower_current_thread();
    let (lock, changed) = &*queue;
    loop {
        let request = {
            let mut lane = lock.lock().unwrap();
            loop {
                if lane.stopped || cancellation.is_cancelled() {
                    return;
                }
                // A pause holds queued work too, like the preview lanes'
                // rapid-navigation pause (design Section 5.4).
                let now = Instant::now();
                if let Some(until) = lane.paused_until.filter(|until| *until > now) {
                    lane = changed
                        .wait_timeout(lane, until - now)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                    continue;
                }
                if let Some(request) = lane.pending.pop_front() {
                    break request;
                }
                // Wait for work: an analysis request is cheap and must never hold a decode lane.
                lane = changed.wait(lane).unwrap();
            }
        };
        let AnalysisRequest {
            key,
            pixels,
            priority: _,
        } = request;
        let histogram = LumaHistogram::from_rgba(&pixels);
        lock.lock().unwrap().decoded += 1;
        let sent = sender.send(AnalysisResult { key, histogram }).is_ok();
        context.request_repaint();
        if !sent {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn context() -> eframe::egui::Context {
        eframe::egui::Context::default()
    }

    fn wait_for(lane: &AnalysisLane, path: &str) -> Option<LumaHistogram> {
        for _ in 0..600 {
            match lane.try_recv() {
                Ok(result) if result.key.relative_path == path => return result.histogram,
                Ok(_) => continue,
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
                Err(error) => panic!("analysis lane stopped: {error:?}"),
            }
        }
        None
    }

    #[test]
    fn an_analysis_request_is_answered_on_its_own_lane() {
        let lane = AnalysisLane::spawn(context()).unwrap();
        let mut pixels = Vec::new();
        for _ in 0..4 {
            pixels.extend([200u8, 200, 200, 255]);
        }
        assert!(matches!(
            lane.request(AnalysisRequest::new(
                AnalysisKey::new("a.ARW", b"v1"),
                AnalysisPriority::Displayed,
                Arc::from(pixels),
            )),
            Requested::Queued
        ));
        let histogram = wait_for(&lane, "a.ARW").expect("a histogram");
        assert_eq!(histogram.total(), 4);
        assert_eq!(histogram.bins()[200], 4);
        assert_eq!(lane.decoded(), 1);
        assert_eq!(lane.dropped(), 0);
    }

    #[test]
    fn a_full_queue_skips_a_neighbour_before_the_displayed_photo() {
        let lane = AnalysisLane::spawn(context()).unwrap();
        // Paused, so the queue fills deterministically instead of draining behind the worker.
        lane.pause_until(Instant::now() + Duration::from_secs(30));
        let pixels: Arc<Vec<u8>> = Arc::from([1u8, 2, 3, 255].repeat(64));
        let queued = |lane: &AnalysisLane, index: usize, priority| {
            lane.request(AnalysisRequest::new(
                AnalysisKey::new(&format!("{index}.ARW"), b"v1"),
                priority,
                Arc::clone(&pixels),
            ))
        };
        for index in 0..MAX_PENDING {
            assert!(matches!(
                queued(&lane, index, AnalysisPriority::Neighbour),
                Requested::Queued
            ));
        }
        assert_eq!(lane.queued(), MAX_PENDING);
        assert_eq!(lane.dropped(), 0);

        // A neighbour that finds the queue full is skipped rather than queued.
        assert!(matches!(
            queued(&lane, 100, AnalysisPriority::Neighbour),
            Requested::Skipped
        ));
        assert_eq!(lane.queued(), MAX_PENDING);
        assert_eq!(lane.dropped(), 1);

        // The displayed photo displaces the oldest waiting request instead of being refused, and
        // hands that request back so the window can ask again once the lane has drained.
        match queued(&lane, 101, AnalysisPriority::Displayed) {
            Requested::Displaced(displaced) => {
                assert_eq!(displaced.key.relative_path, "0.ARW");
                assert_eq!(displaced.priority, AnalysisPriority::Neighbour);
                assert!(Arc::ptr_eq(&displaced.pixels, &pixels));
            }
            other => panic!("the displayed photo displaced the oldest request: {other:?}"),
        }
        assert_eq!(lane.queued(), MAX_PENDING);
        assert_eq!(lane.dropped(), 2);

        // Handing a displaced image back costs nothing: the same pixels are asked for again.
        let displaced = AnalysisRequest::new(
            AnalysisKey::new("0.ARW", b"v1"),
            AnalysisPriority::Neighbour,
            Arc::clone(&pixels),
        );
        assert!(matches!(
            lane.request(displaced),
            Requested::Displaced(_) | Requested::Skipped
        ));
        assert_eq!(lane.queued(), MAX_PENDING);
    }

    #[test]
    fn a_paused_lane_waits_and_a_stopped_one_answers_nothing() {
        let mut lane = AnalysisLane::spawn(context()).unwrap();
        lane.pause_until(Instant::now() + Duration::from_millis(120));
        assert!(lane.paused_until().is_some());
        assert!(matches!(
            lane.request(AnalysisRequest::new(
                AnalysisKey::new("held.ARW", b"v1"),
                AnalysisPriority::Displayed,
                Arc::from([7u8, 7, 7, 255].repeat(16)),
            )),
            Requested::Queued
        ));
        std::thread::sleep(Duration::from_millis(40));
        assert!(lane.try_recv().is_err(), "paused analysis must not run");

        lane.stop();
        assert!(lane.is_stopped());
        assert!(matches!(
            lane.request(AnalysisRequest::new(
                AnalysisKey::new("late.ARW", b"v1"),
                AnalysisPriority::Displayed,
                Arc::from([7u8, 7, 7, 255].repeat(16)),
            )),
            Requested::Skipped
        ));
        assert!(matches!(lane.try_recv(), Err(TryRecvError::Disconnected)));
    }

    #[test]
    fn this_machine_gives_analysis_its_budgeted_worker() {
        assert!(AnalysisLane::workers_here() >= 1);
        assert!(AnalysisLane::workers_here() <= turbocull_core::analysis::ANALYSIS_WORKER_CAP);
    }
}
