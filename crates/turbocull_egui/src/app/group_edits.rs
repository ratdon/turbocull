//! Grouping changes through the session's database worker (plan B5f-3; design Section 7.2).
//! Each change is a commit with the rules of plan B5c: the worker rechecks the photos' file
//! versions and writes on its own connection, so a stalled drive does not hold the window. A
//! change the worker did not start within the wait is refused with nothing changed; one it
//! started stays pending. [`DesktopApp::finish_group_edit`] adopts the answer, now or in a
//! later frame.

use turbocull_egui::platform::worker_edits::{DecisionEdit, EditAnswer, GroupEdit};

use super::decision_commit::{CHANGE_PENDING, COMMIT_STILL_PENDING, CommitKind};
use crate::*;

/// How the answer to a grouping change is shown.
#[derive(Clone, Debug)]
pub(crate) enum GroupFinish {
    /// A tile dropped onto another tile or onto the ungroup strip.
    Drop,
    Change(GroupAction),
    Collapse {
        id: String,
        collapsed: bool,
        /// The member shown when the change was asked for.
        displayed: Option<PhotoRecordKey>,
    },
}

impl DesktopApp {
    /// Refuses a grouping change while an earlier commit is pending.
    fn group_commit_pending(&mut self) -> bool {
        if self.commit_pending() {
            self.selection_error = Some(COMMIT_STILL_PENDING.into());
        }
        self.commit_pending()
    }

    fn commit_group_edit(&mut self, edit: GroupEdit, finish: GroupFinish) {
        let kind = CommitKind::Group(finish.clone());
        match self.commit_edit(DecisionEdit::Group(edit), kind) {
            Some(result) => self.finish_group_edit(finish, result, false),
            None => self.selection_error = Some(CHANGE_PENDING.into()),
        }
    }

    pub(crate) fn set_group_collapsed(&mut self, id: &str, collapsed: bool) {
        if self.folder.is_none() || self.group_commit_pending() {
            return;
        }
        let displayed = self
            .selected_photo
            .as_ref()
            .filter(|photo| photo.stack_id.as_deref() == Some(id))
            .map(record_key);
        let edit = GroupEdit::Collapse {
            id: id.to_owned(),
            collapsed,
        };
        let finish = GroupFinish::Collapse {
            id: id.to_owned(),
            collapsed,
            displayed,
        };
        self.commit_group_edit(edit, finish);
    }

    /// A tile dropped onto another tile or onto the ungroup strip (design Section 7.2). A
    /// dragged photo that is selected carries the whole selection (and selected groups).
    pub(crate) fn drop_on_group(&mut self, drop: grid::GroupDrop) {
        if self.selected_review.is_some() || self.folder.is_none() {
            return;
        }
        self.selection_status = None;
        self.selection_error = None;
        if self.group_commit_pending() {
            return;
        }
        let (grid::GroupDrop::Onto { dragged, .. } | grid::GroupDrop::Out(dragged)) = &drop;
        let key = record_key(dragged);
        let members = if self.has_targets() && self.tile_selected(dragged) {
            match self.action_targets() {
                Ok(targets) => targets,
                Err(error) => {
                    self.selection_error =
                        Some(format!("Groups not changed: {}", Self::folder_error(error)));
                    return;
                }
            }
        } else {
            vec![key]
        };
        let target = match &drop {
            grid::GroupDrop::Onto { target, .. } => Some(record_key(target)),
            grid::GroupDrop::Out(_) => None,
        };
        if members
            .iter()
            .chain(target.as_ref())
            .any(|key| self.job_busy.contains(key))
        {
            self.selection_error = Some(BUSY_MESSAGE.into());
            return;
        }
        let edit = match target {
            Some(target) => GroupEdit::With { target, members },
            None => GroupEdit::Ungroup(members),
        };
        self.commit_group_edit(edit, GroupFinish::Drop);
    }

    pub(crate) fn change_groups(&mut self, action: GroupAction) {
        if self.selected_review.is_some() || self.folder.is_none() {
            return;
        }
        self.selection_status = None;
        self.selection_error = None;
        if self.group_commit_pending() {
            return;
        }
        // Grouping changes which photos the view lists.
        self.grid.invalidate();
        let targets = match action {
            GroupAction::Bursts | GroupAction::UngroupBursts => {
                if !self.job_busy.is_empty() {
                    self.selection_error = Some(BUSY_MESSAGE.into());
                    return;
                }
                Vec::new()
            }
            GroupAction::Group | GroupAction::Ungroup => match self.action_targets() {
                Ok(targets) if targets.iter().any(|key| self.job_busy.contains(key)) => {
                    self.selection_error = Some(BUSY_MESSAGE.into());
                    return;
                }
                Ok(targets) if targets.is_empty() => return,
                Ok(targets) => targets,
                Err(error) => {
                    self.selection_error =
                        Some(format!("Groups not changed: {}", Self::folder_error(error)));
                    return;
                }
            },
        };
        let edit = match action {
            GroupAction::Bursts => match self.group_gap.trim().parse::<u32>() {
                Ok(gap) if gap <= MAX_STACK_GAP_MS => GroupEdit::Bursts(gap),
                _ => {
                    self.selection_error = Some(format!(
                        "Enter the largest gap between burst photos in milliseconds (0 to {MAX_STACK_GAP_MS})."
                    ));
                    return;
                }
            },
            GroupAction::UngroupBursts => GroupEdit::UngroupBursts,
            GroupAction::Ungroup => GroupEdit::Ungroup(targets),
            GroupAction::Group => GroupEdit::Group(targets),
        };
        self.commit_group_edit(edit, GroupFinish::Change(action));
    }

