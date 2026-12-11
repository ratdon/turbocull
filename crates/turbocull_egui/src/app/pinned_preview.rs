//! Full-detail viewer textures, kept separate from the normal preview window.

use std::collections::{HashSet, VecDeque};
use std::hash::RandomState;
use turbocull_core::discovery::PhotoFormat;

use super::pinned_upload::{
    UploadError, ViewerTexture, pinned_color_image, validate_pinned_pixels,
};
use crate::*;

mod trace;
use trace::trace_cache;
mod budget;

const FULL_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;

enum PinnedEntry {
    Gpu(CachedPreview<ViewerTexture>),
    Ram {
        image: std::sync::Arc<turbocull_egui::preview_decode::DecodedPreview>,
        source_size: [usize; 2],
    },
}

type PinnedSlot = (PreviewKey, PinnedEntry, u64);

pub(crate) struct PinnedPreviews {
    requested_slots: u8,
    slot_limit: u8,
    budget: u64,
    cpu: budget::CpuCapacity,
    slot_bytes: Option<u64>,
    retry_admission: bool,
    entries: VecDeque<PinnedSlot>,
    active: Option<PinnedSlot>,
    current: Option<PreviewKey>,
    neighbours: Vec<PreviewKey>,
    attempted: HashSet<PreviewKey>,
    pending: Vec<(PreviewKey, u64, u64)>,
    ram_waiting: Option<PreviewKey>,
    pub(crate) trace: Option<RandomState>,
}

