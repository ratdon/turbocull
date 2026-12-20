//! Displayed photo, neighbour previews, review pages and view changes.

use crate::*;

impl DesktopApp {
    pub(crate) fn select_photo(&mut self, photo: ReviewablePhoto) {
        self.clear_review_selection();
        if self.selected_photo.as_ref().is_some_and(|previous| {
            previous.metadata_hash == photo.metadata_hash
                && previous.relative_path == photo.relative_path
                && previous.file_version == photo.file_version
        }) && self.presented_photo.is_some()
        {
            return;
        }
        self.presented_photo = None;
        self.image_error = None;
        self.shown_at = None;
        self.prepare_photo_zoom();
        self.selected_photo = Some(photo.clone());
        let selected_at = Instant::now();
        self.pace.record(selected_at);
        self.grid.follow(&photo);
        let key = preview_key(&photo);
        if let Some(id) = self.pinned_previews.trace_key(&key) {
            self.pinned_upload.trace_selection(selected_at, id);
        }
        let full = self.uses_full_preview(&photo);
        let full_cached = self.pinned_previews.select(&key, self.grid.spare_memory());
        let cached = if full {
            full_cached
        } else {
            self.nearby.ready(&key).map(|cached| CachedPreview {
                texture: cached.texture.clone().into(),
                source_size: cached.source_size,
                histogram: cached.histogram.clone(),
                caveats: cached.caveats,
            })
        };
        // The cache key is the record and its file version, so a hit is this listed photo; no
        // database call (plan B5f-1).
        if let Some(cached) = cached
            && self.folder.is_some()
        {
            let histogram = self.presented_histogram(&photo, cached.histogram.clone());
            self.note_caveats(&photo.relative_path, cached.caveats);
            self.presented_photo = Some(PresentedPhoto {
                photo,
                texture: cached.texture,
                viewport: None,
                source_size: cached.source_size,
                histogram,
                // A cached preview keeps no pixels; the histogram history still serves this
                // photo, and a missing one is asked for again once the lane has room.
                pixels: None,
                caveats: cached.caveats,
            });
            if let Some(worker) = &mut self.photo_worker {
                self.visible_generation = worker.cancel_visible();
            }
        } else if full && self.folder.is_some() && self.pinned_previews.ram_waiting() {
            if let Some(worker) = &mut self.photo_worker {
                self.visible_generation = worker.cancel_visible();
            }
        } else {
            self.request_visible_preview(photo);
        }
        if self.pinned_zoom.is_none() && self.pinned_upload.trace_enabled {
            let slot = match self.nearby.state(&key) {
                Some(SlotState::Ready(_)) => "ready",
                Some(SlotState::Queued) => "queued",
                Some(SlotState::Loading) => "loading",
                Some(SlotState::Failed(_)) => "failed",
                Some(SlotState::OverBudget) => "over-budget",
                None => "absent",
            };
            self.pinned_upload.trace_timing(
                selected_at,
                "browse-select",
                format_args!("slot={slot} generation={}", self.visible_generation),
            );
        }
        self.refresh_nearby();
    }

    pub(crate) fn request_visible_preview(&mut self, photo: ReviewablePhoto) {
        if self.presented_photo.is_none() {
            self.shown_at = None;
        }
        self.pinned_previews.cancel_ram();
        let full = self.uses_full_preview(&photo);
        if let Some(worker) = &mut self.photo_worker {
            worker.set_jpeg_read_budget(self.grid.spare_memory());
            self.image_error = None;
            self.visible_generation = if full {
                self.pinned_previews
                    .cancel_pending_for(&preview_key(&photo), worker);
                worker.request_visible_pinned(photo)
            } else {
                worker.request_visible(photo)
            };
        } else {
            self.image_error = Some("Preview worker unavailable; ratings are disabled.".into());
        }
    }

