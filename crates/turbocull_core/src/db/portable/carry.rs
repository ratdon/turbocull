//! Carries the decision-bearing folder records of the folder database a local-copy
//! publication replaces (owner decision 2026-10-21 (g)). A direct-mode session writes them
//! into `.turbocull.db`; a local-copy session never reads them, so without this step its
//! publication would drop them. Observation records (file versions, unidentified files,
//! identity alternatives) are not carried: the next scan rebuilds them.

use rusqlite::types::Value;
use rusqlite::{OpenFlags, Transaction};

use super::DatabaseError;
use crate::db::sqlite_path;

/// Upper bound on carried rows per table; a larger table refuses the publication unchanged.
const MAX_CARRIED_ROWS: usize = 1_000_000;

/// The tables carried, each with the condition a row must meet in the new snapshot:
/// an unresolved equal-time conflict only while its photo row still holds that edit time
/// (a newer edit supersedes it), a retired location only while no live row has its key.
const CARRIED: [(&str, &str); 3] = [
    ("local_displaced_photos", "SELECT 1"),
    (
        "local_retired_photos",
        "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM photos
                                     WHERE metadata_hash = :metadata_hash
                                       AND relative_path = :relative_path)",
    ),
    (
        "local_portable_conflicts",
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM photos
                                 WHERE metadata_hash = :metadata_hash
                                   AND relative_path = :relative_path
                                   AND updated_at = :updated_at)",
    ),
];

/// Copies the carried records of `previous` (a validated portable file, v1 or v2) into the
/// snapshot inside `transaction`, whose folder-record tables are empty. Returns the number
/// of rows carried.
pub(in crate::db) fn carry_folder_records(
    previous: &std::path::Path,
    transaction: &Transaction<'_>,
) -> Result<usize, DatabaseError> {
    let source = sqlite_path::open_with_flags(
        previous,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut carried = 0;
    for (table, condition) in CARRIED {
        let present: bool = source.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if !present {
            continue;
        }
        let mut select = source.prepare(&format!("SELECT * FROM {table}"))?;
        let columns: Vec<String> = select
            .column_names()
            .iter()
            .map(|c| c.to_string())
            .collect();
        let placeholders: Vec<String> = columns.iter().map(|name| format!(":{name}")).collect();
        let mut insert = transaction.prepare(&format!(
            "INSERT INTO {table} ({}) SELECT {} WHERE EXISTS ({condition})",
            columns.join(", "),
            placeholders.join(", "),
        ))?;
        let mut rows = select.query([])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += 1;
            if count > MAX_CARRIED_ROWS {
                return Err(DatabaseError::InvalidPortableDatabase);
            }
            let values: Vec<Value> = (0..columns.len())
                .map(|index| row.get(index))
                .collect::<Result<_, _>>()?;
            let named: Vec<(&str, &dyn rusqlite::ToSql)> = placeholders
                .iter()
                .map(String::as_str)
                .zip(values.iter().map(|value| value as &dyn rusqlite::ToSql))
                .collect();
            carried += insert.execute(named.as_slice())?;
        }
    }
    Ok(carried)
}