impl PinnedPreviews {
    pub(crate) fn new(slot_limit: u8) -> Self {
        Self {
            requested_slots: slot_limit,
            slot_limit,
            budget: 0,
            cpu: budget::CpuCapacity::default(),
            slot_bytes: None,
            retry_admission: false,
            entries: VecDeque::new(),
            active: None,
            current: None,
            neighbours: Vec::new(),
            attempted: HashSet::new(),
            pending: Vec::new(),
            ram_waiting: None,
            trace: None,
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self {
            trace: self.trace.take(),
            cpu: std::mem::take(&mut self.cpu),
            ..Self::new(self.requested_slots)
        };
    }

    pub(crate) fn set_slot_limit(&mut self, slot_limit: u8, spare: Option<u64>) {
        self.requested_slots = slot_limit;
        self.slot_limit = slot_limit;
        self.attempted.clear();
        self.trim(spare);
    }

    pub(crate) fn effective_slots(&self) -> u8 {
        self.slot_limit
    }

    pub(crate) fn poll_budget(&mut self, spare: Option<u64>) -> bool {
        let previous_workers = self.cpu.workers;
        let probed = self.cpu.poll(Instant::now());
        let previous_slots = self.slot_limit;
        let budget = cache_budget(spare);
        self.slot_limit = budget::effective_slots(self.requested_slots, budget, self.slot_bytes);
        let previous_budget = std::mem::replace(&mut self.budget, budget);
        if self.slot_limit > previous_slots || self.cpu.workers > previous_workers {
            self.attempted.clear();
        }
        self.trim(spare);
        self.slot_limit != previous_slots
            || self.cpu.workers != previous_workers
            || (budget != previous_budget && !self.pending.is_empty())
            || (probed && self.retry_admission)
    }

    #[cfg(test)]
    pub(crate) fn ready(&mut self, key: &PreviewKey) -> Option<CachedPreview<ViewerTexture>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.0 == *key && matches!(entry.1, PinnedEntry::Gpu(_)))?;
        let entry = self.entries.remove(index)?;
        let PinnedEntry::Gpu(preview) = &entry.1 else {
            return None;
        };
        let preview = preview.clone();
        self.entries.push_back(entry);
        Some(preview)
    }

    #[cfg(test)]
    pub(crate) fn ready_ram(
        &mut self,
        key: &PreviewKey,
    ) -> Option<(
        std::sync::Arc<turbocull_egui::preview_decode::DecodedPreview>,
        [usize; 2],
    )> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.0 == *key && matches!(entry.1, PinnedEntry::Ram { .. }))?;
        let entry = self.entries.remove(index)?;
        let PinnedEntry::Ram { image, source_size } = &entry.1 else {
            return None;
        };
        let result = (image.clone(), *source_size);
        self.entries.push_back(entry);
        Some(result)
    }

    pub(crate) fn select(
        &mut self,
        key: &PreviewKey,
        spare: Option<u64>,
    ) -> Option<CachedPreview<ViewerTexture>> {
        if self.active.as_ref().is_none_or(|entry| entry.0 != *key) {
            let next = self
                .entries
                .iter()
                .position(|entry| entry.0 == *key)
                .and_then(|index| self.entries.remove(index));
            // The viewer already owns the active backing. Budget it as cache only on departure.
            if let Some(previous) = std::mem::replace(&mut self.active, next) {
                if previous.2 <= cache_budget(spare) {
                    self.entries.retain(|entry| entry.0 != previous.0);
                    self.entries.push_back(previous);
                } else {
                    self.trace_eviction(Some(previous), "departure-budget");
                }
            }
        }
        self.ram_waiting =
            matches!(self.active, Some((_, PinnedEntry::Ram { .. }, _))).then(|| key.clone());
        self.trim(spare);
        if self.trace.is_some() {
            let (state, generation) = self.selection_state(key);
            self.trace_occupancy(
                key,
                "select",
                cache_budget(spare),
                format_args!("state={state} generation={generation:?}"),
            );
        }
        match &self.active {
            Some((_, PinnedEntry::Gpu(preview), _)) => Some(preview.clone()),
            _ => None,
        }
    }

    pub(crate) fn cancel_ram(&mut self) {
        if self.ram_waiting.take().is_some() {
            self.active = None;
        }
    }

    pub(crate) fn ram_waiting(&self) -> bool {
        self.ram_waiting.is_some()
    }

    pub(crate) fn discard_active(&mut self) {
        self.active = None;
        self.ram_waiting = None;
    }

    fn gpu_has_room(&self, bytes: u64, spare: Option<u64>) -> bool {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.1, PinnedEntry::Gpu(_)))
            .fold(0_u64, |total, entry| total.saturating_add(entry.2))
            .saturating_add(bytes)
            <= cache_budget(spare)
    }

    #[cfg(test)]
    pub(crate) fn insert(
        &mut self,
        key: PreviewKey,
        preview: CachedPreview<ViewerTexture>,
        bytes: u64,
        spare: Option<u64>,
    ) {
        let budget = cache_budget(spare);
        self.entries.retain(|entry| entry.0 != key);
        if bytes <= budget {
            self.entries
                .push_back((key, PinnedEntry::Gpu(preview), bytes));
        }
        self.trim(spare);
    }

    fn insert_ram(
        &mut self,
        key: PreviewKey,
        image: std::sync::Arc<turbocull_egui::preview_decode::DecodedPreview>,
        source_size: [usize; 2],
        bytes: u64,
        spare: Option<u64>,
    ) {
        self.entries.retain(|entry| entry.0 != key);
        if bytes <= cache_budget(spare) {
            self.entries
                .push_back((key, PinnedEntry::Ram { image, source_size }, bytes));
        }
        self.trim(spare);
    }

    fn make_prefetch_room(&mut self, key: &PreviewKey, bytes: u64, budget: u64, gpu: bool) -> bool {
        let rank = |key: &PreviewKey| {
            self.neighbours
                .iter()
                .position(|neighbour| neighbour == key)
                .unwrap_or(self.neighbours.len())
        };
        let priority = rank(key);
        if priority == self.neighbours.len() || bytes > budget {
            return false;
        }
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, (key, _, _))| {
                let other = rank(key);
                (other > priority).then_some((index, other))
            })
            .collect();
        candidates.sort_by_key(|&(_, rank)| std::cmp::Reverse(rank));
        let mut total = self
            .entries
            .iter()
            .filter(|(_, entry, _)| matches!(entry, PinnedEntry::Gpu(_)) == gpu)
            .fold(bytes, |total, (_, _, size)| total.saturating_add(*size));
        let limit = usize::from(self.slot_limit) - usize::from(self.active.is_some());
        let mut count = self.entries.len() + 1;
        let slot_pressure = count > limit;
        let byte_pressure = total > budget;
        let mut evict = Vec::new();
        for (index, _) in candidates {
            if count <= limit && total <= budget {
                break;
            }
            let (_, entry, size) = &self.entries[index];
            if matches!(entry, PinnedEntry::Gpu(_)) == gpu {
                total -= size;
            } else if count <= limit {
                continue;
            }
            count -= 1;
            evict.push(index);
        }
        let admitted = count <= limit && total <= budget;
        if slot_pressure || byte_pressure {
            let tier = if gpu { "gpu" } else { "ram" };
            self.trace_occupancy(
                key,
                "admission",
                budget,
                format_args!(
                    "tier={tier} incoming_bytes={bytes} slot_pressure={slot_pressure} byte_pressure={byte_pressure} admitted={admitted}"
                ),
            );
        }
        if !admitted {
            return false;
        }
        evict.sort_unstable();
        for index in evict.into_iter().rev() {
            let removed = self.entries.remove(index);
            self.trace_eviction(removed, "prefetch-admission");
        }
        true
    }

    pub(crate) fn trim(&mut self, spare: Option<u64>) {
        let budget = cache_budget(spare);
        let limit = usize::from(self.slot_limit) - usize::from(self.active.is_some());
        while self.entries.len() > limit {
            let removed = self.entries.pop_front();
            self.trace_eviction(removed, "slot-limit");
        }
        for gpu in [true, false] {
            while self
                .entries
                .iter()
                .filter(|entry| matches!(entry.1, PinnedEntry::Gpu(_)) == gpu)
                .fold(0_u64, |total, entry| total.saturating_add(entry.2))
                > budget
            {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| matches!(entry.1, PinnedEntry::Gpu(_)) == gpu)
                {
                    let removed = self.entries.remove(index);
                    self.trace_eviction(removed, "cache-budget");
                }
            }
        }
    }

    pub(crate) fn accepts(&self, key: &PreviewKey, generation: u64) -> bool {
        self.pending
            .iter()
            .any(|(pending, expected, _)| pending == key && *expected == generation)
    }

    pub(crate) fn finish(&mut self, key: PreviewKey) {
        self.pending.retain(|(pending, _, _)| *pending != key);
        self.attempted.insert(key);
    }

    pub(super) fn cancel_pending_for(
        &mut self,
        key: &PreviewKey,
        worker: &turbocull_egui::preview_worker::PreviewWorker,
    ) {
        if let Some(index) = self
            .pending
            .iter()
            .position(|(pending, _, _)| pending == key)
        {
            let (_, generation, _) = self.pending.swap_remove(index);
            worker.cancel_pinned_nearby(generation);
        }
    }

    pub(super) fn cancel_pending(
        &mut self,
        worker: &turbocull_egui::preview_worker::PreviewWorker,
    ) {
        for (_, generation, _) in self.pending.drain(..) {
            worker.cancel_pinned_nearby(generation);
        }
    }
}

