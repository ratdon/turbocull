//! The viewer image with zoom and pan, zoom following, and photo details.

use super::*;
use turbocull_core::problems::ProblemKind;

impl DesktopApp {
    /// Draws the displayed photo (or the identity-review candidate) with zoom and pan in
    /// `area`. `controls` (docked or detached preview) floats the zoom controls over its top
    /// left; without it (fullscreen) touch mode adds the side arrows.
    pub(super) fn viewer_image(
        &mut self,
        ui: &mut egui::Ui,
        area: egui::Vec2,
        controls: bool,
        actions: &mut PreviewActions,
    ) {
        let zoom_before = (self.zoom, self.zoom_follow);
        let whole = egui::Rect::from_min_size(ui.available_rect_before_wrap().min, area);
        if self.selected_review.is_some() {
            if let Some(shown) = &self.presented_review {
                let size = shown.texture.size_vec2();
                let scale = (area.x / size.x).min(area.y / size.y).min(1.0);
                ui.allocate_ui_with_layout(
                    area,
                    egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                    |ui| {
                        ui.add(egui::Image::new(&shown.texture).fit_to_exact_size(size * scale));
                    },
                );
                ui.label(format!(
                    "Current candidate embedded JPEG: {} x {} px",
                    shown.source_size[0], shown.source_size[1]
                ));
            } else if self.review_error.is_none() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading candidate preview...");
                });
            }
            return;
        }
        let Some(shown) = &self.presented_photo else {
            let pinned = self.pinned_zoom.is_some();
            if self.pinned_upload.trace_enabled {
                let state = if self.selected_photo.is_none() {
                    "empty"
                } else if self.image_error.is_some() {
                    "error"
                } else {
                    "loading"
                };
                self.pinned_upload.trace_view(
                    ui.ctx(),
                    self.selected_photo
                        .as_ref()
                        .and_then(|photo| self.pinned_previews.trace_key(&preview_key(photo))),
                    format_args!(
                        "pinned={pinned} fullscreen={} window={:?} state={state}",
                        self.layout.fullscreen,
                        ui.ctx().viewport_id(),
                    ),
                );
            }
            if pinned && self.layout.fullscreen {
                ui.interact(
                    whole,
                    ui.id().with("pinned-loading-menu"),
                    egui::Sense::click(),
                )
                .context_menu(|ui| {
                    actions.command = self.viewer_menu(ui).or(actions.command);
                });
            }
            if self.selected_photo.is_some() && self.image_error.is_none() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if pinned {
                        "Loading full preview..."
                    } else {
                        "Loading preview..."
                    });
                });
            }
            if !controls && self.settings.touch.enabled {
                self.side_arrows(ui, whole, actions);
            }
            return;
        };
        let adaptive = shown.viewport.is_some();
        let histogram = shown.histogram.clone();
        let caveats = shown.caveats;
        let turns = self.display_turns();
        let (rect, response) = ui.allocate_exact_size(area, egui::Sense::click_and_drag());
        let pixels_per_point = ui.ctx().pixels_per_point();
        self.viewer_viewport = Some(([area.x, area.y], pixels_per_point));
        let source = turns
            .turned(shown.source_size)
            .map(|side| u32::try_from(side).unwrap_or(u32::MAX));
        let Some(view) = View::new([area.x, area.y], source, pixels_per_point) else {
            return;
        };
        self.follow_zoom(&view);
        self.zoom.clamp(&view);
        let pointer = response
            .hover_pos()
            .map(|position| [position.x - rect.min.x, position.y - rect.min.y]);
        let over_image = pointer.filter(|point| {
            let (min, size) = self.zoom.image_rect(&view);
            (0..2).all(|axis| point[axis] >= min[axis] && point[axis] <= min[axis] + size[axis])
        });
        let step = self.settings.viewer.zoom_step_percent;
        let gesture = self.touch_gesture(ui, rect, &view);
        if !gesture && response.hovered() {
            // Pinch and Ctrl/Cmd-scroll arrive as egui zoom; plain scrolling zooms too.
            let notches = ui.input(wheel_notches);
            let factor =
                ui.input(|input| input.zoom_delta()) * zoom_multiplier(step, notches / 4.0);
            if factor != 1.0 {
                self.change_zoom(&view, |zoom| zoom.zoom_by(&view, factor, over_image));
            }
            // Scrolling over the photo never scrolls a surrounding area.
            ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
        }
        let delta = response.drag_delta();
        // During a two-finger gesture the first finger's drag must not pan a second time.
        if !gesture && response.dragged() && delta != egui::Vec2::ZERO {
            self.change_zoom(&view, |zoom| zoom.pan(&view, [delta.x, delta.y]));
        }
        if response.double_clicked() {
            self.toggle_zoom(&view, pointer);
        }
        let keys_on = !ui.ctx().text_edit_focused() && self.settings_dialog.is_none();
        let pressed = |action| {
            keys_on && settings_window::shortcut_pressed(ui.ctx(), &self.settings.shortcuts, action)
        };
        let toggle = pressed(ShortcutAction::ZoomToggle);
        let zoom_in = pressed(ShortcutAction::ZoomIn);
        let zoom_out = pressed(ShortcutAction::ZoomOut);
        let pans: Vec<[f32; 2]> = [
            (ShortcutAction::PanLeft, [-1.0, 0.0]),
            (ShortcutAction::PanRight, [1.0, 0.0]),
            (ShortcutAction::PanUp, [0.0, -1.0]),
            (ShortcutAction::PanDown, [0.0, 1.0]),
        ]
        .into_iter()
        .filter(|(action, _)| pressed(*action))
        .map(|(_, direction)| direction)
        .collect();
        if toggle {
            self.toggle_zoom(&view, None);
        }
        for (wanted, fraction) in [(zoom_in, 0.5), (zoom_out, -0.5)] {
            if wanted {
                let factor = zoom_multiplier(step, fraction);
                self.change_zoom(&view, |zoom| zoom.zoom_by(&view, factor, over_image));
            }
        }
        let pan_step = self.settings.viewer.pan_step_percent;
        for direction in pans {
            self.change_zoom(&view, |zoom| zoom.pan_step(&view, direction, pan_step));
        }
        response.context_menu(|ui| {
            actions.command = self.viewer_menu(ui).or(actions.command);
        });
        let (min, size) = self.zoom.image_rect(&view);
        let image_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(min[0], min[1]),
            egui::vec2(size[0], size[1]),
        );
        let painter = ui.painter_at(rect);
        let paint_rect = if adaptive {
            self.update_pinned_viewport(ui.ctx(), image_rect, painter.clip_rect(), turns)
        } else {
            Ok(Some(image_rect))
        };
        match paint_rect {
            Ok(Some(paint_rect)) => {
                if let Some((id, _)) = self.displayed_texture() {
                    crate::app::rotation::paint_turned(&painter, id, paint_rect, turns);
                    if self.displayed_editable() && ui.is_rect_visible(paint_rect) {
                        self.shown_at.get_or_insert_with(Instant::now);
                    }
                    if self.pinned_upload.trace_enabled
                        && let Some(shown) = &self.presented_photo
                    {
                        self.pinned_upload.trace_view(
                            ui.ctx(),
                            self.pinned_previews.trace_key(&preview_key(&shown.photo)),
                            format_args!(
                                "pinned={} fullscreen={} window={:?} state=draw texture={id:?} native={} source={:?} texture_size={:?} region={:?} turns={} image={image_rect:?} clip={:?} draw={paint_rect:?}",
                                self.pinned_zoom.is_some(),
                                self.layout.fullscreen,
                                ui.ctx().viewport_id(),
                                shown.texture.native().is_some(),
                                shown.source_size,
                                shown.texture.size(),
                                shown.viewport,
                                turns.count(),
                                painter.clip_rect(),
                            ),
                        );
                    }
                    self.draw_analysis(&painter, rect, paint_rect, id, histogram.as_deref(), turns);
                }
            }
            Ok(None) => {}
            Err(error) => {
                let path = self
                    .presented_photo
                    .take()
                    .map(|shown| shown.photo.relative_path);
                self.record_problem(ProblemKind::DecodeRefused, error.clone(), path);
                self.image_error = Some(error);
                ui.ctx().request_repaint();
                return;
            }
        }
        if self.settings.touch.enabled {
            // Layered photo, then side zones (fullscreen only), then the rows on top, so a
            // star inside a side zone still rates.
            if !controls {
                self.side_arrows(ui, rect, actions);
            }
            self.touch_rows(ui, rect, actions);
        } else if let Some((rating, tagged)) = self.displayed_marks() {
            badges::paint_corner_marks(
                &painter,
                rect,
                MARK_RADIUS * self.settings.appearance.icon_scale(),
                rating,
                tagged,
            );
        }
        if caveats.any() {
            badges::paint_warning(&painter, rect, &caveats.warnings().join("\n"));
        }
        if controls {
            self.zoom_overlay(ui, rect, &view);
        }
        if (self.zoom, self.zoom_follow) != zoom_before {
            // The status bar was drawn before this change; show the new zoom there too.
            ui.ctx().request_repaint();
        }
    }

    /// Zoom controls floating over the top left of the docked or detached preview.
    fn zoom_overlay(&mut self, ui: &mut egui::Ui, rect: egui::Rect, view: &View) {
        let step = self.settings.viewer.zoom_step_percent;
        let mut overlay = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink(6.0))
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        egui::Frame::new()
            .fill(egui::Color32::from_black_alpha(150))
            .corner_radius(4.0)
            .inner_margin(4.0)
            .show(&mut overlay, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ui.button("Fit").on_hover_text("Show the whole photo, not enlarged beyond 100%").clicked() {
                        self.follow(InitialView::BestFit);
                    }
                    if ui
                        .button("100%")
                        .on_hover_text("One embedded-preview pixel per screen pixel (Z toggles with the initial view; double-click too). This is the camera's preview, not RAW sensor detail.")
                        .clicked()
                    {
                        self.follow(InitialView::Actual);
                    }
                    if ui.button("-").on_hover_text("Zoom out one step").clicked() {
                        let factor = zoom_multiplier(step, -1.0);
                        self.change_zoom(view, |zoom| zoom.zoom_by(view, factor, None));
                    }
                    if ui
                        .button("+")
                        .on_hover_text(if cfg!(target_os = "macos") {
                            "Zoom in one step; the zoom keys take half a step and scrolling over the photo a quarter per notch, drag or Shift (⇧)+arrows pan"
                        } else {
                            "Zoom in one step; the zoom keys take half a step and scrolling over the photo a quarter per notch, drag or Shift+arrows pan"
                        })
                        .clicked()
                    {
                        let factor = zoom_multiplier(step, 1.0);
                        self.change_zoom(view, |zoom| zoom.zoom_by(view, factor, None));
                    }
                    egui::ComboBox::from_id_salt("viewer-initial-view")
                        .selected_text(self.zoom_follow.map_or("View", InitialView::label))
                        .show_ui(ui, |ui| {
                            for initial in InitialView::ALL {
                                if ui
                                    .selectable_label(self.zoom_follow == Some(initial), initial.label())
                                    .clicked()
                                {
                                    self.follow(initial);
                                }
                            }
                        })
                        .response
                        .on_hover_text("How this photo is shown. Unless Zoom and Pan are pinned, the next photo opens in the initial view from Settings.");
                    if ui
                        .add_enabled(self.command_state(Command::FullDetail).is_ok(), egui::Button::new("Full detail"))
                        .on_hover_text("Decode this photo's whole embedded preview now (uses more memory); released when you move to another photo")
                        .clicked()
                    {
                        self.inspection_full = true;
                    }
                });
            });
    }

    /// Stars and Keep of the displayed photo, drawn at the top right of every viewer.
    pub(crate) fn displayed_marks(&self) -> Option<(u8, bool)> {
        if self.selected_review.is_some() {
            return None;
        }
        let photo = &self.presented_photo.as_ref()?.photo;
        Some((photo.rating, photo.tagged))
    }

    /// A followed view (initial view, Fit, 100 %) is recomputed for the current viewer size.
    pub(crate) fn follow_zoom(&mut self, view: &View) {
        if let Some(initial) = self.zoom_follow {
            self.zoom = Zoom::initial(view, initial, self.settings.viewer.fixed_zoom_percent);
        }
    }

    /// Shows the displayed photo in `initial` until the user zooms or pans.
    pub(crate) fn follow(&mut self, initial: InitialView) {
        self.zoom_follow = Some(initial);
        if let Some(view) = self.viewer_view() {
            self.follow_zoom(&view);
            self.update_pinned_zoom();
        }
    }

    /// A zoom or pan by the user, starting from the framing shown. Only an actual change
    /// stops following a view, so zooming out at the smallest size keeps the view.
    pub(crate) fn change_zoom(&mut self, view: &View, change: impl FnOnce(&mut Zoom)) {
        self.follow_zoom(view);
        let before = self.zoom;
        change(&mut self.zoom);
        self.zoom.clamp(view);
        if self.zoom != before {
            self.zoom_follow = None;
            self.update_pinned_zoom();
        }
    }

    fn update_pinned_zoom(&mut self) {
        if let Some(pinned) = &mut self.pinned_zoom {
            *pinned = self.zoom;
        }
    }

    /// `Z` and double-click: 100 % (around `anchor` when given), or back to the initial view
    /// from 100 %.
    pub(crate) fn toggle_zoom(&mut self, view: &View, anchor: Option<[f32; 2]>) {
        self.follow_zoom(view);
        if self.zoom.is_at(view, view.actual_pixels_factor()) {
            self.follow(self.settings.viewer.initial_view);
        } else if anchor.is_some() {
            self.change_zoom(view, |zoom| {
                zoom.zoom_to(view, view.actual_pixels_factor(), anchor);
            });
        } else {
            self.follow(InitialView::Actual);
        }
    }

    pub(crate) fn detail_status(&self, ui: &mut egui::Ui, shown_size: [usize; 2]) {
        if let Some((_, size)) = &self.inspection_pending {
            ui.spinner();
            ui.weak(format!("Loading detail {} x {} px", size[0], size[1]));
        } else if let Some((_, error)) = &self.inspection_failed {
            ui.weak(format!("More detail unavailable: {error}"));
        } else if self.selected_review.is_none()
            && let Some(shown) = self
                .presented_photo
                .as_ref()
                .filter(|shown| shown.viewport.is_some())
        {
            let turns = self.display_turns();
            let [width, height] = turns.turned(shown_size);
            let [source_width, source_height] = turns.turned(shown.source_size);
            ui.weak(format!("Full preview: {source_width} x {source_height} px"))
                .on_hover_text(format!("Viewport texture: {width} x {height} px"));
        } else {
            ui.weak(format!("Showing {} x {} px", shown_size[0], shown_size[1]));
        }
    }

    /// Embedded size, capture time, model and exposure of the displayed photo, and the
    /// sliding preview window's state (for a tooltip).
    pub(crate) fn photo_summary(&self) -> Option<(String, String)> {
        let shown = self.presented_photo.as_ref()?;
        let photo = &shown.photo;
        let mut parts = vec![format!(
            "{} x {} px",
            shown.source_size[0], shown.source_size[1]
        )];
        if let Some(time) = &photo.capture_time {
            parts.push(match &photo.capture_subsec {
                Some(subsec) => format!("{time}.{subsec}"),
                None => time.clone(),
            });
        }
        if let Some(model) = &photo.camera_model {
            parts.push(model.clone());
        }
        if let Some(exposure) = photo.exposure.summary() {
            parts.push(exposure);
        }
        let slots = self.nearby.counts();
        let window = format!(
            "Embedded JPEG {} x {} px. Preview window: {} ready, {} loading, {} queued, {} failed, {} not kept (memory budget); {} MB",
            shown.source_size[0],
            shown.source_size[1],
            slots.ready,
            slots.loading,
            slots.queued,
            slots.failed,
            slots.over_budget,
            slots.bytes / 1_000_000,
        );
        Some((parts.join("  ·  "), window))
    }
}
