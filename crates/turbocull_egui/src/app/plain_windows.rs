//! Windows of plain file jobs (design 10.5): the **File operations** dialog with the
//! Section 10.4 naming fields (PLF-01, PLF-06), each job's status-only window (PLF-02), the
//! **Interrupted file operation** question (PLF-16) and the job strip rows.

use super::conversion_window::StatusWindow;
use super::decision_prompt::{DecisionAnswer, decision_answer, decision_text};
use super::dialogs::{JOB_BUTTONS, PROGRESS_MIN, SHOW_BUTTON, pause_button, template_help};
use super::file_jobs::{CollisionChoice, collision_choice};
use super::plain_jobs::{
    COLLISIONS_TITLE, DIALOG_TITLE, EDITS_TITLE, INTERRUPTED_TITLE, PlainActions, PlainChoice,
    PlainRow, TIES_TITLE, location, progress_line,
};
use super::templates::{template_field, uses_sequence};
use crate::pickers::{PLAIN_SOURCE, PLAIN_TARGET};
use crate::*;
use turbocull_core::recent_templates::TemplateKind;
use turbocull_core::transfer::CollisionPolicy;
use turbocull_egui::platform::plain::{Evidence, SourceDecisions};

/// Scope of the dialog's numeric fields.
const NUMBER_SCOPE: &str = "plain-job-numbers";
const REPLACE_HELP: &str =
    "Replace the target's files after the new ones are complete; the newer decision is kept";

/// **Skip** / **Replace** / **Cancel** when every taken name holds the same photo (PLF-13).
fn same_photo_choice(ui: &mut eframe::egui::Ui, lines: &[String]) -> Option<CollisionChoice> {
    ui.label(format!(
        "{} photo(s) are already in the target. Nothing has been changed. Choose once for all of them:",
        lines.len()
    ));
    eframe::egui::ScrollArea::vertical()
        .id_salt("same-photo-names")
        .max_height(crate::native_window::pane_height(ui, 15.5, 3.0))
        .show_rows(ui, 18.0, lines.len(), |ui, rows| {
            for index in rows {
                ui.label(&lines[index]);
            }
        });
    let mut choice = None;
    ui.horizontal(|ui| {
        let buttons = [
            ("Skip", "Leave these photos out", CollisionPolicy::Skip),
            ("Replace", REPLACE_HELP, CollisionPolicy::Replace),
        ];
        for (label, help, policy) in buttons {
            if ui.button(label).on_hover_text(help).clicked() {
                choice = Some(CollisionChoice::Apply(policy));
            }
        }
        if ui
            .button("Cancel")
            .on_hover_text("Stop; nothing is changed")
            .clicked()
        {
            choice = Some(CollisionChoice::Cancel);
        }
    });
    choice
}

/// "size, capture time, rating, Keep" of one file of a collision; "-" for what is unknown.
fn evidence_text(evidence: &Evidence) -> String {
    let size = evidence.size.map_or_else(
        || "no file, only a record".to_owned(),
        turbocull_egui::job_speed::format_bytes,
    );
    let capture = evidence.capture_time.as_deref().unwrap_or("-");
    let rating = evidence
        .rating
        .map_or_else(|| "-".to_owned(), |rating| format!("{rating} stars"));
    let keep = match evidence.keep {
        Some(true) => "Keep",
        Some(false) => "no Keep",
        None => "-",
    };
    format!("{size}, {capture}, {rating}, {keep}")
}

