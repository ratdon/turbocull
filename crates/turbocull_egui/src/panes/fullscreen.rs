//! Layout keys, fullscreen with its floating panels, filmstrip, EXIF pane and status strip.

use super::*;

impl DesktopApp {
    /// Window keys, with or without an open folder: Esc (fixed) leaves fullscreen; the
    /// configured keys toggle fullscreen and the panes, resize the panes, and run the folder,
    /// group, settings, help and quit commands when they are available.
    pub(crate) fn window_shortcut(&self, context: &egui::Context) -> Option<Command> {
        if self.layout.fullscreen && context.input(|input| input.key_pressed(egui::Key::Escape)) {
            return Some(Command::ToggleFullscreen);
        }
        [
            (ShortcutAction::ToggleFullscreen, Command::ToggleFullscreen),
            (ShortcutAction::ToggleBrowser, Command::ToggleBrowser),
            (ShortcutAction::TogglePreview, Command::TogglePreview),
            (
                ShortcutAction::PreviewWider,
                Command::ResizePane(Pane::Preview, 1),
            ),
            (
                ShortcutAction::PreviewNarrower,
                Command::ResizePane(Pane::Preview, -1),
            ),
            (
                ShortcutAction::BrowserWider,
                Command::ResizePane(Pane::Browser, 1),
            ),
            (
                ShortcutAction::BrowserNarrower,
                Command::ResizePane(Pane::Browser, -1),
            ),
            (ShortcutAction::OpenFolder, Command::OpenFolder),
            (ShortcutAction::ScanPhotos, Command::ScanPhotos),
            (ShortcutAction::SyncNow, Command::SyncNow),
            (ShortcutAction::OpenSettings, Command::Settings),
            (ShortcutAction::CloseFolder, Command::CloseFolder),
            (ShortcutAction::Quit, Command::Quit),
            (ShortcutAction::GroupSelected, Command::GroupSelected),
            (ShortcutAction::UngroupSelected, Command::UngroupSelected),
            (ShortcutAction::ShortcutHelp, Command::Shortcuts),
        ]
        .into_iter()
        .find(|(action, command)| {
            crate::settings_window::shortcut_pressed(context, &self.settings.shortcuts, *action)
                && self.command_state(*command).is_ok()
        })
        .map(|(_, command)| command)
    }

