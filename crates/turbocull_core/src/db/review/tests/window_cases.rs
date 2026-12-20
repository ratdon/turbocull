//! Listed windows and the page-move cost probe.

use super::*;

#[test]
fn a_listed_window_is_the_page_the_view_query_returns() {
    use SortDirection::{Ascending, Descending};
    let mut fixture = Fixture::new();
    for index in 0..12u32 {
        fixture.add(
            &format!("IMG_{index:02}.ARW"),
            &format!("2026:01:01 10:00:{:02}", index),
            (index % 3 == 0).then_some("5"),
            if index % 4 == 0 { "ILCE-1" } else { "ILCE-7" },
        );
    }
    // A collapsed group hides every member but its first, so the listing and the query
    // must agree about what the view lists.
    fixture
        .database
        .connection
        .execute_batch(
            "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
                 VALUES ('g1', 1, 1, 1, 1);
                 UPDATE photos SET stack_id = 'g1', stack_order = rowid WHERE rowid % 3 = 1;",
        )
        .unwrap();
    let mut grouped = super::tests::view(SortField::Filename, Ascending);
    grouped.stacks = true;
    let view = grouped;
    let keys = fixture.database.reviewable_root_photo_index(&view).unwrap();
    assert!(keys.len() < 12, "the collapsed group is hidden");
    let mut entries = Vec::new();
    let mut after = None;
    loop {
        let page = fixture
            .database
            .grid_index_page(&view, after.as_ref(), 3)
            .unwrap();
        let Some(last) = page.last() else { break };
        after = Some(last.cursor.clone());
        entries.extend(page);
    }
    assert_eq!(entries.len(), 12);
    assert_eq!(
        entries
            .iter()
            .filter(|row| row.visible && row.collapsed)
            .count(),
        1
    );
    assert_eq!(
        entries
            .iter()
            .filter(|row| row.stack_id.as_deref() == Some("g1"))
            .count(),
        4
    );
    assert!(
        entries
            .iter()
            .filter(|row| row.visible)
            .map(|row| &row.key)
            .eq(&keys)
    );
    let listed: Vec<String> = keys.iter().map(|key| key.relative_path.clone()).collect();
    for limit in [1, 3, 5, REVIEW_PAGE_LIMIT] {
        for extent in [0, 2, 4] {
            for start in [0, 1, listed.len() / 2, listed.len() - 1] {
                let window = fixture
                    .database
                    .reviewable_root_photo_window(&view, &keys, start, limit, extent)
                    .unwrap()
                    .expect("a listed window");
                let end = (start + limit).min(listed.len());
                assert_eq!(
                    window
                        .page
                        .photos
                        .iter()
                        .map(|photo| photo.relative_path.clone())
                        .collect::<Vec<String>>(),
                    listed[start..end],
                    "page at {start} limit {limit} extent {extent}"
                );
                assert_eq!(window.page.has_previous, start > 0);
                assert_eq!(window.page.has_next, end < listed.len());
                let before = listed[start.saturating_sub(extent)..start].to_vec();
                let after = listed[end..(end + extent).min(listed.len())].to_vec();
                assert_eq!(
                    window
                        .before
                        .iter()
                        .map(|photo| photo.relative_path.clone())
                        .collect::<Vec<String>>(),
                    before,
                    "records before the page at {start}"
                );
                assert_eq!(
                    window
                        .after
                        .iter()
                        .map(|photo| photo.relative_path.clone())
                        .collect::<Vec<String>>(),
                    after,
                    "records after the page at {start}"
                );
                // The page's cursors page the view exactly like a queried page does.
                if let (Some(first), Some(last)) =
                    (window.page.first.clone(), window.page.last.clone())
                {
                    let queried = fixture
                        .database
                        .reviewable_root_photo_page(&view, PageRequest::StartingAt(&first), limit)
                        .unwrap();
                    assert_eq!(
                        queried
                            .photos
                            .iter()
                            .map(|photo| photo.relative_path.clone())
                            .collect::<Vec<String>>(),
                        window
                            .page
                            .photos
                            .iter()
                            .map(|photo| photo.relative_path.clone())
                            .collect::<Vec<String>>(),
                        "the window's cursor starts the same page"
                    );
                    assert_eq!(queried.last, Some(last));
                }
            }
        }
    }
    // A listing that no longer matches the database, or a position it does not cover, is
    // refused rather than answered with a guess.
    assert!(
        fixture
            .database
            .reviewable_root_photo_window(&view, &keys, listed.len(), 5, 2)
            .unwrap()
            .is_none()
    );
    let mut stale = keys.clone();
    stale[2].metadata_hash.push('0');
    assert!(
        fixture
            .database
            .reviewable_root_photo_window(&view, &stale, 0, 5, 2)
            .unwrap()
            .is_none(),
        "a key that resolves to another photo is refused"
    );
    let removed = keys[3].clone();
    fixture
        .database
        .connection
        .execute(
            "DELETE FROM photos WHERE relative_path = ?1",
            [&removed.relative_path],
        )
        .unwrap();
    assert!(
        fixture
            .database
            .reviewable_root_photo_window(&view, &keys, 0, 5, 2)
            .unwrap()
            .is_none()
    );
    // Every sort and both directions agree with the queried page, cursors included.
    for field in [
        SortField::Filename,
        SortField::CaptureTime,
        SortField::CameraModel,
        SortField::Iso,
    ] {
        for direction in [Ascending, Descending] {
            let sorted = super::tests::view(field, direction);
            let keys = fixture
                .database
                .reviewable_root_photo_index(&sorted)
                .unwrap();
            let cursor = fixture
                .database
                .reviewable_root_photo_index_page(&sorted, None, 3)
                .unwrap()[1]
                .1
                .clone();
            let window = fixture
                .database
                .reviewable_root_photo_window(&sorted, &keys, 1, 3, 2)
                .unwrap()
                .expect("a listed window");
            let queried = fixture
                .database
                .reviewable_root_photo_page(&sorted, PageRequest::StartingAt(&cursor), 3)
                .unwrap();
            assert_eq!(
                queried.photos, window.page.photos,
                "{field:?} {direction:?}"
            );
            assert_eq!(queried.first, window.page.first);
            assert_eq!(queried.last, window.page.last);
            assert_eq!(queried.has_previous, window.page.has_previous);
            assert_eq!(queried.has_next, window.page.has_next);
        }
    }
}

