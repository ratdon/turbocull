//! Decision edits, review pages and lookups, conflicts, and preview reads.

use super::*;

impl FolderSession {
    pub fn edit_photo(
        &mut self,
        metadata_hash: &str,
        locator: &RelativeLocator,
        decision: PhotoDecision,
    ) -> Result<EditOutcome, FolderSessionError> {
        self.verify_identity()?;
        self.verify_photo_target(metadata_hash, locator)?;
        self.db_mut()?
            .edit_photo(metadata_hash, locator, decision)
            .map_err(FolderSessionError::Database)
    }

    /// Rechecks every target's live native version, then commits one bulk transaction.
    pub fn edit_photos(
        &mut self,
        targets: &[PhotoRecordKey],
        edit: BulkEdit,
    ) -> Result<BulkEditOutcome, FolderSessionError> {
        self.verify_identity()?;
        for target in targets {
            let locator = RelativeLocator::new(vec![target.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?;
            self.verify_photo_target(&target.metadata_hash, &locator)?;
        }
        self.verify_identity()?;
        self.db_mut()?
            .edit_photos(targets, edit)
            .map_err(FolderSessionError::Database)
    }

    pub fn reviewable_root_photo_page(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
    ) -> Result<PhotoPage, FolderSessionError> {
        self.page_queries
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_page(view, request, REVIEW_PAGE_LIMIT)
            .map_err(FolderSessionError::Database)
    }

    /// Like [`Self::reviewable_root_photo_page`] with at most `limit` photos (clamped to a page).
    pub fn reviewable_root_photo_page_limited(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
        limit: usize,
    ) -> Result<PhotoPage, FolderSessionError> {
        self.page_queries
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_page(view, request, limit.min(REVIEW_PAGE_LIMIT))
            .map_err(FolderSessionError::Database)
    }

    /// How many times the view itself was queried for a page since this session opened.
    pub fn page_queries(&self) -> usize {
        self.page_queries.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn reviewable_root_photo_count(
        &self,
        view: &PhotoView,
    ) -> Result<usize, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_count(view)
            .map_err(FolderSessionError::Database)
    }

    pub fn reviewable_root_photo_position(
        &self,
        view: &PhotoView,
        cursor: &PhotoCursor,
    ) -> Result<usize, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_position(view, cursor)
            .map_err(FolderSessionError::Database)
    }

    pub fn reviewable_root_photo_range(
        &self,
        view: &PhotoView,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_range(view, offset, limit)
            .map_err(FolderSessionError::Database)
    }

    /// One page of the view's ordered record keys, continuing after `cursor`: the virtualized
    /// grid lists its index this way so no frame materialises a whole large folder.
    pub fn reviewable_root_photo_index_page(
        &self,
        view: &PhotoView,
        cursor: Option<&PhotoCursor>,
        limit: usize,
    ) -> Result<Vec<(PhotoRecordKey, PhotoCursor)>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_index_page(view, cursor, limit)
            .map_err(FolderSessionError::Database)
    }

