//! Frame-level windows and panels: the conversion form, the close question and the
//! background-jobs bar.

use super::frame::FrameActions;
use super::templates::{template_field, uses_sequence};
use crate::pickers::{CONVERT_SOURCE, CONVERT_TARGET};
use crate::*;
use turbocull_core::recent_templates::TemplateKind;

/// Narrowest form and help panes beside the help-pane splitter, in text units (design 13.4).
/// The form's widest row (Size: list, number and default hint after the "When a name is
/// taken" label column) needs about 36.
const FORM_MIN: f32 = 37.0;
const HELP_MIN: f32 = 15.5;
/// Total width of both panes: narrowest, and widest in an embedded window (text units).
const TOTAL_MIN: f32 = 43.0;
const EMBEDDED_TOTAL_MAX: f32 = 74.0;
/// Pane height limits (text units).
const HEIGHT_MIN: f32 = 12.0;
const EMBEDDED_HEIGHT_MAX: f32 = 43.0;
/// First help width limits, and the form's label column and field limits (text units).
const HELP_FIRST: (f32, f32) = (17.5, 26.0);
const LABEL_COLUMN: f32 = 19.0;
const FIELD: (f32, f32) = (11.0, 24.5);
/// Room taken by the splitter and the help pane's frame.
const SPLIT_GAP: f32 = 24.0;
const SPLITTER_WIDTH: f32 = 8.0;
/// Room beside a job progress bar for pause and cancel, in text units.
pub(super) const JOB_BUTTONS: f32 = 9.0;
/// Extra room for **Show** beside a conversion whose status window is closed.
pub(super) const SHOW_BUTTON: f32 = 5.0;
pub(super) const PROGRESS_MIN: f32 = 6.0;

pub(super) fn pause_button(ui: &mut eframe::egui::Ui, token: &CancellationToken) -> bool {
    use eframe::egui::{Button, Shape, Stroke, WidgetInfo, WidgetType, vec2};
    let paused = token.is_paused();
    let label = if paused { "Resume" } else { "Pause" };
    let size = ui.spacing().interact_size.y;
    let button = ui.add_enabled(
        !token.is_cancelled(),
        Button::new("").min_size(vec2(size, size)),
    );
    button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, button.enabled(), label));
    let color = ui.style().interact(&button).fg_stroke.color;
    let center = button.rect.center();
    let r = size * 0.28;
    if paused {
        ui.painter().add(Shape::convex_polygon(
            vec![
                center + vec2(-r * 0.7, -r),
                center + vec2(r, 0.0),
                center + vec2(-r * 0.7, r),
            ],
            color,
            Stroke::NONE,
        ));
    } else {
        for x in [-0.45, 0.45] {
            ui.painter().line_segment(
                [center + vec2(x * r, -r), center + vec2(x * r, r)],
                Stroke::new(r * 0.55, color),
            );
        }
    }
    button
        .on_hover_text(if paused {
            "Resume job"
        } else {
            "Pause at the next safe point; folders stay locked"
        })
        .clicked()
}

/// Keep both columns of a conditional form row in place without drawing or enabling it.
pub(super) fn empty_form_row(ui: &mut eframe::egui::Ui, label: &str) {
    use eframe::egui;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(label.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    });
    ui.allocate_space(egui::vec2(width, 0.0));
    ui.allocate_space(egui::vec2(0.0, crate::appearance::control_row_height(ui)));
}

/// Sizes of the conversion and Tools windows' two scrolling panes, in points.
pub(super) struct PaneLayout {
    pub(super) form: f32,
    pub(super) help: f32,
    /// Narrowest and widest help pane; the widest leaves the form `FORM_MIN`.
    help_min: f32,
    help_max: f32,
    /// One text unit when the layout was made.
    em: f32,
    /// Width of the text fields in the form.
    pub(super) field: f32,
    /// Height of both panes.
    pub(super) height: f32,
}

fn help_width_id(dialog: &str) -> eframe::egui::Id {
    eframe::egui::Id::new(("help-pane-width", dialog))
}

