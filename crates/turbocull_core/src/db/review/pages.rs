//! Filtered, sorted review pages, positions, index pages and key lookups.

use super::*;

impl LocalDatabase {
    /// Pages reviewable root ARWs in `view` order. Only fixed SQL fragments selected by
    /// typed enums are interpolated; all values are bound parameters.
    pub fn reviewable_root_photo_page(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
        limit: usize,
    ) -> Result<PhotoPage, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let limit = limit.clamp(1, REVIEW_PAGE_LIMIT);
        let mut page = PhotoPage::default();
        let mut rows = match request {
            PageRequest::Before(cursor) => {
                let mut rows = self.view_rows(view, request, limit + 1)?;
                page.has_previous = rows.len() > limit;
                rows.truncate(limit);
                rows.reverse();
                let last = rows.last().map_or(cursor, |(_, cursor)| cursor);
                page.has_next = !self
                    .view_rows(view, PageRequest::After(last), 1)?
                    .is_empty();
                rows
            }
            _ => {
                let mut rows = self.view_rows(view, request, limit + 1)?;
                page.has_next = rows.len() > limit;
                rows.truncate(limit);
                page.has_previous = match (request, rows.first()) {
                    (PageRequest::First, _) => false,
                    (_, Some((_, first))) => !self
                        .view_rows(view, PageRequest::Before(first), 1)?
                        .is_empty(),
                    (_, None) => match request {
                        PageRequest::After(cursor) => {
                            !self
                                .view_rows(view, PageRequest::StartingAt(cursor), 1)?
                                .is_empty()
                                || !self
                                    .view_rows(view, PageRequest::Before(cursor), 1)?
                                    .is_empty()
                        }
                        PageRequest::StartingAt(cursor) => !self
                            .view_rows(view, PageRequest::Before(cursor), 1)?
                            .is_empty(),
                        _ => false,
                    },
                };
                rows
            }
        };
        page.first = rows.first().map(|(_, cursor)| cursor.clone());
        page.last = rows.last().map(|(_, cursor)| cursor.clone());
        page.photos = rows.drain(..).map(|(photo, _)| photo).collect();
        Ok(page)
    }

    /// Number of photos the view lists.
    pub fn reviewable_root_photo_count(&self, view: &PhotoView) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.view_count(view, PageRequest::First)
    }

    /// Number of photos the view lists before `cursor`: the grid index of a listed photo, or
    /// where a photo the view does not list would be.
    pub fn reviewable_root_photo_position(
        &self,
        view: &PhotoView,
        cursor: &PhotoCursor,
    ) -> Result<usize, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        self.view_count(view, PageRequest::Before(cursor))
    }

    /// Up to `limit` photos (clamped to a page) starting at view index `offset`, for the
    /// virtualized grid. Indices shift when decisions or files change; callers act on the
    /// returned records, never on an index.
    pub fn reviewable_root_photo_range(
        &self,
        view: &PhotoView,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ReviewablePhoto>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let limit = limit.clamp(1, REVIEW_PAGE_LIMIT);
        Ok(self
            .view_rows_from(view, PageRequest::First, limit, offset)?
            .into_iter()
            .map(|(photo, _)| photo)
            .collect())
    }

    /// One page of the view's record keys in view order, continuing after `after`, each with the
    /// cursor to ask for the page after it. The virtualized grid lists its index this way, in
    /// bounded pages, so listing a large folder never blocks one frame on the whole thing
    /// (design Section 5.2, bugs.md finding 5). The listing has no count cap (FR-22).
    pub fn reviewable_root_photo_index_page(
        &self,
        view: &PhotoView,
        after: Option<&PhotoCursor>,
        limit: usize,
    ) -> Result<Vec<(PhotoRecordKey, PhotoCursor)>, DatabaseError> {
        Ok(self
            .index_page(view, after, limit, false)?
            .into_iter()
            .map(|entry| (entry.key, entry.cursor))
            .collect())
    }

    /// Page through matching photos before collapse, retaining each tile's visibility.
    pub fn grid_index_page(
        &self,
        view: &PhotoView,
        after: Option<&PhotoCursor>,
        limit: usize,
    ) -> Result<Vec<GridIndexEntry>, DatabaseError> {
        self.index_page(view, after, limit, true)
    }

    fn index_page(
        &self,
        view: &PhotoView,
        after: Option<&PhotoCursor>,
        limit: usize,
        include_hidden: bool,
    ) -> Result<Vec<GridIndexEntry>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let request = match after {
            Some(cursor) => PageRequest::After(cursor),
            None => PageRequest::First,
        };
        let query = listing_query(view, request, include_hidden);
        let sql = format!(
            "SELECT metadata_hash, path, sort_key, stack_id, tile_visible,
                    CASE WHEN :stacks AND stack_id IS NOT NULL THEN
                        EXISTS (SELECT 1 FROM stacks WHERE id = stack_id AND collapsed = 1)
                    ELSE 0 END
             {body} {order} LIMIT :limit",
            body = query.body,
            order = query.order,
        );
        let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
        let (tag, rating_on, min, max, combine) = filter_params(&view.filter);
        let ck = after.and_then(|cursor| cursor.sort_key.as_deref());
        let cp = after.map(|cursor| cursor.relative_path.as_str());
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(
            named_params! {
                ":tag": tag,
                ":rating_on": rating_on,
                ":min": min,
                ":max": max,
                ":combine": combine,
                ":ck": ck,
                ":stacks": view.stacks,
                ":cp": cp,
                ":limit": limit,
            },
            |row| {
                let relative_path: String = row.get(1)?;
                Ok(GridIndexEntry {
                    key: PhotoRecordKey {
                        metadata_hash: row.get(0)?,
                        relative_path: relative_path.clone(),
                    },
                    cursor: PhotoCursor {
                        sort_key: row.get(2)?,
                        relative_path,
                    },
                    stack_id: row.get(3)?,
                    visible: row.get(4)?,
                    collapsed: row.get(5)?,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// The whole view's record keys in view order, in one query. The virtualized grid lists
    /// its index once and then resolves records by key, so navigation and jumps never make
    /// SQLite re-scan and re-sort the whole folder per range (design Section 5.2). Grid code
    /// should page with [`Self::reviewable_root_photo_index_page`] instead.
    pub fn reviewable_root_photo_index(
        &self,
        view: &PhotoView,
    ) -> Result<Vec<PhotoRecordKey>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let query = view_query(view, PageRequest::First);
        let sql = format!(
            "SELECT metadata_hash, path {body} {order}",
            body = query.body,
            order = query.order,
        );
        let (tag, rating_on, min, max, combine) = filter_params(&view.filter);
        let mut statement = self.connection.prepare(&sql)?;
        let keys = statement.query_map(
            named_params! {
                ":tag": tag,
                ":rating_on": rating_on,
                ":min": min,
                ":max": max,
                ":combine": combine,
                ":ck": Option::<String>::None,
                ":stacks": view.stacks,
                ":cp": Option::<String>::None,
            },
            |row| {
                Ok(PhotoRecordKey {
                    metadata_hash: row.get(0)?,
                    relative_path: row.get(1)?,
                })
            },
        )?;
        keys.collect::<Result<_, _>>().map_err(Into::into)
    }

    /// Records for `keys`, in the order given, resolved by the photo primary key in batches,
    /// so a drawn range costs one statement per [`KEY_LOOKUP_BATCH`] keys rather than one per
    /// key (bugs.md finding 4). A key whose record is gone, unversioned or no longer
    /// reviewable is skipped, so a short result tells the caller its index no longer matches
    /// the database and must be listed again. The filter is deliberately not applied: the
    /// caller re-lists the view when its contents changed, and a stale record must not
    /// silently move a listed photo.
    pub fn reviewable_photos_by_keys(
        &self,
        keys: &[PhotoRecordKey],
    ) -> Result<Vec<ReviewablePhoto>, DatabaseError> {
        Ok(self
            .reviewable_records_by_keys(keys, None)?
            .into_iter()
            .map(|(photo, _)| photo)
            .collect())
    }

    /// The page of a listed view at `page_start`, with the `extent` listed records either side
    /// of it, resolved from the listed keys in view order instead of querying the view again.
    /// The window's keys decide what the page contains, so a page move costs one statement per
    /// [`KEY_LOOKUP_BATCH`] keys instead of three whole-view scans, which is what the
    /// page-crossing jump spent (bugs.md finding 5 and the page-move breakdown in
    /// [profiling](../../docs/profiling.md)). `Ok(None)` means the listing no longer matches the
    /// database or does not cover `page_start`, so the caller must fall back to
    /// [`Self::reviewable_root_photo_page`]; nothing is guessed and no record is invented.
    pub fn reviewable_root_photo_window(
        &self,
        view: &PhotoView,
        keys: &[PhotoRecordKey],
        page_start: usize,
        page_limit: usize,
        extent: usize,
    ) -> Result<Option<PageWindow>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let page_limit = page_limit.clamp(1, REVIEW_PAGE_LIMIT);
        if page_start >= keys.len() {
            return Ok(None);
        }
        let page_end = page_start.saturating_add(page_limit).min(keys.len());
        let before_start = page_start.saturating_sub(extent);
        let after_end = page_end.saturating_add(extent).min(keys.len());
        let records = self
            .reviewable_records_by_keys(&keys[before_start..after_end], Some(view.order.field))?;
        if records.len() != after_end - before_start {
            return Ok(None);
        }
        let before_end = page_start - before_start;
        let after_start = page_end - before_start;
        let window = PageWindow {
            page: PhotoPage {
                photos: records[before_end..after_start]
                    .iter()
                    .map(|(photo, _)| photo.clone())
                    .collect(),
                first: Some(records[before_end].1.clone()),
                last: Some(records[after_start - 1].1.clone()),
                has_previous: page_start > 0,
                has_next: page_end < keys.len(),
            },
            before: records[..before_end]
                .iter()
                .map(|(photo, _)| photo.clone())
                .collect(),
            after: records[after_start..]
                .iter()
                .map(|(photo, _)| photo.clone())
                .collect(),
        };
        Ok(Some(window))
    }

    /// `keys` resolved in the order given, each with its cursor in `order`'s sort. `None`
    /// orders by locator, which is what a record-only lookup needs.
    pub(super) fn reviewable_records_by_keys(
        &self,
        keys: &[PhotoRecordKey],
        order: Option<SortField>,
    ) -> Result<Vec<(ReviewablePhoto, PhotoCursor)>, DatabaseError> {
        if !self.bound {
            return Err(DatabaseError::UnboundFolder);
        }
        let mut found: Vec<(usize, (ReviewablePhoto, PhotoCursor))> =
            Vec::with_capacity(keys.len());
        let mut position: HashMap<(&str, &str), usize> = HashMap::with_capacity(keys.len());
        for (index, key) in keys.iter().enumerate() {
            position
                .entry((key.metadata_hash.as_str(), key.relative_path.as_str()))
                .or_insert(index);
        }
        for chunk in keys.chunks(KEY_LOOKUP_BATCH) {
            let pairs = (0..chunk.len())
                .map(|offset| format!("(?{}, ?{})", 1 + offset * 2, 2 + offset * 2))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT {columns} FROM photos
                 JOIN local_photo_versions AS versions USING (relative_path)
                 WHERE (photos.metadata_hash, photos.relative_path) IN (VALUES {pairs})
                   AND {REVIEWABLE_ROOT}",
                columns = record_columns(order.map(sort_key_sql)),
            );
            let mut statement = self.connection.prepare(&sql)?;
            let values: Vec<Value> = chunk
                .iter()
                .flat_map(|key| {
                    [
                        Value::Text(key.metadata_hash.clone()),
                        Value::Text(key.relative_path.clone()),
                    ]
                })
                .collect();
            let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
            while let Some(row) = rows.next()? {
                let record = photo_from_row(row)?;
                // A key the index listed must come back; anything else is a listing that no
                // longer matches the database.
                if let Some(index) = position.get(&(
                    record.0.metadata_hash.as_str(),
                    record.0.relative_path.as_str(),
                )) {
                    found.push((*index, record));
                }
            }
        }
        found.sort_unstable_by_key(|(index, _)| *index);
        Ok(found.into_iter().map(|(_, record)| record).collect())
    }

    pub(super) fn view_rows(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
        limit: usize,
    ) -> Result<Vec<(ReviewablePhoto, PhotoCursor)>, DatabaseError> {
        self.view_rows_from(view, request, limit, 0)
    }

    pub(super) fn view_rows_from(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<(ReviewablePhoto, PhotoCursor)>, DatabaseError> {
        let query = view_query(view, request);
        let sql = format!(
            "SELECT {columns} {body} {order} LIMIT :limit OFFSET :offset",
            columns = record_names(),
            body = query.body,
            order = query.order,
        );
        let limit = limit.min(REVIEW_PAGE_LIMIT + 1) as i64;
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);
        let (tag, rating_on, min, max, combine) = filter_params(&view.filter);
        let ck = query.cursor.and_then(|cursor| cursor.sort_key.as_deref());
        let cp = query.cursor.map(|cursor| cursor.relative_path.as_str());
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(
            named_params! {
                ":tag": tag,
                ":rating_on": rating_on,
                ":min": min,
                ":max": max,
                ":combine": combine,
                ":ck": ck,
                ":stacks": view.stacks,
                ":cp": cp,
                ":limit": limit,
                ":offset": offset,
            },
            photo_from_row,
        )?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }

    pub(super) fn view_count(
        &self,
        view: &PhotoView,
        request: PageRequest<'_>,
    ) -> Result<usize, DatabaseError> {
        let query = view_query(view, request);
        let sql = format!("SELECT COUNT(*) {}", query.body);
        let (tag, rating_on, min, max, combine) = filter_params(&view.filter);
        let ck = query.cursor.and_then(|cursor| cursor.sort_key.as_deref());
        let cp = query.cursor.map(|cursor| cursor.relative_path.as_str());
        let count: i64 = self.connection.query_row(
            &sql,
            named_params! {
                ":tag": tag,
                ":rating_on": rating_on,
                ":min": min,
                ":max": max,
                ":combine": combine,
                ":ck": ck,
                ":stacks": view.stacks,
                ":cp": cp,
            },
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }
}

/// The filtered, cursor-bounded `FROM ... WHERE` part of a view query and its ordering.
pub(super) struct ViewQuery<'a> {
    pub(super) body: String,
    pub(super) order: String,
    cursor: Option<&'a PhotoCursor>,
}

