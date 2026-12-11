//! How an incoming copied photo settles against a matched destination row (design 10.3,
//! owner decision 2026-10-21 (f)), and the preflight list of equal-time differences that the
//! user answers before any file changes.

use std::cmp::Ordering;

use rusqlite::Connection;

use super::*;
use crate::transfer::DecisionChoice;

/// The destination row at an incoming photo's destination name.
pub(in crate::db) struct DestinationRow {
    pub hash: String,
    pub rating: u8,
    pub tagged: bool,
    pub stack_id: Option<String>,
    pub stack_order: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// `identity_status = 'unambiguous'`: the only rows a decision may move into.
    pub confident: bool,
}

impl DestinationRow {
    /// A scan row nobody decided on: it carries no decision to keep.
    fn unedited(&self) -> bool {
        self.rating == 0
            && !self.tagged
            && self.stack_id.is_none()
            && self.stack_order == 0
            && self.created_at == self.updated_at
    }
}

pub(super) fn destination_row(
    connection: &Connection,
    path: &str,
) -> Result<Option<DestinationRow>, DatabaseError> {
    connection
        .query_row(
            "SELECT metadata_hash, rating, tagged, stack_id, stack_order, created_at,
                    updated_at, identity_status = 'unambiguous'
             FROM photos WHERE relative_path = ?1",
            [path],
            |row| {
                Ok(DestinationRow {
                    hash: row.get(0)?,
                    rating: row.get(1)?,
                    tagged: row.get(2)?,
                    stack_id: row.get(3)?,
                    stack_order: row.get(4)?,
                    created_at: row.get(5)?,
                    updated_at: row.get(6)?,
                    confident: row.get(7)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
}

/// The outcome for one incoming photo whose destination row has the same matching key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::db) enum Settle {
    /// The source decision and group placement, with the source edit time.
    Source,
    /// The source decision and group placement, written as a new edit.
    SourceAsEdit,
    /// The higher rating and Keep when either side has it, written as a new edit; the
    /// destination group placement stays.
    Combined,
    /// The destination row keeps its decision.
    Destination,
}

impl Settle {
    /// The source group placement travels with the decision.
    pub(super) fn takes_source(self) -> bool {
        matches!(self, Self::Source | Self::SourceAsEdit)
    }
}

/// A confident, decided destination row with a different decision at the same edit time.
pub(in crate::db) fn is_tie(row: &DestinationRow, photo: &TransferPhoto) -> bool {
    row.confident
        && !row.unedited()
        && photo.updated_at == row.updated_at
        && (row.rating, row.tagged) != (photo.rating, photo.tagged)
}

pub(in crate::db) fn settle(
    row: &DestinationRow,
    photo: &TransferPhoto,
    choice: DecisionChoice,
) -> Settle {
    // A row whose identity is not confident is a different file with the same name (owner
    // decision 2026-10-21 (g)); the import reaches it only when the user chose to replace it.
    if !row.confident || row.unedited() {
        return Settle::Source;
    }
    match photo.updated_at.cmp(&row.updated_at) {
        Ordering::Greater => Settle::Source,
        Ordering::Equal if is_tie(row, photo) => match choice {
            DecisionChoice::UseSource => Settle::SourceAsEdit,
            DecisionChoice::KeepDestination => Settle::Destination,
            DecisionChoice::KeepNewest => Settle::Combined,
        },
        Ordering::Equal | Ordering::Less => Settle::Destination,
    }
}

/// An incoming photo whose confidently matched destination row holds a different decision
/// with the same edit time; only these need the user's [`DecisionChoice`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecisionTie {
    /// Destination name.
    pub relative_path: String,
    pub source_rating: u8,
    pub source_tagged: bool,
    pub destination_rating: u8,
    pub destination_tagged: bool,
    pub updated_at: i64,
}

impl LocalDatabase {
    /// Read only. For incoming photos given with their destination name and matching key,
    /// the ones the user must settle with a [`DecisionChoice`], in input order.
    pub fn transfer_decision_ties(
        &self,
        incoming: &[TransferPhoto],
    ) -> Result<Vec<DecisionTie>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut ties = Vec::new();
        for photo in incoming {
            let Some(row) = destination_row(&self.connection, &photo.relative_path)? else {
                continue;
            };
            if row.hash == photo.metadata_hash && is_tie(&row, photo) {
                ties.push(DecisionTie {
                    relative_path: photo.relative_path.clone(),
                    source_rating: photo.rating,
                    source_tagged: photo.tagged,
                    destination_rating: row.rating,
                    destination_tagged: row.tagged,
                    updated_at: row.updated_at,
                });
            }
        }
        Ok(ties)
    }

    /// Read only. The subset of destination `names` (any letter case) held by a photo row
    /// whose identity is not confident. TurboCull treats such a row as a different file with
    /// the same name and always asks before a job uses that name (owner decision 2026-10-21
    /// (g)), whatever collision policy is preset.
    pub fn uncertain_destination_names(
        &self,
        names: &[String],
    ) -> Result<HashSet<String>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut statement = self.connection.prepare(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE lower(relative_path) = lower(?1)
                           AND identity_status != 'unambiguous')",
        )?;
        let mut uncertain = HashSet::new();
        for name in names {
            if statement.query_row([name], |row| row.get::<_, bool>(0))? {
                uncertain.insert(name.clone());
            }
        }
        Ok(uncertain)
    }
}
