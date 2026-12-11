//! Photo groups (design Sections 7.1/7.2): explicit grouping, extraction, collapse state and
//! burst grouping by capture-time gap. Every change is one transaction that advances the
//! portable generation; a photo's `updated_at` changes when its group placement changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use super::review::REVIEWABLE_ROOT;
use super::{DatabaseError, LocalDatabase, advance_observation_generation, utc_now_micros};
use crate::review::{PhotoRecordKey, SelectionSummary};
use crate::stacking::{CaptureInstant, MAX_STACK_GAP_MS, burst_runs};

mod bursts;

pub(super) const UPSERT_STACK_SQL: &str =
    "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
     VALUES (?1, ?2, ?3, ?4, ?5)
     ON CONFLICT(id) DO UPDATE SET
        collapsed = CASE WHEN excluded.updated_at > stacks.updated_at
                         THEN excluded.collapsed ELSE stacks.collapsed END,
        user_modified = MAX(stacks.user_modified, excluded.user_modified),
        updated_at = MAX(stacks.updated_at, excluded.updated_at)
     WHERE excluded.updated_at > stacks.updated_at
        OR excluded.user_modified > stacks.user_modified";

/// Most groups summarized or expanded in one request (a page never shows more).
pub const MAX_STACK_REQUEST: usize = 1_024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StackSummary {
    pub id: String,
    pub collapsed: bool,
    /// Created by capture-gap grouping and not edited by hand since.
    pub automatic: bool,
    /// Decisions of the group's reviewable members, including ones the filter hides.
    pub members: SelectionSummary,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GroupOutcome {
    Unchanged,
    Changed {
        stack_id: String,
        photos: usize,
        generation: i64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UngroupOutcome {
    Unchanged,
    Changed {
        photos: usize,
        dissolved: usize,
        generation: i64,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GapGrouping {
    pub groups: usize,
    pub photos: usize,
    /// Reviewable photos left out because their capture time is missing or malformed.
    pub unknown_time: usize,
}

struct Member {
    key: PhotoRecordKey,
    stack_id: Option<String>,
    instant: Option<CaptureInstant>,
}

fn reviewable_member(
    transaction: &Transaction<'_>,
    key: &PhotoRecordKey,
) -> Result<Member, DatabaseError> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        bool,
    );
    let row: Option<Row> = transaction
        .query_row(
            &format!(
                "SELECT photos.stack_id, photos.capture_time, photos.capture_subsec,
                            photos.capture_offset,
                            EXISTS(SELECT 1 FROM local_portable_conflicts AS conflicts
                                   WHERE conflicts.relative_path = photos.relative_path)
                     FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                     WHERE {REVIEWABLE_ROOT} AND photos.metadata_hash = ?1
                       AND photos.relative_path = ?2"
            ),
            params![key.metadata_hash, key.relative_path],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let (stack_id, time, subsec, offset, conflicted) = row.ok_or(DatabaseError::PhotoNotFound)?;
    if conflicted {
        return Err(DatabaseError::PortableConflictsUnresolved(1));
    }
    Ok(Member {
        key: key.clone(),
        stack_id,
        instant: CaptureInstant::from_exif(time.as_deref(), subsec.as_deref(), offset.as_deref()),
    })
}

/// Capture order with unknown times last, then locator.
fn sort_members(members: &mut [Member]) {
    members.sort_by(|left, right| {
        match (left.instant, right.instant) {
            (Some(a), Some(b)) => a.order(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| left.key.relative_path.cmp(&right.key.relative_path))
    });
}

fn unique_keys(keys: &[PhotoRecordKey]) -> Result<(), DatabaseError> {
    if keys.is_empty() {
        return Err(DatabaseError::InvalidBulkEdit);
    }
    let mut unique = HashSet::with_capacity(keys.len());
    if !keys.iter().all(|key| unique.insert(&key.relative_path)) {
        return Err(DatabaseError::InvalidBulkEdit);
    }
    Ok(())
}

fn new_stack_id(
    transaction: &Transaction<'_>,
    prefix: &str,
    at: i64,
) -> Result<String, DatabaseError> {
    for attempt in 0..1_000_u32 {
        let id = if attempt == 0 {
            format!("{prefix}{at}")
        } else {
            format!("{prefix}{at}-{attempt}")
        };
        let taken: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM stacks WHERE id = ?1)",
            [&id],
            |row| row.get(0),
        )?;
        if !taken {
            return Ok(id);
        }
    }
    Err(DatabaseError::ManualStackAlreadyExists)
}

fn current_generation(transaction: &Transaction<'_>) -> Result<i64, DatabaseError> {
    Ok(transaction.query_row(
        "SELECT portable_generation FROM local_state WHERE id = 1",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn next_edit_time(last_edit_at: i64) -> Result<i64, DatabaseError> {
    Ok(utc_now_micros()?.max(
        last_edit_at
            .checked_add(1)
            .ok_or(DatabaseError::EditSequenceExhausted)?,
    ))
}

/// Dissolves each of `ids` that has at most one photo left: that photo becomes standalone
/// at `updated_at`, and a record nothing (not even displaced history) references is removed.
/// Returns the number of photos whose placement changed.
pub(super) fn dissolve_small_groups<'a>(
    transaction: &Transaction<'_>,
    ids: impl IntoIterator<Item = &'a String>,
    updated_at: i64,
) -> Result<usize, DatabaseError> {
    let mut photos = 0;
    for id in ids {
        let remaining: i64 = transaction.query_row(
            "SELECT count(*) FROM photos WHERE stack_id = ?1",
            [id],
            |row| row.get(0),
        )?;
        if remaining > 1 {
            continue;
        }
        photos += transaction.execute(
            "UPDATE photos SET stack_id = NULL, stack_order = 0, updated_at = ?2
             WHERE stack_id = ?1",
            params![id, updated_at],
        )?;
        transaction.execute(
            "DELETE FROM stacks WHERE id = ?1 AND NOT EXISTS
                 (SELECT 1 FROM local_displaced_photos WHERE stack_id = ?1)",
            [id],
        )?;
    }
    Ok(photos)
}

impl LocalDatabase {
    /// Group state and member decisions for `ids`, in input order; unknown IDs are skipped.
    pub fn stack_summaries(&self, ids: &[String]) -> Result<Vec<StackSummary>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if ids.len() > MAX_STACK_REQUEST {
            return Err(DatabaseError::SelectionTooLarge);
        }
        let mut stack = self
            .connection
            .prepare("SELECT collapsed, user_modified FROM stacks WHERE id = ?1")?;
        let mut members = self.connection.prepare(&format!(
            "SELECT photos.rating, photos.tagged
             FROM photos JOIN local_photo_versions AS versions USING (relative_path)
             WHERE {REVIEWABLE_ROOT} AND photos.stack_id = ?1"
        ))?;
        let mut summaries = Vec::with_capacity(ids.len());
        for id in ids {
            let Some((collapsed, user_modified)) = stack
                .query_row([id], |row| {
                    Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?))
                })
                .optional()?
            else {
                continue;
            };
            let mut summary = SelectionSummary::default();
            let rows = members.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            for row in rows {
                let (rating, tagged) = row?;
                summary.add(rating, tagged);
            }
            summaries.push(StackSummary {
                id: id.clone(),
                collapsed,
                automatic: !user_modified,
                members: summary,
            });
        }
        Ok(summaries)
    }

    /// Reviewable members of the groups `ids`, whatever the filter, in group order.
    pub fn stack_member_keys(&self, ids: &[String]) -> Result<Vec<PhotoRecordKey>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if ids.len() > MAX_STACK_REQUEST {
            return Err(DatabaseError::SelectionTooLarge);
        }
        let mut statement = self.connection.prepare(&format!(
            "SELECT photos.metadata_hash, photos.relative_path
             FROM photos JOIN local_photo_versions AS versions USING (relative_path)
             WHERE {REVIEWABLE_ROOT} AND photos.stack_id = ?1
             ORDER BY photos.stack_order, photos.relative_path"
        ))?;
        let mut keys = Vec::new();
        for id in ids.iter().collect::<BTreeSet<_>>() {
            let rows = statement.query_map([id], |row| {
                Ok(PhotoRecordKey {
                    metadata_hash: row.get(0)?,
                    relative_path: row.get(1)?,
                })
            })?;
            for key in rows {
                keys.push(key?);
            }
        }
        Ok(keys)
    }

    /// Groups `members` by hand. Ungrouped photos form a new group (at least two) or join the
    /// one group some of them already belong to, after its members, in capture order.
    /// Members of two different groups refuse; nothing changes on any refusal.
    pub fn group_photos(
        &mut self,
        members: &[PhotoRecordKey],
    ) -> Result<GroupOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        unique_keys(members)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut found = members
            .iter()
            .map(|key| reviewable_member(&transaction, key))
            .collect::<Result<Vec<_>, _>>()?;
        let groups: BTreeSet<String> = found.iter().filter_map(|m| m.stack_id.clone()).collect();
        if groups.len() > 1 {
            return Err(DatabaseError::PhotosInDifferentGroups);
        }
        found.retain(|member| member.stack_id.is_none());
        sort_members(&mut found);
        let existing = groups.into_iter().next();
        if found.is_empty() {
            return Ok(GroupOutcome::Unchanged);
        }
        if existing.is_none() && found.len() < 2 {
            return Err(DatabaseError::InvalidManualStack);
        }
        let updated_at = next_edit_time(self.last_edit_at)?;
        let (stack_id, first_order) = match existing {
            Some(id) => {
                let last: Option<i64> = transaction.query_row(
                    "SELECT MAX(stack_order) FROM photos WHERE stack_id = ?1",
                    [&id],
                    |row| row.get(0),
                )?;
                transaction.execute(
                    "UPDATE stacks SET user_modified = 1, updated_at = ?2 WHERE id = ?1",
                    params![id, updated_at],
                )?;
                (
                    id,
                    last.map_or(Ok(0), |last| {
                        last.checked_add(1).ok_or(DatabaseError::InvalidManualStack)
                    })?,
                )
            }
            None => {
                let id = new_stack_id(&transaction, "g", updated_at)?;
                transaction.execute(
                    "INSERT INTO stacks (id, user_modified, created_at, updated_at)
                     VALUES (?1, 1, ?2, ?2)",
                    params![id, updated_at],
                )?;
                (id, 0)
            }
        };
        for (offset, member) in found.iter().enumerate() {
            transaction.execute(
                "UPDATE photos SET stack_id = ?3, stack_order = ?4, updated_at = ?5
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![
                    member.key.metadata_hash,
                    member.key.relative_path,
                    stack_id,
                    first_order + offset as i64,
                    updated_at
                ],
            )?;
        }
        advance_observation_generation(&transaction)?;
        let generation = current_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(GroupOutcome::Changed {
            stack_id,
            photos: found.len(),
            generation,
        })
    }

    /// Drag and drop onto a photo (design Section 7.2): `members` join `target`'s group, after
    /// its members in capture order, leaving any other group they were in (a group left with
    /// one photo is dissolved). An ungrouped `target` forms a new group with them. One
    /// transaction; a target among `members` is ignored, and nothing changes on a refusal.
    pub fn group_with(
        &mut self,
        target: &PhotoRecordKey,
        members: &[PhotoRecordKey],
    ) -> Result<GroupOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        unique_keys(members)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let target = reviewable_member(&transaction, target)?;
        let mut moving = members
            .iter()
            .filter(|key| key.relative_path != target.key.relative_path)
            .map(|key| reviewable_member(&transaction, key))
            .collect::<Result<Vec<_>, _>>()?;
        moving.retain(|member| target.stack_id.is_none() || member.stack_id != target.stack_id);
        if moving.is_empty() {
            return Ok(GroupOutcome::Unchanged);
        }
        let updated_at = next_edit_time(self.last_edit_at)?;
        let left: BTreeSet<String> = moving
            .iter()
            .filter_map(|member| member.stack_id.clone())
            .collect();
        let (stack_id, first_order) = match &target.stack_id {
            Some(id) => {
                let last: Option<i64> = transaction.query_row(
                    "SELECT MAX(stack_order) FROM photos WHERE stack_id = ?1",
                    [id],
                    |row| row.get(0),
                )?;
                transaction.execute(
                    "UPDATE stacks SET user_modified = 1, updated_at = ?2 WHERE id = ?1",
                    params![id, updated_at],
                )?;
                (
                    id.clone(),
                    last.map_or(Ok(0), |last| {
                        last.checked_add(1).ok_or(DatabaseError::InvalidManualStack)
                    })?,
                )
            }
            None => {
                let id = new_stack_id(&transaction, "g", updated_at)?;
                transaction.execute(
                    "INSERT INTO stacks (id, user_modified, created_at, updated_at)
                     VALUES (?1, 1, ?2, ?2)",
                    params![id, updated_at],
                )?;
                moving.push(target);
                (id, 0)
            }
        };
        sort_members(&mut moving);
        for (offset, member) in moving.iter().enumerate() {
            transaction.execute(
                "UPDATE photos SET stack_id = ?3, stack_order = ?4, updated_at = ?5
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![
                    member.key.metadata_hash,
                    member.key.relative_path,
                    stack_id,
                    first_order + offset as i64,
                    updated_at
                ],
            )?;
        }
        for id in &left {
            transaction.execute(
                "UPDATE stacks SET user_modified = 1, updated_at = ?2 WHERE id = ?1",
                params![id, updated_at],
            )?;
        }
        dissolve_small_groups(&transaction, &left, updated_at)?;
        advance_observation_generation(&transaction)?;
        let generation = current_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(GroupOutcome::Changed {
            stack_id,
            photos: moving.len(),
            generation,
        })
    }

    /// Takes `members` out of their groups as standalone photos. A group left with one photo
    /// is dissolved (that photo becomes standalone too); an empty group record is removed.
    /// Ungrouped targets are ignored; any target that is not reviewable refuses.
    pub fn ungroup_photos(
        &mut self,
        members: &[PhotoRecordKey],
    ) -> Result<UngroupOutcome, DatabaseError> {
        self.ungroup_members(members, false)
    }

    pub fn ungroup_bursts(
        &mut self,
        verified_members: &[PhotoRecordKey],
    ) -> Result<UngroupOutcome, DatabaseError> {
        self.ungroup_members(verified_members, true)
    }

    fn ungroup_members(
        &mut self,
        members: &[PhotoRecordKey],
        bursts_only: bool,
    ) -> Result<UngroupOutcome, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if bursts_only {
            if Self::burst_members(&transaction)? != members {
                return Err(DatabaseError::PhotoEvidenceMismatch);
            }
            if members.is_empty() {
                return Ok(UngroupOutcome::Unchanged);
            }
        }
        unique_keys(members)?;
        let found = members
            .iter()
            .map(|key| reviewable_member(&transaction, key))
            .collect::<Result<Vec<_>, _>>()?;
        let mut affected: BTreeMap<String, usize> = BTreeMap::new();
        for member in &found {
            if let Some(id) = &member.stack_id {
                *affected.entry(id.clone()).or_default() += 1;
            }
        }
        if affected.is_empty() {
            return Ok(UngroupOutcome::Unchanged);
        }
        let updated_at = next_edit_time(self.last_edit_at)?;
        let mut photos = 0;
        for member in found.iter().filter(|member| member.stack_id.is_some()) {
            photos += transaction.execute(
                "UPDATE photos SET stack_id = NULL, stack_order = 0, updated_at = ?3
                 WHERE metadata_hash = ?1 AND relative_path = ?2",
                params![
                    member.key.metadata_hash,
                    member.key.relative_path,
                    updated_at
                ],
            )?;
        }
        let mut dissolved = 0;
        for id in affected.keys() {
            let remaining: i64 = transaction.query_row(
                "SELECT count(*) FROM photos WHERE stack_id = ?1",
                [id],
                |row| row.get(0),
            )?;
            if remaining <= 1 {
                photos += transaction.execute(
                    "UPDATE photos SET stack_id = NULL, stack_order = 0, updated_at = ?2
                     WHERE stack_id = ?1",
                    params![id, updated_at],
                )?;
                transaction.execute("DELETE FROM stacks WHERE id = ?1", [id])?;
                dissolved += 1;
            } else {
                transaction.execute(
                    "UPDATE stacks SET user_modified = 1, updated_at = ?2 WHERE id = ?1",
                    params![id, updated_at],
                )?;
            }
        }
        advance_observation_generation(&transaction)?;
        let generation = current_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(UngroupOutcome::Changed {
            photos,
            dissolved,
            generation,
        })
    }

    /// Saves whether a group is shown collapsed. Returns whether anything changed.
    pub fn set_stack_collapsed(
        &mut self,
        id: &str,
        collapsed: bool,
    ) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: bool = transaction
            .query_row("SELECT collapsed FROM stacks WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .ok_or(DatabaseError::StackNotFound)?;
        if current == collapsed {
            return Ok(false);
        }
        let updated_at = next_edit_time(self.last_edit_at)?;
        transaction.execute(
            "UPDATE stacks SET collapsed = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, collapsed, updated_at],
        )?;
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(true)
    }

    /// Burst grouping (design Section 7.1) over reviewable root photos that are not in any
    /// group: adjacent photos in capture order join while the largest possible gap is within
    /// `gap_ms`. Existing groups (and conflicted photos) are left unchanged and split runs
    /// they sit inside; photos without a usable capture time are never grouped.
    pub fn group_by_capture_gap(&mut self, gap_ms: u32) -> Result<GapGrouping, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        if gap_ms > MAX_STACK_GAP_MS {
            return Err(DatabaseError::InvalidStackGap(gap_ms));
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
        );
        let rows: Vec<Row> = {
            let mut statement = transaction.prepare(&format!(
                "SELECT photos.metadata_hash, photos.relative_path, photos.capture_time,
                        photos.capture_subsec, photos.capture_offset,
                        photos.stack_id IS NOT NULL OR EXISTS(
                            SELECT 1 FROM local_portable_conflicts AS conflicts
                            WHERE conflicts.relative_path = photos.relative_path)
                 FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                 WHERE {REVIEWABLE_ROOT}"
            ))?;
            statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .collect::<Result<_, _>>()?
        };
        let mut result = GapGrouping::default();
        let mut timed: Vec<(CaptureInstant, bool, PhotoRecordKey)> = Vec::with_capacity(rows.len());
        for (metadata_hash, relative_path, time, subsec, offset, fixed) in rows {
            match CaptureInstant::from_exif(time.as_deref(), subsec.as_deref(), offset.as_deref()) {
                Some(instant) => timed.push((
                    instant,
                    fixed,
                    PhotoRecordKey {
                        metadata_hash,
                        relative_path,
                    },
                )),
                None if !fixed => result.unknown_time += 1,
                None => {}
            }
        }
        timed.sort_by(|left, right| {
            left.0
                .order(right.0)
                .then_with(|| left.2.relative_path.cmp(&right.2.relative_path))
        });
        let sorted: Vec<Option<CaptureInstant>> = timed
            .iter()
            .map(|(instant, fixed, _)| (!fixed).then_some(*instant))
            .collect();
        let runs = burst_runs(&sorted, gap_ms);
        if runs.is_empty() {
            return Ok(result);
        }
        let updated_at = next_edit_time(self.last_edit_at)?;
        for run in &runs {
            let id = new_stack_id(&transaction, "a", updated_at)?;
            transaction.execute(
                "INSERT INTO stacks (id, user_modified, created_at, updated_at) VALUES (?1, 0, ?2, ?2)",
                params![id, updated_at],
            )?;
            for (order, (_, _, key)) in timed[run.clone()].iter().enumerate() {
                transaction.execute(
                    "UPDATE photos SET stack_id = ?3, stack_order = ?4, updated_at = ?5
                     WHERE metadata_hash = ?1 AND relative_path = ?2",
                    params![
                        key.metadata_hash,
                        key.relative_path,
                        id,
                        order as i64,
                        updated_at
                    ],
                )?;
            }
            result.groups += 1;
            result.photos += run.len();
        }
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        self.last_edit_at = updated_at;
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