#[test]
#[ignore = "measurement probe: prints the page-move breakdown"]
fn probe_page_move_costs() {
    use std::time::Instant;
    let mut fixture = Fixture::new();
    let mut keys = Vec::new();
    for index in 0..2004u32 {
        let name = format!("IMG_{index:05}.ARW");
        let time = format!(
            "2026:01:{:02} {:02}:{:02}:{:02}",
            1 + index / 1440,
            (index / 60) % 24,
            index % 60,
            (index * 7) % 60
        );
        let hash = fixture.add(&name, &time, None, "ILCE-1");
        keys.push(PhotoRecordKey {
            metadata_hash: hash,
            relative_path: name,
        });
    }
    // Some photos are grouped, so the presentation subquery has work to do.
    fixture
            .database
            .connection
            .execute_batch(
                "INSERT INTO stacks (id, collapsed, user_modified, created_at, updated_at)
                 VALUES ('g1', 1, 1, 1, 1);
                 UPDATE photos SET stack_id = 'g1', stack_order = 1 WHERE rating >= 0 AND rowid % 3 = 0;",
            )
            .unwrap();
    for field in [
        SortField::Filename,
        SortField::CaptureTime,
        SortField::CameraModel,
        SortField::Iso,
    ] {
        let mut view = view(field, SortDirection::Ascending);
        view.stacks = true;
        // A real cursor from the middle of the view, as a grid jump supplies.
        let listing = fixture
            .database
            .reviewable_root_photo_index_page(&view, None, 1200)
            .unwrap();
        let (_, cursor) = listing[600].clone();
        let key = sort_key_sql(view.order.field);
        let timings = |runs: usize, query: &mut dyn FnMut()| -> f64 {
            let start = Instant::now();
            for _ in 0..runs {
                query();
            }
            start.elapsed().as_secs_f64() * 1000.0 / runs as f64
        };
        let page_ms = timings(3, &mut || {
            fixture
                .database
                .reviewable_root_photo_page(&view, PageRequest::StartingAt(&cursor), 128)
                .unwrap();
        });
        let page = fixture
            .database
            .reviewable_root_photo_page(&view, PageRequest::StartingAt(&cursor), 128)
            .unwrap();
        let neighbour_ms = timings(3, &mut || {
            fixture
                .database
                .reviewable_root_photo_page(
                    &view,
                    PageRequest::After(page.last.as_ref().unwrap()),
                    10,
                )
                .unwrap();
        });
        let probe_ms = timings(3, &mut || {
            fixture
                .database
                .reviewable_root_photo_page(
                    &view,
                    PageRequest::Before(page.first.as_ref().unwrap()),
                    1,
                )
                .unwrap();
        });
        let cursor_ms = timings(3, &mut || {
            fixture
                .database
                .photo_cursor(&view.order, &keys[1200])
                .unwrap();
        });
        let group_ms = timings(3, &mut || {
            fixture.database.stack_summaries(&["g1".into()]).unwrap();
        });
        // The same records resolved by key from the listed index, which is what the grid
        // already does for its rows.
        let window: Vec<PhotoRecordKey> = listing[590..740]
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        let keys_ms = timings(3, &mut || {
            fixture.database.reviewable_photos_by_keys(&window).unwrap();
        });
        // What a page move now costs: the page and its neighbours from the listed index.
        let listed: Vec<PhotoRecordKey> =
            fixture.database.reviewable_root_photo_index(&view).unwrap();
        let start = listing
            .iter()
            .position(|(key, _)| key.relative_path == listed[600].relative_path)
            .unwrap_or(600);
        let window_ms = timings(3, &mut || {
            fixture
                .database
                .reviewable_root_photo_window(&view, &listed, start, REVIEW_PAGE_LIMIT, 10)
                .unwrap()
                .expect("a listed window");
        });
        let query = view_query(&view, PageRequest::StartingAt(&cursor));
        let sql = format!(
            "SELECT {columns} {body} {order} LIMIT :limit",
            columns = record_names(),
            body = query.body,
            order = query.order
        );
        let plan = |sql: &str| -> String {
            let mut statement = fixture
                .database
                .connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let rows = statement
                .query_map(
                    named_params! {
                        ":tag": 0i64, ":rating_on": 0i64, ":min": 0i64, ":max": 5i64,
                        ":combine": 0i64, ":stacks": 1i64, ":limit": 129i64,
                        ":ck": cursor.sort_key, ":cp": &cursor.relative_path,
                    },
                    |row| row.get::<_, String>(3),
                )
                .unwrap();
            let plan: Vec<String> = rows.map(|row| row.unwrap()).collect();
            plan.into_iter()
                .filter(|step| step.starts_with("SCAN") || step.contains("TEMP B-TREE"))
                .collect::<Vec<String>>()
                .join(" | ")
        };
        let current_plan = plan(&sql);
        println!(
            "{field:?}: page {page_ms:.2} ms, neighbour {neighbour_ms:.2} ms, has-previous probe {probe_ms:.2} ms, cursor {cursor_ms:.2} ms, groups {group_ms:.2} ms, {window} keys by key {keys_ms:.2} ms, page move from the listed index {window_ms:.2} ms\n  plan: {current_plan}",
            window = window.len()
        );
        // Candidate rejected by measurement: the same rows with the cursor predicate inside
        // the subquery and an index matching the ordering. `indexed_ms` below measures it.
        let (forward, _) = if view.order.direction == SortDirection::Ascending {
            (">", "<")
        } else {
            ("<", ">")
        };
        let cursor_sql = if cursor.sort_key.is_some() {
            format!(
                "({key} IS NULL OR {key} {forward} :ck OR ({key} = :ck AND photos.relative_path >= :cp))"
            )
        } else {
            format!("(:ck IS NULL AND {key} IS NULL AND photos.relative_path >= :cp)")
        };
        let index_expr = key.replace("photos.", "");
        fixture
                .database
                .connection
                .execute_batch(&format!(
                    "CREATE INDEX probe_sort ON photos(({index_expr} IS NULL), {index_expr}, relative_path);"
                ))
                .unwrap();
        let indexed_sql = format!(
            "SELECT {names} FROM (SELECT {columns}
                    FROM photos JOIN local_photo_versions AS versions USING (relative_path)
                    WHERE {REVIEWABLE_ROOT} AND {FILTER} AND {stacks} AND {cursor_sql})
                 ORDER BY (sort_key IS NULL) ASC, sort_key ASC, path ASC LIMIT :limit",
            names = record_names(),
            columns = record_columns(Some(key)),
            stacks = stack_presentation_sql(),
        );
        let mut statement = fixture.database.connection.prepare(&indexed_sql).unwrap();
        let indexed_ms = timings(3, &mut || {
            let rows = statement
                .query_map(
                    named_params! {
                        ":tag": 0i64, ":rating_on": 0i64, ":min": 0i64, ":max": 5i64,
                        ":combine": 0i64, ":stacks": 1i64, ":limit": 129i64,
                        ":ck": cursor.sort_key, ":cp": &cursor.relative_path,
                    },
                    |row| row.get::<_, String>(1),
                )
                .unwrap();
            assert_eq!(rows.count(), 129);
        });
        let indexed_plan = plan(&indexed_sql);
        println!("  indexed page: {indexed_ms:.2} ms\n  plan: {indexed_plan}");
        fixture
            .database
            .connection
            .execute_batch("DROP INDEX probe_sort;")
            .unwrap();
    }
}