/// Conversion and Tools window layout. A native window lays out in its own size; an embedded
/// one in the main window's size less its toolbars. The help pane keeps the width the user
/// dragged it to in `dialog` (for the session, in text units), within what the window leaves.
pub(super) fn convert_layout(context: &eframe::egui::Context, dialog: &str) -> PaneLayout {
    let em = crate::appearance::em(context);
    let screen = context.content_rect();
    let (total, height) = if context.embed_viewports() {
        (
            (screen.width() - 60.0).clamp(TOTAL_MIN * em, EMBEDDED_TOTAL_MAX * em),
            (screen.height() - 320.0).clamp(HEIGHT_MIN * em, EMBEDDED_HEIGHT_MAX * em),
        )
    } else {
        (
            (screen.width() - 40.0).max(TOTAL_MIN * em),
            (screen.height() - 110.0).max(HEIGHT_MIN * em),
        )
    };
    let help_min = HELP_MIN * em;
    let help_max = (total - FORM_MIN * em - SPLIT_GAP).max(help_min);
    let help = context
        .data(|data| data.get_temp::<f32>(help_width_id(dialog)))
        .map_or_else(
            || (total * 0.36).clamp(HELP_FIRST.0 * em, HELP_FIRST.1 * em),
            |units| units * em,
        )
        .clamp(help_min, help_max);
    let form = total - help - SPLIT_GAP;
    let field = (form - LABEL_COLUMN * em).clamp(FIELD.0 * em, FIELD.1 * em);
    PaneLayout {
        form,
        help,
        help_min,
        help_max,
        em,
        field,
        height,
    }
}

/// The handle between the form and the help pane: dragging it left widens the help.
pub(super) fn help_splitter(ui: &mut eframe::egui::Ui, dialog: &str, layout: &PaneLayout) {
    let (rect, response) = ui.allocate_exact_size(
        eframe::egui::vec2(SPLITTER_WIDTH, layout.height),
        eframe::egui::Sense::drag(),
    );
    response.widget_info(|| {
        eframe::egui::WidgetInfo::labeled(eframe::egui::WidgetType::Other, true, "Resize help pane")
    });
    let response = response
        .on_hover_cursor(eframe::egui::CursorIcon::ResizeHorizontal)
        .on_hover_text("Drag to resize the help pane");
    if response.dragged() {
        ui.ctx()
            .set_cursor_icon(eframe::egui::CursorIcon::ResizeHorizontal);
        let help = (layout.help - response.drag_delta().x).clamp(layout.help_min, layout.help_max);
        ui.ctx()
            .data_mut(|data| data.insert_temp(help_width_id(dialog), help / layout.em));
    }
    let visuals = ui.style().interact(&response);
    let x = rect.center().x;
    ui.painter().vline(x, rect.y_range(), visuals.fg_stroke);
}

/// Right pane of the conversion and Tools windows: every placeholder with its meaning and an
/// example. A click adds the placeholder to the file name, or to the folder name when there
/// is one and it is chosen.
pub(crate) fn template_help(
    ui: &mut eframe::egui::Ui,
    naming: &mut String,
    mut leaf: Option<&mut String>,
    adds_to_folder: &mut bool,
) {
    ui.strong("Name templates");
    ui.label("Names mix plain text with placeholders filled from each photo's metadata.");
    if leaf.is_some() {
        // Wraps in a narrow help pane rather than widening the window (design 13.4).
        ui.horizontal_wrapped(|ui| {
            ui.label("Click adds to");
            ui.radio_value(adds_to_folder, false, "File name");
            ui.radio_value(adds_to_folder, true, "Folder name");
        });
    }
    for (placeholder, meaning, example) in PLACEHOLDER_HELP {
        ui.horizontal_wrapped(|ui| {
            if ui
                .small_button(eframe::egui::RichText::new(placeholder).monospace())
                .on_hover_text("Add to the chosen field")
                .clicked()
            {
                match leaf.as_deref_mut() {
                    Some(leaf) if *adds_to_folder => leaf.push_str(placeholder),
                    _ => naming.push_str(placeholder),
                }
            }
            ui.label(meaning);
            ui.label(
                eframe::egui::RichText::new(format!("e.g. {example}"))
                    .monospace()
                    .weak(),
            );
        });
    }
    ui.add_space(6.0);
    ui.strong("Rules");
    for rule in [
        "Text outside braces is kept as typed; the extension is kept or added.",
        "Conversion: a photo missing the metadata a placeholder needs keeps its own name in the folder unknown-date. Copy, move and rename refuse it. Values are never invented.",
        "Folder name: one folder under the target per distinct value.",
        "Sequence numbers count from Sequence start.",
        "With a timezone set, dates and times are converted first.",
        "Characters that are not valid in file names are refused.",
    ] {
        ui.label(format!("• {rule}"));
    }
    ui.add_space(6.0);
    ui.strong("Examples");
    for (template, result) in [
        ("{date}_{time}_{name}", "2026-02-26_145940_DSC08971"),
        ("{date}_{seq:4}", "2026-02-26_0007"),
        ("{model}_{iso}_{shutter}", "ILCE-7RM5_400_1-250"),
        ("{original}", "DSC08971"),
    ] {
        ui.horizontal_wrapped(|ui| {
            ui.monospace(template);
            ui.weak(format!("= {result}"));
        });
    }
}

