//! Remembers the last used filter and sort order across folders and restarts (owner decision
//! 2026-10-26, new_bugs item 5; no setting). The document is `last-view.json` beside the
//! settings file.

use std::path::PathBuf;

use crate::*;
use turbocull_core::last_view::LastView;

impl DesktopApp {
    /// Reads the remembered view at startup. A file that cannot be read is recorded as a
    /// problem and the window starts with the default filter and sort.
    pub(crate) fn load_last_view(&mut self, file: Option<PathBuf>) {
        self.last_view_file = file;
        let Some(file) = self.last_view_file.clone() else {
            return;
        };
        match platform::load_last_view(&file) {
            Ok(remembered) => self.restore_last_view(remembered),
            Err(error) => self.record_problem(
                ProblemKind::SettingsNotSaved,
                format!(
                    "The last filter and sort could not be read; the defaults are used: {error}"
                ),
                Some(file.display().to_string()),
            ),
        }
    }

    /// Puts a remembered filter and order in effect before a folder opens. A star range the
    /// Filter menu cannot show is dropped, so the menu never hides an active filter.
    pub(crate) fn restore_last_view(&mut self, remembered: LastView) {
        let mut view = remembered.apply_to(self.photo_view);
        match view.filter.rating.and_then(RatingMode::from_range) {
            Some((mode, stars)) => {
                self.rating_mode = mode;
                self.rating_stars = stars;
            }
            None => {
                view.filter.rating = None;
                self.rating_mode = RatingMode::Any;
                self.rating_stars = 0;
            }
        }
        self.photo_view = view;
    }

    /// Saves the filter and order after a view change. A file that cannot be written is
    /// recorded as a problem; the view stays in effect for this session.
    pub(crate) fn remember_last_view(&mut self, before: &PhotoView) {
        let now = LastView::of(&self.photo_view);
        if LastView::of(before) == now {
            return;
        }
        let Some(file) = self.last_view_file.clone() else {
            return;
        };
        if let Err(error) = platform::save_last_view(&file, &now) {
            self.record_problem(
                ProblemKind::SettingsNotSaved,
                format!("The filter and sort were not saved for the next start: {error}"),
                Some(file.display().to_string()),
            );
        }
    }
}