impl DesktopApp {
    /// The dialog, the status windows and the interrupted-job question.
    pub(crate) fn plain_windows(
        &mut self,
        context: &eframe::egui::Context,
        act: &mut PlainActions,
    ) {
        self.check_plain_journal();
        if self.plain.dialog {
            self.plain_dialog(context, act);
        }
        if let Some(folder) = &self.plain.edits_question {
            crate::native_window::Dialog::new(EDITS_TITLE, [620.0, 220.0])
                .prompt()
                .show(context, |ui| {
                    ui.label(format!(
                        "Read-only source folder is on. This computer has decisions for {} that are newer than its .turbocull.db.",
                        location(folder)
                    ));
                    ui.label("Choose which decisions go with the photos. The source folder does not change either way.");
                    ui.horizontal(|ui| {
                        if ui.button("Use Edits on This Computer").clicked() {
                            act.source_decisions = Some(SourceDecisions::ThisComputer);
                        }
                        if ui.button("Use Folder Database").clicked() {
                            act.source_decisions = Some(SourceDecisions::FolderDatabase);
                        }
                        act.cancel_question |= ui
                            .button("Cancel")
                            .on_hover_text("Nothing changes")
                            .clicked();
                    });
                });
        }
        if let Some(list) = &self.plain.collision_question {
            let lines: Vec<String> = list
                .iter()
                .flat_map(|collision| {
                    let same = if collision.same_photo {
                        "Same photo: "
                    } else {
                        ""
                    };
                    collision.taken.iter().map(move |taken| {
                        format!(
                            "{same}{} ({})  ->  {} in the target ({})",
                            collision.source.name,
                            evidence_text(&collision.source),
                            taken.name,
                            evidence_text(taken)
                        )
                    })
                })
                .collect();
            let same = list.iter().any(|collision| collision.same_photo);
            let different = list.iter().any(|collision| !collision.same_photo);
            let overwrite = self.plain.form.choice != PlainChoice::Rename;
            let same_choice = &mut self.plain.same_choice;
            // `Some(None)`: Cancel; `Some(Some(answers))`: the two collision answers.
            let mut answer = None;
            let shown = crate::native_window::Dialog::new(COLLISIONS_TITLE, [720.0, 380.0])
                .closable()
                .prompt()
                .show(context, |ui| {
                    ui.weak("Each line: name (size, capture time, rating, Keep). Rating and Keep come from .turbocull.db; \"-\" means none is recorded. \"Same photo\": the target already has this photo; Replace keeps the newer decision.");
                    if !different {
                        answer = same_photo_choice(ui, &lines).map(|choice| match choice {
                            CollisionChoice::Apply(policy) => Some((None, Some(policy))),
                            CollisionChoice::Cancel => None,
                        });
                        return;
                    }
                    if same {
                        ui.horizontal(|ui| {
                            ui.label("Same photos:");
                            ui.radio_value(same_choice, CollisionPolicy::Skip, "Skip")
                                .on_hover_text("Leave these photos out");
                            ui.radio_value(same_choice, CollisionPolicy::Replace, "Replace")
                                .on_hover_text(REPLACE_HELP);
                        });
                    }
                    answer = collision_choice(ui, &lines, overwrite).map(|choice| match choice {
                        CollisionChoice::Apply(policy) => {
                            Some((Some(policy), same.then_some(*same_choice)))
                        }
                        CollisionChoice::Cancel => None,
                    });
                });
            match (shown.close, answer) {
                (true, _) | (_, Some(None)) => act.cancel_question = true,
                (_, Some(Some((collisions, same_photos)))) => {
                    act.collisions = collisions;
                    act.same_photos = same_photos;
                }
                _ => {}
            }
        }
        if let Some(list) = &self.plain.tie_question {
            let rows: Vec<String> = list
                .iter()
                .map(|tie| {
                    let side = |evidence: &Evidence| {
                        decision_text(evidence.rating.unwrap_or(0), evidence.keep == Some(true))
                    };
                    let target = tie.taken.first();
                    format!(
                        "{} -> {}: source {}; target {}",
                        tie.source.name,
                        target.map_or("-", |taken| taken.name.as_str()),
                        side(&tie.source),
                        target.map_or_else(|| "-".to_owned(), side)
                    )
                })
                .collect();
            let mut answer = None;
            // Keyed apart from the culling question with the same title.
            let shown = crate::native_window::Dialog::new(TIES_TITLE, [680.0, 400.0])
                .keyed(0)
                .closable()
                .prompt()
                .show(context, |ui| answer = decision_answer(ui, &rows));
            match (shown.close, answer) {
                (true, _) | (_, Some(DecisionAnswer::Cancel)) => act.cancel_question = true,
                (_, Some(DecisionAnswer::Apply(choice))) => act.decisions = Some(choice),
                _ => {}
            }
        }
        let now = Instant::now();
        for job in &self.plain.jobs {
            if job.window != StatusWindow::Shown {
                continue;
            }
            let (fraction, text) = progress_line(&job.title, job.progress, job.clock.active(now));
            let cancelling = job.cancellation.is_cancelled();
            let shown = crate::native_window::Dialog::new(&job.title, [560.0, 220.0])
                .keyed(job.id)
                .closable()
                .show(context, |ui| {
                    ui.label(format!("Source: {}", location(&job.source)));
                    ui.label(format!("Target: {}", location(&job.destination)));
                    ui.add(eframe::egui::ProgressBar::new(fraction).text(text));
                    ui.horizontal(|ui| {
                        if pause_button(ui, &job.cancellation) {
                            act.pause = Some(job.id);
                        }
                        if ui
                            .add_enabled(!cancelling, eframe::egui::Button::new("Cancel"))
                            .on_hover_text("Stops after the current file; finished files are kept")
                            .clicked()
                        {
                            act.cancel = Some(job.id);
                        }
                        if ui.button("Close").clicked() {
                            act.hide = Some(job.id);
                        }
                    });
                    ui.weak("Closing this window does not stop the job. The job strip in the main window shows it again.");
                });
            if shown.close {
                act.hide = Some(job.id);
            }
        }
        if let Some(job) = self.plain.interrupted.first() {
            let more = self.plain.interrupted.len() - 1;
            let label = PlainChoice::of(job.kind, job.renames).label();
            let (place, done, help) = match job.kind {
                TransferKind::Copy => (
                    format!(
                        "from {} to {}",
                        location(&job.source),
                        location(&job.destination)
                    ),
                    "copied",
                    "Finish copies the rest. Roll Back removes its temporary files; files already copied stay. The source folder is never changed.",
                ),
                TransferKind::Move => (
                    format!(
                        "from {} to {}",
                        location(&job.source),
                        location(&job.destination)
                    ),
                    "moved",
                    "Finish moves the rest. Roll Back removes its temporary files; files already moved stay in the target and the others stay in the source.",
                ),
                TransferKind::Rename => (
                    format!("in {}", location(&job.source)),
                    "renamed",
                    "Finish gives the other files their new names. Roll Back gives every file its old name again.",
                ),
            };
            crate::native_window::Dialog::new(INTERRUPTED_TITLE, [620.0, 260.0])
                .prompt()
                .show(context, |ui| {
                    ui.label(format!(
                        "A {label} {place} stopped before it finished: {} of {} files were {done}.",
                        job.files_done, job.files_total
                    ));
                    ui.label(help);
                    if more > 0 {
                        ui.weak(format!("{more} more interrupted file operation(s) follow."));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Finish").clicked() {
                            act.resolve = Some(true);
                        }
                        if ui.button("Roll Back").clicked() {
                            act.resolve = Some(false);
                        }
                        act.later |= ui
                            .button("Later")
                            .on_hover_text(
                                "Nothing changes; TurboCull asks again at the next start",
                            )
                            .clicked();
                    });
                });
        }
    }

    fn plain_dialog(&mut self, context: &eframe::egui::Context, act: &mut PlainActions) {
        let recent = &self.recent_paths;
        let templates = &self.recent_templates;
        let plain = &mut self.plain;
        let field = crate::appearance::text_units(context, 24.0);
        let invalid = numeric::problems(context, NUMBER_SCOPE);
        let shown = crate::native_window::Dialog::new(DIALOG_TITLE, [720.0, 360.0])
            .closable()
            .show(context, |ui| {
                ui.label("Works on every supported photo in the source folder, with its companions and sidecars. Other files stay. No photo is shown; only a file name with capture fields reads each photo's metadata, and keeps none of it.");
                ui.weak("Decisions in a .turbocull.db go with the photos. While Read-only source folder is on, only Copy and Copy + Rename run.");
                ui.horizontal_wrapped(|ui| {
                    for choice in PlainChoice::ALL {
                        ui.radio_value(&mut plain.form.choice, choice, choice.label());
                    }
                });
                let choice = plain.form.choice;
                eframe::egui::Grid::new("plain-form").num_columns(2).show(ui, |ui| {
                    ui.label("Source folder");
                    ui.horizontal(|ui| {
                        PLAIN_SOURCE.field(ui, &mut plain.source, field, recent);
                    })
                    .response
                    .on_hover_text("The open folder uses the Tools menu commands, so its decisions go with the photos.");
                    ui.end_row();
                    if choice != PlainChoice::Rename {
                        ui.label("Target folder");
                        ui.horizontal(|ui| {
                            PLAIN_TARGET.field(ui, &mut plain.target, field, recent);
                        });
                    } else {
                        super::dialogs::empty_form_row(ui, "Target folder");
                    }
                    ui.end_row();
                    if choice.renames() {
                        ui.label("File name");
                        template_field(
                            ui,
                            &mut plain.form.template,
                            TemplateKind::File,
                            templates,
                            field,
                            "e.g. {date}_{seq:4}",
                            None,
                        )
                        .on_hover_text("Each file keeps its own extension; {name} keeps the current name. Same-name JPEGs and XMP sidecars get the matching new name.");
                    } else {
                        super::dialogs::empty_form_row(ui, "File name");
                    }
                    ui.end_row();
                    if choice.renames() && uses_sequence(&plain.form.template) {
                        ui.label("Sequence start");
                        numeric::number(
                            ui,
                            NUMBER_SCOPE,
                            "Sequence start",
                            &mut plain.form.sequence_start,
                            0..=999_999_999,
                            "",
                            Some(1),
                        )
                        .on_hover_text("The first number {seq} gives; it counts up across the job");
                    } else {
                        super::dialogs::empty_form_row(ui, "Sequence start");
                        numeric::forget(ui.ctx(), NUMBER_SCOPE, "Sequence start");
                    }
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    act.start |= ui
                        .add_enabled(invalid.is_empty(), eframe::egui::Button::new("Start"))
                        .on_hover_text(format!("Starts the {} job", choice.label()))
                        .on_disabled_hover_text(invalid.join("\n"))
                        .clicked();
                    act.close_dialog |= ui.button("Cancel").clicked();
                });
                crate::appearance::status_line(
                    ui,
                    eframe::egui::RichText::new(plain.error.as_deref().unwrap_or(" "))
                        .color(ui.visuals().error_fg_color),
                );
                if choice.renames() {
                    eframe::egui::CollapsingHeader::new("Placeholders")
                        .id_salt("plain-placeholders")
                        .show(ui, |ui| {
                            template_help(ui, &mut plain.form.template, None, &mut false);
                        });
                }
            });
        act.close_dialog |= shown.close;
    }
}

