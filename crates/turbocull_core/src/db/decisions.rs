//! Single-photo decisions and manual groups.

use super::*;

impl LocalDatabase {
    pub fn edit_photo(
        &mut self,
        metadata_hash: &str,
        locator: &RelativeLocator,
        decision: PhotoDecision,
    ) -> Result<EditOutcome, DatabaseError> {
        self.edit_photo_at(metadata_hash, locator, decision, utc_now_micros()?)
    }

    pub(super) fn edit_photo_at(
        &mut self,
        metadata_hash: &str,
        locator: &RelativeLocator,
        decision: PhotoDecision,
        now: i64,
    ) -> Result<EditOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if let PhotoDecision::Rating(rating) = decision
            && rating > 5
        {
            return Err(DatabaseError::InvalidRating(rating));
        }
        let relative_path = locator.segments().join("/");
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous: Option<(u8, bool)> = transaction
            .query_row(
                concat!(
                    "SELECT rating, tagged FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2
                     AND presence_state = 'present' AND identity_status != 'insufficient' AND ",
                    scan_listed_sql!()
                ),
                params![metadata_hash, relative_path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (rating, tagged) = previous.ok_or(DatabaseError::PhotoNotFound)?;
        if matches!(decision, PhotoDecision::Rating(value) if value == rating)
            || matches!(decision, PhotoDecision::Tagged(value) if value == tagged)
        {
            return Ok(EditOutcome::Unchanged);
        }
        let updated_at = now.max(
            self.last_edit_at
                .checked_add(1)
                .ok_or(DatabaseError::EditSequenceExhausted)?,
        );
        let generation: i64 = transaction.query_row(
            "SELECT portable_generation FROM local_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let generation = generation
            .checked_add(1)
            .ok_or(DatabaseError::GenerationExhausted)?;
        match decision {
            PhotoDecision::Rating(value) => {
                transaction.execute(
                    "UPDATE photos SET rating = ?3, updated_at = ?4 WHERE metadata_hash = ?1 AND relative_path = ?2",
                    params![metadata_hash, relative_path, value, updated_at],
                )?;
            }
            PhotoDecision::Tagged(value) => {
                transaction.execute(
                    "UPDATE photos SET tagged = ?3, updated_at = ?4 WHERE metadata_hash = ?1 AND relative_path = ?2",
                    params![metadata_hash, relative_path, value, updated_at],
                )?;
            }
        }
        transaction.execute(
            "UPDATE local_state SET portable_generation = ?1, pending_sync = 1 WHERE id = 1",
            [generation],
        )?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(EditOutcome::Changed {
            updated_at,
            generation,
        })
    }

    pub fn create_manual_stack(
        &mut self,
        stack_id: &str,
        members: &[PhotoKey<'_>],
    ) -> Result<EditOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if stack_id.is_empty() || members.len() < 2 {
            return Err(DatabaseError::InvalidManualStack);
        }
        let mut paths = HashSet::new();
        let mut order = Vec::with_capacity(members.len());
        for (index, member) in members.iter().enumerate() {
            let relative_path = member.locator.segments().join("/");
            if !paths.insert(relative_path.clone()) {
                return Err(DatabaseError::InvalidManualStack);
            }
            let stack_order =
                i64::try_from(index).map_err(|_| DatabaseError::InvalidManualStack)?;
            order.push((member.metadata_hash, relative_path, stack_order));
        }
        let now = utc_now_micros()?;
        self.create_manual_stack_at(stack_id, &order, now)
    }

    pub(super) fn create_manual_stack_at(
        &mut self,
        stack_id: &str,
        members: &[(&str, String, i64)],
        now: i64,
    ) -> Result<EditOutcome, DatabaseError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM stacks WHERE id = ?1)",
            [stack_id],
            |row| row.get(0),
        )?;
        if exists {
            return Err(DatabaseError::ManualStackAlreadyExists);
        }
        for (metadata_hash, relative_path, _) in members {
            let stack_id: Option<Option<String>> = transaction
                .query_row(
                    "SELECT stack_id FROM photos WHERE metadata_hash = ?1 AND relative_path = ?2
                     AND presence_state = 'present' AND identity_status != 'insufficient'",
                    params![metadata_hash, relative_path],
                    |row| row.get(0),
                )
                .optional()?;
            match stack_id {
                Some(None) => {}
                Some(Some(_)) => return Err(DatabaseError::PhotoAlreadyStacked),
                None => return Err(DatabaseError::PhotoNotFound),
            }
        }
        let updated_at = now.max(
            self.last_edit_at
                .checked_add(1)
                .ok_or(DatabaseError::EditSequenceExhausted)?,
        );
        let generation: i64 = transaction.query_row(
            "SELECT portable_generation FROM local_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let generation = generation
            .checked_add(1)
            .ok_or(DatabaseError::GenerationExhausted)?;
        transaction.execute(
            "INSERT INTO stacks (id, user_modified, created_at, updated_at) VALUES (?1, 1, ?2, ?2)",
            params![stack_id, updated_at],
        )?;
        for (metadata_hash, relative_path, stack_order) in members {
            transaction.execute(
                "UPDATE photos SET stack_id = ?3, stack_order = ?4, updated_at = ?5
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![
                    metadata_hash,
                    relative_path,
                    stack_id,
                    stack_order,
                    updated_at
                ],
            )?;
        }
        transaction.execute(
            "UPDATE local_state SET portable_generation = ?1, pending_sync = 1 WHERE id = 1",
            [generation],
        )?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(EditOutcome::Changed {
            updated_at,
            generation,
        })
    }
}
