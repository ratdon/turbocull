//! Paths handed to SQLite. Every core open and `ATTACH` goes through this module.
//!
//! On Windows, SQLite treats a path that starts with `\\` (a UNC path, and also a verbatim
//! `\\?\D:\...` path from `std::fs::canonicalize`) as a network file. For such a file it
//! takes every WAL lock of the process on one shared `-shm` handle. Its in-process check and
//! the OS lock call are not atomic (SQLite 3.53.2 `winShmLock`), so two readers on two
//! threads can both lock one read mark on that handle, and only one unlock reaches the OS.
//! The stray lock then blocks `wal_checkpoint(TRUNCATE)` until the last connection to the
//! file closes. A plain drive path (`D:\...`) gives each connection its own lock handle,
//! where the OS arbitrates every lock. So a verbatim drive path is opened in its plain form
//! when the plain form names the same file and fits in `MAX_PATH` with SQLite's longest
//! suffix. A real network path, and a drive path too long for the plain form, are unchanged.

use std::borrow::Cow;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

/// [`Connection::open`] with [`sqlite_path`].
pub(super) fn open(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open(sqlite_path(path))
}

/// [`Connection::open_with_flags`] with [`sqlite_path`].
pub(super) fn open_with_flags(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(sqlite_path(path), flags)
}

/// The file name for `ATTACH DATABASE`, or `None` when SQLite cannot name `path`.
pub(super) fn attach_name(path: &Path) -> Option<String> {
    sqlite_path(path).to_str().map(str::to_owned)
}

/// The form of `path` that SQLite opens with a lock handle per connection.
pub(super) fn sqlite_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(plain) = plain_drive_path(path) {
        return Cow::Owned(plain);
    }
    Cow::Borrowed(path)
}

#[cfg(windows)]
fn plain_drive_path(path: &Path) -> Option<std::path::PathBuf> {
    // MAX_PATH counts the terminating NUL; SQLite's MSVC build does not add `\\?\` itself.
    const MAX_PATH: usize = 260;
    const LONGEST_SUFFIX: usize = "-journal".len();
    let rest = path.to_str()?.strip_prefix(r"\\?\")?;
    let bytes = rest.as_bytes();
    let drive =
        bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !drive || rest.contains('/') {
        return None;
    }
    // A verbatim path is used as written; the plain form is normalized, which would change
    // these components.
    let normalized = rest[3..].split('\\').any(|component| {
        component.is_empty()
            || component == "."
            || component == ".."
            || component.ends_with(['.', ' '])
    });
    if normalized || rest.encode_utf16().count() + LONGEST_SUFFIX >= MAX_PATH {
        return None;
    }
    Some(std::path::PathBuf::from(rest))
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn only_a_short_verbatim_drive_path_loses_its_prefix() {
        let plain = |text: &str| sqlite_path(Path::new(text)).into_owned();
        assert_eq!(
            plain(r"\\?\D:\Photos\.turbocull.db"),
            Path::new(r"D:\Photos\.turbocull.db")
        );
        for unchanged in [
            r"D:\Photos\.turbocull.db",
            r"\\?\UNC\server\share\.turbocull.db",
            r"\\server\share\.turbocull.db",
            r"\\?\D:\Photos\..\.turbocull.db",
            r"\\?\D:\Photos.\.turbocull.db",
            r"\\?\D:\Photos \.turbocull.db",
            r"\\?\D:\Photos\\.turbocull.db",
            r"\\?\D:\Photos/x\.turbocull.db",
        ] {
            assert_eq!(plain(unchanged), Path::new(unchanged), "{unchanged}");
        }
        let fits = format!(r"\\?\D:\{}", "a".repeat(260 - 8 - 4));
        assert_eq!(plain(&fits), Path::new(&fits[4..]));
        let long = format!(r"\\?\D:\{}", "a".repeat(260 - 8 - 3));
        assert_eq!(plain(&long), Path::new(&long), "too long for MAX_PATH");
    }

    /// The flake behind the direct-mode close `CheckpointIncomplete` (2026-11-26): readers on
    /// other threads, all closed, still blocked the checkpoint about once in eight rounds when
    /// SQLite was given the verbatim path.
    #[test]
    fn readers_on_a_canonical_path_leave_no_lock_that_blocks_a_checkpoint() {
        let folder = std::env::temp_dir().join(format!(
            "turbocull-sqlite-path-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.canonicalize().unwrap().join("race.db");
        assert!(path.to_str().unwrap().starts_with(r"\\?\"));
        let mut blocked = 0;
        for _ in 0..60 {
            let main = open(&path).unwrap();
            main.busy_timeout(Duration::ZERO).unwrap();
            main.query_row("PRAGMA journal_mode = WAL", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap();
            main.execute_batch("CREATE TABLE IF NOT EXISTS t(x); INSERT INTO t VALUES (1);")
                .unwrap();
            let start = Arc::new(Barrier::new(4));
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    let (path, start) = (path.clone(), start.clone());
                    thread::spawn(move || {
                        let reader = open(&path).unwrap();
                        reader.busy_timeout(Duration::from_secs(5)).unwrap();
                        start.wait();
                        for _ in 0..200 {
                            let _: i64 = reader
                                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                                .unwrap();
                        }
                    })
                })
                .collect();
            for reader in readers {
                reader.join().unwrap();
            }
            let busy: i64 = main
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
                .unwrap();
            blocked += usize::from(busy != 0);
        }
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(blocked, 0, "checkpoints blocked by a stray read-mark lock");
    }
}