impl DesktopApp {
    pub(crate) fn convert_dialog_window(
        &mut self,
        ui: &mut eframe::egui::Ui,
        act: &mut FrameActions,
    ) {
        let example = self.conversion_example();
        let queued = self.convert_queued.is_some();
        let open = self.folder.as_ref().map(|folder| folder.folder());
        let has_selection = self.has_job_targets();
        let scanning = self.pending_scan.is_some();
        let mut source = Ok(None);
        let capture_offset = self.displayed_capture_offset();
        let form = &mut self.convert;
        let recent = &self.recent_paths;
        let recent_templates = &self.recent_templates;
        let shown = crate::native_window::Dialog::new("Convert Folder to JPEG", [1000.0, 720.0])
                .closable()
                .show(ui.ctx(), |ui| {
                    let layout = convert_layout(ui.ctx(), "convert");
                    let (form_width, help_width, field, pane_height) = (layout.form, layout.help, layout.field, layout.height);
                    ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                    ui.set_width(form_width);
                    eframe::egui::ScrollArea::vertical().id_salt("convert-form-scroll").max_height(pane_height).show(ui, |ui| {
                    ui.label("Converts the whole source folder by default. Uses embedded previews for RAW and image pixels for JPEG and HEIF. Originals never change; photos that cannot be converted are reported.");
                    eframe::egui::Grid::new("convert-form").num_columns(2).show(ui, |ui| {
                        ui.label("Source folder");
                        ui.horizontal(|ui| {
                            CONVERT_SOURCE.field(ui, &mut form.source, field, recent);
                        })
                        .response
                        .on_hover_text("Empty means the open folder. Another folder is only read for this job; it is refused while another window or instance has it open.");
                        ui.end_row();
                        source = Self::resolve_conversion_source(&form.source, open);
                        if open.is_some() && matches!(source, Ok(None)) {
                            ui.label("Images");
                            ui.checkbox(&mut self.convert_selection_only, "Convert only selected images")
                                .on_hover_text("Uses the selection in the grid, including selected JPEG and HEIF files in folders with RAW files.");
                        } else {
                            empty_form_row(ui, "Images");
                        }
                        ui.end_row();
                        ui.label("Target folder");
                        ui.horizontal(|ui| {
                            CONVERT_TARGET.field(ui, &mut form.root, field, recent);
                        })
                        .response
                        .on_hover_text("A missing folder can be created when the conversion starts; folders named by Folder name are created under it.");
                        ui.end_row();
                        ui.label("Folder name");
                        let leaf_resp = template_field(ui, &mut form.leaf, TemplateKind::Folder, recent_templates, field, "optional, e.g. {date}", None)
                            .on_hover_text("Leave blank to write directly to the target. Otherwise, one folder per value, e.g. {date}.");
                        if leaf_resp.has_focus() {
                            form.help_adds_to_folder = true;
                        }
                        ui.end_row();
                        ui.label("File name");
                        let naming_resp = template_field(ui, &mut form.naming, TemplateKind::File, recent_templates, field, "e.g. {date}_{seq:4}", Some(".jpg"))
                            .on_hover_text("See the placeholders on the right. Sequence numbers run across the conversion job.");
                        if naming_resp.has_focus() {
                            form.help_adds_to_folder = false;
                        }
                        ui.end_row();
                        if uses_sequence(&form.naming) || uses_sequence(&form.leaf) {
                            ui.label("Sequence start");
                            numeric::number(ui, CONVERT_SCOPE, "Sequence start", &mut form.sequence_start, 0..=999_999_999, "", Some(1));
                        } else {
                            empty_form_row(ui, "Sequence start");
                            numeric::forget(ui.ctx(), CONVERT_SCOPE, "Sequence start");
                        }
                        ui.end_row();
                        ui.label("Size");
                        ui.checkbox(&mut form.full_resolution, "Full res")
                            .on_hover_text("Keep the full embedded preview or source image size and apply the JPEG quality below.");
                        ui.end_row();
                        if form.full_resolution {
                            empty_form_row(ui, "");
                            numeric::forget(ui.ctx(), CONVERT_SCOPE, "Size");
                            numeric::forget(ui.ctx(), CONVERT_SCOPE, "Size percent");
                        } else {
                            ui.label("");
                            ui.horizontal(|ui| {
                            eframe::egui::ComboBox::from_id_salt("convert-size")
                                .selected_text(form.size_mode.label())
                                .show_ui(ui, |ui| {
                                    for mode in SizeMode::ALL {
                                        ui.selectable_value(&mut form.size_mode, mode, mode.label());
                                    }
                                });
                            if !matches!(form.size_mode, SizeMode::LongestEdge | SizeMode::Width | SizeMode::Height) {
                                numeric::forget(ui.ctx(), CONVERT_SCOPE, "Size");
                            }
                            if form.size_mode != SizeMode::Percent {
                                numeric::forget(ui.ctx(), CONVERT_SCOPE, "Size percent");
                            }
                            match form.size_mode {
                                SizeMode::LongestEdge | SizeMode::Width | SizeMode::Height => {
                                    numeric::number(ui, CONVERT_SCOPE, "Size", &mut form.size_pixels, MIN_MAX_EDGE..=MAX_MAX_EDGE, " px", Some(DEFAULT_MAX_EDGE));
                                }
                                SizeMode::Percent => {
                                    numeric::number(ui, CONVERT_SCOPE, "Size percent", &mut form.size_percent, 1..=100, " %", None);
                                }
                                SizeMode::KeepPreview => {}
                            }
                            })
                            .response
                            .on_hover_text(format!("Keeps the aspect ratio and never enlarges: smaller previews keep their size. Outputs are at most {MAX_MAX_EDGE} px on the longest edge."));
                        }
                        ui.end_row();
                        ui.label("JPEG quality");
                        numeric::number(ui, CONVERT_SCOPE, "JPEG quality", &mut form.quality, 1..=100, "", Some(DEFAULT_QUALITY));
                        ui.end_row();
                        ui.label("When a name is taken");
                        crate::app::file_jobs::collision_policy_combo(ui, "convert-collisions", &mut form.policy, true);
                        ui.end_row();
                    });
                    let example = match example {
                        Ok(Some(example)) => eframe::egui::RichText::new(format!("Example: {example}")).weak(),
                        Ok(None) => eframe::egui::RichText::new(" "),
                        Err(error) => eframe::egui::RichText::new(error).color(ui.visuals().warn_fg_color),
                    };
                    crate::appearance::status_line(ui, example);
                    eframe::egui::CollapsingHeader::new("More options")
                        .id_salt("convert-options")
                        .default_open(form.timezone.enabled)
                        .show(ui, |ui| form.timezone.show(ui, capture_offset.as_deref()));
                    });
                    });
                    help_splitter(ui, "convert", &layout);
                    eframe::egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(help_width);
                            eframe::egui::ScrollArea::vertical()
                                .id_salt("convert-template-help")
                                .max_height(pane_height)
                                .show(ui, |ui| {
                                    template_help(
                                        ui,
                                        &mut form.naming,
                                        Some(&mut form.leaf),
                                        &mut form.help_adds_to_folder,
                                    )
                                });
                        });
                    });
                    });
                    ui.separator();
                    let invalid = numeric::problems(ui.ctx(), CONVERT_SCOPE);
                    let other_source = matches!(source, Ok(Some(_)));
                    let ready = (open.is_some() || other_source) && !queued;
                    let selection_only = open.is_some() && matches!(source, Ok(None)) && self.convert_selection_only;
                    ui.horizontal(|ui| {
                        act.start_convert = ui
                            .add_enabled(ready && invalid.is_empty() && (!selection_only || has_selection),
                                eframe::egui::Button::new(if selection_only {
                                    "Convert Selected Images to JPEG in Background"
                                } else {
                                    "Convert Folder to JPEG in Background"
                                }))
                            .clicked();
                        act.not_now = ui.button("Not Now").clicked();
                    });
                    crate::appearance::fixed_rows(ui, "convert-notices", 2, |ui| {
                        if !invalid.is_empty() {
                            ui.colored_label(ui.visuals().warn_fg_color, format!("Correct these entries first: {}.", invalid.join(", ")));
                        }
                        if queued {
                            ui.weak("A conversion is queued for the folder scan.");
                        } else if !ready {
                            ui.weak("Open a folder or enter a source folder.");
                        } else if selection_only && !has_selection {
                            ui.weak("Select at least one image in the grid to convert.");
                        } else if scanning && !other_source && !selection_only {
                            ui.weak("Starts when the folder scan finishes.");
                        }
                    });
                    self.convert_invalid = invalid;
                });
        act.not_now |= shown.close;
    }

    pub(crate) fn close_request_window(
        &mut self,
        ui: &mut eframe::egui::Ui,
        act: &mut FrameActions,
    ) {
        if let Some(target) = self.close_request {
            let shown = crate::native_window::Dialog::new("Background job running", [560.0, 220.0])
                .closable()
                .prompt()
                .show(ui.ctx(), |ui| {
                    ui.label(match target {
                        CloseTarget::Folder => format!(
                            "{} is still changing this folder. Wait and Close keeps the folder open and culling continues; when the job ends, you choose whether to close.",
                            self.job_label
                        ),
                        CloseTarget::App => "A background job is still running.".to_owned(),
                    });
                    let waiting = self.plain.queue.len();
                    if target == CloseTarget::App && waiting > 0 {
                        ui.label(format!(
                            "{waiting} file operation(s) wait in the queue and keep starting while you choose. Wait and Close runs them all first. Close After Current Job removes them from the queue (nothing is changed) and closes when the running jobs end."
                        ));
                    }
                    ui.label("Force Stop cancels after the current file: finished files, JPEGs and decisions are kept, an unfinished move keeps its sources, and nothing half-written is published.");
                    ui.horizontal(|ui| {
                        act.wait_close = ui.button("Wait and Close").clicked();
                        if target == CloseTarget::App && waiting > 0 {
                            act.close_after_current =
                                ui.button("Close After Current Job").clicked();
                        }
                        act.cancel_close = ui.button("Cancel Closing").clicked();
                        act.force_close = ui.button("Force Stop Jobs and Close").clicked();
                    });
                });
            act.cancel_close |= shown.close;
        }
    }

    pub(crate) fn background_jobs_panel(
        &mut self,
        ui: &mut eframe::egui::Ui,
        act: &mut FrameActions,
    ) -> Option<eframe::egui::Rect> {
        let running = self.converting()
            || self.plain_running()
            || self.plain_queued()
            || self.convert_queued.is_some()
            || self.job_queued.is_some()
            || self.pending_job.is_some();
        if running
            || self.plain.message.is_some()
            || self.plain.failure.is_some()
            || self.detached_job.is_some()
            || self.switch.after_job.is_some()
            || self.convert_message.is_some()
            || self.convert_error.is_some()
        {
            // A conversion that outlived a folder switch, or reads another source folder,
            // names its folder.
            let open = self.folder.as_ref().map(|folder| folder.folder());
            let conversions: Vec<_> = self
                .conversions
                .iter()
                .map(|job| {
                    let other = !open.is_some_and(|open| {
                        turbocull_egui::platform::locations::same_folder(&job.folder, open)
                    });
                    (
                        job.id,
                        job.progress,
                        other.then(|| {
                            turbocull_egui::platform::locations::display_name(&job.folder)
                        }),
                        job.clock.active(Instant::now()),
                        job.window == crate::app::conversion_window::StatusWindow::Hidden,
                        &job.cancellation,
                    )
                })
                .collect();
            let queued_job = self.queued_job_text();
            let plain_rows = self.plain_rows();
            let queued_plain = self.queued_plain_rows();
            let body = |ui: &mut eframe::egui::Ui| {
                act.after_job = crate::app::switch::after_job_bar(
                    ui,
                    self.switch.after_job.as_ref(),
                    self.pending_job.is_some(),
                );
                if self.pending_job.is_some() {
                    let paused = self
                        .job_cancellation
                        .as_ref()
                        .is_some_and(CancellationToken::is_paused);
                    ui.horizontal(|ui| {
                        use turbocull_egui::job_speed::{format_bytes, progress_text};
                        let active = self
                            .job_clock
                            .map_or(Duration::ZERO, |clock| clock.active(Instant::now()));
                        let (fraction, text) = match self.job_progress {
                            Some(progress) if progress.bytes_total > 0 => (
                                progress.bytes_done as f32 / progress.bytes_total as f32,
                                format!(
                                    "{}: {} of {} files, {} of {} ({})",
                                    self.job_label,
                                    progress.files_done,
                                    progress.files_total,
                                    format_bytes(progress.bytes_done),
                                    format_bytes(progress.bytes_total),
                                    progress_text(
                                        crate::app::file_jobs::transfer_amount(progress),
                                        active
                                    ),
                                ),
                            ),
                            Some(progress) if progress.files_total > 0 => {
                                // A rename counts one or two steps per file (a temporary
                                // name first for swaps), then one check per photo.
                                let unit = match self.job_label {
                                    "Renaming" => "steps",
                                    _ => "photos",
                                };
                                (
                                    progress.files_done as f32 / progress.files_total as f32,
                                    format!(
                                        "{}: {} of {} {unit} ({})",
                                        self.job_label,
                                        progress.files_done,
                                        progress.files_total,
                                        progress_text(
                                            JobAmount {
                                                items: progress.files_done,
                                                unit,
                                                bytes: None,
                                            },
                                            active
                                        ),
                                    ),
                                )
                            }
                            _ => (
                                0.0,
                                format!(
                                    "{} ({})",
                                    self.job_label,
                                    turbocull_egui::job_speed::format_elapsed(active)
                                ),
                            ),
                        };
                        ui.add(
                            eframe::egui::ProgressBar::new(fraction)
                                .desired_width(
                                    (ui.available_width()
                                        - crate::appearance::text_units(ui.ctx(), JOB_BUTTONS))
                                    .max(crate::appearance::text_units(ui.ctx(), PROGRESS_MIN)),
                                )
                                .text(if paused { format!("{text} (paused)") } else { text }),
                        );
                        if self.job_pausable && self.destination_unavailable_path.is_none()
                            && let Some(token) = &self.job_cancellation {
                            act.toggle_pause = pause_button(ui, token);
                        }
                        act.cancel_file_job = ui
                            .button("Cancel")
                            .on_hover_text("Stops after the current read; finished files keep their decisions and move sources are kept unless their copy is complete")
                            .clicked();
                    });
                    if !self.job_busy.is_empty() {
                        ui.weak(format!(
                            "Culling continues; the {} photo(s) being moved or renamed can be edited when it finishes.",
                            self.job_busy.len()
                        ));
                    }
                }
                crate::app::detached_job::detached_job_row(
                    ui,
                    self.detached_job.as_ref(),
                    self.job_label,
                );
                if let Some(text) = queued_job {
                    ui.horizontal(|ui| {
                        ui.label(text);
                        act.cancel_queued_job = ui
                            .button("Cancel")
                            .on_hover_text("Removes the queued job; nothing was changed")
                            .clicked();
                    });
                }
                if self.convert_queued.is_some() {
                    ui.horizontal(|ui| {
                        ui.label(crate::app::conversion::QUEUED_LABEL);
                        act.cancel_convert = ui
                            .button("Cancel")
                            .on_hover_text("Removes the queued conversion; nothing was converted")
                            .clicked();
                    });
                }
                for (id, progress, folder_name, active, hidden, token) in &conversions {
                    let (fraction, text) = crate::app::conversion_window::conversion_line(
                        *progress,
                        folder_name.as_deref(),
                        *active,
                    );
                    ui.horizontal(|ui| {
                        let buttons = if *hidden {
                            JOB_BUTTONS + SHOW_BUTTON
                        } else {
                            JOB_BUTTONS
                        };
                        ui.add(
                            eframe::egui::ProgressBar::new(fraction)
                                .desired_width(
                                    (ui.available_width()
                                        - crate::appearance::text_units(ui.ctx(), buttons))
                                    .max(crate::appearance::text_units(ui.ctx(), PROGRESS_MIN)),
                                )
                                .text(if token.is_paused() {
                                    format!("{text} (paused)")
                                } else {
                                    text
                                }),
                        );
                        if *hidden
                            && ui
                                .button("Show")
                                .on_hover_text("Opens this conversion's status window")
                                .clicked()
                        {
                            act.show_conversion = Some(*id);
                        }
                        if pause_button(ui, token) {
                            act.pause_conversion = Some(*id);
                        }
                        if ui
                            .button("Cancel")
                            .on_hover_text("Stops after the current photo; finished JPEGs are kept")
                            .clicked()
                        {
                            act.cancel_conversion = Some(*id);
                        }
                    });
                }
                super::status_bar::message_row(ui, &mut self.convert_error, true);
                super::status_bar::message_row(ui, &mut self.convert_message, false);
                crate::app::plain_windows::job_rows(
                    ui,
                    (&plain_rows, &queued_plain),
                    &mut act.plain,
                );
                super::status_bar::message_row(ui, &mut self.plain.failure, true);
                super::status_bar::message_row(ui, &mut self.plain.message, false);
            };
            if self.layout.fullscreen {
                let touch_running = self.settings.touch.enabled.then_some(running);
                return self.layout.fullscreen_jobs(ui, touch_running, body);
            } else {
                eframe::egui::Panel::bottom("background-jobs").show(ui, |ui| {
                    crate::appearance::compact_rows(ui, "job-rows", 2, body);
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_at(scale: f32, remembered: Option<f32>) -> PaneLayout {
        let context = eframe::egui::Context::default();
        crate::appearance::apply_text_scale(&context, scale);
        if let Some(units) = remembered {
            context.data_mut(|data| data.insert_temp(help_width_id("test"), units));
        }
        let input = eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::vec2(2400.0, 1600.0),
            )),
            ..Default::default()
        };
        let mut layout = None;
        let mut output =
            context.run_ui(input, |ui| layout = Some(convert_layout(ui.ctx(), "test")));
        output.textures_delta.clear();
        layout.unwrap()
    }

    #[test]
    fn pane_layout_is_in_text_units_at_each_text_size() {
        for scale in [0.75, 1.0, 2.0] {
            let layout = layout_at(scale, None);
            let em = 13.0 * scale;
            assert!((layout.em - em).abs() < 1e-3, "{scale}");
            assert!((layout.help - HELP_FIRST.1 * em).abs() < 1e-2, "{scale}");
            assert!((layout.field - FIELD.1 * em).abs() < 1e-2, "{scale}");
            assert!(layout.form >= FORM_MIN * em, "{scale}");
            let remembered = layout_at(scale, Some(20.0));
            assert!((remembered.help - 20.0 * em).abs() < 1e-2, "{scale}");
        }
    }
}
