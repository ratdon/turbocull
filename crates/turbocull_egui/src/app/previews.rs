//! Preview results, the sliding window and edits to the displayed photo.

use turbocull_egui::platform::worker_edits::DecisionEdit;
use turbocull_egui::scan_grid_trace::TraceTimer;

use crate::*;

struct ResultTrace {
    timer: Option<TraceTimer>,
    pass: u64,
    slot: usize,
    kind: PreviewKind,
}

impl Drop for ResultTrace {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            let Self {
                pass, slot, kind, ..
            } = self;
            timer.finish(
                "grid.result",
                format_args!("pass={pass} slot={slot} kind={kind:?}"),
            );
        }
    }
}

impl DesktopApp {
    pub(crate) fn check_previews(&mut self, context: &eframe::egui::Context) {
        self.prune_display_turn();
        // Analysis results are taken before decodes so a displayed photo's histogram is
        // attached in the same frame it arrives.
        self.check_analysis();
        if self
            .photo_worker
            .as_ref()
            .is_some_and(PreviewWorker::is_stopped)
        {
            self.photo_worker = None;
            self.presented_photo = None;
            self.pinned_previews.clear();
            self.presented_review = None;
            self.inspection = None;
            self.inspection_pending = None;
            self.review_error = Some("Review worker stopped; scan again to retry.".into());
            self.grid.clear();
            self.image_error = Some("Preview worker stopped; scan again to retry.".into());
            return;
        }
        let max_texture_side = context.input(|input| input.max_texture_side);
        let viewer_fit = self.effective_viewer_edge();
        if let Some(worker) = &mut self.photo_worker {
            worker.set_max_texture_side(max_texture_side);
            worker.set_viewer_edge(viewer_fit);
            worker.set_jpeg_read_budget(self.grid.spare_memory());
        }
        self.present_pinned_ram(context);
        if self.pinned_zoom.is_none()
            && let Some(photo) = self
                .photo_worker
                .as_ref()
                .and_then(PreviewWorker::nearby_in_flight)
        {
            self.nearby.mark_loading(&preview_key(&photo));
        }
        let mut continuation = "batch_limit";
        let mut allow_nearby = true;
        for slot in 1..=4 {
            let Some(result) = self
                .photo_worker
                .as_ref()
                .and_then(|worker| worker.try_recv_with_nearby(allow_nearby).ok())
            else {
                if allow_nearby {
                    return;
                }
                continuation = "nearby_limit";
                break;
            };
            if let Some((id, trace)) = result
                .tile_trace
                .and_then(|id| TraceTimer::start().map(|timer| (id, timer)))
            {
                let pass = context.cumulative_pass_nr();
                trace.finish(
                    "grid.receive",
                    format_args!("tile_id={id} pass={pass} slot={slot}"),
                );
            }
            let _result_trace = TraceTimer::start().map(|timer| ResultTrace {
                timer: Some(timer),
                pass: context.cumulative_pass_nr(),
                slot,
                kind: result.kind,
            });
            if result.kind == PreviewKind::PinnedNearby
                && (self.folder.is_none()
                    || !self
                        .pinned_previews
                        .accepts(&preview_key(&result.photo), result.generation))
            {
                continue;
            }
            if let Some((width, height)) = result.source {
                self.preview_sources
                    .record(result.source_use, width, height);
            }
            // A smaller embedded image that could not be used is recorded, so a camera that
            // never gets the cheap tier is visible instead of quietly slow (bugs.md finding 9).
            if let Some(skip) = result.skipped {
                self.record_problem(
                    ProblemKind::SmallerImageSkipped,
                    skip.message(),
                    Some(result.photo.relative_path.clone()),
                );
            }
            let matching = |selected: &ReviewablePhoto| {
                selected.metadata_hash == result.photo.metadata_hash
                    && selected.relative_path == result.photo.relative_path
                    && selected.file_version == result.photo.file_version
            };
            match result.kind {
                PreviewKind::Visible
                    if result.generation == self.visible_generation
                        && self.selected_photo.as_ref().is_some_and(matching) =>
                {
                    // The guard is the listing check, with no database call (plan B5f-1): the
                    // result is for the shown photo's exact key, path and version, and the
                    // reader proved that version and hash. The worker checks again at commit.
                    if self.folder.is_none() {
                        continue;
                    }
                    match result.image {
                        Ok(image) => {
                            let source_size = zoom_source_size(&image, result.largest);
                            if self.uses_full_preview(&result.photo) {
                                if self.medium_preview_size.is_none()
                                    && let Some((width, height)) = result.medium
                                {
                                    self.medium_preview_size = Some([width, height]);
                                }
                                self.present_pinned_image(
                                    context,
                                    result.photo,
                                    std::sync::Arc::new(image),
                                    source_size,
                                );
                                self.note_very_large(result.source, result.medium);
                                continue;
                            }
                            let color = eframe::egui::ColorImage::from_rgba_unmultiplied(
                                [image.width, image.height],
                                &image.pixels,
                            );
                            let texture = context.load_texture(
                                format!(
                                    "preview-{}-{}",
                                    result.photo.relative_path, result.generation
                                ),
                                color,
                                eframe::egui::TextureOptions::LINEAR,
                            );
                            // The medium preview is learned from the first photo whose viewer
                            // fit forced the largest embedded image (design Section 5.5).
                            if self.medium_preview_size.is_none()
                                && let Some((width, height)) = result.medium
                            {
                                self.medium_preview_size = Some([width, height]);
                            }
                            // The histogram is analysis-class work now, so the photo is
                            // presented without waiting for it, and only while the overlay is
                            // shown; its pixels are kept so switching it on needs no re-decode.
                            let pixels = std::sync::Arc::clone(&image.pixels);
                            self.request_histogram(
                                &result.photo,
                                AnalysisPriority::Displayed,
                                std::sync::Arc::clone(&pixels),
                            );
                            let histogram = self.histogram_for(&result.photo);
                            let cached = CachedPreview {
                                texture: texture.clone(),
                                source_size,
                                histogram: histogram.clone(),
                                caveats: image.caveats,
                            };
                            self.nearby.insert_ready(
                                &preview_key(&result.photo),
                                cached,
                                texture_bytes(&image),
                            );
                            self.note_caveats(&result.photo.relative_path, image.caveats);
                            self.note_very_large(result.source, result.medium);
                            self.presented_photo = Some(PresentedPhoto {
                                photo: result.photo,
                                texture: texture.into(),
                                viewport: None,
                                source_size,
                                histogram,
                                pixels: Some(pixels),
                                caveats: image.caveats,
                            });
                            self.image_error = None;
                        }
                        Err(error) => {
                            self.record_problem(
                                ProblemKind::DecodeRefused,
                                error.clone(),
                                Some(result.photo.relative_path.clone()),
                            );
                            self.image_error = Some(error);
                        }
                    }
                }
                PreviewKind::Review
                    if result.generation == self.review_generation
                        && self.selected_review.as_ref().is_some_and(|alternative| {
                            alternative.relative_path == result.photo.relative_path
                                && alternative.candidate_hash == result.photo.metadata_hash
                                && alternative.file_version.as_deref()
                                    == Some(result.photo.file_version.as_slice())
                        }) =>
                {
                    // The guard above is the check: the arriving image is the selected
                    // candidate's exact path, hash and file version. The candidate was read
                    // as pending when it was selected, a scan clears the selection, and the
                    // choice rechecks it at commit (plan B5f-3).
                    let alternative = self.selected_review.as_ref().unwrap().clone();
                    match (result.image, result.metadata) {
                        (Ok(image), Some(metadata)) => {
                            let color = eframe::egui::ColorImage::from_rgba_unmultiplied(
                                [image.width, image.height],
                                &image.pixels,
                            );
                            let texture = context.load_texture(
                                format!(
                                    "review-{}-{}",
                                    alternative.relative_path, result.generation
                                ),
                                color,
                                eframe::egui::TextureOptions::LINEAR,
                            );
                            self.presented_review = Some(PresentedReview {
                                alternative,
                                texture,
                                source_size: image.oriented_source_size(),
                                metadata,
                            });
                            self.review_error = None;
                        }
                        (Err(error), _) => {
                            self.review_error = Some(format!("Cannot inspect candidate: {error}"));
                        }
                        (Ok(_), None) => {
                            self.review_error = Some("Candidate evidence is unavailable.".into());
                        }
                    }
                }
                PreviewKind::Thumbnail | PreviewKind::Warming => self.accept_thumbnail(result),
                PreviewKind::DerivedThumbnail => {
                    if let Ok(image) = result.image {
                        self.accept_derived_thumbnail(&result.photo, image, result.tile_trace);
                    }
                }
                PreviewKind::Nearby => {
                    self.accept_nearby(context, result);
                    // Leave the remaining slots for foreground results and grid tiles.
                    allow_nearby = self.pinned_zoom.is_some();
                }
                PreviewKind::PinnedNearby => {
                    self.accept_pinned_nearby(context, result);
                    self.refresh_nearby();
                    // Give input a turn between full-size results.
                    continuation = "pinned_prefetch";
                    break;
                }
                PreviewKind::Inspection
                    if result.generation == self.inspection_generation
                        && self
                            .inspection_pending
                            .as_ref()
                            .is_some_and(|(key, _)| *key == preview_key(&result.photo))
                        && self
                            .presented_photo
                            .as_ref()
                            .is_some_and(|shown| matching(&shown.photo)) =>
                {
                    let (key, _) = self.inspection_pending.take().unwrap();
                    let current = self.folder.is_some();
                    match result.image {
                        Ok(image)
                            if image.width.max(image.height)
                                > context.input(|input| input.max_texture_side) =>
                        {
                            self.inspection_failed =
                                Some((key, "larger than this display accepts".into()));
                        }
                        Ok(image) if current => {
                            let texture = context.load_texture(
                                format!("inspection-{}", result.photo.relative_path),
                                eframe::egui::ColorImage::from_rgba_unmultiplied(
                                    [image.width, image.height],
                                    &image.pixels,
                                ),
                                eframe::egui::TextureOptions::LINEAR,
                            );
                            self.inspection = Some(InspectionImage { key, texture });
                        }
                        Ok(_) => {
                            self.inspection_failed =
                                Some((key, "photo evidence changed; scan again".into()));
                        }
                        Err(error) => self.inspection_failed = Some((key, error)),
                    }
                }
                _ => {}
            }
        }
        // A capped or skipped queue may still have results whose worker wakes coalesced.
        let repaint_trace = TraceTimer::start();
        context.request_repaint_of(eframe::egui::ViewportId::ROOT);
        if let Some(timer) = repaint_trace {
            let pass = context.cumulative_pass_nr();
            timer.finish(
                "grid.repaint",
                format_args!("pass={pass} reason={continuation}"),
            );
        }
    }

