use super::*;
use crate::review::{PhotoRecordKey, PhotoView};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

mod carry_cases;
mod decision_cases;
mod direct_cases;
mod merge_cases;
mod migration_cases;
mod missing_cases;
mod observation_cases;
mod observation_version_cases;
mod recovery_cases;
mod scan_listing_cases;
mod schema_cases;
mod stack_sync_cases;

struct TestDirectory(std::path::PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "turbocull-db-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn database_path(&self) -> std::path::PathBuf {
        self.0.join("local.db")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn conflicted_pair(directory: &TestDirectory) -> (LocalDatabase, std::path::PathBuf) {
    let mut source =
        LocalDatabase::open(&directory.0.join("source.db"), SqliteDurability::Full).unwrap();
    source.bind_folder(b"folder").unwrap();
    source
            .connection
            .execute_batch(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
                 VALUES ('shared', 'shared.ARW', 5, 1, 1, 20),
                        ('newer', 'newer.ARW', 2, 0, 1, 30);",
            )
            .unwrap();
    let portable_path = directory.0.join("portable.db");
    source.create_portable_snapshot(&portable_path).unwrap();
    let mut local =
        LocalDatabase::open(&directory.database_path(), SqliteDurability::Full).unwrap();
    local.bind_folder(b"folder").unwrap();
    local
            .connection
            .execute_batch(
                "INSERT INTO photos (metadata_hash, relative_path, rating, tagged, created_at, updated_at)
                 VALUES ('shared', 'shared.ARW', 4, 0, 1, 20),
                        ('newer', 'newer.ARW', 1, 0, 1, 25),
                        ('disjoint', 'first.ARW', 3, 0, 1, 10);
                 INSERT INTO local_photo_versions (relative_path, version)
                 VALUES ('shared.ARW', x'01');",
            )
            .unwrap();
    (local, portable_path)
}

fn decision(database: &LocalDatabase, path: &str) -> (u8, bool, i64) {
    database
        .connection
        .query_row(
            "SELECT rating, tagged, updated_at FROM photos WHERE relative_path = ?1",
            [path],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

fn portable_from(directory: &TestDirectory, name: &str, sql: &str) -> std::path::PathBuf {
    let mut source = LocalDatabase::open(
        &directory.0.join(format!("{name}.db")),
        SqliteDurability::Full,
    )
    .unwrap();
    source.bind_folder(b"folder").unwrap();
    source.connection.execute_batch(sql).unwrap();
    let path = directory.0.join(format!("{name}-portable.db"));
    source.create_portable_snapshot(&path).unwrap();
    path
}

fn placements(database: &LocalDatabase) -> Vec<(String, Option<String>, i64)> {
    database
        .connection
        .prepare("SELECT relative_path, stack_id, stack_order FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