fn cache_budget(spare: Option<u64>) -> u64 {
    spare.map_or(0, |spare| spare / 4)
}

fn is_raw(photo: &ReviewablePhoto) -> bool {
    matches!(
        PhotoFormat::of(&photo.relative_path),
        Some((PhotoFormat::Raw, _))
    )
}

fn is_rendered(path: &str) -> bool {
    PhotoFormat::of(path).is_some_and(|(format, _)| format.is_rendered())
}

impl DesktopApp {
    pub(crate) fn uses_full_preview(&self, photo: &ReviewablePhoto) -> bool {
        self.pinned_zoom.is_some() || is_rendered(&photo.relative_path)
    }

    pub(crate) fn accept_pinned_nearby(
        &mut self,
        _context: &eframe::egui::Context,
        result: turbocull_egui::preview_worker::PreviewResult,
    ) {
        let key = preview_key(&result.photo);
        self.pinned_previews.finish(key.clone());
        let Ok(image) = result.image else {
            return;
        };
        let bytes = texture_bytes(&image);
        if bytes > cache_budget(self.grid.spare_memory()) {
            return;
        }
        if let Err(error) = validate_pinned_pixels(&image) {
            self.record_problem(
                ProblemKind::DecodeRefused,
                error,
                Some(result.photo.relative_path.clone()),
            );
            return;
        }
        let source_size = super::previews::zoom_source_size(&image, result.largest);
        let spare = self.grid.spare_memory();
        if self
            .pinned_previews
            .make_prefetch_room(&key, bytes, cache_budget(spare), false)
        {
            self.pinned_previews.insert_ram(
                key,
                std::sync::Arc::new(image),
                source_size,
                bytes,
                spare,
            );
        }
    }

