//! **Replace** of the same photo in a plain Copy or Move (PLF-13, OWN-2026-12-01-e). The target
//! record at the incoming name has the incoming photo's matching key. Its decision settles as
//! in a culling copy (WC-6): a newer decision wins; a different decision saved at the same
//! time follows the user's [`DecisionChoice`].

use super::*;
use crate::db::transfer::settle::{DestinationRow, Settle, is_tie, settle};
use crate::transfer::DecisionChoice;

impl PlainRow {
    /// True when `incoming`, at this row's name with this row's key, holds a different
    /// decision saved at the same time, so the user must answer **Different decisions found**.
    pub fn decision_tie(&self, incoming: &PlainRow) -> bool {
        self.photo.metadata_hash == incoming.photo.metadata_hash
            && is_tie(&self.destination(), &incoming.photo)
    }

    fn destination(&self) -> DestinationRow {
        let photo = &self.photo;
        DestinationRow {
            hash: photo.metadata_hash.clone(),
            rating: photo.rating,
            tagged: photo.tagged,
            stack_id: photo.stack.as_ref().map(|stack| stack.id.clone()),
            stack_order: photo.stack.as_ref().map_or(0, |stack| stack.order),
            created_at: photo.created_at,
            updated_at: photo.updated_at,
            confident: self.identity_status == "unambiguous",
        }
    }
}

impl LocalDatabase {
    /// As [`Self::replace_plain_rows`], but an inserted photo row with the name and key of a
    /// removed one (the same photo) settles its decision against that row first: the
    /// incoming decision and group, the target's, or both combined (as a new edit).
    pub fn merge_plain_rows(
        &mut self,
        replaced: &PlainRows,
        insert: &PlainRows,
        retired_by: Option<&str>,
        decisions: DecisionChoice,
    ) -> Result<usize, DatabaseError> {
        let mut latest = self.last_edit_at;
        let mut settled = insert.clone();
        for row in &mut settled.photos {
            let photo = &mut row.photo;
            let Some(held) = replaced.photos.iter().find(|held| {
                held.photo.relative_path == photo.relative_path
                    && held.photo.metadata_hash == photo.metadata_hash
            }) else {
                continue;
            };
            let target = &held.photo;
            let created_at = photo.created_at.min(target.created_at);
            match settle(&held.destination(), photo, decisions) {
                Settle::Source => {}
                Settle::SourceAsEdit => {
                    photo.updated_at = next_edit_time(latest.max(target.updated_at))?;
                    photo.created_at = created_at;
                }
                Settle::Combined => {
                    photo.rating = photo.rating.max(target.rating);
                    photo.tagged |= target.tagged;
                    photo.updated_at = next_edit_time(latest.max(target.updated_at))?;
                    photo.created_at = created_at;
                    photo.stack.clone_from(&target.stack);
                }
                Settle::Destination => {
                    photo.rating = target.rating;
                    photo.tagged = target.tagged;
                    photo.created_at = target.created_at;
                    photo.updated_at = target.updated_at;
                    photo.stack.clone_from(&target.stack);
                    row.conflict.clone_from(&held.conflict);
                }
            }
            latest = latest.max(row.photo.updated_at);
        }
        self.replace_plain_rows(replaced, &settled, retired_by)
    }
}
