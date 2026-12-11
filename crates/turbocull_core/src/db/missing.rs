//! Reconciling photos a scan no longer found.

use super::*;

impl LocalDatabase {
    pub fn visit_missing_root_photos(
        &self,
        mut visit: impl FnMut(&RelativeLocator) -> Result<(), DatabaseError>,
    ) -> Result<(), DatabaseError> {
        let mut statement = self.connection.prepare(
            "SELECT relative_path FROM photos
             WHERE presence_state = 'missing' AND instr(relative_path, '/') = 0",
        )?;
        for path in statement.query_map([], |row| row.get::<_, String>(0))? {
            visit(&RelativeLocator::new(vec![path?]).map_err(DatabaseError::Provider)?)?;
        }
        Ok(())
    }

    pub fn remove_confirmed_missing_root_photos(
        &mut self,
        missing: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut removed = 0;
        {
            let mut delete = transaction.prepare(
                "DELETE FROM photos WHERE relative_path = ?1 AND presence_state = 'missing'
                   AND instr(relative_path, '/') = 0",
            )?;
            for path in missing {
                removed += delete.execute([path.as_ref()])?;
            }
        }
        if removed != 0 {
            advance_observation_generation(&transaction)?;
            transaction.commit()?;
        }
        Ok(removed)
    }

    pub fn reconcile_missing_root_arws(
        &mut self,
        cancellation: &CancellationToken,
        is_present: impl FnMut(&RelativeLocator) -> Result<bool, ProviderError>,
        verify_folder: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<usize, DatabaseError> {
        self.reconcile_missing_arws_scoped(cancellation, false, is_present, verify_folder)
    }

    pub fn reconcile_missing_arws(
        &mut self,
        cancellation: &CancellationToken,
        is_present: impl FnMut(&RelativeLocator) -> Result<bool, ProviderError>,
        verify_folder: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<usize, DatabaseError> {
        self.reconcile_missing_arws_scoped(cancellation, true, is_present, verify_folder)
    }

    pub(super) fn reconcile_missing_arws_scoped(
        &mut self,
        cancellation: &CancellationToken,
        include_nested: bool,
        mut is_present: impl FnMut(&RelativeLocator) -> Result<bool, ProviderError>,
        verify_folder: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut last_path = String::new();
        let mut missing = 0;
        let mut portable_changed = false;
        loop {
            if cancellation.is_cancelled() {
                return Err(DatabaseError::Provider(ProviderError::Cancelled));
            }
            let paths = {
                let mut statement = transaction.prepare(
                    "SELECT relative_path FROM photos
                     WHERE relative_path > ?1 AND presence_state = 'present'
                     UNION
                     SELECT relative_path FROM local_unidentified_files
                     WHERE relative_path > ?2 AND presence_state = 'present'
                     ORDER BY relative_path LIMIT 128",
                )?;
                statement
                    .query_map(params![last_path, last_path], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            if paths.is_empty() {
                break;
            }
            let last_batch = paths.len() < 128;
            for path in paths {
                if cancellation.is_cancelled() {
                    return Err(DatabaseError::Provider(ProviderError::Cancelled));
                }
                last_path = path;
                if (!include_nested && last_path.contains('/'))
                    || PhotoFormat::of(last_path.rsplit('/').next().unwrap_or_default()).is_none()
                {
                    continue;
                }
                let locator =
                    RelativeLocator::new(last_path.split('/').map(str::to_owned).collect())
                        .map_err(DatabaseError::Provider)?;
                if !is_present(&locator).map_err(DatabaseError::Provider)? {
                    let photo_changed = transaction.execute(
                        "UPDATE photos SET presence_state = 'missing'
                         WHERE relative_path = ?1 AND presence_state = 'present'",
                        [&last_path],
                    )? != 0;
                    let unidentified_changed = transaction.execute(
                        "UPDATE local_unidentified_files SET presence_state = 'missing'
                         WHERE relative_path = ?1 AND presence_state = 'present'",
                        [&last_path],
                    )? != 0;
                    portable_changed |= photo_changed;
                    if photo_changed || unidentified_changed {
                        missing += 1;
                    }
                }
            }
            if last_batch {
                break;
            }
        }
        if cancellation.is_cancelled() {
            return Err(DatabaseError::Provider(ProviderError::Cancelled));
        }
        verify_folder().map_err(DatabaseError::Provider)?;
        if cancellation.is_cancelled() {
            return Err(DatabaseError::Provider(ProviderError::Cancelled));
        }
        if portable_changed {
            advance_observation_generation(&transaction)?;
        }
        if missing > 0 {
            transaction.commit()?;
        }
        Ok(missing)
    }
}