    pub(crate) fn present_pinned_ram(&mut self, context: &eframe::egui::Context) {
        if self.folder.is_none()
            || self.selected_review.is_some()
            || self.presented_photo.is_some()
            || self.image_error.is_some()
        {
            return;
        }
        let Some(photo) = self.selected_photo.clone() else {
            return;
        };
        let key = preview_key(&photo);
        if !self.uses_full_preview(&photo)
            || self.pinned_previews.ram_waiting.as_ref() != Some(&key)
        {
            return;
        }
        self.pinned_previews.ram_waiting = None;
        let Some((_, PinnedEntry::Ram { image, source_size }, _)) =
            self.pinned_previews.active.take()
        else {
            self.request_visible_preview(photo);
            return;
        };
        if let Some(trace) = &self.pinned_previews.trace {
            trace_cache(trace, &key, "ram-present", format_args!(""));
        }
        self.present_pinned_image(context, photo, image, source_size);
    }

    pub(super) fn present_pinned_image(
        &mut self,
        context: &eframe::egui::Context,
        photo: ReviewablePhoto,
        image: std::sync::Arc<turbocull_egui::preview_decode::DecodedPreview>,
        source_size: [usize; 2],
    ) {
        if let Err(error) = self.set_pinned_image(context, &photo, image, source_size) {
            self.record_problem(
                ProblemKind::DecodeRefused,
                error.clone(),
                Some(photo.relative_path.clone()),
            );
            self.image_error = Some(error);
        }
    }

