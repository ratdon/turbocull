use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::db::{ObservationOutcome, PhotoDecision};
use crate::discovery::CameraMetadata;
use crate::filesystem::RelativeLocator;
use crate::review::{RatingRange, TagFilter};
use crate::settings::SqliteDurability;

mod edit_cases;
mod scale_cases;
mod sort_cases;
mod window_cases;

#[test]
fn the_reviewable_sql_lists_every_raw_extension_and_nothing_else() {
    let listed: Vec<&str> = REVIEWABLE_ROOT
        .split('\'')
        .filter(|part| part.starts_with('.') && part.len() == 4)
        .map(|part| &part[1..])
        .filter(|extension| !["jpg", "hif"].contains(extension))
        .collect();
    assert_eq!(listed, crate::discovery::RAW_EXTENSIONS);
}

#[test]
fn photos_of_every_raw_format_are_reviewable() {
    let mut fixture = Fixture::new();
    for name in [
        "a.NEF", "b.cr3", "c.DNG", "d.raf", "e.ORF", "f.rw2", "g.ARW",
    ] {
        fixture.add(name, "2026:01:01 10:00:00", None, "camera");
    }
    fixture.add("h.txt", "2026:01:01 10:00:00", None, "camera");
    let count: i64 = fixture
        .database
        .connection
        .query_row(
            &format!("SELECT count(*) FROM photos WHERE {REVIEWABLE_ROOT}"),
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 7);
}

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    database: LocalDatabase,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "turbocull-review-db-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let mut database =
            LocalDatabase::open(&root.join("local.db"), SqliteDurability::Full).unwrap();
        database.bind_folder(b"folder").unwrap();
        Self { root, database }
    }

    fn add(&mut self, name: &str, time: &str, subsec: Option<&str>, model: &str) -> String {
        self.observe(name, time, subsec, model, None)
    }

    /// A photo that also recorded its own UTC offset, which the naming path offers to
    /// prefill **Convert timezone**'s source zone.
    fn add_offset(&mut self, name: &str, time: &str, offset: &str) -> String {
        self.observe(name, time, None, "ILCE-1", Some(offset))
    }

    fn observe(
        &mut self,
        name: &str,
        time: &str,
        subsec: Option<&str>,
        model: &str,
        offset: Option<&str>,
    ) -> String {
        let locator = RelativeLocator::new(vec![name.into()]).unwrap();
        let metadata = CameraMetadata {
            model: Some(model.into()),
            capture_time: Some(time.into()),
            capture_subsec: subsec.map(Into::into),
            capture_offset: offset.map(Into::into),
            ..CameraMetadata::default()
        };
        match self
            .database
            .observe_photo_versioned(&locator, &metadata, Some(1), Some(b"v1"))
            .unwrap()
        {
            ObservationOutcome::Inserted { metadata_hash, .. } => metadata_hash,
            other => panic!("unexpected observation {other:?}"),
        }
    }

    fn decide(&mut self, name: &str, hash: &str, rating: u8, tagged: bool) {
        let locator = RelativeLocator::new(vec![name.into()]).unwrap();
        self.database
            .edit_photo(hash, &locator, PhotoDecision::Rating(rating))
            .unwrap();
        self.database
            .edit_photo(hash, &locator, PhotoDecision::Tagged(tagged))
            .unwrap();
    }

    fn generation(&self) -> i64 {
        self.database
            .connection
            .query_row(
                "SELECT portable_generation FROM local_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn decision(&self, name: &str) -> (u8, bool, i64) {
        self.database
            .connection
            .query_row(
                "SELECT rating, tagged, updated_at FROM photos WHERE relative_path = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }

    fn walk(&self, view: &PhotoView, limit: usize) -> (Vec<String>, Vec<String>) {
        let mut forward = Vec::new();
        let mut page = self
            .database
            .reviewable_root_photo_page(view, PageRequest::First, limit)
            .unwrap();
        assert!(!page.has_previous);
        loop {
            if let Some(first) = &page.first {
                assert_eq!(
                    self.database
                        .reviewable_root_photo_position(view, first)
                        .unwrap(),
                    forward.len(),
                    "grid index of a page's first photo"
                );
            }
            forward.extend(page.photos.iter().map(|photo| photo.relative_path.clone()));
            if !page.has_next {
                break;
            }
            let cursor = page.last.clone().unwrap();
            page = self
                .database
                .reviewable_root_photo_page(view, PageRequest::After(&cursor), limit)
                .unwrap();
            assert!(page.has_previous);
        }
        let mut backward: Vec<String> = page
            .photos
            .iter()
            .rev()
            .map(|photo| photo.relative_path.clone())
            .collect();
        let (mut has_previous, mut cursor) = (page.has_previous, page.first);
        while has_previous {
            let previous = self
                .database
                .reviewable_root_photo_page(
                    view,
                    PageRequest::Before(cursor.as_ref().unwrap()),
                    limit,
                )
                .unwrap();
            assert!(previous.has_next);
            backward.extend(
                previous
                    .photos
                    .iter()
                    .rev()
                    .map(|photo| photo.relative_path.clone()),
            );
            (has_previous, cursor) = (previous.has_previous, previous.first);
        }
        backward.reverse();
        assert_eq!(
            self.database.reviewable_root_photo_count(view).unwrap(),
            forward.len()
        );
        // The grid lists the whole view once, then resolves records by key.
        let keys = self.database.reviewable_root_photo_index(view).unwrap();
        assert_eq!(
            keys.iter()
                .map(|key| key.relative_path.clone())
                .collect::<Vec<String>>(),
            forward,
            "view index"
        );
        for offset in 0..=forward.len() {
            let range: Vec<String> = self
                .database
                .reviewable_root_photo_range(view, offset, limit)
                .unwrap()
                .into_iter()
                .map(|photo| photo.relative_path)
                .collect();
            let end = (offset + limit).min(forward.len());
            assert_eq!(range, forward[offset..end], "grid range at {offset}");
            let by_key: Vec<String> = self
                .database
                .reviewable_photos_by_keys(&keys[offset..end])
                .unwrap()
                .into_iter()
                .map(|photo| photo.relative_path)
                .collect();
            assert_eq!(by_key, forward[offset..end], "by-key records at {offset}");
        }
        (forward, backward)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn view(field: SortField, direction: SortDirection) -> PhotoView {
    PhotoView {
        order: PhotoOrder { field, direction },
        ..PhotoView::default()
    }
}