    /// Include hidden members for position counters without changing navigation keys.
    pub fn grid_index_page(
        &self,
        view: &PhotoView,
        cursor: Option<&PhotoCursor>,
        limit: usize,
    ) -> Result<Vec<turbocull_core::db::GridIndexEntry>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .grid_index_page(view, cursor, limit)
            .map_err(FolderSessionError::Database)
    }

    /// The whole view's ordered record keys, listed once for the virtualized grid.
    pub fn reviewable_root_photo_index(
        &self,
        view: &PhotoView,
    ) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_index(view)
            .map_err(FolderSessionError::Database)
    }

    /// Records for `keys` in that order, resolved by the photo primary key; a key whose
    /// record is gone or no longer reviewable is skipped.
    pub fn reviewable_photos_by_keys(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_photos_by_keys(keys)
            .map_err(FolderSessionError::Database)
    }

    /// The page at `page_start` of the view's listed keys with `extent` records either side,
    /// so a page move inside a listed view costs key lookups instead of querying the view.
    /// `None` means the listing no longer matches the database: the caller falls back to
    /// [`Self::reviewable_root_photo_page`].
    pub fn reviewable_root_photo_window(
        &self,
        view: &PhotoView,
        keys: &[PhotoRecordKey],
        page_start: usize,
        page_limit: usize,
        extent: usize,
    ) -> Result<Option<PageWindow>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_window(view, keys, page_start, page_limit, extent)
            .map_err(FolderSessionError::Database)
    }

    pub fn photo_cursor(
        &self,
        order: &PhotoOrder,
        key: &PhotoRecordKey,
    ) -> Result<Option<PhotoCursor>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .photo_cursor(order, key)
            .map_err(FolderSessionError::Database)
    }

    pub fn reviewable_root_photo_keys(
        &self,
        filter: &PhotoFilter,
    ) -> Result<Vec<PhotoRecordKey>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photo_keys(filter)
            .map_err(FolderSessionError::Database)
    }

    /// Read-only decision subset of selected records, used for naming previews.
    pub fn transfer_preview(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<turbocull_core::transfer::TransferPhoto>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .transfer_photos(keys)
            .map_err(FolderSessionError::Database)
    }

    pub fn selected_photo_states(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<SelectedPhotoState>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .selected_photo_states(keys)
            .map_err(FolderSessionError::Database)
    }

    pub fn unresolved_photo_alternatives(
        &self,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<UnresolvedPhotoAlternative>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .unresolved_photo_alternatives(after)
            .map_err(FolderSessionError::Database)
    }

    pub fn portable_conflict_count(&self) -> Result<i64, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .portable_conflict_count()
            .map_err(FolderSessionError::Database)
    }

    pub fn portable_conflicts(
        &self,
        after: Option<&str>,
    ) -> Result<Vec<PortableConflict>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .portable_conflicts(after)
            .map_err(FolderSessionError::Database)
    }

    /// Commits the chosen decision for exactly the values in `conflict`, as a new local edit.
    pub fn resolve_portable_conflict(
        &mut self,
        conflict: &PortableConflict,
        choice: ConflictChoice,
    ) -> Result<i64, FolderSessionError> {
        self.verify_identity()?;
        self.db_mut()?
            .resolve_portable_conflict(conflict, choice)
            .map_err(FolderSessionError::Database)
    }

    pub fn is_unresolved_photo_alternative(
        &self,
        alternative: &UnresolvedPhotoAlternative,
    ) -> Result<bool, FolderSessionError> {
        self.verify_identity()?;
        if alternative.file_version.as_ref().is_none_or(Vec::is_empty)
            || root_photo_format(&alternative.relative_path).is_none()
            || RelativeLocator::new(vec![alternative.relative_path.clone()])
                .map_err(FolderSessionError::Provider)?
                .segments()
                .len()
                != 1
        {
            return Ok(false);
        }
        self.db()?
            .is_unresolved_photo_alternative(alternative)
            .map_err(FolderSessionError::Database)
    }

    pub fn reviewable_root_photos(
        &self,
        after_path: Option<&str>,
    ) -> Result<Vec<ReviewablePhoto>, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .reviewable_root_photos(after_path)
            .map_err(FolderSessionError::Database)
    }

    pub fn load_reviewable_preview(
        &self,
        photo: &ReviewablePhoto,
        purpose: PreviewPurpose,
        cancellation: &CancellationToken,
    ) -> Result<EmbeddedPreview, FolderSessionError> {
        self.verify_identity()?;
        if !self.is_reviewable_root_photo(photo)? {
            return Err(FolderSessionError::Database(DatabaseError::PhotoNotFound));
        }
        self.preview_reader()?.load(photo, purpose, cancellation)
    }

    pub fn is_reviewable_root_photo(
        &self,
        photo: &ReviewablePhoto,
    ) -> Result<bool, FolderSessionError> {
        self.verify_identity()?;
        self.db()?
            .is_reviewable_root_photo(photo)
            .map_err(FolderSessionError::Database)
    }

    pub fn preview_reader(&self) -> Result<PreviewReader, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        Ok(PreviewReader {
            lock: Arc::clone(&self.lock),
            class: ReadClass::Background,
        })
    }

    /// This folder session's device reads, which the preview lanes and every background job
    /// on this device throttle against (design Section 2.1).
    pub fn reads(&self) -> ReadThrottle {
        self.lock.reads()
    }
}