    /// Moves the sliding window (design Section 5.1) to the displayed photo within the
    /// loaded page plus up to one extent of each adjacent page, and queues missing slots.
    pub(crate) fn refresh_nearby(&mut self) {
        let Some(selected) = self.selected_photo.clone() else {
            if let Some(worker) = &mut self.photo_worker {
                worker.request_nearby(&[]);
                self.pinned_previews.cancel_pending(worker);
            }
            self.pinned_previews.clear();
            return;
        };
        let list: Vec<&ReviewablePhoto> = self
            .neighbours_before
            .iter()
            .chain(&self.photo_page)
            .chain(&self.neighbours_after)
            .collect();
        let current = list.iter().position(|photo| {
            same_record(photo, &selected) && photo.file_version == selected.file_version
        });
        let neighbours = |configured, full| {
            current.map_or_else(Vec::new, |current| {
                let mut order = prefetch_order(
                    list.len(),
                    current,
                    self.grid.neighbour_extent(configured),
                    self.navigation_direction,
                );
                // Preserve the next travel step and two return steps before speculative leads.
                if full {
                    order.sort_by_key(|&index| {
                        let leads = match self.navigation_direction {
                            Direction::Forward => index > current,
                            Direction::Backward => index < current,
                        };
                        match (leads, index.abs_diff(current)) {
                            (true, 1) => 0,
                            (false, 1) => 1,
                            (false, 2) => 2,
                            _ => 3,
                        }
                    });
                }
                order.into_iter().map(|index| list[index].clone()).collect()
            })
        };
        let full = neighbours(self.pinned_neighbour_extent(), true);
        if self.pinned_zoom.is_some() {
            if let Some(worker) = &mut self.photo_worker {
                worker.request_nearby(&[]);
            }
            self.refresh_pinned_nearby(&selected, &full);
            return;
        }
        let neighbours: Vec<_> = neighbours(usize::from(self.settings.neighbor_previews), false)
            .into_iter()
            .filter(|photo| !self.uses_full_preview(photo))
            .collect();
        self.refresh_pinned_nearby(&selected, &full);
        let keys: Vec<PreviewKey> = neighbours.iter().map(preview_key).collect();
        let waiting: HashSet<PreviewKey> = self
            .nearby
            .retain(&preview_key(&selected), &keys)
            .into_iter()
            .collect();
        let requests: Vec<ReviewablePhoto> = neighbours
            .into_iter()
            .filter(|photo| waiting.contains(&preview_key(photo)))
            .collect();
        if let Some(worker) = &mut self.photo_worker {
            worker.request_nearby(&requests);
        }
    }

    fn pinned_neighbour_extent(&self) -> usize {
        usize::from(self.settings.viewer.pinned_cache_slots) - 1
    }

    pub(crate) fn neighbour_page_extent(&self) -> usize {
        let regular = usize::from(self.settings.neighbor_previews);
        regular.max(self.pinned_neighbour_extent())
    }

    /// Lists the neighbour previews again after a settings change, through the database
    /// worker (plan B5f-2). A read that fails or does not answer in time leaves that side
    /// empty, and a stalled drive is not asked twice.
    pub(crate) fn load_neighbour_pages(&mut self) {
        self.neighbours_before.clear();
        self.neighbours_after.clear();
        let extent = self.neighbour_page_extent();
        if self.folder.is_none() || extent == 0 {
            return;
        }
        if self.photo_page_has_previous
            && let Some(first) = &self.photo_page_first
        {
            match self.read_page(PageRequest::Before(first), extent) {
                Ok(page) => self.neighbours_before = page.photos,
                Err(error) if error.database_unreachable() => return,
                Err(_) => {}
            }
        }
        if self.photo_page_has_next
            && let Some(last) = &self.photo_page_last
            && let Ok(page) = self.read_page(PageRequest::After(last), extent)
        {
            self.neighbours_after = page.photos;
        }
    }

