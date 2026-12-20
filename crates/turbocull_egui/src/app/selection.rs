//! Action targets, groups, explicit selection and bulk edits.

use turbocull_egui::platform::worker_edits::{DecisionEdit, EditAnswer};

use crate::*;

pub(crate) struct GroupDecisionPrompt {
    keys: Vec<PhotoRecordKey>,
    edit: BulkEdit,
    mixed_groups: usize,
}

impl DesktopApp {
    pub(crate) fn has_targets(&self) -> bool {
        !self.selection.is_empty() || !self.selected_groups.is_empty()
    }

    /// Selected records plus every reviewable member of the selected groups, read now through
    /// the database worker (plan B5f-3).
    pub(crate) fn action_targets(&self) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        let mut keys: BTreeSet<PhotoRecordKey> = self.selection.iter().cloned().collect();
        if !self.selected_groups.is_empty() {
            let folder = self
                .folder
                .as_ref()
                .ok_or(FolderSessionError::DatabaseNotOpen)?;
            let ids: Vec<String> = self.selected_groups.iter().cloned().collect();
            for batch in ids.chunks(MAX_STACK_REQUEST) {
                keys.extend(folder.read_stack_members(batch, self.page_load.read_wait)?);
            }
        }
        Ok(keys.into_iter().collect())
    }

    pub(crate) fn toggle_group(&mut self, id: String) {
        self.toggle_group_selection(id);
        self.selection_status = None;
        self.refresh_selection_summary();
    }

    fn toggle_group_selection(&mut self, id: String) -> bool {
        if self.selected_groups.remove(&id) {
            return false;
        }
        self.selected_groups.insert(id)
    }

    /// Shows the member that was displayed when its group was collapsed (design Section
    /// 7.2), scrolled into view, unless it left the view or changed since.
    pub(crate) fn restore_group_child(&mut self, child: &PhotoRecordKey) {
        let Some(cursor) = self.read_cursor(child).ok().flatten() else {
            return;
        };
        let photo = self
            .read_page(PageRequest::StartingAt(&cursor), 1)
            .ok()
            .and_then(|page| page.photos.into_iter().next())
            .filter(|photo| record_key(photo) == *child);
        if let Some(photo) = photo {
            self.grid.follow(&photo);
            let displayed = self
                .selected_photo
                .as_ref()
                .is_some_and(|selected| same_record(selected, &photo));
            if !displayed {
                self.show_from_grid(photo);
            }
        }
    }

    pub(crate) fn held_status(&self) -> Option<&'static str> {
        let selected = self.selected_photo.as_ref()?;
        if !self
            .photo_view
            .filter
            .matches(selected.rating, selected.tagged)
        {
            Some("outside the current filter; held until you navigate")
        } else if !self
            .photo_page
            .iter()
            .any(|photo| same_record(photo, selected))
        {
            Some("not on this page")
        } else {
            None
        }
    }

    /// Adds or removes one photo without changing the displayed photo (tests).
    #[cfg(test)]
    pub(crate) fn toggle_selection(&mut self, photo: &ReviewablePhoto) {
        self.selection.toggle(record_key(photo));
        self.selection_status = None;
        self.refresh_selection_summary();
    }

    /// File jobs act on the selection; with none, on the displayed photo (it is the
    /// selection of one, owner decision 2026-10-14 (c)).
    pub(crate) fn has_job_targets(&self) -> bool {
        self.has_targets() || (self.selected_review.is_none() && self.selected_photo.is_some())
    }

    pub(crate) fn job_targets(&self) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        if self.has_targets() {
            return self.action_targets();
        }
        Ok(self.selected_photo.iter().map(record_key).collect())
    }

    fn collapsed_cover(&self, photo: &ReviewablePhoto) -> Option<&String> {
        let id = photo.stack_id.as_ref()?;
        if !self.navigation_view().stacks {
            return None;
        }
        self.group_summaries.get(id).map_or_else(
            || self.grid.cover_group(&record_key(photo)),
            |group| group.collapsed.then_some(&group.id),
        )
    }

    /// The selection is shown as tile highlights: the explicit set, or the displayed photo
    /// when the set is empty.
    pub(crate) fn tile_selected(&self, photo: &ReviewablePhoto) -> bool {
        if self.has_targets() {
            self.selection.contains(&record_key(photo))
                || self
                    .collapsed_cover(photo)
                    .is_some_and(|id| self.selected_groups.contains(id))
        } else {
            self.selected_photo
                .as_ref()
                .is_some_and(|shown| same_record(shown, photo))
        }
    }

    /// Explorer-style grid selection (owner decision 2026-10-14 (c)). The most recently
    /// selected photo is displayed; a selection of only the displayed photo is kept empty,
    /// because the displayed photo is then the selection.
    pub(crate) fn select_in_grid(&mut self, photo: ReviewablePhoto, mode: grid::SelectMode) {
        let key = record_key(&photo);
        let displayed = self.selected_photo.as_ref().map(record_key);
        let cover = self.collapsed_cover(&photo).cloned();
        let show = match mode {
            grid::SelectMode::Only => {
                self.selection.clear();
                self.selected_groups.clear();
                self.selected_groups.extend(cover);
                self.selection_anchor = Some(key);
                true
            }
            grid::SelectMode::Toggle => {
                if !self.has_targets()
                    && let Some(displayed) = displayed.filter(|shown| *shown != key)
                {
                    self.selection.insert(displayed);
                }
                let added = match cover {
                    Some(id) => self.toggle_group_selection(id),
                    None => self.selection.toggle(key.clone()),
                };
                if added {
                    self.selection_anchor = Some(key);
                }
                added
            }
            grid::SelectMode::Range => {
                let anchor = self.selection_anchor.clone().or(displayed.clone());
                self.select_range(anchor, key, displayed);
                true
            }
        };
        if show {
            self.show_from_grid(photo);
        }
        self.finish_selection_change();
    }

    /// An arrow key without Shift: the selection collapses to the newly displayed photo.
    pub(crate) fn collapse_selection(&mut self) {
        self.selection_anchor = None;
        if self.has_targets() {
            self.clear_selection();
        }
    }

    /// Shift+arrow: shows the next or previous photo and extends the selection to it.
    pub(crate) fn extend_selection(&mut self, forward: bool) {
        let Some(before) = self.selected_photo.as_ref().map(record_key) else {
            return;
        };
        self.move_photo(forward);
        let Some(after) = self.selected_photo.as_ref().map(record_key) else {
            return;
        };
        if after == before {
            return;
        }
        let anchor = self.selection_anchor.clone().unwrap_or(before.clone());
        self.selection_anchor = Some(anchor.clone());
        self.select_range(Some(anchor), after, Some(before));
        self.finish_selection_change();
    }

    /// Replaces the selection with the listed photos from `anchor` to `key`. Without a
    /// listed range (view still being listed, anchor gone) the photo is only added.
    fn select_range(
        &mut self,
        anchor: Option<PhotoRecordKey>,
        key: PhotoRecordKey,
        displayed: Option<PhotoRecordKey>,
    ) {
        let range = anchor.as_ref().and_then(|anchor| {
            let index = self.grid.index_keys()?;
            let from = index.iter().position(|listed| listed == anchor)?;
            let to = index.iter().position(|listed| *listed == key)?;
            Some(index[from.min(to)..=from.max(to)].to_vec())
        });
        let replace = range.is_some();
        let keys = range.unwrap_or_else(|| {
            let mut keys = vec![key];
            if !self.has_targets() {
                keys.extend(displayed);
            }
            keys
        });
        if replace {
            self.selection.clear();
            self.selected_groups.clear();
        }
        for listed in keys {
            if let Some(id) = self.grid.cover_group(&listed) {
                self.selected_groups.insert(id.clone());
            } else {
                self.selection.insert(listed);
            }
        }
    }

    fn finish_selection_change(&mut self) {
        let displayed = self.selected_photo.as_ref().map(record_key);
        if self.selected_groups.is_empty()
            && self.selection.len() == 1
            && displayed.is_some_and(|shown| self.selection.contains(&shown))
        {
            self.selection.clear();
        }
        self.selection_status = None;
        self.refresh_selection_summary();
    }

    pub(crate) fn select_all_in_view(&mut self) {
        let Some(folder) = &self.folder else {
            return;
        };
        // A read the drive does not answer in time keeps the selection (plan B5f-5b-1).
        match folder.read_filter_keys(&self.photo_view.filter, self.page_load.read_wait) {
            Ok(keys) => {
                self.selection.clear();
                for key in keys {
                    self.selection.insert(key);
                }
                self.selection_status = None;
                self.selection_error = None;
            }
            Err(error) => {
                self.selection_error = Some(format!(
                    "Cannot select photos: {}",
                    Self::folder_error(error)
                ));
            }
        }
        self.refresh_selection_summary();
    }

    pub(crate) fn refresh_selection_summary(&mut self) {
        self.refresh_group_summaries();
        self.selection_summary = SelectionSummary::default();
        if self.selection.is_empty() || self.folder.is_none() {
            return;
        }
        let keys: Vec<_> = self.selection.iter().cloned().collect();
        match self.read_states(&keys) {
            Ok(states) => {
                let found: std::collections::HashSet<_> =
                    states.iter().map(|state| state.key.clone()).collect();
                for state in &states {
                    self.selection_summary.add(state.rating, state.tagged);
                }
                let removed = self.selection.retain(|key| found.contains(key));
                if removed > 0 {
                    self.selection_status = Some(format!(
                        "{removed} selected photo(s) are no longer reviewable and were deselected."
                    ));
                }
            }
            Err(error) => {
                self.selection_error = Some(format!(
                    "Cannot read selected photos: {}",
                    Self::folder_error(error)
                ));
            }
        }
    }

    pub(crate) fn edit_selection(&mut self, edit: BulkEdit) {
        if !self.has_targets()
            || self.selected_review.is_some()
            || self.group_decision_prompt.is_some()
        {
            return;
        }
        let keys = match self.action_targets() {
            Ok(keys) => keys,
            Err(error) => {
                self.selection_error = Some(format!(
                    "Selection not changed: {}",
                    Self::folder_error(error)
                ));
                return;
            }
        };
        if keys.is_empty() || !self.selection_edit_ready(&keys) {
            return;
        }
        match self.mixed_group_count(edit) {
            Ok(0) => self.save_selection_edit(keys, edit),
            Ok(mixed_groups) => {
                self.selection_error = None;
                self.group_decision_prompt = Some(GroupDecisionPrompt {
                    keys,
                    edit,
                    mixed_groups,
                });
            }
            Err(error) => {
                self.selection_error = Some(format!(
                    "Selection not changed: cannot check group decisions: {}",
                    Self::folder_error(error)
                ));
            }
        }
    }

    fn mixed_group_count(&self, edit: BulkEdit) -> Result<usize, FolderSessionError> {
        if self.selected_groups.is_empty() {
            return Ok(0);
        }
        let folder = self
            .folder
            .as_ref()
            .ok_or(FolderSessionError::DatabaseNotOpen)?;
        let ids: Vec<_> = self.selected_groups.iter().cloned().collect();
        let mut mixed_groups = 0;
        for batch in ids.chunks(MAX_STACK_REQUEST) {
            for group in folder.read_stack_summaries(batch, self.page_load.read_wait)? {
                let members = group.members;
                let mixed = match edit {
                    BulkEdit::Rating(_) => members.found > 0 && members.uniform_rating().is_none(),
                    BulkEdit::ToggleKeep => members.tagged > 0 && members.tagged < members.found,
                };
                mixed_groups += usize::from(mixed);
            }
        }
        Ok(mixed_groups)
    }

    pub(crate) fn group_decision_window(&mut self, context: &eframe::egui::Context) {
        let Some(prompt) = &self.group_decision_prompt else {
            return;
        };
        let (button, field, note) = match prompt.edit {
            BulkEdit::Rating(0) => (
                "Clear Ratings".into(),
                "mixed ratings",
                "This removes ratings from all selected photos without restoring any earlier ratings.",
            ),
            BulkEdit::Rating(value) => (
                if value == 1 {
                    "Set 1 Star".into()
                } else {
                    format!("Set {value} Stars")
                },
                "mixed ratings",
                "Clearing ratings later will not restore previous ratings.",
            ),
            BulkEdit::ToggleKeep => (
                "Toggle Keep".into(),
                "a mix of kept and unkept photos",
                "This applies one Keep value to the whole selection. Toggling again will not restore the previous mix of kept and unkept photos.",
            ),
        };
        let mut confirm = false;
        let mut cancel = false;
        let shown = crate::native_window::Dialog::new("Confirm Group Edit", [500.0, 220.0])
            .closable()
            .prompt()
            .show(context, |ui| {
                ui.label(format!(
                    "This edit applies to all {} photos selected for this action, including group members hidden by filters.",
                    prompt.keys.len()
                ));
                ui.label(if prompt.mixed_groups == 1 {
                    format!("1 selected group has {field}.")
                } else {
                    format!("{} selected groups have {field}.", prompt.mixed_groups)
                });
                ui.label(note);
                ui.horizontal_wrapped(|ui| {
                    cancel = ui.button("Cancel").clicked();
                    confirm = ui.button(button).clicked();
                });
                cancel |= ui.input(|input| input.key_pressed(eframe::egui::Key::Escape));
            });
        if cancel || shown.close {
            self.resolve_group_decision(false);
        } else if confirm {
            self.resolve_group_decision(true);
        }
    }

    pub(crate) fn resolve_group_decision(&mut self, confirm: bool) {
        if let Some(prompt) = self.group_decision_prompt.take()
            && confirm
            && self.selection_edit_ready(&prompt.keys)
        {
            self.save_selection_edit(prompt.keys, prompt.edit);
        }
    }

    fn selection_edit_ready(&mut self, keys: &[PhotoRecordKey]) -> bool {
        if keys.iter().any(|key| self.job_busy.contains(key)) {
            self.selection_error = Some(BUSY_MESSAGE.into());
            return false;
        }
        if self.commit_pending() {
            self.selection_error = Some(super::decision_commit::COMMIT_STILL_PENDING.into());
            return false;
        }
        self.folder.is_some()
    }

    fn save_selection_edit(&mut self, keys: Vec<PhotoRecordKey>, edit: BulkEdit) {
        let edit = DecisionEdit::Many { keys, edit };
        let Some(result) = self.commit_edit(edit, super::decision_commit::CommitKind::Bulk) else {
            self.selection_error = Some(super::decision_commit::COMMIT_PENDING.into());
            return;
        };
        match result {
            Ok(answer) => {
                self.selection_error = None;
                if let EditAnswer::Many(outcome) = answer {
                    self.selection_status = Some(super::decision_commit::bulk_saved_text(outcome));
                }
                let mut shown_keys: Vec<_> = self.photo_page.iter().map(record_key).collect();
                shown_keys.extend(self.selected_photo.iter().map(record_key));
                let current: std::collections::HashMap<_, _> = match self.read_states(&shown_keys) {
                    Ok(states) => states
                        .into_iter()
                        .map(|state| (state.key, (state.rating, state.tagged)))
                        .collect(),
                    Err(error) => {
                        self.selection_error = Some(format!(
                            "The change is saved, but the shown values were not refreshed: {}",
                            Self::folder_error(error)
                        ));
                        std::collections::HashMap::new()
                    }
                };
                let update = |photo: &mut ReviewablePhoto| {
                    if let Some((rating, tagged)) = current.get(&record_key(photo)) {
                        photo.rating = *rating;
                        photo.tagged = *tagged;
                    }
                };
                self.photo_page.iter_mut().for_each(update);
                self.selected_photo.iter_mut().for_each(update);
                if let Some(shown) = &mut self.presented_photo {
                    update(&mut shown.photo);
                }
                self.grid.refresh_records();
                if self.photo_view.filter.is_active() {
                    // A bulk rating/tag change can move photos in or out of an active filter,
                    // and the listing is what grid rows and page moves resolve records from.
                    self.grid.invalidate();
                }
            }
            Err(error) if error.database_unreachable() => {
                self.selection_error = Some(format!(
                    "Selection not changed: {}",
                    Self::folder_error(error)
                ));
            }
            Err(error) => {
                self.selection_error = Some(format!(
                    "Selection not changed: {}. Scan again to revalidate the selected photos.",
                    Self::folder_error(error)
                ));
            }
        }
        self.refresh_selection_summary();
    }
}
