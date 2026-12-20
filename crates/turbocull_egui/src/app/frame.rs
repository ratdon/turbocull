//! The frame loop: polls background work, draws every window and panel, collects what the
//! user asked for in [`FrameActions`], and applies at most one of those requests per frame.

use crate::commands::{Command, Tool};
use crate::*;
use turbocull_egui::scan_grid_trace::TraceTimer;

pub(super) fn toggle_pause(token: &CancellationToken) {
    if token.is_paused() {
        token.resume();
    } else {
        token.pause();
    }
}

/// What the user asked for while this frame was drawn, applied after drawing.
#[derive(Default)]
pub(crate) struct FrameActions {
    pub(crate) command: Option<commands::Command>,
    pub(crate) toggle_auto_advance: bool,
    pub(crate) start_convert: bool,
    pub(crate) not_now: bool,
    pub(crate) cancel_convert: bool,
    /// The running conversion whose **Cancel** was pressed.
    pub(crate) cancel_conversion: Option<u64>,
    pub(crate) pause_conversion: Option<u64>,
    /// **Show** in the job strip for a conversion's status window.
    pub(crate) show_conversion: Option<u64>,
    /// A conversion's status window was closed; the job keeps running.
    pub(crate) hide_conversion: Option<u64>,
    pub(crate) close_conversion_report: Option<u64>,
    pub(crate) plain: crate::app::plain_jobs::PlainActions,
    pub(crate) cancel_file_job: bool,
    pub(crate) cancel_queued_job: bool,
    pub(crate) toggle_pause: bool,
    pub(crate) wait_close: bool,
    /// **Close After Current Job**: the app close drops the plain-job queue (PLF-18).
    pub(crate) close_after_current: bool,
    pub(crate) force_close: bool,
    pub(crate) cancel_close: bool,
    pub(crate) after_job: crate::app::switch::AfterJobChoice,
    pub(crate) cancel_sync: bool,
    pub(crate) open: bool,
    pub(crate) cancel_scan: bool,
    /// Retry in the folder bar after the folder database could not be reopened.
    pub(crate) retry_database: bool,
    pub(crate) next_review: bool,
    pub(crate) previous_review: bool,
    pub(crate) cancel_review: bool,
    pub(crate) confirm_review: bool,
    pub(crate) bulk_identity: Option<PhotoRecoveryChoice>,
    pub(crate) next_photo: bool,
    pub(crate) previous_photo: bool,
    /// A navigation key went down this frame: `Some(true)` for next.
    pub(crate) key_tapped: Option<bool>,
    /// A grid row key: `Some(true)` moves one row down.
    pub(crate) row_move: Option<bool>,
    /// Skim faster (`true`) or slower.
    pub(crate) skim_change: Option<bool>,
    pub(crate) open_another_folder: bool,
    pub(crate) selected_photo: Option<ReviewablePhoto>,
    pub(crate) selected_review: Option<UnresolvedPhotoAlternative>,
    pub(crate) decision: Option<PhotoDecision>,
    pub(crate) view_change: Option<PhotoView>,
    pub(crate) select: Option<(ReviewablePhoto, grid::SelectMode)>,
    /// Shift+arrow: `Some(true)` extends the selection to the next photo.
    pub(crate) extend: Option<bool>,
    pub(crate) group_toggle: Option<String>,
    pub(crate) group_collapse: Option<(String, bool)>,
    pub(crate) group_drop: Option<grid::GroupDrop>,
    pub(crate) group_action: Option<GroupAction>,
    pub(crate) select_all: bool,
    pub(crate) clear_selection: bool,
    pub(crate) bulk: Option<BulkEdit>,
    pub(crate) resolve_conflict: Option<(PortableConflict, ConflictChoice)>,
    /// `Some(None)` is the first conflict page.
    pub(crate) conflict_page: Option<Option<String>>,
    pub(crate) database_action: Option<SyncAction>,
    pub(crate) xmp_request: Option<XmpAction>,
    pub(crate) xmp_continue: bool,
    pub(crate) xmp_cancel: bool,
    pub(crate) preview: panes::PreviewActions,
    pub(crate) browse: browser::BrowserActions,
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        // Input belongs to the start of the pass, not to the end of preview uploads.
        let input_at = Instant::now();
        let step_ready = ui.ctx().current_pass_index() == 0 && self.can_step_photo();
        let pass_trace = TraceTimer::start().map(|timer| {
            let pass = ui.ctx().cumulative_pass_nr();
            if let Some(begin) = TraceTimer::start() {
                begin.finish("ui.root_begin", format_args!("pass={pass}"));
            }
            (timer, pass)
        });
        if self.pinned_upload.trace_enabled {
            self.pinned_upload.begin_trace_pass(ui.ctx(), input_at);
            if ui.ctx().current_pass_index() == 0 {
                ui.ctx().input(|input| {
                    for event in &input.events {
                        if let eframe::egui::Event::Key {
                            key,
                            pressed,
                            repeat,
                            modifiers,
                            ..
                        } = event
                            && settings_window::is_navigation_key(&self.settings.shortcuts, *key)
                        {
                            let state = match (pressed, repeat) {
                                (false, _) => "release",
                                (true, true) => "repeat",
                                (true, false) => "press",
                            };
                            self.pinned_upload.trace_timing(
                                input_at,
                                "key",
                                format_args!("key={key:?} state={state} modifiers={modifiers:?}"),
                            );
                        }
                    }
                });
            }
        }
        self.pinned_upload
            .begin_frame(ui.ctx(), frame.wgpu_render_state());
        if appearance::apply_text_scale(ui.ctx(), self.settings.appearance.text_scale()) {
            ui.ctx().request_repaint();
        }
        let group_decision_open = self.group_decision_prompt.is_some();
        self.poll_background(ui, frame);
        let mut act = FrameActions::default();
        if self.convert_dialog && (self.folder.is_some() || self.scanning_path.is_some()) {
            self.convert_dialog_window(ui, &mut act);
        }
        self.close_request_window(ui, &mut act);
        self.tool_dialog_window(ui, &mut act);
        self.conversion_status_windows(ui.ctx(), &mut act);
        self.plain_windows(ui.ctx(), &mut act.plain);
        let jobs_rect = self.background_jobs_panel(ui, &mut act);
        self.apply_job_controls(&act, ui.ctx());
        let shortcuts_on =
            !group_decision_open && !ui.ctx().text_edit_focused() && self.settings_dialog.is_none();
        if self.layout.fullscreen {
            act.preview = self.fullscreen_ui(ui, jobs_rect);
        } else {
            self.main_layout(ui, &mut act);
        }
        self.read_shortcuts(ui, shortcuts_on, &mut act);
        // A layout retry has no new input. Do not advance again on the previous key state.
        let skim_step = if ui.ctx().current_pass_index() == 0 {
            self.update_skimming(
                ui.ctx(),
                shortcuts_on && self.folder.is_some(),
                act.key_tapped,
                input_at,
            )
        } else {
            None
        };
        if let Some(faster) = act.skim_change {
            self.skim_interval_ms = adjust_interval(self.skim_interval_ms, faster);
        }
        self.dispatch(ui, act, step_ready);
        // After any edit above, which applied to the photo displayed when it was processed.
        if let Some(forward) = skim_step
            && self.selected_review.is_none()
        {
            self.step_photo(forward);
            ui.ctx().request_repaint();
        }
        if self.selected_review.is_none()
            && self.image_error.is_none()
            && self.pinned_previews.ram_waiting()
        {
            ui.ctx().request_repaint();
        }
        if let Some((timer, pass)) = pass_trace {
            timer.finish("ui.root_pass", format_args!("pass={pass}"));
        }
    }
}

