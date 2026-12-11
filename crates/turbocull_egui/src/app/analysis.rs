//! Histogram requests, retries and the remembered results.

use crate::*;

impl DesktopApp {
    /// Whether the histogram overlay is drawn for the photo on screen right now. Nothing is
    /// analysed while it is off: the pass is measured at 5.5 ms per viewer-sized decode, and
    /// asking for it only while it is shown keeps that cost off every photo the user passes
    /// (owner decision 2026-10-04; design Sections 2.1 and 6). In fullscreen it stays shown
    /// while on (owner decision 2026-10-14).
    pub(crate) fn histogram_wanted(&self) -> bool {
        self.analysis.histogram_on
    }

    /// Queues a viewer-sized image for the luma histogram on the analysis lane, but only while
    /// the overlay is shown. Never waits: the photo is presented as soon as it is decoded and
    /// the histogram follows (design Sections 2.1 and 5.4).
    pub(crate) fn request_histogram(
        &mut self,
        photo: &ReviewablePhoto,
        priority: AnalysisPriority,
        pixels: std::sync::Arc<Vec<u8>>,
    ) {
        if !self.histogram_wanted() {
            return;
        }
        self.post_analysis(AnalysisRequest::new(
            Self::analysis_key(photo),
            priority,
            pixels,
        ));
    }

    /// Posts one image to the analysis lane. An image the lane cannot take now is kept to be
    /// asked for again once the lane drains, so it is presented without a histogram for a moment
    /// rather than for the rest of the session. `None` when there is nothing to do: no lane, or
    /// this image's histogram is already finished.
    pub(crate) fn post_analysis(&mut self, request: AnalysisRequest) -> Option<Requested> {
        if self.histograms.contains_key(&request.key) {
            return None;
        }
        let requested = self
            .analysis_lane
            .as_ref()
            .map(|lane| lane.request(request.clone()))?;
        match &requested {
            Requested::Queued => {}
            Requested::Skipped => self.remember_analysis(request, 0),
            Requested::Displaced(displaced) => {
                self.remember_analysis((**displaced).clone(), 0);
            }
        }
        Some(requested)
    }

    /// Keeps an image the lane could not take, bounded, oldest first and one entry per photo.
    pub(crate) fn remember_analysis(&mut self, request: AnalysisRequest, attempts: u8) {
        if self.histograms.contains_key(&request.key)
            || self
                .pending_analysis
                .iter()
                .any(|pending| pending.request.key == request.key)
        {
            return;
        }
        self.pending_analysis
            .push_back(PendingAnalysis { request, attempts });
        while self.pending_analysis.len() > ANALYSIS_PENDING_LIMIT {
            self.pending_analysis.pop_front();
        }
    }

    /// Asks again for the images the lane skipped, and for the displayed photo when the overlay
    /// was switched on after it was presented. Bounded per frame and per image: analysis never
    /// waits, and an image is dropped after [`ANALYSIS_ATTEMPTS`] asks rather than queued behind
    /// the user's navigation.
    pub(crate) fn retry_analysis(&mut self) {
        if !self.histogram_wanted() {
            self.pending_analysis.clear();
            if let Some(lane) = &self.analysis_lane {
                lane.clear_queued();
            }
            return;
        }
        // The displayed photo may have been presented before the overlay was switched on; its
        // own pixels are kept, so it needs no second decode.
        let missing = self.presented_photo.as_ref().and_then(|shown| {
            let pixels = shown.pixels.clone()?;
            shown.histogram.is_none().then(|| {
                AnalysisRequest::new(
                    Self::analysis_key(&shown.photo),
                    AnalysisPriority::Displayed,
                    pixels,
                )
            })
        });
        if let Some(request) = missing {
            self.post_analysis(request);
        }
        // A photo shown from the preview cache keeps no pixels: decode it once more so the
        // histogram switched on after it was cached still appears.
        let redecode = self.presented_photo.as_ref().and_then(|shown| {
            (shown.pixels.is_none()
                && shown.histogram.is_none()
                && self.histogram_for(&shown.photo).is_none())
            .then(|| shown.photo.clone())
        });
        if let Some(photo) = redecode {
            let key = preview_key(&photo);
            if self.histogram_redecode.as_ref() != Some(&key) && self.photo_worker.is_some() {
                self.request_visible_preview(photo);
                self.histogram_redecode = Some(key);
            }
        }
        for _ in 0..ANALYSIS_RETRIES_PER_FRAME {
            if self
                .analysis_lane
                .as_ref()
                .is_none_or(|lane| lane.queued() >= ANALYSIS_RETRY_WHEN_QUEUED)
            {
                break;
            }
            let Some(mut pending) = self.pending_analysis.pop_front() else {
                return;
            };
            pending.attempts += 1;
            if pending.attempts > ANALYSIS_ATTEMPTS {
                // Asked enough times: this photo keeps no histogram, like a refused request.
                continue;
            }
            let request = pending.request.clone();
            let skipped = matches!(
                self.post_analysis(pending.request),
                Some(Requested::Skipped)
            );
            if skipped {
                // The lane is busy again: keep this image for the next frame.
                self.pending_analysis.push_front(PendingAnalysis {
                    request,
                    attempts: pending.attempts,
                });
                break;
            }
        }
    }

    pub(crate) fn analysis_key(photo: &ReviewablePhoto) -> AnalysisKey {
        AnalysisKey::new(&photo.relative_path, &photo.file_version)
    }

    /// The histogram the analysis lane has already finished for this photo, if any.
    pub(crate) fn histogram_for(&self, photo: &ReviewablePhoto) -> Option<Arc<LumaHistogram>> {
        self.histograms.get(&Self::analysis_key(photo)).cloned()
    }

    /// What a presented photo draws: finished analysis when there is some, otherwise the copy
    /// taken when its preview was cached, and never another photo's histogram.
    pub(crate) fn presented_histogram(
        &self,
        photo: &ReviewablePhoto,
        cached: Option<Arc<LumaHistogram>>,
    ) -> Option<Arc<LumaHistogram>> {
        self.histogram_for(photo).or(cached)
    }

    /// Keeps a finished histogram under its own photo's key, bounded and oldest-first, and
    /// gives the displayed photo its own immediately.
    pub(crate) fn remember_histogram(&mut self, key: AnalysisKey, histogram: LumaHistogram) {
        if let Some(presented) = self.presented_photo.as_mut().filter(|presented| {
            presented.photo.relative_path == key.relative_path
                && presented.photo.file_version == key.file_version
        }) {
            presented.histogram = Some(Arc::new(histogram.clone()));
        }
        if self
            .histograms
            .insert(key.clone(), Arc::new(histogram))
            .is_none()
        {
            self.histogram_order.push_back(key);
        }
        while self.histogram_order.len() > HISTOGRAM_HISTORY {
            if let Some(oldest) = self.histogram_order.pop_front() {
                self.histograms.remove(&oldest);
            }
        }
    }

    /// Takes the histograms the analysis lane has finished, then asks again for the images it
    /// could not take. A result for a photo that is no longer held is kept only until the bounded
    /// history drops it, never shown for another.
    pub(crate) fn check_analysis(&mut self) {
        loop {
            let result = match &self.analysis_lane {
                Some(lane) => lane.try_recv(),
                None => {
                    self.pending_analysis.clear();
                    return;
                }
            };
            match result {
                Ok(result) => {
                    if let Some(histogram) = result.histogram {
                        self.remember_histogram(result.key, histogram);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending_analysis.clear();
                    return;
                }
            }
        }
        self.retry_analysis();
    }
}
