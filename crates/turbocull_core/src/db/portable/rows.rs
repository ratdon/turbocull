//! Portable and local row shapes, stack mapping, and sidecar-record merge.

use super::*;
use crate::db::stacks::UPSERT_STACK_SQL;

pub(super) struct PortablePhoto {
    pub(super) metadata_hash: String,
    pub(super) relative_path: String,
    pub(super) original_filename: Option<String>,
    pub(super) capture_time: Option<String>,
    pub(super) capture_subsec: Option<String>,
    pub(super) capture_offset: Option<String>,
    pub(super) camera_model: Option<String>,
    pub(super) camera_serial: Option<String>,
    pub(super) file_size: Option<i64>,
    pub(super) iso: Option<i64>,
    pub(super) aperture: Option<f64>,
    pub(super) exposure_seconds: Option<f64>,
    pub(super) focal_length_mm: Option<f64>,
    pub(super) identity_status: String,
    pub(super) rating: u8,
    pub(super) tagged: bool,
    pub(super) stack_id: Option<String>,
    pub(super) stack_order: i64,
    pub(super) created_at: i64,
    pub(super) updated_at: i64,
}

pub(super) struct LocalPhoto {
    pub(super) hash: String,
    pub(super) rating: u8,
    pub(super) tagged: bool,
    pub(super) stack_id: Option<String>,
    pub(super) stack_order: i64,
    pub(super) updated_at: i64,
    pub(super) created_at: i64,
    pub(super) presence: String,
    pub(super) status: String,
    pub(super) version: Option<Vec<u8>>,
    pub(super) file_size: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MergeSource {
    /// This folder's own `.turbocull.db`, merged into retained local state.
    Folder,
    /// This folder's own `.turbocull.db`, merged into fresh state after a scan.
    FolderAfterScan,
    /// A database file the user chose; only rows matching verified local photos merge.
    External,
}

pub(super) const MAX_PORTABLE_STACKS: i64 = 1_000_000;

pub(super) struct PortableStack {
    pub(super) collapsed: bool,
    pub(super) user_modified: bool,
    pub(super) created_at: i64,
    pub(super) updated_at: i64,
}

/// Maps portable stack IDs to local ones. The same ID and creation time is the same group;
/// an ID reused for a different group is renamed so unrelated members are never joined.
pub(super) struct StackMapper {
    pub(super) portable: HashMap<String, PortableStack>,
    pub(super) mapped: HashMap<String, String>,
    pub(super) targets: HashSet<String>,
}

impl StackMapper {
    pub(super) fn load(portable: &Connection) -> Result<Self, DatabaseError> {
        let mut statement = portable
            .prepare("SELECT id, collapsed, user_modified, created_at, updated_at FROM stacks")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                PortableStack {
                    collapsed: row.get(1)?,
                    user_modified: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                },
            ))
        })?;
        Ok(Self {
            portable: rows.collect::<Result<_, _>>()?,
            mapped: HashMap::new(),
            targets: HashSet::new(),
        })
    }

    pub(super) fn map(&mut self, local: &Connection, id: &str) -> Result<String, DatabaseError> {
        if let Some(mapped) = self.mapped.get(id) {
            return Ok(mapped.clone());
        }
        let stack = self
            .portable
            .get(id)
            .ok_or(DatabaseError::InvalidPortableDatabase)?;
        let target = match local_stack_created(local, id)? {
            Some(created) if created != stack.created_at => {
                let renamed = format!("{id}~{}", stack.created_at);
                match local_stack_created(local, &renamed)? {
                    Some(created) if created != stack.created_at => {
                        return Err(DatabaseError::PortableMergeConflict(format!("stack {id}")));
                    }
                    _ => renamed,
                }
            }
            _ => id.to_owned(),
        };
        if !self.targets.insert(target.clone()) {
            return Err(DatabaseError::PortableMergeConflict(format!("stack {id}")));
        }
        self.mapped.insert(id.to_owned(), target.clone());
        Ok(target)
    }

    /// Inserts the portable group under its local ID, or takes its newer group settings.
    pub(super) fn apply(&self, local: &Connection, id: &str) -> Result<bool, DatabaseError> {
        let target = self
            .mapped
            .get(id)
            .ok_or(DatabaseError::InvalidPortableDatabase)?;
        let stack = &self.portable[id];
        if stack_settings_conflict(local, target, stack.collapsed, stack.updated_at)? {
            return Err(DatabaseError::PortableMergeConflict(format!("stack {id}")));
        }
        Ok(local.execute(
            UPSERT_STACK_SQL,
            params![
                target,
                stack.collapsed,
                stack.user_modified,
                stack.created_at,
                stack.updated_at
            ],
        )? != 0)
    }
}

pub(crate) fn stack_settings_conflict(
    local: &Connection,
    id: &str,
    collapsed: bool,
    updated_at: i64,
) -> Result<bool, DatabaseError> {
    let existing: Option<(bool, i64)> = local
        .query_row(
            "SELECT collapsed, updated_at FROM stacks WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(existing.is_some_and(|(current, at)| at == updated_at && current != collapsed))
}

pub(crate) fn local_stack_created(
    local: &Connection,
    id: &str,
) -> Result<Option<i64>, DatabaseError> {
    local
        .query_row("SELECT created_at FROM stacks WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(Into::into)
}

/// Merges sidecar ownership without ever granting purge eligibility that either side lacks.
pub(super) fn merge_sidecars(
    portable: &Connection,
    local: &Connection,
) -> Result<bool, DatabaseError> {
    let mut statement = portable.prepare(
        "SELECT relative_path, created_by_turbocull, purge_eligible, last_written_digest,
                updated_at FROM xmp_sidecars ORDER BY relative_path",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, bool>(1)?,
            row.get::<_, bool>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut changed = false;
    for row in rows {
        let (path, created, eligible, digest, updated_at) = row?;
        RelativeLocator::new(path.split('/').map(str::to_owned).collect())
            .map_err(|_| DatabaseError::InvalidPortableDatabase)?;
        let existing: Option<(bool, bool, Option<String>, i64)> = local
            .query_row(
                "SELECT created_by_turbocull, purge_eligible, last_written_digest, updated_at
                 FROM xmp_sidecars WHERE relative_path = ?1",
                [&path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let merged = match &existing {
            None => (created, eligible && created, digest, updated_at),
            Some((local_created, local_eligible, local_digest, local_updated)) => {
                let created = created && *local_created;
                let uncertain = updated_at == *local_updated && digest != *local_digest;
                let digest = if updated_at > *local_updated {
                    digest
                } else {
                    local_digest.clone()
                };
                (
                    created,
                    created && eligible && *local_eligible && !uncertain,
                    digest,
                    updated_at.max(*local_updated),
                )
            }
        };
        if existing.as_ref() == Some(&merged) {
            continue;
        }
        local.execute(
            "INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
                last_written_digest, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(relative_path) DO UPDATE SET
                created_by_turbocull = excluded.created_by_turbocull,
                purge_eligible = excluded.purge_eligible,
                last_written_digest = excluded.last_written_digest,
                updated_at = excluded.updated_at",
            params![path, merged.0, merged.1, merged.2, merged.3],
        )?;
        changed = true;
    }
    Ok(changed)
}