    /// Adopts a page of records: the grid keeps its listed view and only refreshes the
    /// records it shows. The displayed photo takes its listed group.
    pub(crate) fn adopt_photo_page(&mut self, page: PhotoPage, filter_hidden: Option<usize>) {
        self.photo_page = page.photos;
        self.photo_page_first = page.first;
        self.photo_page_last = page.last;
        self.photo_page_has_previous = page.has_previous;
        self.photo_page_has_next = page.has_next;
        self.filter_hidden_photos = filter_hidden;
        self.grid.refresh_records();
        let listed = self.selected_photo.as_ref().and_then(|selected| {
            self.photo_page
                .iter()
                .find(|photo| same_record(photo, selected))
                .map(|photo| photo.stack_id.clone())
        });
        if let Some(stack_id) = listed {
            if let Some(selected) = &mut self.selected_photo {
                selected.stack_id = stack_id.clone();
            }
            if let Some(shown) = &mut self.presented_photo {
                shown.photo.stack_id = stack_id;
            }
        }
    }
    /// Finishes a page move once its neighbour previews are in place: group summaries follow,
    /// the requested photo is displayed and the preview window is refilled.
    pub(crate) fn finish_photo_page(&mut self, target: PageTarget) {
        self.refresh_group_summaries();
        let chosen = match target {
            PageTarget::First => Some(self.photo_page.first().cloned()),
            PageTarget::Last => Some(self.photo_page.last().cloned()),
            PageTarget::Keep => None,
        };
        match chosen {
            Some(Some(photo)) => self.select_photo(photo),
            Some(None) => {
                self.selected_photo = None;
                self.presented_photo = None;
                self.image_error = None;
            }
            None => {}
        }
        self.refresh_nearby();
    }

    pub(crate) fn refresh_photos(&mut self, context: &eframe::egui::Context) {
        self.clear_viewer();
        // The analysis class gets its own lane beside the preview lanes (design Section 2.1).
        self.analysis_lane = AnalysisLane::spawn(context.clone()).ok();
        if let Some(folder) = &self.folder {
            match folder.preview_reader().and_then(|reader| {
                PreviewWorker::spawn(reader, context.clone()).map_err(FolderSessionError::StateIo)
            }) {
                Ok(mut worker) => {
                    worker.set_max_texture_side(context.input(|input| input.max_texture_side));
                    worker.join_navigation_gate(&self.navigation_gate);
                    self.photo_worker = Some(worker);
                }
                Err(error) => {
                    self.image_error = Some(format!(
                        "Preview worker unavailable: {}",
                        Self::folder_error(error)
                    ));
                }
            }
        }
        self.load_photo_page(PageRequest::First, PageTarget::First);
        self.refresh_selection_summary();
    }

    pub(crate) fn next_photo_page(&mut self) {
        if !self.photo_page_has_next {
            return;
        }
        self.navigation_direction = Direction::Forward;
        if let Some(cursor) = self.photo_page_last.clone() {
            self.load_photo_page(PageRequest::After(&cursor), PageTarget::First);
        }
    }

    pub(crate) fn previous_photo_page(&mut self) {
        if !self.photo_page_has_previous {
            return;
        }
        self.navigation_direction = Direction::Backward;
        if let Some(cursor) = self.photo_page_first.clone() {
            self.load_photo_page(PageRequest::Before(&cursor), PageTarget::Last);
        }
    }

    pub(crate) fn move_photo(&mut self, forward: bool) {
        let Some(selected) = self.selected_photo.clone() else {
            return;
        };
        if self.pinned_upload.trace_enabled {
            self.pinned_upload.trace_timing(
                Instant::now(),
                "trigger",
                format_args!("forward={forward}"),
            );
        }
        self.navigation_direction = if forward {
            Direction::Forward
        } else {
            Direction::Backward
        };
        if let Some(position) = self
            .photo_page
            .iter()
            .position(|photo| same_record(photo, &selected))
        {
            let next = if forward {
                self.photo_page.get(position + 1)
            } else {
                position
                    .checked_sub(1)
                    .and_then(|index| self.photo_page.get(index))
            };
            if let Some(photo) = next.cloned() {
                self.select_photo(photo);
            } else if forward {
                self.next_photo_page();
            } else {
                self.previous_photo_page();
            }
            return;
        }
        // The held photo is outside this page or filter; continue from its sort position.
        if self.folder.is_none() {
            return;
        }
        match self.read_cursor(&record_key(&selected)) {
            Ok(Some(cursor)) if forward => {
                self.load_photo_page(PageRequest::After(&cursor), PageTarget::First);
            }
            Ok(Some(cursor)) => {
                self.load_photo_page(PageRequest::Before(&cursor), PageTarget::Last);
            }
            Ok(None) => {
                self.load_photo_page(PageRequest::First, PageTarget::First);
            }
            Err(error) => {
                self.image_error = Some(format!("Cannot navigate: {}", Self::folder_error(error)));
            }
        }
    }

