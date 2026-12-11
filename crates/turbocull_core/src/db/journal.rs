//! Operation journals: plans, progress and completion.

use super::*;

impl LocalDatabase {
    pub fn prepare_operation(
        &mut self,
        id: &str,
        kind: OperationKind,
        version: u32,
        plan: &[u8],
    ) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if id.trim().is_empty() || version == 0 || plan.is_empty() {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        self.connection.execute(
            "INSERT INTO local_operation_journals (id, kind, plan_version, plan)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, kind.as_str(), i64::from(version), plan],
        )?;
        Ok(())
    }

    pub fn operation_plan(&self, id: &str) -> Result<Option<OperationJournalPlan>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let saved: Option<(String, i64, Vec<u8>)> = self
            .connection
            .query_row(
                "SELECT kind, plan_version, plan FROM local_operation_journals WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        saved
            .map(|(kind, version, payload)| {
                Ok(OperationJournalPlan {
                    kind: OperationKind::from_str(&kind)?,
                    version,
                    payload,
                })
            })
            .transpose()
    }

    pub fn operation_ids(&self, after_id: Option<&str>) -> Result<Vec<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT id FROM local_operation_journals WHERE id > ?1 ORDER BY id LIMIT 128",
        )?;
        let rows = statement.query_map([after_id.unwrap_or("")], |row| row.get(0))?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub fn append_operation_progress(
        &mut self,
        id: &str,
        member_index: Option<u32>,
        stage: &str,
        evidence: Option<&[u8]>,
    ) -> Result<i64, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if stage.trim().is_empty() {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sequence =
            transfer::insert_operation_progress(&transaction, id, member_index, stage, evidence)?;
        transaction.commit()?;
        Ok(sequence)
    }

    /// Records `stage` for every member in one transaction, so a job that reaches a stage
    /// for many files does not pay one durable commit per file.
    pub fn append_operation_progress_members(
        &mut self,
        id: &str,
        members: &[u32],
        stage: &str,
    ) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if stage.trim().is_empty() {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        if members.is_empty() {
            return Ok(());
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The journal checks in `insert_operation_progress` read every earlier row of the
        // journal, so they run once per batch, not once per member.
        let mut sequence =
            transfer::insert_operation_progress(&transaction, id, Some(members[0]), stage, None)?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO local_operation_progress (journal_id, sequence, member_index, stage)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for member in &members[1..] {
                sequence = sequence
                    .checked_add(1)
                    .ok_or(DatabaseError::OperationSequenceExhausted)?;
                insert.execute(params![id, sequence, i64::from(*member), stage])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn operation_progress(
        &self,
        id: &str,
        after_sequence: i64,
    ) -> Result<Vec<OperationJournalProgress>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT sequence, member_index, stage, evidence FROM local_operation_progress
             WHERE journal_id = ?1 AND sequence > ?2 ORDER BY sequence LIMIT 128",
        )?;
        let rows = statement.query_map(params![id, after_sequence], |row| {
            Ok(OperationJournalProgress {
                sequence: row.get(0)?,
                member_index: row.get(1)?,
                stage: row.get(2)?,
                evidence: row.get(3)?,
            })
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }
}
