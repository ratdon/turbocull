//! Low memory (design PRV-126): below the reserve the caches shrink and a message shows once
//! per folder. No photo is refused for low memory.

use crate::*;

pub(crate) const LOW_MEMORY_MESSAGE: &str = "Low memory: photos may load slowly.";

impl DesktopApp {
    /// Probes free memory (at the grid's probe interval), so the thumbnail cache falls to its
    /// floor even while the grid is hidden. On a change the sliding window is planned again:
    /// only the current photo while memory is low, the configured neighbours once it recovers.
    pub(crate) fn check_low_memory(&mut self) {
        self.grid.apply_budget(&self.settings);
        let changed = self.selected_photo.is_some()
            && self.pinned_previews.poll_budget(self.grid.spare_memory());
        let failed = platform::memory::take_probe_failure();
        self.check_memory_probe(failed);
        let low = self.grid.low_memory();
        if low != self.low_memory || changed {
            self.low_memory = low;
            self.refresh_nearby();
        }
        if !low {
            self.low_memory_message = None;
        } else if self.folder.is_some() && !self.low_memory_warned {
            self.low_memory_warned = true;
            self.low_memory_message = Some(LOW_MEMORY_MESSAGE.into());
        }
    }

    pub(crate) fn check_memory_probe(&mut self, failed: bool) {
        let current_warning = self.grid.memory_probe_warning();
        if failed && !current_warning {
            self.grid.recheck_memory();
        }
        let warning = current_warning || failed;
        let unresolved = self.problems.entries().any(|(_, problem)| {
            problem.kind == ProblemKind::MemoryProbeFailed && !problem.resolved
        });
        if warning && !unresolved {
            self.record_problem(
                ProblemKind::MemoryProbeFailed,
                "Available memory could not be checked.",
                None,
            );
        } else if !warning && unresolved {
            self.problems.resolve(ProblemKind::MemoryProbeFailed, None);
        }
    }
}