    fn set_pinned_image(
        &mut self,
        context: &eframe::egui::Context,
        photo: &ReviewablePhoto,
        image: std::sync::Arc<turbocull_egui::preview_decode::DecodedPreview>,
        source_size: [usize; 2],
    ) -> Result<(), String> {
        validate_pinned_pixels(&image)?;
        let limit = context.input(|input| input.max_texture_side);
        if limit == 0 {
            return Err("Cannot create a pinned viewport with a zero texture limit.".into());
        }
        let spare = self.grid.spare_memory();
        let bytes = texture_bytes(&image);
        let full_budget = spare.map_or(FULL_UPLOAD_BYTES, |spare| {
            cache_budget(Some(spare)).clamp(4 << 20, FULL_UPLOAD_BYTES)
        });
        let size = [image.width, image.height];
        let (mut texture, mut recovery) = (None, None);
        if !is_raw(photo)
            && !is_rendered(&photo.relative_path)
            && image.width.max(image.height) <= limit
            && bytes <= full_budget
        {
            let color = pinned_color_image(&image, limit)?;
            match self.pinned_upload.upload(context, "pinned-full", color) {
                Ok(full) => texture = Some(full),
                Err(UploadError::OutOfMemory(error)) => recovery = Some(error),
                Err(UploadError::Other(error)) => return Err(error),
            }
        }
        let (texture, viewport, source_size) = match texture {
            Some(texture) => (texture, None, source_size),
            None => {
                let cap = recovery
                    .as_ref()
                    .map(|_| (image.width.max(image.height) / 2).max(1));
                let region = super::pinned_viewport::Region::overview(size, limit, cap);
                let (texture, region, failure) =
                    region.upload(&self.pinned_upload, context, &image.pixels, image.width)?;
                if let Some(error) = recovery.or(failure) {
                    self.record_problem(
                        ProblemKind::PinnedGpuMemory,
                        format!("Pinned GPU upload ran out of memory; using a smaller viewport texture: {error}"),
                        Some(photo.relative_path.clone()),
                    );
                }
                (texture, Some(region), size)
            }
        };
        let pixels = std::sync::Arc::clone(&image.pixels);
        self.request_histogram(photo, AnalysisPriority::Displayed, pixels.clone());
        let histogram = self.presented_histogram(photo, self.histogram_for(photo));
        self.note_caveats(&photo.relative_path, image.caveats);
        let key = preview_key(photo);
        let entry = if viewport.is_some() || !self.pinned_previews.gpu_has_room(bytes, spare) {
            PinnedEntry::Ram {
                image: image.clone(),
                source_size,
            }
        } else {
            PinnedEntry::Gpu(CachedPreview {
                texture: texture.clone(),
                source_size,
                histogram: histogram.clone(),
                caveats: image.caveats,
            })
        };
        self.pinned_previews.entries.retain(|entry| entry.0 != key);
        self.pinned_previews.active = Some((key, entry, bytes));
        self.pinned_previews.slot_bytes = Some(bytes);
        self.pinned_previews.poll_budget(spare);
        self.presented_photo = Some(PresentedPhoto {
            photo: photo.clone(),
            texture,
            viewport,
            source_size,
            histogram,
            pixels: Some(pixels),
            caveats: image.caveats,
        });
        self.image_error = None;
        self.refresh_nearby();
        Ok(())
    }

    pub(crate) fn refresh_pinned_nearby(
        &mut self,
        selected: &ReviewablePhoto,
        neighbours: &[ReviewablePhoto],
    ) {
        let current = preview_key(selected);
        if self.pinned_previews.current.as_ref() != Some(&current) {
            self.pinned_previews.current = Some(current);
            self.pinned_previews.attempted.clear();
        }
        let budget = cache_budget(self.grid.spare_memory());
        let full_neighbours: Vec<_> = neighbours
            .iter()
            .filter(|photo| {
                is_rendered(&photo.relative_path) || (self.pinned_zoom.is_some() && is_raw(photo))
            })
            .take(usize::from(self.pinned_previews.slot_limit) - 1)
            .collect();
        self.pinned_previews.neighbours =
            full_neighbours.iter().copied().map(preview_key).collect();
        let cache = &mut self.pinned_previews;
        cache.cpu.poll(Instant::now());
        let worker = &mut self.photo_worker;
        let cached = cache
            .entries
            .iter()
            .map(|(_, _, bytes)| *bytes)
            .sum::<u64>();
        let mut remaining = budget.saturating_sub(cached);
        let pool = worker
            .as_ref()
            .map_or(cache.cpu.workers, PreviewWorker::pinned_worker_count);
        let workers = budget::worker_limit(
            pool,
            cache.cpu.workers,
            cache.slot_limit,
            budget,
            cache.slot_bytes,
        );
        let mut kept = 0;
        // Keep the most useful reservations when the budget or direction changes.
        cache.pending.sort_by_key(|(key, _, _)| {
            cache
                .neighbours
                .iter()
                .position(|k| k == key)
                .unwrap_or(usize::MAX)
        });
        cache.pending.retain(|(key, generation, bytes)| {
            let keep = kept < workers && *bytes <= remaining && cache.neighbours.contains(key);
            if keep {
                remaining -= bytes;
                kept += 1;
            }
            if !keep && let Some(worker) = worker {
                worker.cancel_pinned_nearby(*generation);
            }
            keep
        });
        let Some(worker) = worker else { return };
        cache.retry_admission = false;
        let missing: Vec<_> = full_neighbours
            .into_iter()
            .zip(&cache.neighbours)
            .filter(|&(_, key)| {
                !cache.attempted.contains(key)
                    && !cache.entries.iter().any(|entry| entry.0 == *key)
                    && !cache.pending.iter().any(|(pending, _, _)| pending == key)
            })
            .map(|(photo, key)| (photo, key.clone()))
            .collect();
        let estimated_bytes = budget::estimated_bytes(cache.slot_bytes);
        if kept < workers
            && remaining < estimated_bytes
            && let Some((_, key)) = missing.first()
        {
            let reserved = cache
                .pending
                .iter()
                .map(|(_, _, bytes)| *bytes)
                .sum::<u64>();
            let available = budget.saturating_sub(reserved);
            if cache.make_prefetch_room(key, estimated_bytes, available, false) {
                remaining =
                    available.saturating_sub(cache.entries.iter().map(|entry| entry.2).sum());
            }
        }
        let share_workers = budget::worker_limit(
            workers.saturating_sub(kept),
            cache.cpu.workers,
            cache.slot_limit,
            remaining,
            cache.slot_bytes,
        )
        .min(missing.len());
        if share_workers == 0 {
            cache.trace_prefetch(worker, workers, 0, budget);
            return;
        }
        let share = remaining / share_workers as u64;
        for (photo, key) in missing.into_iter().take(share_workers) {
            let Some(generation) = worker.request_pinned_nearby(photo.clone(), share) else {
                cache.retry_admission = true;
                break;
            };
            cache.pending.push((key, generation, share));
        }
        cache.trace_prefetch(worker, workers, share, budget);
    }

