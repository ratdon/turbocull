//! Destination group mapping and placement planning for imported photos.

use super::*;
use crate::db::stacks::UPSERT_STACK_SQL;

/// Destination group ID for a source group: the same ID and creation time is the same group;
/// an ID used here by a different group becomes `<id>~<created_at>`, so unrelated photos are
/// never joined (the portable-merge rule).
pub(in crate::db) fn map_stack(
    transaction: &Transaction<'_>,
    stack: &TransferStack,
) -> Result<String, DatabaseError> {
    match local_stack_created(transaction, &stack.id)? {
        Some(created) if created != stack.created_at => {
            let renamed = format!("{}~{}", stack.id, stack.created_at);
            match local_stack_created(transaction, &renamed)? {
                Some(created) if created != stack.created_at => Err(
                    DatabaseError::TransferDecisionConflict(format!("group {}", stack.id)),
                ),
                _ => Ok(renamed),
            }
        }
        _ => Ok(stack.id.clone()),
    }
}

/// Inserts the carried group under its destination ID, or takes its newer group settings.
pub(in crate::db) fn upsert_stack(
    transaction: &Transaction<'_>,
    id: &str,
    stack: &TransferStack,
) -> Result<(), DatabaseError> {
    if stack_settings_conflict(transaction, id, stack.collapsed, stack.updated_at)? {
        return Err(DatabaseError::TransferDecisionConflict(format!(
            "group {id}"
        )));
    }
    transaction.execute(
        UPSERT_STACK_SQL,
        params![
            id,
            stack.collapsed,
            stack.user_modified,
            stack.created_at,
            stack.updated_at
        ],
    )?;
    Ok(())
}

pub(super) type Placements = (Vec<Option<(String, i64)>>, BTreeSet<String>);

/// Destination group placement for each incoming photo whose decision will win under
/// [`settle`] (no row yet, an unedited scan row, a newer decision, or Use Source for a tie).
/// A carried group is used only when it will
/// hold at least two photos here (winning incoming members plus destination photos already
/// in it), so copying one photo of a burst never creates a group of one. Also returns the
/// destination groups that receive members.
pub(super) fn plan_placements(
    transaction: &Transaction<'_>,
    photos: &[TransferredPhoto],
    choice: DecisionChoice,
) -> Result<Placements, DatabaseError> {
    let mut mapped: HashMap<&str, (i64, String)> = HashMap::new();
    let mut targets: HashSet<String> = HashSet::new();
    for stack in photos.iter().filter_map(|entry| entry.photo.stack.as_ref()) {
        if stack.id.is_empty() || stack.order < 0 {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        match mapped.get(stack.id.as_str()) {
            Some((created, _)) if *created != stack.created_at => {
                return Err(DatabaseError::InvalidOperationJournal);
            }
            Some(_) => {}
            None => {
                let target = map_stack(transaction, stack)?;
                if !targets.insert(target.clone()) {
                    return Err(DatabaseError::TransferDecisionConflict(format!(
                        "group {}",
                        stack.id
                    )));
                }
                mapped.insert(&stack.id, (stack.created_at, target));
            }
        }
    }
    let mut winners: Vec<bool> = Vec::with_capacity(photos.len());
    for entry in photos {
        let photo = &entry.photo;
        winners.push(match destination_row(transaction, &photo.relative_path)? {
            Some(row) if row.hash == photo.metadata_hash => {
                settle(&row, photo, choice).takes_source()
            }
            _ => true,
        });
    }
    let overwritten: HashSet<&str> = photos
        .iter()
        .zip(&winners)
        .filter(|(_, wins)| **wins)
        .map(|(entry, _)| entry.photo.relative_path.as_str())
        .collect();
    let mut members: HashMap<&str, HashSet<String>> = HashMap::new();
    for (entry, wins) in photos.iter().zip(&winners) {
        if let (true, Some(stack)) = (*wins, &entry.photo.stack) {
            let target = mapped[stack.id.as_str()].1.as_str();
            members
                .entry(target)
                .or_default()
                .insert(entry.photo.relative_path.clone());
        }
    }
    let mut statement =
        transaction.prepare("SELECT relative_path FROM photos WHERE stack_id = ?1")?;
    for (target, paths) in &mut members {
        let rows = statement.query_map([*target], |row| row.get::<_, String>(0))?;
        for path in rows {
            let path = path?;
            if !overwritten.contains(path.as_str()) {
                paths.insert(path);
            }
        }
    }
    let mut touched = BTreeSet::new();
    let placements = photos
        .iter()
        .zip(&winners)
        .map(|(entry, wins)| {
            let stack = entry.photo.stack.as_ref().filter(|_| *wins)?;
            let target = &mapped[stack.id.as_str()].1;
            (members[target.as_str()].len() >= 2).then(|| {
                touched.insert(target.clone());
                (target.clone(), stack.order)
            })
        })
        .collect();
    Ok((placements, touched))
}

pub(in crate::db) fn retire(
    transaction: &Transaction<'_>,
    key: &PhotoRecordKey,
    operation_id: &str,
    now: i64,
) -> Result<(), DatabaseError> {
    transaction.execute(
        "INSERT INTO local_retired_photos (metadata_hash, relative_path, operation_id, retired_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(metadata_hash, relative_path) DO UPDATE SET
         operation_id = excluded.operation_id, retired_at = excluded.retired_at",
        params![key.metadata_hash, key.relative_path, operation_id, now],
    )?;
    Ok(())
}
