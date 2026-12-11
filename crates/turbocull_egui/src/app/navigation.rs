//! Viewer reset, rapid-navigation pause, paced skimming and the inspection upgrade.

use crate::*;

impl DesktopApp {
    pub(crate) fn clear_folder_viewer(&mut self) {
        self.pinned_zoom = None;
        self.clear_viewer();
    }

    pub(crate) fn clear_viewer(&mut self) {
        self.clear_review_selection();
        self.review_status = None;
        if let Some(mut worker) = self.photo_worker.take() {
            worker.stop();
            self.stopping_workers.push(worker);
        }
        if let Some(mut lane) = self.analysis_lane.take() {
            lane.stop();
        }
        self.histograms.clear();
        self.histogram_order.clear();
        self.pending_analysis.clear();
        self.photo_page.clear();
        self.photo_page_first = None;
        self.photo_page_last = None;
        self.photo_page_has_previous = false;
        self.photo_page_has_next = false;
        self.selected_photo = None;
        self.presented_photo = None;
        self.image_error = None;
        self.shown_at = None;
        self.skimmer = Skimmer::default();
        self.grid.clear();
        self.nearby.clear();
        self.pinned_previews.clear();
        self.pinned_preview_prompt = false;
        self.neighbours_before.clear();
        self.neighbours_after.clear();
        self.drop_inspection();
        self.inspected_key = None;
        self.prepare_photo_zoom();
        // The session's decoded-resolution counts describe the photos just closed.
        self.preview_sources.clear();
        self.forget_page_load();
    }

    pub(crate) fn prepare_photo_zoom(&mut self) {
        self.zoom = self.pinned_zoom.unwrap_or(Zoom::FIT);
        self.zoom_follow = self
            .pinned_zoom
            .is_none()
            .then_some(self.settings.viewer.initial_view);
    }

    pub(crate) fn drop_inspection(&mut self) {
        if let Some(worker) = &mut self.photo_worker {
            worker.cancel_inspection();
        }
        self.inspection = None;
        self.inspection_pending = None;
        self.inspection_failed = None;
        self.inspection_full = false;
    }

    pub(crate) fn navigation_quiet(&self) -> Duration {
        Duration::from_millis(u64::from(
            self.settings
                .profiled
                .analysis_quiet_ms
                .unwrap_or(DEFAULT_NAVIGATION_QUIET_MS),
        ))
    }

    /// Holds background preview work while navigation is rapid (design Sections 2.1 and
    /// 5.4): inputs or skim steps faster than the configured rate. Skimming below the rate
    /// keeps prefetching. On machines with at most two logical cores every navigation pauses
    /// it for the quiet interval.
    pub(crate) fn pause_during_rapid_navigation(&mut self, now: Instant) {
        let Some(last) = self.pace.last() else {
            return;
        };
        let small_machine = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            <= turbocull_core::jobs::FOREGROUND_RESERVED_CORES;
        let rate = (!small_machine).then(|| {
            self.settings
                .profiled
                .analysis_rate_hz
                .unwrap_or(DEFAULT_RAPID_NAVIGATION_HZ)
        });
        let quiet = self.navigation_quiet();
        if self.pace.is_rapid(now, rate, quiet) {
            let until = last + quiet;
            if let Some(worker) = &mut self.photo_worker {
                worker.pause_background(until);
            }
            // Analysis is deferred by the same signal (design Section 5.4).
            if let Some(lane) = &self.analysis_lane {
                lane.pause_until(until);
            }
        }
    }

    pub(crate) fn skim_pace(&self) -> SkimPace {
        SkimPace::from_settings(&self.settings.navigation, self.skim_interval_ms)
    }

    pub(crate) fn can_step_photo(&self) -> bool {
        self.selected_photo.is_some()
            && self.selected_review.is_none()
            && self.page_load.pending.is_none()
            && ((self.displayed_editable() && self.shown_at.is_some())
                || self.selected_preview_failed())
    }

    fn selected_preview_failed(&self) -> bool {
        self.presented_photo.is_none() && self.image_error.is_some()
    }

    pub(crate) fn step_photo(&mut self, forward: bool) {
        if self.can_step_photo() {
            self.collapse_selection();
            self.move_photo(forward);
        }
    }

