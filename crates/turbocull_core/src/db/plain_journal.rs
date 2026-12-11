//! The app-wide plain-job journal (design ARC-35, PLF-15): one OS-local SQLite file in the
//! application-data directory, separate from every folder's stores. It records each plain
//! file job's absolute source and destination locations (local only, never synchronized or
//! published), its plan and its completed stages, and no decisions. A job's rows stay until
//! the job ends or the user chooses Finish or Roll Back at the next start (PLF-16).

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{DatabaseError, sqlite_path};

/// `PRAGMA application_id` of the plain-job journal ("TCPJ").
const APPLICATION_ID: i64 = 0x5443_504a;
const VERSION: i64 = 1;
/// Interrupted jobs read at one start; more wait for the next start.
pub const MAX_LISTED_JOBS: usize = 64;

const SCHEMA: &str = "
CREATE TABLE plain_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    source TEXT NOT NULL,
    destination TEXT NOT NULL,
    plan BLOB NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE plain_job_progress (
    job_id TEXT NOT NULL REFERENCES plain_jobs(id) ON DELETE CASCADE,
    member_index INTEGER NOT NULL,
    stage TEXT NOT NULL,
    PRIMARY KEY (job_id, member_index, stage)
);
";

/// One journalled plain job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainJobRecord {
    pub id: String,
    /// Absolute locations as the job used them.
    pub source: String,
    pub destination: String,
    /// The transfer plan JSON ([`crate::transfer::TransferPlan::to_json`]).
    pub plan: Vec<u8>,
    /// Unix seconds.
    pub created_at: i64,
}

pub struct PlainJournal {
    connection: Connection,
}

