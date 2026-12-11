//! The job-wide question for photos whose matched destination row holds a different decision
//! saved at the same time (design Section 10.3, owner decision 2026-10-21 (f)). A newer
//! decision always wins without a question; only equal-time differences are asked.

use turbocull_core::transfer::DecisionChoice;
use turbocull_egui::platform::transfer::FolderDecisionTie;

use crate::*;

/// A copy or move that stopped before changing anything; it runs again with the answer.
pub(crate) struct DecisionPrompt {
    pub job: FileJob,
    pub label: &'static str,
    pub marks_busy: bool,
    pub targets: Vec<PhotoRecordKey>,
    pub ties: Vec<FolderDecisionTie>,
}

/// The answer to the decision question.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DecisionAnswer {
    Apply(DecisionChoice),
    Cancel,
}

impl DesktopApp {
    /// Shows the decision question for the job that just stopped, keeping every choice it
    /// already carried (for example collision answers).
    pub(crate) fn ask_decisions(&mut self, ties: Vec<FolderDecisionTie>) {
        let Some((job, targets, label, marks_busy)) = self.last_job.clone() else {
            return;
        };
        self.decision_prompt = Some(DecisionPrompt {
            job,
            label,
            marks_busy,
            targets,
            ties,
        });
    }

    pub(crate) fn decision_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &self.decision_prompt else {
            return;
        };
        let rows: Vec<String> = prompt.ties.iter().map(tie_row).collect();
        let mut answer = None;
        let shown = crate::native_window::Dialog::new("Different decisions found", [680.0, 400.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                answer = decision_answer(ui, &rows);
            });
        if shown.close {
            answer = Some(DecisionAnswer::Cancel);
        }
        match answer {
            Some(DecisionAnswer::Apply(choice)) => self.continue_with_decisions(choice),
            Some(DecisionAnswer::Cancel) => {
                self.decision_prompt = None;
                self.job_message = Some("Cancelled; nothing was changed.".into());
            }
            None => {}
        }
    }

    /// Runs the prompted job again with `choice` for every equal-time difference.
    pub(crate) fn continue_with_decisions(&mut self, choice: DecisionChoice) {
        let Some(DecisionPrompt {
            mut job,
            label,
            marks_busy,
            targets,
            ..
        }) = self.decision_prompt.take()
        else {
            return;
        };
        if let FileJob::Transfer { options, .. } = &mut job {
            options.decisions = Some(choice);
        }
        self.rerun_job(job, label, marks_busy, targets);
    }
}

pub(crate) fn decision_text(rating: u8, tagged: bool) -> String {
    let stars = match rating {
        0 => "not rated".to_owned(),
        1 => "1 star".to_owned(),
        stars => format!("{stars} stars"),
    };
    if tagged {
        format!("{stars}, Keep")
    } else {
        stars
    }
}

fn tie_row(tie: &FolderDecisionTie) -> String {
    let folder = tie
        .folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| tie.folder.display().to_string());
    format!(
        "{} -> {folder}/{}: source {}; destination {}",
        tie.source,
        tie.tie.relative_path,
        decision_text(tie.tie.source_rating, tie.tie.source_tagged),
        decision_text(tie.tie.destination_rating, tie.tie.destination_tagged),
    )
}

/// Body of the decision question: the photos and one button per choice.
pub(crate) fn decision_answer(
    ui: &mut eframe::egui::Ui,
    rows: &[String],
) -> Option<DecisionAnswer> {
    ui.label(format!(
        "{} photo(s) already have a different decision in the destination, saved at the same time. Nothing has been changed. Choose once for all of them:",
        rows.len()
    ));
    eframe::egui::ScrollArea::vertical()
        .id_salt("decision-ties")
        .max_height(crate::native_window::pane_height(ui, 15.5, 3.0))
        .show_rows(ui, 18.0, rows.len(), |ui, range| {
            for index in range {
                ui.label(&rows[index]);
            }
        });
    ui.weak("A decision saved later always wins; this choice settles only these photos.");
    let mut answer = None;
    ui.horizontal(|ui| {
        let choices = [
            (
                "Use Source",
                "Give these photos the decision being copied",
                DecisionChoice::UseSource,
            ),
            (
                "Keep Destination",
                "Keep the decision already in the destination",
                DecisionChoice::KeepDestination,
            ),
            (
                "Keep Newest",
                "Combine both without loss: the higher rating, and Keep when either has Keep",
                DecisionChoice::KeepNewest,
            ),
        ];
        for (label, help, choice) in choices {
            if ui.button(label).on_hover_text(help).clicked() {
                answer = Some(DecisionAnswer::Apply(choice));
            }
        }
        if ui
            .button("Cancel")
            .on_hover_text("Stop; nothing is changed")
            .clicked()
        {
            answer = Some(DecisionAnswer::Cancel);
        }
    });
    answer
}