    pub(crate) fn accept_nearby(
        &mut self,
        context: &eframe::egui::Context,
        result: turbocull_egui::preview_worker::PreviewResult,
    ) {
        let key = preview_key(&result.photo);
        if !matches!(
            self.nearby.state(&key),
            Some(SlotState::Queued | SlotState::Loading)
        ) {
            return;
        }
        let image = match result.image {
            Ok(image) => image,
            Err(error) => {
                self.nearby.insert_failed(&key, error);
                return;
            }
        };
        self.note_very_large(result.source, result.medium);
        let texture_trace = TraceTimer::start();
        let texture = context.load_texture(
            format!("nearby-{}", result.photo.relative_path),
            eframe::egui::ColorImage::from_rgba_unmultiplied(
                [image.width, image.height],
                image.pixels.as_slice(),
            ),
            eframe::egui::TextureOptions::LINEAR,
        );
        if let Some(timer) = texture_trace {
            let pass = context.cumulative_pass_nr();
            let [width, height] = texture.size();
            timer.finish(
                "grid.nearby_texture",
                format_args!("pass={pass} width={width} height={height}"),
            );
        }
        // A neighbour's histogram is analysis-class work; it may already be finished, and if
        // it arrives later it is attached to this photo, never to the displayed one.
        let pixels = std::sync::Arc::clone(&image.pixels);
        self.request_histogram(
            &result.photo,
            AnalysisPriority::Neighbour,
            std::sync::Arc::clone(&pixels),
        );
        let histogram = self.histogram_for(&result.photo);
        let cached = CachedPreview {
            texture,
            source_size: zoom_source_size(&image, result.largest),
            histogram,
            caveats: image.caveats,
        };
        if !self
            .nearby
            .insert_ready(&key, cached.clone(), texture_bytes(&image))
        {
            return;
        }
        // The viewer moved onto this neighbour before its visible request finished.
        let waiting = self.pinned_zoom.is_none()
            && self.presented_photo.is_none()
            && self.selected_review.is_none()
            && self
                .selected_photo
                .as_ref()
                .is_some_and(|selected| preview_key(selected) == key);
        if waiting && self.folder.is_some() {
            let photo = self.selected_photo.clone().unwrap();
            let histogram = self.presented_histogram(&photo, cached.histogram.clone());
            self.note_caveats(&photo.relative_path, cached.caveats);
            self.presented_photo = Some(PresentedPhoto {
                photo,
                texture: cached.texture.into(),
                viewport: None,
                source_size: cached.source_size,
                histogram,
                pixels: Some(pixels),
                caveats: cached.caveats,
            });
            self.image_error = None;
            if let Some(worker) = &mut self.photo_worker {
                self.visible_generation = worker.cancel_visible();
            }
        }
    }