    pub(crate) fn apply_view(&mut self, view: PhotoView) {
        if view == self.photo_view {
            return;
        }
        // Read before anything changes: a database that does not answer refuses the change.
        let keys: Vec<_> = self.selection.iter().cloned().collect();
        let states = self.folder.is_some().then(|| self.read_states(&keys));
        let states = match states {
            Some(Err(error)) if error.database_unreachable() => {
                self.selection_error =
                    Some(format!("View not changed: {}", Self::folder_error(error)));
                return;
            }
            states => states,
        };
        let before = self.photo_view;
        self.photo_view = view;
        self.remember_last_view(&before);
        // A different order, filter or group listing: the grid lists the view again and
        // scrolls to the displayed photo (owner decision 2026-10-26).
        self.grid.invalidate();
        if let Some(selected) = &self.selected_photo {
            self.grid.follow(selected);
        }
        self.selection_status = None;
        self.selection_error = None;
        let Some(states) = states else {
            return;
        };
        match states {
            Ok(states) => {
                let matching: std::collections::HashSet<_> = states
                    .into_iter()
                    .filter(|state| view.filter.matches(state.rating, state.tagged))
                    .map(|state| state.key)
                    .collect();
                let removed = self.selection.retain(|key| matching.contains(key));
                if removed > 0 {
                    self.selection_status = Some(format!(
                        "{removed} selected photo(s) outside the new filter were deselected."
                    ));
                }
            }
            Err(error) => {
                self.selection.clear();
                self.selection_error =
                    Some(format!("Selection cleared: {}", Self::folder_error(error)));
            }
        }
        self.reload_around_displayed();
        self.refresh_selection_summary();
    }

    /// Reloads the page at the displayed photo's position in the current view, keeping it
    /// displayed even when the view no longer lists it.
    pub(crate) fn reload_around_displayed(&mut self) {
        if self.folder.is_none() {
            return;
        }
        let held = match self.selected_photo.as_ref().map(record_key) {
            Some(key) => match self.read_cursor(&key) {
                Ok(cursor) => cursor,
                // The shown page stays; the user can retry.
                Err(error) => {
                    self.image_error =
                        Some(format!("Cannot list photos: {}", Self::folder_error(error)));
                    return;
                }
            },
            None => None,
        };
        match held {
            Some(cursor) => {
                self.load_page_at_or_before(&cursor);
            }
            None => {
                self.load_photo_page(PageRequest::First, PageTarget::First);
            }
        }
    }

    /// Reads the summaries of the listed and selected groups through the database worker
    /// (plan B5f-3). A read the worker did not answer in time keeps the shown summaries.
    pub(crate) fn refresh_group_summaries(&mut self) {
        let Some(folder) = &self.folder else {
            self.group_summaries.clear();
            return;
        };
        let ids: BTreeSet<String> = self
            .photo_page
            .iter()
            .chain(self.grid.listed())
            .filter_map(|photo| photo.stack_id.clone())
            .filter(|id| !self.selected_groups.contains(id))
            .collect();
        if ids.is_empty() && self.selected_groups.is_empty() {
            self.group_summaries.clear();
            return;
        }
        let ids: Vec<String> = self
            .selected_groups
            .iter()
            .cloned()
            .chain(ids.into_iter().take(MAX_STACK_REQUEST))
            .collect();
        let summaries =
            ids.chunks(MAX_STACK_REQUEST)
                .try_fold(HashMap::new(), |mut summaries, batch| {
                    summaries.extend(
                        folder
                            .read_stack_summaries(batch, self.page_load.read_wait)?
                            .into_iter()
                            .map(|summary| (summary.id.clone(), summary)),
                    );
                    Ok::<_, FolderSessionError>(summaries)
                });
        match summaries {
            Ok(summaries) => {
                self.group_summaries = summaries;
                let known = &self.group_summaries;
                self.selected_groups.retain(|id| known.contains_key(id));
            }
            Err(error) => {
                if !error.database_unreachable() {
                    self.group_summaries.clear();
                }
                self.selection_error =
                    Some(format!("Cannot read groups: {}", Self::folder_error(error)));
            }
        }
    }
}