impl PlainJournal {
    /// Opens or creates the journal at `path`. A file that is not a plain-job journal, or a
    /// newer one, is refused unchanged.
    pub fn open(path: &Path) -> Result<Self, DatabaseError> {
        let mut connection = sqlite_path::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let application: i64 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        match version {
            0 => {
                let objects: i64 = connection.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                    [],
                    |row| row.get(0),
                )?;
                if objects != 0 || application != 0 {
                    return Err(DatabaseError::UnrecognizedDatabase);
                }
                let transaction =
                    connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
                transaction.execute_batch(SCHEMA)?;
                transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
                transaction.pragma_update(None, "user_version", VERSION)?;
                transaction.commit()?;
            }
            VERSION if application == APPLICATION_ID => {}
            _ if application != APPLICATION_ID => return Err(DatabaseError::UnrecognizedDatabase),
            newer => return Err(DatabaseError::UnsupportedVersion(newer)),
        }
        Ok(Self { connection })
    }

    /// Records a job before it changes any file.
    pub fn prepare(&mut self, record: &PlainJobRecord) -> Result<(), DatabaseError> {
        self.prepare_with(record, &[], "")
    }

    /// Records a job before it changes any file, with `members` at `stage` in the same
    /// transaction (no stage when `members` is empty).
    pub fn prepare_with(
        &mut self,
        record: &PlainJobRecord,
        members: &[u32],
        stage: &str,
    ) -> Result<(), DatabaseError> {
        if record.id.trim().is_empty()
            || record.plan.is_empty()
            || (!members.is_empty() && stage.trim().is_empty())
        {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO plain_jobs (id, source, destination, plan, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.id,
                record.source,
                record.destination,
                record.plan,
                record.created_at
            ],
        )?;
        for member in members {
            transaction.execute(
                "INSERT OR IGNORE INTO plain_job_progress (job_id, member_index, stage)
                 VALUES (?1, ?2, ?3)",
                params![record.id, i64::from(*member), stage],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Records that `members` reached `stage`, in one transaction. Recording a stage twice
    /// is harmless, so Finish can repeat it.
    pub fn record(&mut self, id: &str, members: &[u32], stage: &str) -> Result<(), DatabaseError> {
        if stage.trim().is_empty() {
            return Err(DatabaseError::InvalidOperationJournal);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let known: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM plain_jobs WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if !known {
            return Err(DatabaseError::OperationNotFound);
        }
        {
            let mut insert = transaction.prepare(
                "INSERT OR IGNORE INTO plain_job_progress (job_id, member_index, stage)
                 VALUES (?1, ?2, ?3)",
            )?;
            for member in members {
                insert.execute(params![id, i64::from(*member), stage])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The members of job `id` that reached `stage`.
    pub fn members(&self, id: &str, stage: &str) -> Result<HashSet<u32>, DatabaseError> {
        let mut statement = self.connection.prepare(
            "SELECT member_index FROM plain_job_progress WHERE job_id = ?1 AND stage = ?2",
        )?;
        let rows = statement.query_map(params![id, stage], |row| row.get::<_, i64>(0))?;
        rows.map(|row| u32::try_from(row?).map_err(|_| DatabaseError::InvalidOperationJournal))
            .collect()
    }

    pub fn job(&self, id: &str) -> Result<Option<PlainJobRecord>, DatabaseError> {
        self.connection
            .query_row(
                "SELECT id, source, destination, plan, created_at FROM plain_jobs WHERE id = ?1",
                [id],
                record,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Unfinished jobs, oldest first, at most [`MAX_LISTED_JOBS`].
    pub fn jobs(&self) -> Result<Vec<PlainJobRecord>, DatabaseError> {
        let mut statement = self.connection.prepare(
            "SELECT id, source, destination, plan, created_at FROM plain_jobs
             ORDER BY created_at, id LIMIT ?1",
        )?;
        let rows = statement.query_map([MAX_LISTED_JOBS as i64], record)?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Removes a job that ended or that the user resolved, with its stages.
    pub fn remove(&mut self, id: &str) -> Result<(), DatabaseError> {
        self.connection
            .execute("DELETE FROM plain_jobs WHERE id = ?1", [id])?;
        Ok(())
    }
}

fn record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlainJobRecord> {
    Ok(PlainJobRecord {
        id: row.get(0)?,
        source: row.get(1)?,
        destination: row.get(2)?,
        plan: row.get(3)?,
        created_at: row.get(4)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "turbocull-plain-journal-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn job(id: &str, created_at: i64) -> PlainJobRecord {
        PlainJobRecord {
            id: id.into(),
            source: "/photos/a".into(),
            destination: "/backup/a".into(),
            plan: b"{}".to_vec(),
            created_at,
        }
    }

    #[test]
    fn jobs_and_stages_survive_a_reopen_until_removed() {
        let folder = scratch("reopen");
        let path = folder.join("plain-jobs.sqlite");
        {
            let mut journal = PlainJournal::open(&path).unwrap();
            journal.prepare(&job("second", 20)).unwrap();
            journal.prepare(&job("first", 10)).unwrap();
            journal.record("first", &[0, 2], "file_published").unwrap();
            journal.record("first", &[2], "file_published").unwrap();
            assert!(matches!(
                journal.record("missing", &[0], "file_published"),
                Err(DatabaseError::OperationNotFound)
            ));
            assert!(
                journal.prepare(&job("first", 30)).is_err(),
                "IDs are unique"
            );
        }
        let mut journal = PlainJournal::open(&path).unwrap();
        let ids: Vec<_> = journal
            .jobs()
            .unwrap()
            .into_iter()
            .map(|job| job.id)
            .collect();
        assert_eq!(ids, ["first", "second"]);
        assert_eq!(journal.job("first").unwrap(), Some(job("first", 10)));
        assert_eq!(
            journal.members("first", "file_published").unwrap(),
            HashSet::from([0, 2])
        );
        assert!(journal.members("first", "complete").unwrap().is_empty());
        journal.remove("first").unwrap();
        assert_eq!(journal.job("first").unwrap(), None);
        assert!(
            journal
                .members("first", "file_published")
                .unwrap()
                .is_empty()
        );
        drop(journal);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn another_database_is_refused_unchanged() {
        let folder = scratch("foreign");
        let path = folder.join("other.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE photos (id INTEGER);")
            .unwrap();
        assert!(matches!(
            PlainJournal::open(&path),
            Err(DatabaseError::UnrecognizedDatabase)
        ));
        let newer = folder.join("newer.sqlite");
        drop(PlainJournal::open(&newer).unwrap());
        Connection::open(&newer)
            .unwrap()
            .pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        assert!(matches!(
            PlainJournal::open(&newer),
            Err(DatabaseError::UnsupportedVersion(2))
        ));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
