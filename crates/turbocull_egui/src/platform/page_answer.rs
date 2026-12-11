//! How the database worker answers a review-page load (plan B5a), on the worker's connection.
//! Moved out of [`super::page_worker`] on 2026-11-25 to keep that file under the size limit.

use turbocull_core::db::{PageRequest, PhotoPage, REVIEW_PAGE_LIMIT};
use turbocull_core::review::{PhotoFilter, PhotoView, TagFilter};

use super::page_worker::{PageAnswer, PageAsk, PageJob, PageOutcome};
use super::{FolderSession, FolderSessionError};

pub(super) fn answer(
    session: &FolderSession,
    job: &PageJob,
) -> Result<PageOutcome, FolderSessionError> {
    if let Some(listed) = &job.listed
        && let Ok(Some(window)) = session.reviewable_root_photo_window(
            &job.view,
            &listed.keys,
            listed.start,
            REVIEW_PAGE_LIMIT,
            job.extent,
        )
    {
        // The slice is part of the listing: the listing decides what lies either side.
        let mut page = window.page;
        page.has_previous = listed.page_start > 0;
        page.has_next = listed.page_start + page.photos.len() < listed.listed;
        return Ok(PageOutcome::Page(PageAnswer {
            page,
            before: window.before,
            after: window.after,
            filter_hidden: None,
        }));
    }
    let mut page = session.reviewable_root_photo_page(&job.view, job.ask.request())?;
    if page.photos.is_empty() {
        match &job.ask {
            PageAsk::After(_) => return Ok(PageOutcome::NoneAfter),
            PageAsk::Before(_) => return Ok(PageOutcome::NoneBefore),
            PageAsk::StartingAtOrBefore(cursor) if page.has_previous => {
                let before =
                    session.reviewable_root_photo_page(&job.view, PageRequest::Before(cursor))?;
                if before.photos.is_empty() {
                    page.has_previous = false;
                } else {
                    page = before;
                }
            }
            _ => {}
        }
    }
    let mut answer = PageAnswer {
        filter_hidden: filter_hidden(session, &job.view, &page),
        ..PageAnswer::default()
    };
    if job.extent > 0 {
        if page.has_previous
            && let Some(first) = &page.first
            && let Ok(before) = session.reviewable_root_photo_page_limited(
                &job.view,
                PageRequest::Before(first),
                job.extent,
            )
        {
            answer.before = before.photos;
        }
        if page.has_next
            && let Some(last) = &page.last
            && let Ok(after) = session.reviewable_root_photo_page_limited(
                &job.view,
                PageRequest::After(last),
                job.extent,
            )
        {
            answer.after = after.photos;
        }
    }
    answer.page = page;
    Ok(PageOutcome::Page(answer))
}

/// Counted only when an active filter leaves the page empty.
fn filter_hidden(session: &FolderSession, view: &PhotoView, page: &PhotoPage) -> Option<usize> {
    if !page.photos.is_empty() || !view.filter.is_active() {
        return None;
    }
    let unfiltered = PhotoView {
        filter: PhotoFilter {
            tag: TagFilter::All,
            rating: None,
            ..view.filter
        },
        ..*view
    };
    session
        .reviewable_root_photo_count(&unfiltered)
        .ok()
        .filter(|count| *count > 0)
}