impl DesktopApp {
    /// Receives finished background work, handles window close, and shows the modal prompts.
    fn poll_background(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        self.stopping_workers.retain(|worker| !worker.is_stopped());
        if !self.stopping_workers.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        self.check_folder_open(ui);
        self.check_scan(ui);
        self.check_sync(ui);
        self.check_job(ui);
        self.check_detached_job(ui.ctx());
        self.check_conversion(ui);
        self.check_plain_jobs(ui.ctx());
        self.check_plain_queue();
        self.check_queued_job();
        self.check_pages(ui.ctx());
        self.check_commits(ui.ctx());
        self.check_database_reopen(ui.ctx());
        self.check_low_memory();
        if self.selected_photo.is_some() {
            ui.ctx()
                .request_repaint_after(crate::grid::MEMORY_PROBE_INTERVAL);
        }
        let drain_trace = TraceTimer::start();
        self.check_previews(ui.ctx());
        if let Some(timer) = drain_trace {
            let pass = ui.ctx().cumulative_pass_nr();
            timer.finish("grid.drain", format_args!("pass={pass}"));
        }
        self.check_browser(ui.ctx());
        self.check_closing(ui.ctx());
        self.open_after_close_when_ready();
        if ui.ctx().input(|input| input.viewport().close_requested()) && !self.app_closing {
            if self.close_after_scan_ends(CloseTarget::App) {
                ui.ctx()
                    .send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
            } else if self.jobs_running() {
                ui.ctx()
                    .send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
                self.close_request = Some(CloseTarget::App);
            } else if self.close_after_sync.is_none()
                && (self.pending_sync.is_some() || self.sync_wanted().is_some())
            {
                ui.ctx()
                    .send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
                self.close_with_final_sync(CloseTarget::App, false, ui.ctx());
            } else if self.close_after_sync.is_none() {
                self.release_folder();
                // The window closes once the folder close ends (plan B5e).
                if self.quit_after_closing() {
                    ui.ctx()
                        .send_viewport_cmd(eframe::egui::ViewportCommand::CancelClose);
                }
            }
        }
        if let Some(target) = self.close_after_jobs
            && !self.close_blocked_by_jobs(target)
        {
            self.close_after_jobs = None;
            self.close_with_final_sync(target, false, ui.ctx());
        }
        let now = Instant::now();
        if ui.ctx().input(|input| {
            !input.events.is_empty() || input.pointer.is_moving() || input.pointer.any_down()
        }) {
            self.last_activity = now;
        }
        if let Some(due) = self.maybe_idle_sync(now) {
            ui.ctx().request_repaint_after(due);
        }
        if let Some(due) = self.maybe_idle_close(now) {
            ui.ctx().request_repaint_after(due);
        }
        self.report_unavailable_drive();
        self.watch_database_wait(ui.ctx(), now);
        self.pause_during_rapid_navigation(now);
        let max_texture_side = ui.ctx().input(|input| input.max_texture_side);
        if let Some(due) = self.update_inspection(now, max_texture_side) {
            ui.ctx().request_repaint_after(due);
        }
        if let Some(due) = self.prepare_analysis(ui.ctx(), frame.wgpu_render_state(), now) {
            ui.ctx().request_repaint_after(due);
        }
        let mut close_without_waiting = false;
        if let Some((_, _, started)) = self.close_after_sync {
            if started.elapsed() >= self.final_sync_wait() {
                close_without_waiting = true;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            crate::native_window::Dialog::new("Publishing folder database", [520.0, 160.0])
                .prompt()
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Publishing decisions to the folder database before closing. Every decision is already saved on this computer.");
                    });
                    close_without_waiting |= ui.button("Close Without Waiting").clicked();
                });
        }
        if close_without_waiting {
            self.close_without_waiting(ui.ctx());
        }
        self.quit_waiting_window(ui.ctx());
        // Show large preview prompt if needed (design Section 5.5, option 1).
        self.large_preview_prompt_window(ui.ctx());
        self.pinned_preview_window(ui.ctx());
        self.very_large_window(ui.ctx());
        if !self.retained_checked {
            self.retained_checked = true;
            self.check_retained_sessions();
        }
        if self.retained_prompt {
            self.retained_sessions_window(ui.ctx());
        }
        self.collision_window(ui.ctx());
        self.scan_switch_window(ui.ctx());
        self.scan_copies_window(ui.ctx());
        self.decision_window(ui.ctx());
        self.group_decision_window(ui.ctx());
        self.bulk_identity_window(ui.ctx());
        self.earlier_state_window(ui.ctx());
        self.unpublished_window(ui.ctx());
        self.discard_window(ui.ctx());
        self.conversion_collision_window(ui.ctx());
        self.create_folder_window(ui.ctx());
        self.destination_unavailable_window(ui.ctx());
        self.settings_window(ui.ctx());
        self.help_window(ui.ctx());
        self.problems_window(ui.ctx());
        self.blocking_failure_window(ui.ctx());
    }

    /// Pause, cancel and close answers from the job bar, applied before the panels are drawn.
    fn apply_job_controls(&mut self, act: &FrameActions, context: &eframe::egui::Context) {
        if act.close_after_current {
            self.drop_plain_queue();
        }
        if act.wait_close || act.close_after_current || act.force_close {
            self.resolve_close(true, act.force_close);
        } else if act.cancel_close {
            self.resolve_close(false, false);
        }
        self.apply_after_job(act.after_job, context);
        if act.cancel_convert && self.convert_queued.is_some() {
            self.drop_queued_conversion("Queued JPEG conversion cancelled.");
        }
        if let Some(id) = act.cancel_conversion {
            self.cancel_conversion(id);
        } else if let Some(id) = act.pause_conversion
            && self.close_after_jobs.is_none()
            && let Some(job) = self.conversions.iter().find(|job| job.id == id)
        {
            toggle_pause(&job.cancellation);
        }
        if let Some(id) = act.show_conversion {
            self.show_conversion(id);
        }
        if let Some(id) = act.hide_conversion {
            self.hide_conversion(id);
        }
        if let Some(id) = act.close_conversion_report {
            self.close_conversion_report(id);
        }
        self.apply_plain(act.plain);
        if act.cancel_queued_job {
            self.drop_queued_job("you cancelled it.");
        }
        if act.cancel_file_job
            && let Some(token) = &self.job_cancellation
        {
            token.cancel();
        } else if act.toggle_pause
            && self.close_after_jobs.is_none()
            && self.destination_unavailable_path.is_none()
            && let Some(token) = &self.job_cancellation
        {
            toggle_pause(token);
        }
        if act.start_convert {
            self.begin_conversion();
        } else if act.not_now {
            self.convert_dialog = false;
        }
    }

    /// The windowed layout: command bar with the view menus, status bar, side panes, an
    /// optional review panel and the grid.
    fn main_layout(&mut self, ui: &mut eframe::egui::Ui, act: &mut FrameActions) {
        eframe::egui::Panel::top("commands").show(ui, |ui| {
            // Keep a command a dialog drawn earlier this frame already asked for.
            act.command = self.menu_bar(ui).or(act.command.take());
            ui.horizontal(|ui| {
                act.command = self.toolbar(ui).or(act.command.take());
                // Filter and Sort show before a folder opens and during its scan; the first
                // listing uses the choice (bugs-2026-11-11 item a).
                ui.separator();
                self.view_menus(ui, act);
            });
            self.folder_header(ui, act);
            ui.add_space(2.0);
        });
        self.status_bar(ui, act);
        if self.layout.preview_open && self.layout.preview_detached {
            let context = ui.ctx().clone();
            act.preview.merge(self.detached_preview(&context));
        }
        let (browser_actions, pane_actions) = self.show_side_panes(ui);
        act.browse = browser_actions;
        act.preview.merge(pane_actions);
        eframe::egui::CentralPanel::default().show(ui, |ui| {
            if self.review_panel_open() {
                let height = ui.available_height();
                let panel_min = crate::appearance::text_units(ui.ctx(), CONTROLS_MIN_HEIGHT);
                let panel_max = (height - GRID_MIN_HEIGHT).max(panel_min);
                eframe::egui::Panel::top("review")
                    .resizable(true)
                    .default_size((height * 0.4).clamp(panel_min, panel_max))
                    .size_range(panel_min..=panel_max)
                    .show(ui, |ui| {
                        eframe::egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.review_panel(ui, act));
                    });
            }
            self.grid_area(ui, act);
        });
    }

    /// Keyboard shortcuts for decisions, navigation, skimming and layout.
    fn read_shortcuts(
        &mut self,
        ui: &mut eframe::egui::Ui,
        shortcuts_on: bool,
        act: &mut FrameActions,
    ) {
        if self.folder.is_some() && shortcuts_on {
            let keys_target_selection = self.selected_review.is_none() && self.has_targets();
            if self.displayed_editable() || keys_target_selection {
                let tagged = self
                    .presented_photo
                    .as_ref()
                    .is_some_and(|shown| shown.photo.tagged);
                for value in 0..=5 {
                    if settings_window::shortcut_pressed(
                        ui.ctx(),
                        &self.settings.shortcuts,
                        ShortcutAction::Rate(value),
                    ) {
                        if keys_target_selection {
                            act.bulk = Some(BulkEdit::Rating(value));
                        } else {
                            act.decision = Some(PhotoDecision::Rating(value));
                        }
                    }
                }
                if settings_window::shortcut_pressed(
                    ui.ctx(),
                    &self.settings.shortcuts,
                    ShortcutAction::ToggleKeep,
                ) {
                    if keys_target_selection {
                        act.bulk = Some(BulkEdit::ToggleKeep);
                    } else {
                        act.decision = Some(PhotoDecision::Tagged(!tagged));
                    }
                }
            }
            let pressed = |action| {
                settings_window::shortcut_pressed(ui.ctx(), &self.settings.shortcuts, action)
            };
            let tapped = |action| {
                settings_window::shortcut_tapped(ui.ctx(), &self.settings.shortcuts, action)
            };
            // Auto-repeat events are ignored: a held key is paced by `update_skimming`.
            if ui.ctx().current_pass_index() == 0 {
                act.key_tapped = if tapped(ShortcutAction::Previous) {
                    Some(false)
                } else if tapped(ShortcutAction::Next) {
                    Some(true)
                } else {
                    None
                };
            }
            act.previous_photo |= act.key_tapped == Some(false);
            act.next_photo |= act.key_tapped == Some(true);
            // Row keys repeat while held; they act on the grid, so not in fullscreen.
            if !self.layout.fullscreen && self.selected_review.is_none() {
                if pressed(ShortcutAction::PreviousRow) {
                    act.row_move = Some(false);
                } else if pressed(ShortcutAction::NextRow) {
                    act.row_move = Some(true);
                }
            }
            let shifted = |action| {
                settings_window::shortcut_tapped_shifted(ui.ctx(), &self.settings.shortcuts, action)
            };
            // A zoomed photo pans with Shift+arrows; at fit they extend the selection (owner
            // decision 2026-10-14 (c)).
            if self.zoom.is_fit() {
                if shifted(ShortcutAction::Previous) {
                    act.extend = Some(false);
                } else if shifted(ShortcutAction::Next) {
                    act.extend = Some(true);
                }
            }
            let key_with = |wanted: eframe::egui::Key, command: bool| {
                ui.ctx().input(|input| {
                    input.events.iter().any(|event| {
                        matches!(event, eframe::egui::Event::Key { key, pressed: true, modifiers, .. }
                            if *key == wanted
                                && !modifiers.shift
                                && !modifiers.alt
                                && modifiers.command == command)
                    })
                })
            };
            let (select_all, escape) = (
                key_with(eframe::egui::Key::A, true),
                key_with(eframe::egui::Key::Escape, false),
            );
            act.select_all |= select_all && self.selected_review.is_none();
            // In fullscreen Esc leaves fullscreen first.
            act.clear_selection |= escape && !self.layout.fullscreen && self.has_targets();
            for (action, command) in [
                (
                    ShortcutAction::RenameDialog,
                    Command::OpenTool(Tool::Rename),
                ),
                (ShortcutAction::CopyDialog, Command::OpenTool(Tool::Copy)),
                (ShortcutAction::MoveDialog, Command::OpenTool(Tool::Move)),
                (ShortcutAction::ConvertDialog, Command::ConvertFolder),
                (
                    ShortcutAction::TimezoneDialog,
                    Command::OpenTool(Tool::Timezone),
                ),
                (ShortcutAction::RotateClockwise, Command::RotateClockwise),
            ] {
                if pressed(action) && self.command_state(command).is_ok() {
                    act.command = act.command.or(Some(command));
                }
            }
            act.toggle_auto_advance |= pressed(ShortcutAction::AutoAdvanceToggle);
            for (action, faster) in [
                (ShortcutAction::SkimFaster, true),
                (ShortcutAction::SkimSlower, false),
            ] {
                if pressed(action) {
                    act.skim_change = Some(faster);
                }
            }
            if pressed(ShortcutAction::PeakingToggle) {
                act.command = act.command.or(Some(commands::Command::TogglePeaking));
            }
            if pressed(ShortcutAction::HistogramToggle) {
                act.command = act.command.or(Some(commands::Command::ToggleHistogram));
            }
            if self.selected_review.is_none()
                && act.view_change.is_none()
                && pressed(ShortcutAction::StackToggle)
            {
                let mut view = self.photo_view;
                view.stacks = !view.stacks;
                act.view_change = Some(view);
            }
        }
        if shortcuts_on && act.command.is_none() {
            act.command = self.window_shortcut(ui.ctx());
        }
    }

    /// Applies the first request of this frame, in a fixed order.
    fn dispatch(&mut self, ui: &mut eframe::egui::Ui, act: FrameActions, step_ready: bool) {
        let FrameActions {
            mut command,
            toggle_auto_advance,
            cancel_sync,
            open,
            cancel_scan,
            retry_database,
            next_review,
            previous_review,
            mut cancel_review,
            confirm_review,
            bulk_identity,
            mut next_photo,
            mut previous_photo,
            row_move,
            mut open_another_folder,
            mut selected_photo,
            selected_review,
            mut decision,
            view_change,
            select,
            extend,
            group_toggle,
            group_collapse,
            group_drop,
            group_action,
            select_all,
            clear_selection,
            mut bulk,
            resolve_conflict,
            conflict_page,
            database_action,
            xmp_request,
            xmp_continue,
            xmp_cancel,
            preview,
            browse,
            ..
        } = act;
        previous_photo |= preview.previous;
        next_photo |= preview.next;
        open_another_folder |= preview.open_another_folder;
        cancel_review |= preview.cancel_review;
        if preview.decision.is_some() {
            decision = preview.decision;
        }
        if preview.bulk.is_some() {
            bulk = preview.bulk;
        }
        if preview.show.is_some() {
            selected_photo = preview.show;
        }
        command = preview.command.or(command);
        if let Some(command) = command {
            if step_ready || !matches!(command, Command::Previous | Command::Next) {
                self.run_command(command, ui.ctx());
            }
        } else if let Some(path) = browse.open {
            self.open_from_browser(path, ui.ctx());
            ui.ctx().request_repaint();
        } else if open_another_folder {
            if self.request_close(CloseTarget::Folder) {
                self.close_with_final_sync(CloseTarget::Folder, open_another_folder, ui.ctx());
            }
        } else if let Some(action) = xmp_request {
            self.begin_xmp(action);
            ui.ctx().request_repaint();
        } else if xmp_continue {
            self.continue_xmp();
            ui.ctx().request_repaint();
        } else if xmp_cancel {
            self.xmp_confirm = None;
        } else if cancel_scan {
            if let Some(cancellation) = &self.scan_cancellation {
                cancellation.cancel();
            }
            ui.ctx().request_repaint();
        } else if retry_database {
            self.retry_folder_database();
            ui.ctx().request_repaint();
        } else if cancel_sync {
            if let Some(cancellation) = &self.sync_cancellation {
                cancellation.cancel();
            }
            ui.ctx().request_repaint();
        } else if let Some(action) = database_action {
            self.begin_database_action(action);
            ui.ctx().request_repaint();
        } else if let Some((conflict, choice)) = resolve_conflict {
            self.resolve_conflict(conflict, choice, ui.ctx());
            ui.ctx().request_repaint();
        } else if let Some(after) = conflict_page {
            self.refresh_conflicts(after);
            ui.ctx().request_repaint();
        } else if cancel_review {
            self.clear_review_selection();
            ui.ctx().request_repaint();
        } else if let Some(choice) = bulk_identity {
            self.ask_bulk_identity(choice);
            ui.ctx().request_repaint();
        } else if confirm_review {
            self.confirm_review();
            ui.ctx().request_repaint();
        } else if previous_review {
            self.previous_review_page();
            ui.ctx().request_repaint();
        } else if next_review {
            self.next_review_page();
            ui.ctx().request_repaint();
        } else if let Some(alternative) = selected_review {
            self.select_review(alternative);
            ui.ctx().request_repaint();
        } else if let Some(view) = view_change {
            self.apply_view(view);
            ui.ctx().request_repaint();
        } else if select_all {
            self.select_all_in_view();
        } else if clear_selection {
            self.clear_selection();
        } else if let Some(id) = group_toggle {
            self.toggle_group(id);
        } else if let Some((id, collapsed)) = group_collapse {
            self.set_group_collapsed(&id, collapsed);
            ui.ctx().request_repaint();
        } else if let Some(drop) = group_drop {
            self.drop_on_group(drop);
            ui.ctx().request_repaint();
        } else if let Some(action) = group_action {
            self.change_groups(action);
            ui.ctx().request_repaint();
        } else if let Some((photo, mode)) = select {
            self.select_in_grid(photo, mode);
            ui.ctx().request_repaint();
        } else if let Some(edit) = bulk {
            self.edit_selection(edit);
            ui.ctx().request_repaint();
        } else if let Some(forward) = extend {
            self.extend_selection(forward);
            ui.ctx().request_repaint();
        } else if previous_photo || next_photo {
            if step_ready {
                self.step_photo(!previous_photo);
                ui.ctx().request_repaint();
            }
        } else if let Some(forward) = row_move {
            self.move_row(forward);
            ui.ctx().request_repaint();
        } else if let Some(photo) = selected_photo {
            self.show_from_grid(photo);
            ui.ctx().request_repaint();
        } else if let Some(decision) = decision {
            if self.edit_presented(decision) && self.settings.auto_advance && self.can_step_photo()
            {
                self.move_photo(true);
            }
            ui.ctx().request_repaint();
        } else if toggle_auto_advance {
            self.settings.auto_advance = !self.settings.auto_advance;
        } else if open {
            self.open_folder();
            ui.ctx().request_repaint();
        }
    }
}