pub(super) fn view_query<'a>(view: &PhotoView, request: PageRequest<'a>) -> ViewQuery<'a> {
    listing_query(view, request, false)
}

fn listing_query<'a>(
    view: &PhotoView,
    request: PageRequest<'a>,
    include_hidden: bool,
) -> ViewQuery<'a> {
    let ascending = view.order.direction == SortDirection::Ascending;
    let (forward, backward) = if ascending { (">", "<") } else { ("<", ">") };
    let (cursor_sql, reverse, cursor) = match request {
        PageRequest::First => ("(:ck IS NULL AND :cp IS NULL)".to_owned(), false, None),
        PageRequest::After(cursor) | PageRequest::StartingAt(cursor) => {
            let path = if matches!(request, PageRequest::After(_)) {
                ">"
            } else {
                ">="
            };
            let sql = if cursor.sort_key.is_some() {
                format!(
                    "(sort_key IS NULL OR sort_key {forward} :ck
                          OR (sort_key = :ck AND path {path} :cp))"
                )
            } else {
                format!("(:ck IS NULL AND sort_key IS NULL AND path {path} :cp)")
            };
            (sql, false, Some(cursor))
        }
        PageRequest::Before(cursor) => {
            let sql = if cursor.sort_key.is_some() {
                format!(
                    "(sort_key IS NOT NULL AND (sort_key {backward} :ck
                          OR (sort_key = :ck AND path < :cp)))"
                )
            } else {
                "(:ck IS NULL AND (sort_key IS NOT NULL OR path < :cp))".to_owned()
            };
            (sql, true, Some(cursor))
        }
    };
    let key_order = match (ascending, reverse) {
        (true, false) | (false, true) => "ASC",
        (true, true) | (false, false) => "DESC",
    };
    let (unknown_order, path_order) = if reverse {
        ("DESC", "DESC")
    } else {
        ("ASC", "ASC")
    };
    let body = format!(
        "FROM (SELECT {columns}, {stacks} AS tile_visible
                   FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                   WHERE {REVIEWABLE_ROOT} AND {FILTER})
             WHERE {cursor_sql}{visibility}",
        visibility = if include_hidden {
            ""
        } else {
            " AND tile_visible"
        },
        columns = record_columns(Some(sort_key_sql(view.order.field))),
        stacks = stack_presentation_sql(),
    );
    ViewQuery {
        body,
        order: format!(
            "ORDER BY (sort_key IS NULL) {unknown_order}, sort_key {key_order}, path {path_order}"
        ),
        cursor,
    }
}
