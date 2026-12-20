//! Drawing the grid, thumbnail requests and uploads, and whole-folder loading.

use turbocull_egui::platform::worker_grid::GridAsk;
use turbocull_egui::scan_grid_trace::{TileTraceId, TraceTimer};

use super::*;

impl DesktopApp {
    /// Draws the grid and returns what the user asked for; requests missing thumbnails.
    pub(crate) fn photo_grid(&mut self, ui: &mut egui::Ui) -> GridActions {
        let mut actions = GridActions::default();
        self.grid.apply_budget(&self.settings);
        self.check_grid_listing(ui.ctx());
        if self.grid.scan_rows.is_none() || self.grid.count().unwrap_or_default() == 0 {
            self.ensure_grid_index(ui.ctx());
        }
        if let Some(error) = &self.grid.error {
            self.grid.scan_rows = None;
            ui.colored_label(ui.visuals().error_fg_color, error);
            return actions;
        }
        let count = self.grid.count().unwrap_or_default();
        let layout_count = match &self.grid.scan_rows {
            Some(previous) if !self.grid.index_ready => count.max(previous.count),
            _ => count,
        };
        if layout_count == 0 {
            self.grid.scan_rows = None;
            return actions;
        }
        let (_, dropped_out) = ui.dnd_drop_zone::<TileDrag, _>(
            egui::Frame::default().inner_margin(egui::Margin::symmetric(4, 0)),
            |ui| {
                ui.set_width(ui.available_width());
                ui.weak(
                    "Drag photos onto a photo to group them with it; drop one here to take it out of its group.",
                );
            },
        );
        if let Some(dragged) = dropped_out {
            actions.group_drop = Some(GroupDrop::Out(Box::new(dragged.0.clone())));
        }
        let tile = self.tile_size();
        let line = line_height(ui);
        // An empty group header consumes spacing but no text line.
        let header = if self.photo_view.stacks && !self.group_summaries.is_empty() {
            line
        } else {
            0.0
        };
        let row_height = header + line + tile[1] + ui.spacing().item_spacing.y * 2.0;
        let row_step = row_height + ui.spacing().item_spacing.y;
        let bar = ui.spacing().scroll.bar_width + ui.spacing().scroll.bar_outer_margin;
        let columns = grid_columns(ui.available_width() - bar, tile[0], GRID_GAP);
        self.grid.columns = Some(columns);
        let rows = row_count(layout_count, columns);
        let height = ui.available_height().max(row_height);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("photo-grid")
            .max_height(height)
            .auto_shrink([false, true]);
        if let Some(index) = self.grid_follow_index() {
            let row = index / columns;
            if !self.grid.visible_rows.contains(&row) {
                let bottom = rows as f32 * row_step - ui.spacing().item_spacing.y;
                area = area.vertical_scroll_offset(
                    (row as f32 * row_step).min((bottom - height).max(0.0)),
                );
            }
        }
        let overscan = usize::from(self.settings.overscan_rows);
        let mut drawn_keys = Vec::new();
        let mut loaded_keys = Vec::new();
        let mut drawing_previous = false;
        area.show_rows(ui, row_height, rows, |ui, visible| {
            // show_rows includes a spare row, shifted above the viewport at the end.
            // Only fully visible rows should suppress a keyboard follow.
            let clip = ui.clip_rect().expand(0.5);
            self.grid.visible_rows = 0..0;
            let overscanned = overscan_rows(visible.clone(), overscan, rows);
            let drawn = row_indices(overscanned.clone(), columns, count);
            let drawn = drawn.start..drawn.end.min(drawn.start + MAX_THUMBNAIL_REQUESTS);
            let origin = ui.max_rect().top();
            let first = visible.start + ((clip.top() - origin) / row_step).floor() as usize;
            let end = visible.start + ((clip.bottom() - origin) / row_step).ceil() as usize;
            let shown = row_indices(first.min(visible.end)..end.min(visible.end), columns, count);
            let view = self.grid_view_size(ui, row_step, bar, shown.len());
            self.plan_grid_views(count, &shown, view);
            let listed = self.grid.views.iter().fold(drawn.clone(), |span, range| {
                span.start.min(range.start)..span.end.max(range.end)
            });
            self.ensure_grid_records(listed);
            let on_screen = row_indices(visible.clone(), columns, layout_count);
            if self.grid.error.is_some()
                || (!on_screen.is_empty()
                    && self.grid.record(on_screen.start).is_some()
                    && self.grid.record(on_screen.end - 1).is_some())
            {
                self.grid.scan_rows = None;
            }
            let previous = self.grid.scan_rows.as_ref().filter(|previous| {
                on_screen.start < previous.start + previous.records.len()
                    && previous.start < on_screen.end
            });
            drawing_previous = previous.is_some();
            let drawn = if drawing_previous {
                let drawn = row_indices(overscanned, columns, layout_count);
                drawn.start..drawn.end.min(drawn.start + MAX_THUMBNAIL_REQUESTS)
            } else {
                drawn
            };
            drawn_keys = drawn
                .clone()
                .filter_map(|index| match previous {
                    Some(previous) => previous.record(index).map(preview_key),
                    None => self.grid.record(index).map(preview_key),
                })
                .collect();
            // Visible tiles first, then the rest of the current view, then adjacent views.
            let mut seen = HashSet::new();
            loaded_keys = shown
                .clone()
                .chain(self.grid.views.iter().flat_map(Range::clone))
                .filter(|index| seen.insert(*index))
                .filter_map(|index| self.grid.record(index).map(preview_key))
                .collect();
            self.upload_grid_textures(ui.ctx(), &drawn_keys);
            for row in visible {
                let top = ui.cursor().top();
                if top >= clip.top() && top + row_height <= clip.bottom() {
                    if self.grid.visible_rows.is_empty() {
                        self.grid.visible_rows.start = row;
                    }
                    self.grid.visible_rows.end = row + 1;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GRID_GAP;
                    for index in row_indices(row..row + 1, columns, layout_count) {
                        let photo = match (&self.grid.scan_rows, drawing_previous) {
                            (Some(previous), true) => previous.record(index),
                            _ => self.grid.record(index),
                        };
                        ui.allocate_ui_with_layout(
                            egui::vec2(tile[0], row_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(tile[0]);
                                ui.set_min_height(row_height);
                                match photo {
                                    Some(photo) => {
                                        if drawing_previous {
                                            let opacity = ui.opacity();
                                            ui.disable();
                                            ui.set_opacity(opacity);
                                        }
                                        let cover = match (&self.grid.scan_rows, drawing_previous) {
                                            (Some(previous), true) => {
                                                previous.covers.contains(&photo.relative_path)
                                            }
                                            _ => self
                                                .grid
                                                .positions
                                                .covers
                                                .contains_key(&photo.relative_path),
                                        };
                                        self.grid_tile(ui, photo, cover, tile, &mut actions);
                                    }
                                    None => {
                                        ui.add_sized(tile, egui::Label::new("..."));
                                    }
                                }
                            },
                        );
                    }
                });
            }
        });
        if self.grid.scan_rows.is_some() {
            self.ensure_grid_index(ui.ctx());
        }
        if drawing_previous {
            return actions;
        }
        self.request_grid_thumbnails(&drawn_keys, &loaded_keys);
        if self.settings.navigation.load_all_thumbnails {
            self.load_whole_folder();
            if let Some(notice) = &self.grid.notice {
                ui.weak(notice);
            }
        } else if let Some(worker) = &mut self.photo_worker
            && !worker.warming_idle()
        {
            worker.request_warming(&[], [1, 1]);
            self.grid.notice = None;
        }
        actions
    }

    pub(super) fn upload_grid_textures(&mut self, context: &egui::Context, wanted: &[PreviewKey]) {
        let trace = TraceTimer::start();
        let before = self.grid.textures.len();
        let wanted_set: HashSet<&PreviewKey> = wanted.iter().collect();
        self.grid.textures.retain(|key, _| wanted_set.contains(key));
        let retained = self.grid.textures.len();
        for key in wanted {
            if self.grid.textures.contains_key(key) {
                continue;
            }
            if let Some(Thumbnail::Ready(tile)) = self.grid.cache.get(key) {
                let trace = tile.trace_id.zip(TraceTimer::start());
                let texture = context.load_texture(
                    format!("tile-{}", key.0.relative_path),
                    egui::ImageData::Color(Arc::clone(&tile.image)),
                    egui::TextureOptions::LINEAR,
                );
                self.grid.textures.insert(key.clone(), texture);
                if let Some((id, trace)) = trace {
                    trace.finish("grid.texture", format_args!("tile_id={id}"));
                }
            }
        }
        let staged = self.grid.textures.len() - retained;
        let dropped = before - retained;
        if let Some(trace) = trace
            && (staged != 0 || dropped != 0)
        {
            trace.finish(
                "grid.textures",
                format_args!("wanted={} staged={staged} dropped={dropped}", wanted.len()),
            );
        }
    }

    pub(super) fn request_grid_thumbnails(&mut self, drawn: &[PreviewKey], loaded: &[PreviewKey]) {
        let missing = self.grid.cache.want(drawn, loaded);
        self.grid.views_missing = missing.len();
        if missing.iter().all(|key| self.grid.requested.contains(key)) {
            return;
        }
        let missing: HashSet<PreviewKey> = missing.into_iter().collect();
        let mut photos: Vec<ReviewablePhoto> = self
            .grid
            .records
            .iter()
            .filter(|photo| missing.contains(&preview_key(photo)))
            .cloned()
            .collect();
        // Requested in loading order (visible first), not listing order.
        let order: HashMap<&PreviewKey, usize> = loaded
            .iter()
            .enumerate()
            .map(|(rank, key)| (key, rank))
            .collect();
        photos.sort_by_key(|photo| order.get(&preview_key(photo)).copied());
        let tile = self.tile_pixels();
        if let Some(worker) = &mut self.photo_worker {
            worker.request_thumbnails(&photos, tile);
            self.grid.requested = missing;
        }
    }

    /// Optional whole-folder loading (design Section 5.2, off by default): once the current
    /// and adjacent views are loaded, queues the next block of the folder nearest the current
    /// view first, never evicting anything. It stops at the cache capacity, or, when the saved
    /// limits are ignored for this folder, at the whole view or the memory headroom.
    pub(super) fn load_whole_folder(&mut self) {
        let Some(count) = self.grid.count() else {
            return;
        };
        if self.grid.views_missing > 0 {
            return;
        }
        let ignoring = self.settings.navigation.ignore_thumbnail_limits;
        let capacity = whole_folder_capacity(
            count,
            thumbnail_capacity(
                self.settings.thumbnail_limit,
                self.grid.cache.byte_limit(),
                self.settings.thumbnail_width,
                self.settings.thumbnail_height,
            ),
            ignoring,
        );
        self.grid.notice = self.whole_folder_notice(count, capacity, ignoring);
        if !self.grid.warm_planned {
            let center = self
                .grid
                .views
                .first()
                .map_or(self.grid.start, |view| view.start);
            self.grid.warm = warm_blocks(count, center, capacity, WARM_BLOCK).into();
            self.grid.warm_planned = true;
        }
        if self.grid.cache.len() >= capacity
            || self.grid_busy()
            || !self
                .photo_worker
                .as_ref()
                .is_some_and(|worker| worker.warming_idle())
        {
            return;
        }
        // One block per request (plan B5f-2b); the answer queues what is not cached yet.
        for _ in 0..WARM_BLOCKS_PER_FRAME {
            let Some(block) = self.grid.warm.pop_front() else {
                return;
            };
            let keys: Vec<PhotoRecordKey> = match self.grid.index.as_deref() {
                Some(index) => block.filter_map(|at| index.get(at).cloned()).collect(),
                None => return,
            };
            if keys.is_empty() {
                continue;
            }
            self.send_grid(GridPending::Warm, GridAsk::Records(keys));
            // Answered in this frame with every thumbnail cached: try the next block.
            let queued = !self
                .photo_worker
                .as_ref()
                .is_some_and(|worker| worker.warming_idle());
            if self.grid_busy() || queued {
                return;
            }
        }
    }

    /// What whole-folder loading has done, or why it stopped (design Section 5.2 reports why
    /// it stopped; the limit override stops at the memory headroom).
    pub(super) fn whole_folder_notice(
        &self,
        count: usize,
        capacity: usize,
        ignoring: bool,
    ) -> Option<String> {
        let loaded = self.grid.cache.len().min(count);
        let held = self.grid.cache.bytes() / 1_000_000;
        let stopped = if self.grid.cache.len() >= capacity {
            if ignoring {
                format!("Every thumbnail of the {count} photos is loaded ({held} MB).")
            } else {
                format!(
                    "Stopped at the {capacity} thumbnail limit ({loaded} of {count} loaded, {held} MB)."
                )
            }
        } else {
            format!("Loading the whole folder: {loaded} of {count} ({held} MB).")
        };
        Some(if self.grid.headroom_ok {
            stopped
        } else {
            format!(
                "{stopped} Available memory fell below the {} MB reserved for the system, previews and jobs, so loading stops here.",
                self.grid.reserved_bytes / 1_000_000,
            )
        })
    }

    /// Stores a finished grid or warming thumbnail in the cache.
    pub(crate) fn accept_thumbnail(&mut self, result: PreviewResult) {
        let key = preview_key(&result.photo);
        let trace = result
            .tile_trace
            .and_then(|id| TraceTimer::start().map(|timer| (id, timer)));
        if self.grid.cache.contains(&key) {
            if let Some((id, trace)) = trace {
                trace.finish(
                    "grid.cache",
                    format_args!("tile_id={id} stored=false outcome=duplicate"),
                );
            }
            return;
        }
        // A tile shows only the entry of its listed record and file version, so a stored
        // thumbnail of a changed photo is never drawn; no database call (plan B5f-1).
        let current = self.folder.is_some();
        let warming = result.kind == PreviewKind::Warming;
        let tile = self.tile_pixels();
        let failure = result.image.as_ref().err().cloned();
        let (outcome, stored) = match result.image {
            // Decoded for a larger tile before the thumbnail size changed.
            Ok(image) if image.width > tile[0] as usize || image.height > tile[1] as usize => {
                ("too_large", false)
            }
            Ok(image) if current => {
                let bytes = (image.width as u64) * (image.height as u64) * 4;
                let color = CachedThumbnail {
                    image: Arc::new(egui::ColorImage::from_rgba_unmultiplied(
                        [image.width, image.height],
                        &image.pixels,
                    )),
                    trace_id: result.tile_trace,
                };
                let stored = if warming {
                    self.grid.cache.insert_warm(key, color, bytes)
                } else {
                    self.grid.cache.insert(key, color, bytes)
                };
                ("ready", stored)
            }
            _ if warming => ("unavailable", self.grid.cache.insert_warm_unavailable(key)),
            _ => ("unavailable", self.grid.cache.insert_unavailable(key)),
        };
        if let Some((id, trace)) = trace {
            trace.finish(
                "grid.cache",
                format_args!("tile_id={id} stored={stored} outcome={outcome}"),
            );
        }
        // A tile with no image is a failure the user must be able to report, so it is
        // recorded and not only drawn (owner decision 2026-10-03). Grouped by photo, so a
        // whole folder of broken files is one entry per file with a count.
        if let Some(error) = failure {
            self.record_problem(
                turbocull_core::problems::ProblemKind::ThumbnailUnavailable,
                error.clone(),
                Some(result.photo.relative_path.clone()),
            );
        }
    }

    /// Stores a thumbnail derived from a viewer-sized decode (design Section 5.2 "Reuse
    /// before decoding") when that exact record is listed and it fits without evicting.
    pub(crate) fn accept_derived_thumbnail(
        &mut self,
        photo: &ReviewablePhoto,
        image: DecodedPreview,
        trace_id: Option<TileTraceId>,
    ) {
        let trace = trace_id.and_then(|id| TraceTimer::start().map(|timer| (id, timer)));
        let key = preview_key(photo);
        let tile = self.tile_pixels();
        let listed = self
            .grid
            .records
            .iter()
            .any(|listed| preview_key(listed) == key);
        if !listed
            || self.grid.cache.contains(&key)
            || image.width > tile[0] as usize
            || image.height > tile[1] as usize
        {
            if let Some((id, trace)) = trace {
                trace.finish(
                    "grid.cache",
                    format_args!("tile_id={id} stored=false outcome=skipped"),
                );
            }
            return;
        }
        let bytes = (image.width as u64) * (image.height as u64) * 4;
        let color = CachedThumbnail {
            image: Arc::new(egui::ColorImage::from_rgba_unmultiplied(
                [image.width, image.height],
                &image.pixels,
            )),
            trace_id,
        };
        let stored = self.grid.cache.insert_warm(key, color, bytes);
        if stored {
            // Re-request the remaining thumbnails so the worker does not decode this one.
            self.grid.requested.clear();
        }
        if let Some((id, trace)) = trace {
            trace.finish(
                "grid.cache",
                format_args!("tile_id={id} stored={stored} outcome=ready"),
            );
        }
    }

    /// Shows a photo chosen in the grid; the navigation page moves to it when needed.
    pub(crate) fn show_from_grid(&mut self, photo: ReviewablePhoto) {
        let listed = self
            .photo_page
            .iter()
            .any(|listed| crate::same_record(listed, &photo));
        if !listed && let Ok(Some(cursor)) = self.read_cursor(&record_key(&photo)) {
            self.load_photo_page(PageRequest::StartingAt(&cursor), PageTarget::Keep);
        }
        self.select_photo(photo);
    }

    pub(super) fn grid_tile(
        &self,
        ui: &mut egui::Ui,
        photo: &ReviewablePhoto,
        cover: bool,
        tile: [f32; 2],
        actions: &mut GridActions,
    ) {
        let group = photo
            .stack_id
            .as_ref()
            .filter(|_| self.photo_view.stacks)
            .and_then(|id| self.group_summaries.get(id));
        let line = line_height(ui);
        ui.allocate_ui(egui::vec2(tile[0], line), |ui| {
            let Some(group) = group else {
                return;
            };
            ui.horizontal(|ui| {
                let collapsed = cover;
                if ui
                    .small_button(if collapsed { "+" } else { "-" })
                    .on_hover_text(if collapsed { "Expand group" } else { "Collapse group" })
                    .clicked()
                {
                    actions.group_collapse = Some((group.id.clone(), !collapsed));
                }
                if ui
                    .selectable_label(
                        self.selected_groups.contains(&group.id),
                        if !collapsed && let Some((member, size, ..)) = self.grid.group_position(photo) {
                            format!("{member} of {size} in group")
                        } else {
                            format!("Group of {}", group.members.found)
                        },
                    )
                    .on_hover_text(format!(
                        "{}. Click to select or deselect the whole group: 0-5 and . then change every member, including ones the filter hides.{}",
                        group_state_text(group),
                        if group.automatic { " Made by Group Bursts." } else { "" },
                    ))
                    .clicked()
                {
                    actions.group_toggle = Some(group.id.clone());
                }
            });
        });
        let key = preview_key(photo);
        let texture = self.grid.textures.get(&key);
        let collapsed = group.filter(|_| cover);
        let backing = collapsed.map(|_| ui.painter().add(egui::Shape::Noop));
        let is_displayed = self
            .selected_photo
            .as_ref()
            .is_some_and(|selected| crate::same_record(selected, photo));
        let response = ui
            .allocate_ui_with_layout(
                egui::vec2(tile[0], tile[1]),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    let tile = if collapsed.is_some() {
                        let size = egui::vec2(tile[0] - 8.0, tile[1] - 8.0);
                        ui.set_max_size(size);
                        [size.x, size.y]
                    } else {
                        tile
                    };
                    if let Some(texture) = texture {
                        let size = texture.size_vec2();
                        let scale = (tile[0] / size.x).min(tile[1] / size.y).min(1.0);
                        ui.add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(size * scale)
                                .sense(egui::Sense::click_and_drag()),
                        )
                    } else {
                        let title =
                            if matches!(self.grid.cache.get(&key), Some(Thumbnail::Unavailable)) {
                                "Unavailable"
                            } else {
                                "Loading"
                            };
                        ui.add_sized(
                            tile,
                            egui::Button::new(title).sense(egui::Sense::click_and_drag()),
                        )
                    }
                },
            )
            .inner;
        #[cfg(test)]
        actions
            .tiles
            .push((photo.relative_path.clone(), response.rect));
        if ui.is_enabled() {
            response.dnd_set_drag_payload(TileDrag(photo.clone()));
        }
        if ui.is_enabled()
            && let Some(dragged) = response.dnd_release_payload::<TileDrag>()
            && !crate::same_record(&dragged.0, photo)
        {
            actions.group_drop = Some(GroupDrop::Onto {
                dragged: Box::new(dragged.0.clone()),
                target: Box::new(photo.clone()),
            });
        }
        let drop_hover = ui.is_enabled()
            && response
                .dnd_hover_payload::<TileDrag>()
                .is_some_and(|dragged| !crate::same_record(&dragged.0, photo));
        let visuals = &ui.visuals().selection;
        if self.tile_selected(photo) {
            ui.painter()
                .rect_filled(response.rect, 2.0, visuals.bg_fill.gamma_multiply(0.35));
        }
        if is_displayed || drop_hover {
            ui.painter()
                .rect_stroke(response.rect, 2.0, visuals.stroke, egui::StrokeKind::Inside);
        }
        if let (Some(group), Some(backing)) = (collapsed, backing) {
            let layers = [8.0, 4.0].map(|offset| {
                egui::Shape::rect_filled(
                    response.rect.translate(egui::Vec2::splat(offset)),
                    2.0,
                    if offset == 8.0 {
                        ui.visuals().weak_text_color()
                    } else {
                        ui.visuals().widgets.active.bg_fill
                    },
                )
            });
            ui.painter().set(backing, egui::Shape::Vec(layers.into()));
            crate::badges::paint_group_marks(
                ui.painter(),
                response.rect,
                TILE_MARK_RADIUS,
                group.members,
            );
        } else {
            crate::badges::paint_corner_marks(
                ui.painter(),
                response.rect,
                TILE_MARK_RADIUS,
                photo.rating,
                photo.tagged,
            );
        }
        let (mut show, mut toggle) = (false, false);
        if ui.is_enabled() {
            response.context_menu(|ui| {
                actions.command = self
                    .tile_menu(ui, photo, &mut show, &mut toggle)
                    .or(actions.command);
            });
        }
        if show {
            actions.show = Some(photo.clone());
        }
        if toggle {
            actions.select = Some((photo.clone(), SelectMode::Toggle));
        }
        if response.clicked() {
            let modifiers = ui.input(|input| input.modifiers);
            let mode = if modifiers.shift {
                SelectMode::Range
            } else if modifiers.command {
                SelectMode::Toggle
            } else {
                SelectMode::Only
            };
            actions.select = Some((photo.clone(), mode));
        }
        if response.double_clicked()
            && let Some(group) = collapsed
        {
            actions.group_collapse = Some((group.id.clone(), false));
        }
        ui.add_sized(
            [tile[0], line],
            egui::Label::new(&photo.relative_path).truncate(),
        )
        .on_hover_text(match collapsed {
            Some(group) => format!(
                "{}\n{}\nHighest rating and any Keep flag. All means every member is rated or kept, respectively. Ratings can differ.",
                photo.relative_path, group_state_text(group)
            ),
            None => photo.relative_path.clone(),
        });
    }
}
