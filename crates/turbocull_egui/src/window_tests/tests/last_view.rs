//! The last filter and sort order survive a restart (owner decision 2026-10-26, new_bugs
//! item 5). Group presentation is not remembered.

use super::*;
use turbocull_core::last_view::LastView;
use turbocull_core::review::{PhotoFilter, PhotoOrder, SortDirection, TagFilter};

fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "turbocull-{name}-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn a_changed_filter_and_sort_are_saved_and_restored_at_the_next_start() {
    let root = scratch("last-view");
    let file = root.join("last-view.json");

    // First start: no file yet, so the defaults; the group presentation starts on.
    let mut app = DesktopApp::new(Default::default());
    app.load_last_view(Some(file.clone()));
    assert_eq!(app.photo_view.filter, PhotoFilter::default());
    assert!(app.photo_view.stacks);
    assert_eq!(app.problems.entries().count(), 0);

    // A group toggle alone writes nothing: it is not part of the remembered view.
    let mut view = app.photo_view;
    view.stacks = false;
    app.apply_view(view);
    assert!(!file.exists());

    // As the Filter menu sets it: Kept, at least 3 stars; Sort: ISO, descending.
    app.rating_mode = RatingMode::AtLeast;
    app.rating_stars = 3;
    let mut view = app.photo_view;
    view.filter.tag = TagFilter::Tagged;
    view.filter.rating = RatingMode::AtLeast.range(3);
    view.order = PhotoOrder {
        field: SortField::Iso,
        direction: SortDirection::Descending,
    };
    app.apply_view(view);
    assert_eq!(
        turbocull_egui::platform::load_last_view(&file).unwrap(),
        LastView::of(&view)
    );
    drop(app);

    // Next start: the same filter and order, and the Filter menu shows ">= 3".
    let mut app = DesktopApp::new(Default::default());
    app.load_last_view(Some(file.clone()));
    assert_eq!(app.photo_view.filter, view.filter);
    assert_eq!(app.photo_view.order, view.order);
    assert!(app.photo_view.stacks, "groups are not remembered");
    assert_eq!(
        (app.rating_mode, app.rating_stars),
        (RatingMode::AtLeast, 3)
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_damaged_or_unwritable_file_is_a_problem_and_never_stops_the_window() {
    let root = scratch("last-view-bad");
    let file = root.join("last-view.json");
    fs::write(&file, b"{\"version\":1,\"keep\":\"maybe\"}").unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.load_last_view(Some(file.clone()));
    assert_eq!(app.photo_view.filter, PhotoFilter::default());
    assert_eq!(app.rating_mode, RatingMode::Any);
    assert_eq!(app.problems.entries().count(), 1);

    // A star range the Filter menu cannot show is dropped instead of hidden.
    let mut remembered = LastView::default();
    remembered.filter.rating = Some(RatingRange::new(2, 4).unwrap());
    remembered.filter.tag = TagFilter::Untagged;
    app.restore_last_view(remembered);
    assert_eq!(app.photo_view.filter.rating, None);
    assert_eq!(app.photo_view.filter.tag, TagFilter::Untagged);
    assert_eq!(app.rating_mode, RatingMode::Any);

    // A save into a path that is a folder fails: recorded, and the view stays in effect.
    let blocked = root.join("blocked");
    fs::create_dir_all(blocked.join("inside")).unwrap();
    app.last_view_file = Some(blocked);
    let mut view = app.photo_view;
    view.order.field = SortField::CaptureTime;
    app.apply_view(view);
    assert_eq!(app.photo_view.order.field, SortField::CaptureTime);
    assert_eq!(app.problems.entries().count(), 2);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn every_filter_menu_choice_maps_back_to_the_same_menu_state() {
    for stars in 0..=5u8 {
        for mode in RatingMode::COMPARISONS {
            let range = mode.range(stars).unwrap();
            let (shown, shown_stars) = RatingMode::from_range(range).unwrap();
            assert_eq!(
                shown.range(shown_stars),
                Some(range),
                "{mode:?} {stars} shows as {shown:?} {shown_stars}"
            );
        }
    }
}