    pub(crate) fn set_fullscreen(&mut self, on: bool, context: &egui::Context) {
        let previous = self.navigation_view();
        self.layout.fullscreen = on;
        if self.navigation_view() != previous && self.folder.is_some() {
            self.grid.invalidate();
            if let Some(photo) = &self.selected_photo {
                self.grid.follow(photo);
                if !on
                    && let Some(id) = &photo.stack_id
                    && self
                        .group_summaries
                        .get(id)
                        .is_some_and(|group| group.collapsed)
                {
                    self.group_children
                        .insert(id.clone(), crate::record_key(photo));
                }
            }
            self.reload_around_displayed();
        }
        self.layout.reveals = [Reveal::default(); 4];
        self.layout.hovered = [false; 4];
        self.layout.shown = [false; 4];
        self.layout.jobs = Reveal::default();
        self.layout.jobs_hovered = false;
        self.layout.jobs_visible = false;
        self.layout.pointer_active_at = None;
        context.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    /// Hides the pointer after the configured idle time in fullscreen; any pointer input
    /// (move, button, wheel, touch) shows it again. Call after every fullscreen widget, so no
    /// widget's hover cursor replaces the hidden one.
    fn hide_idle_pointer(&mut self, context: &egui::Context) {
        let (now, active) = context.input(|input| (input.time, pointer_input(input)));
        let since = match self.layout.pointer_active_at {
            Some(at) if !active => at,
            _ => now,
        };
        self.layout.pointer_active_at = Some(since);
        let idle_limit = f64::from(self.settings.viewer.hide_pointer_secs);
        if idle_limit == 0.0 {
            return;
        }
        let left = idle_limit - (now - since);
        if left <= 0.0 {
            context.set_cursor_icon(egui::CursorIcon::None);
        } else {
            context.request_repaint_after(Duration::from_secs_f64(left));
        }
    }

    /// Fullscreen: the photo fills the window and only its rating and Keep stay visible unless
    /// a panel is pinned. Panels float over the photo (never taking its space), appear near
    /// their home edge, can be dragged anywhere by their title, and hide after the delay.
    pub(crate) fn fullscreen_ui(
        &mut self,
        ui: &mut egui::Ui,
        jobs_rect: Option<egui::Rect>,
    ) -> PreviewActions {
        let mut actions = PreviewActions::default();
        let context = ui.ctx().clone();
        let screen = ui.max_rect();
        self.check_grid_listing(&context);
        self.ensure_grid_index(&context);
        let delay = self.layout.hide_delay;
        let mut visible = [false; 4];
        for panel in FullscreenPanel::ALL {
            let wanted =
                pointer_near(&context, screen, panel.edge()) || self.layout.hovered[panel.index()];
            let mode = self.layout.panel(panel);
            visible[panel.index()] = update_reveal(
                &mut self.layout.reveals[panel.index()],
                mode,
                wanted,
                delay,
                &context,
            );
        }
        self.layout.shown = visible;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(egui::Color32::BLACK))
            .show(ui, |ui| {
                let area = ui.available_size();
                self.viewer_image(ui, area, false, &mut actions);
                if self.presented_photo.is_none() && self.selected_review.is_none() {
                    if let Some(error) = &self.image_error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    } else if self.selected_photo.is_none() {
                        ui.label("No photo displayed. Press Esc to leave fullscreen.");
                    }
                }
            });
        let mut hovered = [false; 4];
        let mut pin_clicked = None;
        for panel in FullscreenPanel::ALL {
            if !visible[panel.index()] {
                continue;
            }
            let pinned = self.layout.panel(panel) == PanelMode::Pinned;
            let frame = panel_frame(ui.style(), self.layout.opacity[panel.index()]);
            let id = self.layout.panel_area_id(panel);
            let mut bounds = screen;
            if panel == FullscreenPanel::Status
                && let Some(jobs) = jobs_rect
            {
                bounds.max.y = (jobs.top() - 4.0).max(bounds.top());
            }
            let (pivot, home) = panel.home(bounds);
            let mut area = egui::Area::new(id)
                .pivot(pivot)
                .default_pos(home)
                .movable(true)
                .constrain(true)
                .order(egui::Order::Foreground);
            if panel == FullscreenPanel::Status {
                area = area.constrain_to(bounds);
                // Follow the bottom boundary without resetting a position the user dragged to.
                if let Some(previous) = self.layout.status_bottom
                    && let Some(position) =
                        egui::AreaState::load(&context, id).and_then(|state| state.pivot_pos)
                    && (position.y - previous).abs() <= 1.0
                {
                    area = area.current_pos(egui::pos2(position.x, home.y));
                }
                self.layout.status_bottom = Some(home.y);
            }
            let response = area
                .show(&context, |ui| {
                    frame.show(ui, |ui| {
                        if panel == FullscreenPanel::Filmstrip {
                            ui.set_width(
                                (screen.width() - 32.0).clamp(1.0, 9.0 * FILMSTRIP_TILE[0]),
                            );
                        }
                        if panel_header(ui, panel, pinned) {
                            pin_clicked = Some(panel);
                        }
                        match panel {
                            FullscreenPanel::Filmstrip => self.filmstrip(ui, &mut actions),
                            FullscreenPanel::Exif => {
                                ui.set_width(crate::appearance::text_units(
                                    ui.ctx(),
                                    EXIF_PANE_WIDTH,
                                ));
                                self.exif_pane(ui);
                            }
                            FullscreenPanel::Status => self.status_strip(ui, &mut actions),
                            FullscreenPanel::InfoBar => self.info_bar(ui),
                        }
                    })
                })
                .response;
            hovered[panel.index()] = response.contains_pointer();
        }
        self.layout.hovered = hovered;
        if let Some(panel) = pin_clicked {
            self.layout.toggle_pin(panel);
        }
        self.hide_idle_pointer(&context);
        actions
    }

    /// The chosen photo information, values separated by tabs, over the chosen rows.
    pub(super) fn info_bar(&self, ui: &mut egui::Ui) {
        let Some(photo) = self
            .presented_photo
            .as_ref()
            .map(|shown| &shown.photo)
            .or(self.selected_photo.as_ref())
        else {
            ui.weak("No photo displayed");
            return;
        };
        let rows = info_rows(photo, self.layout.info_fields, self.layout.info_rows);
        if rows.is_empty() {
            ui.weak("None of the chosen information is known for this photo");
        }
        for row in rows {
            ui.add(egui::Label::new(row).extend());
        }
    }

    /// Photos around the displayed one in the navigation sequence, from the sliding preview
    /// window or the grid's thumbnails; nothing is decoded just for the strip.
    pub(crate) fn filmstrip_photos(&self) -> Vec<ReviewablePhoto> {
        let Some(selected) = &self.selected_photo else {
            return Vec::new();
        };
        let list: Vec<&ReviewablePhoto> = self
            .neighbours_before
            .iter()
            .chain(&self.photo_page)
            .chain(&self.neighbours_after)
            .collect();
        let Some(current) = list.iter().position(|photo| same_record(photo, selected)) else {
            return vec![selected.clone()];
        };
        filmstrip_range(
            list.len(),
            current,
            usize::from(self.settings.neighbor_previews).max(1),
        )
        .map(|index| list[index].clone())
        .collect()
    }

    pub(super) fn filmstrip(&self, ui: &mut egui::Ui, actions: &mut PreviewActions) {
        let focus_id = ui.make_persistent_id("filmstrip-focus");
        let pass = ui.ctx().cumulative_pass_nr();
        egui::ScrollArea::horizontal()
            .id_salt("filmstrip")
            .auto_shrink([false, true])
            .animated(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for photo in self.filmstrip_photos() {
                        let key = preview_key(&photo);
                        let texture = self
                            .nearby
                            .ready(&key)
                            .map(|cached| cached.texture.clone())
                            .or_else(|| self.grid.textures.get(&key).cloned());
                        let current = self
                            .selected_photo
                            .as_ref()
                            .is_some_and(|selected| same_record(selected, &photo));
                        let response = match texture {
                            Some(texture) => {
                                let size = texture.size_vec2();
                                let scale = (FILMSTRIP_TILE[0] / size.x)
                                    .min(FILMSTRIP_TILE[1] / size.y)
                                    .min(1.0);
                                ui.add(
                                    egui::Image::new(&texture)
                                        .fit_to_exact_size(size * scale)
                                        .sense(egui::Sense::click()),
                                )
                            }
                            None => ui.add_sized(FILMSTRIP_TILE, egui::Button::new("...")),
                        };
                        if current {
                            // Recenter on reveal, navigation or a change in thumbnail widths,
                            // but leave manual scrolling alone between those events.
                            let center = response.rect.center().x - ui.max_rect().left();
                            let target = egui::Id::new((
                                &key,
                                center.round() as i32,
                                ui.clip_rect().width().round() as i32,
                            ));
                            let previous = ui.data_mut(|data| {
                                let previous = data.get_temp::<(u64, egui::Id)>(focus_id);
                                data.insert_temp(focus_id, (pass, target));
                                previous
                            });
                            if previous != Some((pass.saturating_sub(1), target)) {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            ui.painter().rect_stroke(
                                response.rect,
                                2.0,
                                ui.visuals().selection.stroke,
                                egui::StrokeKind::Inside,
                            );
                        }
                        let response = response.on_hover_text(format!(
                            "{}  {}{}",
                            photo.relative_path,
                            stars(photo.rating),
                            if photo.tagged { "  Keep" } else { "" }
                        ));
                        if response.clicked() && !current {
                            actions.show = Some(photo);
                        }
                    }
                });
            });
    }

    pub(super) fn exif_pane(&self, ui: &mut egui::Ui) {
        ui.strong("Photo details");
        let Some(photo) = self
            .presented_photo
            .as_ref()
            .map(|shown| &shown.photo)
            .or(self.selected_photo.as_ref())
        else {
            ui.weak("No photo displayed");
            return;
        };
        let unknown = || "Unknown".to_owned();
        let exposure = &photo.exposure;
        egui::Grid::new("fullscreen-exif-grid")
            .num_columns(2)
            .show(ui, |ui| {
                let mut row = |label: &str, value: String| {
                    ui.label(label);
                    ui.label(value);
                    ui.end_row();
                };
                row("File", photo.relative_path.clone());
                row(
                    "Captured",
                    photo.capture_time.as_ref().map_or_else(unknown, |time| {
                        match &photo.capture_subsec {
                            Some(subsec) => format!("{time}.{subsec}"),
                            None => time.clone(),
                        }
                    }),
                );
                row("Camera", photo.camera_model.clone().unwrap_or_else(unknown));
                row(
                    "ISO",
                    exposure.iso.map_or_else(unknown, |iso| iso.to_string()),
                );
                row(
                    "Shutter",
                    exposure
                        .shutter_text()
                        .map_or_else(unknown, |value| format!("{value} s")),
                );
                row(
                    "Aperture",
                    exposure
                        .aperture_text()
                        .map_or_else(unknown, |value| format!("f/{value}")),
                );
                row(
                    "Focal length",
                    exposure
                        .focal_length_text()
                        .map_or_else(unknown, |value| format!("{value} mm")),
                );
                row("Rating", stars(photo.rating));
                row("Keep", if photo.tagged { "Yes" } else { "No" }.into());
                if let Some(shown) = &self.presented_photo {
                    row(
                        "Embedded preview",
                        format!("{} x {} px", shown.source_size[0], shown.source_size[1]),
                    );
                }
            });
    }

    pub(super) fn status_strip(&self, ui: &mut egui::Ui, actions: &mut PreviewActions) {
        use turbocull_core::settings::status_bar::{StatusElement, StatusRow, StatusSide};
        let controls = ui.horizontal_wrapped(|ui| {
            actions.previous |= ui
                .add_enabled(self.selected_photo.is_some(), egui::Button::new("<"))
                .on_hover_text("Previous photo")
                .clicked();
            actions.next |= ui
                .add_enabled(self.selected_photo.is_some(), egui::Button::new(">"))
                .on_hover_text("Next photo")
                .clicked();
            let editable = self.displayed_editable();
            let shown = self.presented_photo.as_ref().map(|shown| &shown.photo);
            ui.add_enabled_ui(editable, |ui| {
                let rating = shown.map_or(0, |photo| photo.rating);
                for value in 0..=5 {
                    if ui
                        .selectable_label(rating == value, value.to_string())
                        .clicked()
                    {
                        actions.decision = Some(PhotoDecision::Rating(value));
                    }
                }
                let tagged = shown.is_some_and(|photo| photo.tagged);
                let mut keep = tagged;
                if ui.checkbox(&mut keep, "Keep").changed() {
                    actions.decision = Some(PhotoDecision::Tagged(keep));
                }
            });
            ui.separator();
            for (label, command) in [
                ("Fit", Command::ZoomFit),
                ("100%", Command::ZoomActual),
                ("-", Command::ZoomOut),
                ("+", Command::ZoomIn),
            ] {
                if ui
                    .add_enabled(
                        self.command_state(command).is_ok(),
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    actions.command = Some(command);
                }
            }
            ui.separator();
            if ui
                .button("Exit Fullscreen")
                .on_hover_text("Esc or F11")
                .clicked()
            {
                actions.command = Some(Command::ToggleFullscreen);
            }
        });
        ui.scope(|ui| {
            ui.set_width(controls.response.rect.width());
            crate::appearance::fixed_rows(ui, "fullscreen-status-details", 2, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(photo) = &self.selected_photo {
                        ui.strong(&photo.relative_path);
                        for element in self
                            .settings
                            .status_bar
                            .shown(StatusRow::Folder, StatusSide::Left)
                        {
                            if element == StatusElement::Position {
                                if let Some(count) = self.grid.photo_count() {
                                    ui.weak(self.position_text(count));
                                }
                            } else if let Some(text) = self.group_position_text(element) {
                                ui.weak(text);
                            }
                        }
                    }
                    if let Some(shown) = &self.presented_photo {
                        let size = self
                            .inspection
                            .as_ref()
                            .filter(|image| image.key == preview_key(&shown.photo))
                            .map_or(shown.texture.size(), |image| image.texture.size());
                        self.detail_status(ui, size);
                        if let Some(status) = self
                            .displayed_texture()
                            .and_then(|(id, _)| self.peaking_status(id))
                        {
                            ui.weak(status).on_hover_text(ANALYSIS_NOTE);
                        }
                    } else if let Some(error) = &self.image_error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.weak(self.edit_target_text());
                });
            });
        });
    }
}

fn pointer_input(input: &egui::InputState) -> bool {
    input.pointer.any_down()
        || input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::PointerMoved(_)
                    | egui::Event::MouseMoved(_)
                    | egui::Event::PointerButton { .. }
                    | egui::Event::MouseWheel { .. }
                    | egui::Event::Touch { .. }
            )
        })
}
