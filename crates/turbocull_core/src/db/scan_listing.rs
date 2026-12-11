//! Listing during a scan (design Section 8.2 "Listing during a scan"): while a scan runs on
//! its own connection, the window's connection lists only the root photos the scan has
//! confirmed. The state is connection-local (`temp`), so it never reaches a database file.

use rusqlite::{OptionalExtension, named_params, params};

use super::review::{FILTER, filter_params};
use super::{DatabaseError, LocalDatabase};
use crate::review::PhotoFilter;

/// Created on every connection. The row `''` (never a valid locator) marks a scan that has not
/// finished; while it is present, only the other rows are listed or editable.
pub(super) const SCAN_LISTING_TABLE: &str = "CREATE TEMP TABLE IF NOT EXISTS scan_listing
    (relative_path TEXT PRIMARY KEY) WITHOUT ROWID";

impl LocalDatabase {
    /// Lists nothing on this connection until [`Self::list_scanned_photos`] names confirmed
    /// photos. Earlier confirmations are forgotten.
    pub fn begin_scan_listing(&mut self) -> Result<(), DatabaseError> {
        // Deferred: only `temp` is written, so the scan's writes to the folder database
        // never make the window wait here.
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM temp.scan_listing", [])?;
        transaction.execute(
            "INSERT INTO temp.scan_listing (relative_path) VALUES ('')",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Lists these root photos, which the scan confirmed. Does nothing when no scan limits
    /// the listing.
    pub fn list_scanned_photos(&mut self, relative_paths: &[String]) -> Result<(), DatabaseError> {
        if !self.scan_listing_limited()? {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        {
            let mut insert = transaction
                .prepare("INSERT OR IGNORE INTO temp.scan_listing (relative_path) VALUES (?1)")?;
            for path in relative_paths.iter().filter(|path| !path.is_empty()) {
                insert.execute(params![path])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Lists every reviewable photo again, after a complete scan.
    pub fn end_scan_listing(&mut self) -> Result<(), DatabaseError> {
        self.connection
            .execute("DELETE FROM temp.scan_listing", [])?;
        Ok(())
    }

    /// True while a scan that has not finished limits this connection's listing.
    pub fn scan_listing_limited(&self) -> Result<bool, DatabaseError> {
        Ok(self
            .connection
            .query_row(
                "SELECT 1 FROM temp.scan_listing WHERE relative_path = ''",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// While a scan limits this connection: the photos it lists so far, so a second
    /// connection can copy the limit. `None` when nothing limits the listing.
    pub fn scan_listed_paths(&self) -> Result<Option<Vec<String>>, DatabaseError> {
        if !self.scan_listing_limited()? {
            return Ok(None);
        }
        let mut statement = self.connection.prepare(
            "SELECT relative_path FROM temp.scan_listing WHERE relative_path != ''
             ORDER BY relative_path",
        )?;
        let paths = statement
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(Some(paths))
    }

    /// Present root photo records after `after` in locator order, at most `limit`. With
    /// `filter`, only records whose decision matches it, so a scan can confirm the photos a
    /// filtered view shows first.
    pub fn stored_root_photos_page(
        &self,
        filter: Option<&PhotoFilter>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, DatabaseError> {
        let sql = format!(
            "SELECT photos.relative_path FROM photos
             WHERE instr(photos.relative_path, '/') = 0 AND photos.presence_state = 'present'
               AND photos.identity_status != 'insufficient' AND photos.relative_path > :after
               AND (:filtered = 0 OR {FILTER})
             ORDER BY photos.relative_path LIMIT :limit"
        );
        let (tag, rating_on, min, max, combine) =
            filter_params(&filter.copied().unwrap_or_default());
        let mut statement = self.connection.prepare(&sql)?;
        let paths = statement
            .query_map(
                named_params! {
                    ":after": after.unwrap_or(""),
                    ":filtered": filter.is_some(),
                    ":tag": tag,
                    ":rating_on": rating_on,
                    ":min": min,
                    ":max": max,
                    ":combine": combine,
                    ":limit": i64::try_from(limit).unwrap_or(i64::MAX),
                },
                |row| row.get(0),
            )?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(paths)
    }
}
