//! Viewer fit size and the large-preview prompt (design Section 5.5).

use crate::*;

/// The viewer fit must exceed the medium preview by more than this factor before the prompt.
const LARGE_PREVIEW_THRESHOLD: f32 = 1.25;
const LARGE_PREVIEW_TITLE: &str = "Large preview decoding";

impl DesktopApp {
    /// The viewer's fit as a long edge in physical pixels, which is what a viewer-sized decode has
    /// to cover (design Section 5.3, item 1). Before the viewer has been drawn, the decode cap is
    /// used, so the first photo is never smaller than the app can show.
    pub(crate) fn viewer_fit_edge(&self) -> u32 {
        self.viewer_viewport
            .map(|(viewport, pixels_per_point)| {
                let long = viewport[0].max(viewport[1]);
                (long * pixels_per_point).ceil().max(1.0) as u32
            })
            .unwrap_or(VIEWER_EDGE as u32)
            .min(VIEWER_EDGE as u32)
            .max(1)
    }

    /// The viewer fit and the medium preview's long edge, when the fit exceeds the medium
    /// preview by more than [`LARGE_PREVIEW_THRESHOLD`] (design Section 5.5, option 1).
    fn fit_beyond_medium(&self) -> Option<(u32, u32)> {
        let [width, height] = self.medium_preview_size?;
        let medium = width.max(height);
        let fit = self.viewer_fit_edge();
        (fit as f32 > medium as f32 * LARGE_PREVIEW_THRESHOLD).then_some((fit, medium))
    }

    /// The long edge viewer decodes must cover. Beyond the medium preview, only a Decode full
    /// preview choice asks for the fit; Ask and Continue with medium use the medium preview.
    pub(crate) fn effective_viewer_edge(&self) -> u32 {
        match self.fit_beyond_medium() {
            Some((fit, _))
                if self.large_preview_session_choice == LargePreviewSessionChoice::FullPreview =>
            {
                fit
            }
            Some((_, medium)) => medium,
            None => self.viewer_fit_edge(),
        }
    }

    /// `(fit, medium)` while the large-preview prompt is waiting for an answer.
    pub(crate) fn large_preview_prompt_due(&self) -> Option<(u32, u32)> {
        self.fit_beyond_medium().filter(|_| {
            self.pinned_zoom.is_none()
                && !self.pinned_preview_prompt
                && !self.large_preview_prompted
                && self.large_preview_session_choice == LargePreviewSessionChoice::Ask
        })
    }

    /// Forgets the medium size and an unremembered answer. Runs only when a folder opens, so
    /// an answer lasts for the folder session, also across file jobs and identity choices.
    pub(crate) fn reset_large_preview_session(&mut self) {
        self.medium_preview_size = None;
        self.large_preview_prompted = false;
        self.large_preview_session_choice =
            LargePreviewSessionChoice::from_mode(self.settings.viewer.large_preview_mode);
    }

    /// Applies the prompt's answer for this session, and saves it as the setting when
    /// **Remember this choice permanently** is ticked.
    pub(crate) fn answer_large_preview(&mut self, decode_full: bool) {
        self.large_preview_prompted = true;
        self.large_preview_session_choice = if decode_full {
            LargePreviewSessionChoice::FullPreview
        } else {
            LargePreviewSessionChoice::MediumOnly
        };
        if !self.large_preview_remember_choice {
            return;
        }
        self.settings.viewer.large_preview_mode = self.large_preview_session_choice.to_mode();
        if let Some(path) = &self.settings_path
            && let Err(error) = platform::save_settings(path, &self.settings)
        {
            self.record_problem(
                ProblemKind::SettingsNotSaved,
                format!("The large-preview choice applies until TurboCull closes: {error:?}"),
                Some("Large preview decoding".into()),
            );
        }
    }

    /// Shows a prompt when the viewer fit exceeds the medium (display-tier) preview size,
    /// asking the user whether to continue with the medium preview or decode the full preview.
    /// The user's choice is remembered for the session; they can also make it permanent.
    pub(crate) fn large_preview_prompt_window(&mut self, context: &eframe::egui::Context) {
        let Some((fit, medium)) = self.large_preview_prompt_due() else {
            return;
        };
        let mut answer = None;
        let mut remember = self.large_preview_remember_choice;
        crate::native_window::Dialog::new(LARGE_PREVIEW_TITLE, [560.0, 240.0])
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "Your display ({fit} px) is more than {:.0} % larger than this camera's medium embedded preview ({medium} px).",
                    (LARGE_PREVIEW_THRESHOLD - 1.0) * 100.0
                ));
                ui.label(
                    "Decoding the full preview will be significantly slower (hundreds of milliseconds per photo)."
                );
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Continue with medium preview").clicked() {
                        answer = Some(false);
                    }
                    if ui.button("Decode full preview").clicked() {
                        answer = Some(true);
                    }
                });
                ui.checkbox(&mut remember, "Remember this choice permanently")
                    .on_hover_text("Updates the setting so future sessions use this choice without asking again");
            });
        self.large_preview_remember_choice = remember;
        if let Some(decode_full) = answer {
            self.answer_large_preview(decode_full);
        }
    }
}