    /// A held key steps only after draw. Release restarts the inspection dwell.
    pub(crate) fn update_skimming(
        &mut self,
        context: &eframe::egui::Context,
        keys_on: bool,
        tapped: Option<bool>,
        now: Instant,
    ) -> Option<bool> {
        let pace = self.skim_pace();
        if let Some(forward) = tapped {
            self.skimmer.press(forward, now);
        }
        let step = match self.skimmer.held_direction() {
            Some(forward) => {
                let action = if forward {
                    ShortcutAction::Next
                } else {
                    ShortcutAction::Previous
                };
                let held = keys_on
                    && !self.selected_preview_failed()
                    && settings_window::shortcut_held(context, &self.settings.shortcuts, action);
                if !held {
                    if self.skimmer.release(now, &pace) {
                        self.presented_since = now;
                    }
                    None
                } else if tapped.is_some() || !self.can_step_photo() {
                    None
                } else {
                    match self.skimmer.poll(now, self.shown_at, &pace) {
                        SkimPoll::Step(forward) => Some(forward),
                        SkimPoll::Wait(Some(due)) => {
                            context.request_repaint_after(due);
                            None
                        }
                        SkimPoll::Wait(None) => None,
                    }
                }
            }
            None => None,
        };
        self.skimming = self.skimmer.is_skimming(now, &pace);
        step
    }

    /// Requests the one current-photo inspection image when the dwell time, a zoom or an
    /// explicit request makes more detail useful (design Section 5.3). A new displayed photo
    /// releases the previous one's image. Returns when to check again for a pending dwell.
    pub(crate) fn update_inspection(
        &mut self,
        now: Instant,
        max_texture_side: usize,
    ) -> Option<Duration> {
        if self.pinned_zoom.is_some()
            || self
                .presented_photo
                .as_ref()
                .is_some_and(|shown| shown.viewport.is_some())
        {
            return None;
        }
        let key = self
            .presented_photo
            .as_ref()
            .filter(|_| self.selected_review.is_none())
            .map(|shown| preview_key(&shown.photo));
        if key != self.inspected_key {
            self.drop_inspection();
            self.inspected_key = key.clone();
            self.presented_since = now;
        }
        let key = key?;
        if self.skimming {
            // No detail decoding while skimming; the dwell counts again after release.
            return None;
        }
        let quiet = self.navigation_quiet();
        let shown = self.presented_photo.as_ref()?;
        let (viewport, pixels_per_point) = self.viewer_viewport?;
        let source = shown
            .source_size
            .map(|side| u32::try_from(side).unwrap_or(u32::MAX));
        // Zoom works in the turned frame; the decode size is in the file's own frame.
        let turns = self.display_turns();
        let view = View::new(viewport, turns.turned(source), pixels_per_point)?;
        let elapsed = now.saturating_duration_since(self.presented_since);
        let dwell = Duration::from_millis(self.settings.inspection_dwell_ms.into());
        // Continue with medium preview (design Section 5.5) keeps fit views on the medium
        // image; only a zoom or Full preview detail decodes the largest one.
        let medium_only = self.effective_viewer_edge() < self.viewer_fit_edge();
        let triggers = Triggers {
            dwelled: elapsed >= dwell && !medium_only,
            zoomed: !self.zoom.is_fit() && elapsed >= quiet,
            full_preview: self.inspection_full,
        };
        let limits = InspectionLimits {
            max_side: u32::try_from(max_texture_side).unwrap_or(u32::MAX),
            max_bytes: DEFAULT_INSPECTION_BYTES,
        };
        let displayed = self
            .inspection
            .as_ref()
            .filter(|image| image.key == key)
            .map_or_else(|| shown.texture.size(), |image| image.texture.size())
            .map(|side| u32::try_from(side).unwrap_or(u32::MAX));
        let target = inspection_size(
            self.settings.inspection_sizing,
            source,
            turns.turned(self.zoom.needed_pixels(&view)),
            triggers,
            limits,
        )
        .filter(|target| is_upgrade(*target, displayed));
        let Some(target) = target else {
            let waits = [
                (!triggers.dwelled && !medium_only).then(|| dwell - elapsed),
                (!self.zoom.is_fit() && !triggers.zoomed).then(|| quiet - elapsed),
            ];
            return waits.into_iter().flatten().min();
        };
        let failed = self
            .inspection_failed
            .as_ref()
            .is_some_and(|(failed, _)| *failed == key);
        let requested = self
            .inspection_pending
            .as_ref()
            .is_some_and(|(pending, size)| *pending == key && !is_upgrade(target, *size));
        if failed || requested {
            return None;
        }
        let photo = shown.photo.clone();
        let worker = self.photo_worker.as_mut()?;
        self.inspection_generation = worker.request_inspection(photo, target);
        self.inspection_pending = Some((key, target));
        None
    }

    pub(crate) fn clear_review_selection(&mut self) {
        if let Some(worker) = &mut self.photo_worker {
            worker.cancel_review();
        }
        self.selected_review = None;
        self.presented_review = None;
        self.review_choice = None;
        self.review_error = None;
    }
}