    /// Adopts the answer to a grouping change, now or (`adopted`) in a later frame. A change
    /// whose outcome is not known lists the view again, so it shows what was saved.
    pub(crate) fn finish_group_edit(
        &mut self,
        finish: GroupFinish,
        result: Result<EditAnswer, FolderSessionError>,
        adopted: bool,
    ) {
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                let transient = error.database_unreachable();
                let text = Self::folder_error(error);
                self.selection_error = Some(if adopted {
                    format!(
                        "The group change did not finish normally: {text}. The view was listed again."
                    )
                } else if matches!(finish, GroupFinish::Collapse { .. }) {
                    format!("Group not changed: {text}")
                } else if transient {
                    format!("Groups not changed: {text}")
                } else {
                    format!("Groups not changed: {text}. Scan again to revalidate the photos.")
                });
                if adopted {
                    self.grid.invalidate();
                    self.reload_around_displayed();
                    self.refresh_selection_summary();
                }
                return;
            }
        };
        // Every grouping change changes which photos the view lists.
        if let GroupFinish::Collapse {
            id,
            collapsed,
            displayed,
        } = finish
        {
            self.grid.invalidate_preserving_rows();
            if collapsed {
                if let Some(child) = displayed {
                    self.group_children.insert(id, child);
                }
                self.reload_around_displayed();
            } else if let Some(child) = self.group_children.remove(&id) {
                self.reload_around_displayed();
                self.restore_group_child(&child);
            } else {
                self.reload_around_displayed();
            }
            self.refresh_selection_summary();
            return;
        }
        self.grid.invalidate();
        let (message, new_group) = group_message(&finish, answer);
        self.selection_status = Some(message);
        match finish {
            GroupFinish::Change(GroupAction::Group) => {
                self.selection.clear();
                self.selected_groups.clear();
                self.selected_groups.extend(new_group);
            }
            GroupFinish::Change(GroupAction::Ungroup) => self.selected_groups.clear(),
            _ => {}
        }
        self.last_activity = Instant::now();
        self.reload_around_displayed();
        self.refresh_selection_summary();
    }
}

/// The status line for a saved grouping change, and a group made by hand (it gets selected).
fn group_message(finish: &GroupFinish, answer: EditAnswer) -> (String, Option<String>) {
    let dropped = matches!(finish, GroupFinish::Drop);
    let ungrouped_bursts = matches!(finish, GroupFinish::Change(GroupAction::UngroupBursts));
    match answer {
        EditAnswer::Grouped(GroupOutcome::Unchanged) if dropped => {
            ("Those photos are already in that group.".into(), None)
        }
        EditAnswer::Grouped(GroupOutcome::Unchanged) => {
            ("Those photos are already grouped.".into(), None)
        }
        EditAnswer::Grouped(GroupOutcome::Changed { photos, .. }) if dropped => (
            format!("Moved {photos} photo(s) into the group by drag and drop."),
            None,
        ),
        EditAnswer::Grouped(GroupOutcome::Changed {
            stack_id, photos, ..
        }) => (
            format!("Grouped {photos} photo(s); the whole group is now selected."),
            Some(stack_id),
        ),
        EditAnswer::Ungrouped(UngroupOutcome::Unchanged) if dropped => {
            ("That photo is not in a group.".into(), None)
        }
        EditAnswer::Ungrouped(UngroupOutcome::Unchanged) if ungrouped_bursts => (
            "There are no automatic burst groups to ungroup.".into(),
            None,
        ),
        EditAnswer::Ungrouped(UngroupOutcome::Changed {
            photos, dissolved, ..
        }) if ungrouped_bursts => (
            format!("Ungrouped {photos} photo(s) from {dissolved} burst group(s)."),
            None,
        ),
        EditAnswer::Ungrouped(UngroupOutcome::Unchanged) => {
            ("No selected photo is in a group.".into(), None)
        }
        EditAnswer::Ungrouped(UngroupOutcome::Changed {
            photos, dissolved, ..
        }) => (
            format!(
                "Took {photos} photo(s) out of their groups; {dissolved} group(s) with one photo left were removed."
            ),
            None,
        ),
        EditAnswer::Bursts(done) => {
            let mut message = format!(
                "Grouped {} photo(s) into {} group(s); existing groups were not changed.",
                done.photos, done.groups
            );
            if done.unknown_time > 0 {
                message.push_str(&format!(
                    " {} photo(s) without a usable capture time were left ungrouped.",
                    done.unknown_time
                ));
            }
            (message, None)
        }
        _ => ("Groups changed.".into(), None),
    }
}
