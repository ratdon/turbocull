//! Folder database rows in a plain Rename (design 10.5, PLF-08, PLF-16). After every file has
//! its new name, the rows of the job's files take theirs in two journalled steps, as the files
//! do: all rows leave their old names for job-owned temporary names in one transaction (the
//! old keys are retired, as in the culling rename), then take their new names and matching
//! keys in a second one. Each step moves only the rows found at its starting names, and no
//! other record can hold those names, so a replay after a crash is harmless. Roll Back runs
//! the steps backwards before the old file names come back.

use super::*;
use crate::platform::FolderSession;
use turbocull_core::db::PlainRows;
use turbocull_core::settings::SqliteDurability;

/// Every row of the job left its old name.
const STAGE_ROWS_PARKED: &str = "rows_to_temporary";
/// Roll Back started; Finish continues it.
const STAGE_ROWS_ROLL_BACK: &str = "rows_roll_back";
/// Roll Back: every row left its new name.
const STAGE_ROWS_RETURNED: &str = "rows_returned";

/// The `.turbocull.db` of a plain rename's folder, open in direct mode.
pub(super) struct RenameRows(FolderSession);

impl RenameRows {
    /// Refused, with nothing changed, as [`rows::Databases::open`] refuses a source.
    pub(super) fn open(folders: &PlainFolders) -> Result<Self, PlainError> {
        rows::open_session(folders, &folders.source, false).map(Self)
    }

    /// The database of a journalled rename that planned database work, when the folder still
    /// has its `.turbocull.db`; `None` otherwise.
    pub(super) fn for_job(
        store: &PlainJournal,
        id: &str,
        folders: &PlainFolders,
    ) -> Result<Option<Self>, PlainError> {
        if !rows::planned(store, id)? || regular_file(folders.source(), FOLDER_DATABASE)?.is_none()
        {
            return Ok(None);
        }
        Self::open(folders).map(Some)
    }

    /// Refuses the job, with nothing changed, when another record of the folder holds a new
    /// name or the matching key a row takes there.
    pub(super) fn check(&self, plan: &TransferPlan) -> Result<(), PlainError> {
        let old = self.rows_at(plan, |file| &file.source_name)?;
        let new = shifted(
            old.clone(),
            plan,
            |file| &file.source_name,
            |file| &file.destination_name,
        )?;
        let overlap = self.0.db()?.plain_overlap(&new, &old)?;
        if overlap.is_empty() {
            Ok(())
        } else {
            Err(PlainError::DatabaseOverlap(overlap))
        }
    }

    /// Every file has its new name: the rows take theirs. A row keeps a version only when it
    /// still describes its file.
    pub(super) fn forward(
        &mut self,
        store: &mut PlainJournal,
        plan: &TransferPlan,
        folder: &FolderLock,
        cancellation: &CancellationToken,
    ) -> Result<(), PlainError> {
        let id = plan.operation_id.as_str();
        if store.members(id, STAGE_ROWS_PARKED)?.is_empty() {
            self.step(
                plan,
                |file| &file.source_name,
                |file| &file.staged_name,
                Some(id),
            )?;
            store.record(id, &primaries(plan), STAGE_ROWS_PARKED)?;
        }
        let mut parked = self.rows_at(plan, |file| &file.staged_name)?;
        if !parked.is_empty() {
            let files: HashMap<&str, &PlannedFile> = members(plan)
                .map(|(_, file)| (file.staged_name.as_str(), file))
                .collect();
            let at_temporary = parked.clone();
            rows::refresh_versions(&mut parked, &files, folder, cancellation)?;
            let new = shifted(
                parked,
                plan,
                |file| &file.staged_name,
                |file| &file.destination_name,
            )?;
            self.0
                .db_mut()?
                .replace_plain_rows(&at_temporary, &new, None)?;
            fault::reached(fault::PLAIN_ROWS);
        }
        Ok(())
    }