/// The plain jobs' rows in the job strip (running, then waiting), and how the last one ended.
pub(crate) fn job_rows(
    ui: &mut eframe::egui::Ui,
    (rows, queued): (&[PlainRow], &[(u64, String)]),
    act: &mut PlainActions,
) {
    for row in rows {
        ui.horizontal(|ui| {
            let buttons = JOB_BUTTONS + if row.hidden { SHOW_BUTTON } else { 0.0 };
            ui.add(
                eframe::egui::ProgressBar::new(row.fraction)
                    .desired_width(
                        (ui.available_width() - crate::appearance::text_units(ui.ctx(), buttons))
                            .max(crate::appearance::text_units(ui.ctx(), PROGRESS_MIN)),
                    )
                    .text(row.text.as_str()),
            );
            if row.hidden
                && ui
                    .button("Show")
                    .on_hover_text("Opens this job's status window")
                    .clicked()
            {
                act.show = Some(row.id);
            }
            if pause_button(ui, &row.cancellation) {
                act.pause = Some(row.id);
            }
            if ui
                .button("Cancel")
                .on_hover_text("Stops after the current file; finished files are kept")
                .clicked()
            {
                act.cancel = Some(row.id);
            }
        });
    }
    for (id, text) in queued {
        ui.horizontal(|ui| {
            ui.label(text);
            if ui
                .button("Cancel")
                .on_hover_text("Removes this job from the queue; nothing was changed")
                .clicked()
            {
                act.cancel_queued = Some(*id);
            }
        });
    }
}