    pub(crate) fn toggle_pinned_preview(&mut self) {
        if self.pinned_zoom.take().is_none() {
            self.pinned_preview_prompt = true;
            return;
        }

        let cache = &mut self.pinned_previews;
        let rendered_key = |key: &PreviewKey| is_rendered(&key.0.relative_path);
        cache.entries.retain(|(key, _, _)| rendered_key(key));
        cache.attempted.retain(rendered_key);
        if cache
            .active
            .as_ref()
            .is_some_and(|(key, _, _)| !rendered_key(key))
        {
            cache.discard_active();
        }
        if let Some(photo) = self.selected_photo.clone()
            && !is_rendered(&photo.relative_path)
        {
            if self.presented_photo.is_none() {
                self.request_visible_preview(photo);
            } else if let Some(worker) = &mut self.photo_worker {
                self.visible_generation = worker.cancel_visible();
            }
        }
        self.refresh_nearby();
    }

    pub(crate) fn pinned_preview_window(&mut self, context: &eframe::egui::Context) {
        if !self.pinned_preview_prompt {
            return;
        }
        let mut enable = false;
        let mut cancel = false;
        let shown = crate::native_window::Dialog::new("Pin Zoom and Pan", [500.0, 230.0])
            .prompt()
            .closable()
            .show(context, |ui| {
                ui.label("Pinned zoom uses full-resolution previews only. Photos may take longer to load.");
                ui.label(format!(
                    "Full preview slots: {} effective / {} requested, including this photo.",
                    self.pinned_previews.effective_slots(),
                    self.settings.viewer.pinned_cache_slots
                ));
                ui.horizontal(|ui| {
                    enable = ui.button("Enable Pin").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        if enable || cancel || shown.close {
            self.pinned_preview_prompt = false;
        }
        if enable {
            self.pinned_zoom = Some(self.zoom);
            self.zoom_follow = None;
            self.drop_inspection();
            self.inspected_key = None;
            if let Some(photo) = self.selected_photo.clone()
                && !is_rendered(&photo.relative_path)
            {
                self.presented_photo = None;
                self.request_visible_preview(photo);
            }
            self.refresh_nearby();
        }
    }
}

#[cfg(test)]
mod tests;