    /// Roll Back: the rows take their old names again, with no version, so the next open
    /// reads each header. Repeating it is harmless.
    pub(super) fn restore(
        &mut self,
        store: &mut PlainJournal,
        plan: &TransferPlan,
    ) -> Result<(), PlainError> {
        let id = plan.operation_id.as_str();
        if store.members(id, STAGE_ROWS_ROLL_BACK)?.is_empty() {
            store.record(id, &primaries(plan), STAGE_ROWS_ROLL_BACK)?;
        }
        if !store.members(id, STAGE_ROWS_PARKED)?.is_empty()
            && store.members(id, STAGE_ROWS_RETURNED)?.is_empty()
        {
            self.step(
                plan,
                |file| &file.destination_name,
                |file| &file.staged_name,
                None,
            )?;
            store.record(id, &primaries(plan), STAGE_ROWS_RETURNED)?;
        }
        let parked = self.rows_at(plan, |file| &file.staged_name)?;
        if !parked.is_empty() {
            let mut old = shifted(
                parked.clone(),
                plan,
                |file| &file.staged_name,
                |file| &file.source_name,
            )?;
            for row in &mut old.photos {
                row.photo.file_version.clear();
            }
            self.0.db_mut()?.replace_plain_rows(&parked, &old, None)?;
            fault::reached(fault::PLAIN_ROWS);
        }
        Ok(())
    }

    pub(super) fn close(self) -> Result<(), PlainError> {
        self.0.close_and_clean_up(SqliteDurability::Full)?;
        Ok(())
    }

    /// Moves the rows at the `from` names of the job's files to their `to` names in one
    /// transaction.
    fn step(
        &mut self,
        plan: &TransferPlan,
        from: fn(&PlannedFile) -> &String,
        to: fn(&PlannedFile) -> &String,
        retired_by: Option<&str>,
    ) -> Result<(), PlainError> {
        let found = self.rows_at(plan, from)?;
        if !found.is_empty() {
            let moved = shifted(found.clone(), plan, from, to)?;
            self.0
                .db_mut()?
                .replace_plain_rows(&found, &moved, retired_by)?;
            fault::reached(fault::PLAIN_ROWS);
        }
        Ok(())
    }

    fn rows_at(
        &self,
        plan: &TransferPlan,
        name: fn(&PlannedFile) -> &String,
    ) -> Result<PlainRows, PlainError> {
        let names: Vec<String> = members(plan).map(|(_, file)| name(file).clone()).collect();
        Ok(self.0.db()?.plain_rows(&names)?)
    }
}

/// The job started a Roll Back of its rows; Finish then continues the Roll Back.
pub(super) fn returning(store: &PlainJournal, id: &str) -> Result<bool, PlainError> {
    Ok(!store.members(id, STAGE_ROWS_ROLL_BACK)?.is_empty())
}

impl preflight::JobRows for RenameRows {
    fn source_rows(&self, names: &[String]) -> Result<PlainRows, PlainError> {
        Ok(self.0.db()?.plain_rows(names)?)
    }

    fn target_rows(&self, names: &[String]) -> Result<PlainRows, PlainError> {
        self.source_rows(names)
    }

    fn target_names(&self) -> Result<HashSet<String>, PlainError> {
        Ok(self.0.db()?.plain_record_names()?)
    }
}

fn primaries(plan: &TransferPlan) -> Vec<u32> {
    rows::photos(plan)
        .into_iter()
        .map(|(primary, _)| primary)
        .collect()
}

/// `rows` read at the `from` names of the job's files, under their `to` names.
fn shifted(
    rows: PlainRows,
    plan: &TransferPlan,
    from: fn(&PlannedFile) -> &String,
    to: fn(&PlannedFile) -> &String,
) -> Result<PlainRows, PlainError> {
    let names: HashMap<&str, &str> = members(plan)
        .map(|(_, file)| (from(file).as_str(), to(file).as_str()))
        .collect();
    rows::renamed(rows, &names)
}
