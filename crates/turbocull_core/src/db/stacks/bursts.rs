use rusqlite::Connection;

use super::{DatabaseError, LocalDatabase, PhotoRecordKey};

impl LocalDatabase {
    /// Returns every member of groups created by Group Bursts and not manually edited.
    pub fn automatic_burst_members(&self) -> Result<Vec<PhotoRecordKey>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        Self::burst_members(&self.connection)
    }

    pub(super) fn burst_members(
        connection: &Connection,
    ) -> Result<Vec<PhotoRecordKey>, DatabaseError> {
        let mut statement = connection.prepare(
            "SELECT photos.metadata_hash, photos.relative_path
             FROM photos JOIN stacks ON photos.stack_id = stacks.id
             WHERE stacks.user_modified = 0
             ORDER BY photos.relative_path, photos.metadata_hash",
        )?;
        let members = statement.query_map([], |row| {
            Ok(PhotoRecordKey {
                metadata_hash: row.get(0)?,
                relative_path: row.get(1)?,
            })
        })?;
        Ok(members.collect::<Result<_, _>>()?)
    }
}