    /// One Problems entry per shown photo and caveat (owner decision 2026-11-24 (b) (3)):
    /// showing the photo again does not count again.
    pub(crate) fn note_caveats(
        &mut self,
        relative_path: &str,
        caveats: turbocull_egui::preview_decode::ImageCaveats,
    ) {
        use turbocull_egui::constants::{COLOUR_UNVERIFIED_WARNING, ORIENTATION_IGNORED_WARNING};
        for (on, kind, text) in [
            (
                caveats.colour_unverified,
                ProblemKind::ColourUnverified,
                COLOUR_UNVERIFIED_WARNING,
            ),
            (
                caveats.orientation_ignored,
                ProblemKind::OrientationIgnored,
                ORIENTATION_IGNORED_WARNING,
            ),
        ] {
            if on && !self.problems.contains(kind, Some(relative_path)) {
                self.record_problem(kind, text, Some(relative_path.to_owned()));
            }
        }
    }

    pub(crate) fn edit_presented(&mut self, decision: PhotoDecision) -> bool {
        if self.selected_review.is_some() {
            return false;
        }
        let Some(photo) = self
            .presented_photo
            .as_ref()
            .map(|shown| shown.photo.clone())
        else {
            return false;
        };
        if self.selected_photo.as_ref().is_none_or(|selected| {
            selected.metadata_hash != photo.metadata_hash
                || selected.relative_path != photo.relative_path
                || selected.file_version != photo.file_version
        }) {
            return false;
        }
        if self.commit_pending() {
            self.image_error = Some(super::decision_commit::COMMIT_STILL_PENDING.into());
            return false;
        }
        if self.job_busy.contains(&record_key(&photo)) {
            self.image_error = Some(BUSY_MESSAGE.into());
            return false;
        }
        if self.folder.is_none() {
            return false;
        }
        let edit = DecisionEdit::One {
            photo: Box::new(photo.clone()),
            decision,
        };
        let Some(result) = self.commit_edit(edit, super::decision_commit::CommitKind::One) else {
            self.image_error = Some(super::decision_commit::COMMIT_PENDING.into());
            return false;
        };
        match result {
            Ok(_) => {
                if let Some(current) = &mut self.selected_photo {
                    match decision {
                        PhotoDecision::Rating(value) => current.rating = value,
                        PhotoDecision::Tagged(value) => current.tagged = value,
                    }
                }
                if let Some(shown) = &mut self.presented_photo {
                    match decision {
                        PhotoDecision::Rating(value) => shown.photo.rating = value,
                        PhotoDecision::Tagged(value) => shown.photo.tagged = value,
                    }
                }
                if let Some(listed) = self
                    .photo_page
                    .iter_mut()
                    .find(|item| item.relative_path == photo.relative_path)
                {
                    match decision {
                        PhotoDecision::Rating(value) => listed.rating = value,
                        PhotoDecision::Tagged(value) => listed.tagged = value,
                    }
                }
                if let Some(current) = &self.selected_photo {
                    self.grid.update(current);
                    // A listed key that no longer matches an active filter must leave the
                    // listing: grid rows and page moves resolve records from it by key.
                    if matches!(
                        decision,
                        PhotoDecision::Rating(_) | PhotoDecision::Tagged(_)
                    ) && self.photo_view.filter.is_active()
                    {
                        self.grid.invalidate();
                    }
                }
                if self
                    .selected_photo
                    .as_ref()
                    .is_some_and(|photo| photo.stack_id.is_some())
                {
                    self.refresh_group_summaries();
                }
                self.folder_error = None;
                true
            }
            Err(error) if error.database_unreachable() => {
                // The photo itself is fine: keep it shown with its saved decision.
                self.image_error =
                    Some(format!("Decision not saved: {}", Self::folder_error(error)));
                false
            }
            Err(error) => {
                self.presented_photo = None;
                self.pinned_previews.discard_active();
                self.image_error = Some(format!(
                    "Decision not saved: {}. Scan again to revalidate this photo.",
                    Self::folder_error(error)
                ));
                false
            }
        }
    }
}

/// Zoom geometry follows the largest embedded image, also when a smaller one is shown, so a
/// zoom can reach the largest image's detail (design Section 5.3).
pub(super) fn zoom_source_size(
    image: &turbocull_egui::preview_decode::DecodedPreview,
    largest: Option<(u32, u32)>,
) -> [usize; 2] {
    largest.map_or_else(
        || image.oriented_source_size(),
        |(width, height)| [width as usize, height as usize],
    )
}
