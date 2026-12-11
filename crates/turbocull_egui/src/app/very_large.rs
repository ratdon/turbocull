//! Very large photo dialog (design PRV-127): shown once per folder at the first very large
//! photo the viewer decodes. It never refuses or delays a photo.

use crate::*;

pub(crate) const VERY_LARGE_TITLE: &str = "Very large photos";
pub(crate) const VERY_LARGE_MESSAGE: &str =
    "This folder has very large photos (over 75 MP). They can load slowly.";
const VERY_LARGE_PIXELS: u64 = 75_000_000;

/// `source` is the decoded embedded image; `medium` is a smaller embedded image of the same
/// picture (RAW only), which makes the photo not count.
pub(crate) fn is_very_large(source: Option<(u32, u32)>, medium: Option<(u32, u32)>) -> bool {
    medium.is_none()
        && source
            .is_some_and(|(width, height)| u64::from(width) * u64::from(height) > VERY_LARGE_PIXELS)
}

impl DesktopApp {
    /// Opens the dialog at the first very large photo of this folder session.
    pub(crate) fn note_very_large(
        &mut self,
        source: Option<(u32, u32)>,
        medium: Option<(u32, u32)>,
    ) {
        if self.folder.is_some() && !self.very_large_warned && is_very_large(source, medium) {
            self.very_large_warned = true;
            self.very_large_prompt = true;
        }
    }

    /// Forgets the dialog when a folder opens or closes.
    pub(crate) fn reset_very_large(&mut self) {
        self.very_large_warned = false;
        self.very_large_prompt = false;
    }

    pub(crate) fn very_large_window(&mut self, context: &eframe::egui::Context) {
        if !self.very_large_prompt {
            return;
        }
        let mut ok = false;
        let shown = crate::native_window::Dialog::new(VERY_LARGE_TITLE, [480.0, 140.0])
            .prompt()
            .closable()
            .show(context, |ui| {
                ui.label(VERY_LARGE_MESSAGE);
                ok = ui.button("OK").clicked();
            });
        if ok || shown.close {
            self.very_large_prompt = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_very_large;

    #[test]
    fn counts_only_images_over_75_mp_without_a_smaller_preview() {
        // 75,000,000 px exactly is not over the threshold; one more row is.
        assert!(!is_very_large(Some((10_000, 7_500)), None));
        assert!(is_very_large(Some((10_000, 7_501)), None));
        assert!(!is_very_large(Some((10_000, 7_501)), Some((1_616, 1_080))));
        assert!(!is_very_large(None, None));
        assert!(is_very_large(Some((65_535, 65_535)), None));
    }
}
