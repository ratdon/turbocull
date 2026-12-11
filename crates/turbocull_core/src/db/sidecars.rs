//! Sidecar ownership records (design Section 11.3). A record is purge-eligible only while
//! TurboCull created the file and nothing else changed it; eligibility is never raised for
//! an existing file, and a revoked record stays as a tombstone so a stale folder database
//! cannot restore eligibility in a merge.

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::{DatabaseError, LocalDatabase, advance_observation_generation, utc_now_micros};
use crate::filesystem::RelativeLocator;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SidecarRecord {
    pub relative_path: String,
    pub created_by_turbocull: bool,
    pub purge_eligible: bool,
    pub last_written_digest: Option<String>,
}

/// What an XMP export did to one sidecar file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidecarWrite {
    /// TurboCull created the file exclusively.
    Created,
    /// An existing file was rewritten; `matched` means its contents equalled the recorded
    /// digest just before the rewrite.
    Updated { matched: bool },
}

fn valid_path(path: &str) -> Result<(), DatabaseError> {
    RelativeLocator::new(vec![path.to_owned()])
        .map(|_| ())
        .map_err(|_| DatabaseError::InvalidOperationJournal)
}

impl LocalDatabase {
    pub fn sidecar_record(&self, path: &str) -> Result<Option<SidecarRecord>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        Ok(self
            .connection
            .query_row(
                "SELECT relative_path, created_by_turbocull, purge_eligible, last_written_digest
                 FROM xmp_sidecars WHERE relative_path = ?1",
                [path],
                |row| {
                    Ok(SidecarRecord {
                        relative_path: row.get(0)?,
                        created_by_turbocull: row.get(1)?,
                        purge_eligible: row.get(2)?,
                        last_written_digest: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Records a sidecar TurboCull just published with `digest`. A created file is owned
    /// and eligible; a rewritten file keeps eligibility only if it was owned, eligible and
    /// unchanged since TurboCull's last write, and a file without a record is pre-existing.
    pub fn record_sidecar_write(
        &mut self,
        path: &str,
        write: SidecarWrite,
        digest: &str,
    ) -> Result<(), DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        valid_path(path)?;
        let now = utc_now_micros()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(bool, bool)> = transaction
            .query_row(
                "SELECT created_by_turbocull, purge_eligible FROM xmp_sidecars
                 WHERE relative_path = ?1",
                [path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (created, eligible) = match (write, existing) {
            (SidecarWrite::Created, _) => (true, true),
            (SidecarWrite::Updated { .. }, None) => (false, false),
            (SidecarWrite::Updated { matched }, Some((created, eligible))) => {
                (created, created && eligible && matched)
            }
        };
        transaction.execute(
            "INSERT INTO xmp_sidecars (relative_path, created_by_turbocull, purge_eligible,
                last_written_digest, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(relative_path) DO UPDATE SET
                created_by_turbocull = excluded.created_by_turbocull,
                purge_eligible = excluded.purge_eligible,
                last_written_digest = excluded.last_written_digest,
                updated_at = max(updated_at + 1, excluded.updated_at)",
            params![path, created, eligible, digest, now],
        )?;
        advance_observation_generation(&transaction)?;
        transaction.commit()?;
        Ok(())
    }

    /// Permanently revokes purge eligibility (external change, purge or managed transfer).
    /// Returns whether a record changed.
    pub fn revoke_sidecar(&mut self, path: &str) -> Result<bool, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let now = utc_now_micros()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = transaction.execute(
            "UPDATE xmp_sidecars SET purge_eligible = 0, updated_at = max(updated_at + 1, ?2)
             WHERE relative_path = ?1 AND purge_eligible = 1",
            params![path, now],
        )? != 0;
        if changed {
            advance_observation_generation(&transaction)?;
        }
        transaction.commit()?;
        Ok(changed)
    }
}

/// Revokes eligibility of the `<stem>.xmp` and `<name>.xmp` sidecars of a photo that a
/// managed move or rename takes away from `relative_path` (inside the caller's transaction).
pub(super) fn revoke_moved_sidecars(
    transaction: &rusqlite::Transaction<'_>,
    relative_path: &str,
    now: i64,
) -> Result<bool, DatabaseError> {
    let stem = crate::discovery::PhotoFormat::of(relative_path)
        .map_or(relative_path, |(_, length)| {
            &relative_path[..relative_path.len() - length]
        });
    Ok(transaction.execute(
        "UPDATE xmp_sidecars SET purge_eligible = 0, updated_at = max(updated_at + 1, ?3)
         WHERE purge_eligible = 1 AND lower(relative_path) IN (lower(?1), lower(?2))",
        params![format!("{stem}.xmp"), format!("{relative_path}.xmp"), now],
    )? != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SqliteDurability;

    fn database() -> (tempdir::Dir, LocalDatabase) {
        let directory = tempdir::Dir::new();
        let mut database =
            LocalDatabase::open(&directory.0.join("state.sqlite"), SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        (directory, database)
    }

    mod tempdir {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);

        pub struct Dir(pub PathBuf);

        impl Dir {
            pub fn new() -> Self {
                let path = std::env::temp_dir().join(format!(
                    "turbocull-sidecars-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn flags(database: &LocalDatabase, path: &str) -> Option<(bool, bool, String)> {
        database.sidecar_record(path).unwrap().map(|record| {
            (
                record.created_by_turbocull,
                record.purge_eligible,
                record.last_written_digest.unwrap(),
            )
        })
    }

    #[test]
    fn eligibility_is_granted_only_on_creation_and_never_restored() {
        let (_directory, mut database) = database();
        let generation = database.sync_status().unwrap().generation;

        database
            .record_sidecar_write("owned.xmp", SidecarWrite::Created, "d1")
            .unwrap();
        assert_eq!(
            flags(&database, "owned.xmp"),
            Some((true, true, "d1".into()))
        );
        assert_eq!(database.sync_status().unwrap().generation, generation + 1);
        database
            .record_sidecar_write("owned.xmp", SidecarWrite::Updated { matched: true }, "d2")
            .unwrap();
        assert_eq!(
            flags(&database, "owned.xmp"),
            Some((true, true, "d2".into()))
        );
        // Someone else edited it: eligibility is gone, even after another matching write.
        database
            .record_sidecar_write("owned.xmp", SidecarWrite::Updated { matched: false }, "d3")
            .unwrap();
        database
            .record_sidecar_write("owned.xmp", SidecarWrite::Updated { matched: true }, "d4")
            .unwrap();
        assert_eq!(
            flags(&database, "owned.xmp"),
            Some((true, false, "d4".into()))
        );

        database
            .record_sidecar_write("theirs.xmp", SidecarWrite::Updated { matched: true }, "p")
            .unwrap();
        assert_eq!(
            flags(&database, "theirs.xmp"),
            Some((false, false, "p".into()))
        );

        database
            .record_sidecar_write("gone.xmp", SidecarWrite::Created, "g")
            .unwrap();
        assert!(database.revoke_sidecar("gone.xmp").unwrap());
        assert!(!database.revoke_sidecar("gone.xmp").unwrap());
        assert_eq!(
            flags(&database, "gone.xmp"),
            Some((true, false, "g".into()))
        );
        // A file TurboCull creates again is its own.
        database
            .record_sidecar_write("gone.xmp", SidecarWrite::Created, "g2")
            .unwrap();
        assert_eq!(
            flags(&database, "gone.xmp"),
            Some((true, true, "g2".into()))
        );
        assert!(
            database
                .record_sidecar_write("../x.xmp", SidecarWrite::Created, "x")
                .is_err()
        );
    }
}
