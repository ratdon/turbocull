//! Status bar rows: errors and messages, then the folder and selection
//! row, then the displayed photo.

use super::paths::{debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use eframe::egui::{Context, Rect};

fn settle(app: &mut DesktopApp, context: &Context) {
    for _ in 0..4 {
        frame_with(app, context, Vec::new());
    }
}

fn one(context: &Context, name: &str) -> Rect {
    let found = widgets(context, name);
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    found[0]
}

const ERROR: &str = "Copy stopped: the target is full";
const MESSAGE: &str = "Copied 3 photo(s)";

#[test]
fn dismissing_a_message_keeps_other_rows_and_allows_new_messages() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.job_message = Some(MESSAGE.into());
    app.job_error = Some(ERROR.into());
    settle(&mut app, &context);
    let close = widgets(&context, "×")
        .into_iter()
        .max_by(|a, b| a.center().y.total_cmp(&b.center().y))
        .unwrap();
    super::paths::click_at(&mut app, &context, close.center());
    settle(&mut app, &context);
    assert!(widgets(&context, MESSAGE).is_empty());
    one(&context, ERROR);
    app.job_message = Some("Copied 4 photo(s)".into());
    settle(&mut app, &context);
    one(&context, "Copied 4 photo(s)");
    stop_app(app);
}

#[test]
fn fullscreen_job_message_stays_below_the_auto_hiding_status_strip() {
    use crate::panes::FullscreenPanel;
    use eframe::egui::{AreaState, Event};
    use turbocull_core::settings::layout::PanelMode;

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let panel = FullscreenPanel::Status;
    app.layout.fullscreen = true;
    app.layout.hide_delay = Duration::ZERO;
    app.convert_message = Some(MESSAGE.into());
    settle(&mut app, &context);

    let bottom = context.content_rect().center_bottom();
    frame_with(
        &mut app,
        &context,
        vec![Event::PointerMoved(bottom - eframe::egui::vec2(0.0, 2.0))],
    );
    settle(&mut app, &context);
    assert!(app.layout.shown[panel.index()]);
    let status_rect = || {
        AreaState::load(&context, app.layout.panel_area_id(panel))
            .unwrap()
            .rect()
    };
    let close = one(&context, "×");
    assert!(status_rect().bottom() <= close.top());

    app.layout.set_panel(panel, PanelMode::Hidden);
    settle(&mut app, &context);
    assert_eq!(one(&context, "×"), close);

    app.layout.set_panel(panel, PanelMode::Pinned);
    settle(&mut app, &context);
    assert_eq!(one(&context, "×"), close);
    super::paths::click_at(&mut app, &context, close.center());
    assert!(app.convert_message.is_none());
    assert!(widgets(&context, "×").is_empty());
    let id = app.layout.panel_area_id(panel);
    let status = AreaState::load(&context, id).unwrap().rect();
    assert!((status.bottom() - bottom.y).abs() <= 1.0);
    stop_app(app);
}

#[test]
fn status_notices_and_jobs_only_take_space_when_visible() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());

    let panel = |id| {
        eframe::egui::panel::PanelState::load(&context, eframe::egui::Id::new(id))
            .map(|state| state.outer_rect)
    };

    settle(&mut app, &context);
    assert!(panel("status-bar").is_none());
    assert!(panel("background-jobs").is_none());
    assert!(widgets(&context, "Clear selection").is_empty());
    assert!(widgets(&context, ERROR).is_empty());

    // Text without a folder: the error row above the message row, nothing else.
    app.job_error = Some(ERROR.into());
    app.job_message = Some(MESSAGE.into());
    settle(&mut app, &context);
    let error = one(&context, ERROR);
    let message = one(&context, MESSAGE);
    assert!(error.bottom() <= message.top(), "{error:?} {message:?}");
    let notices = panel("status-bar").unwrap();
    assert!(notices.height() < 3.0 * message.height(), "{notices:?}");
    assert!(widgets(&context, "Clear selection").is_empty());
    assert_eq!(app.status_messages(), vec![(ERROR, true), (MESSAGE, false)]);
    app.convert_message = Some("JPEG conversion finished".into());
    settle(&mut app, &context);
    let result = one(&context, "JPEG conversion finished");
    let jobs = panel("background-jobs").unwrap();
    assert!(jobs.height() < 2.0 * result.height(), "{jobs:?}");
    assert!(panel("status-bar").unwrap().bottom() <= jobs.top());
    app.convert_message = None;

    // With a folder: the folder row below the messages, the photo row below the folder row.
    let root = scratch("status-rows");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    app.scan_progress = Some(DiscoveryProgress {
        existing: 4267,
        unchanged: 4267,
        skipped: 3,
        complete: true,
        ..Default::default()
    });
    settle(&mut app, &context);
    let message = one(&context, MESSAGE);
    let folder_row = one(&context, "Clear selection");
    let photos = one(&context, &app.position_text(1));
    let name = one(&context, "🗁 photos");
    let target = one(&context, &app.edit_target_text());
    let status = panel("status-bar").unwrap();
    assert_eq!(status.bottom(), notices.bottom(), "no empty job strip");
    assert!(
        message.bottom() <= folder_row.top(),
        "{message:?} {folder_row:?}"
    );
    let scan = one(&context, "Scan: 0 new, 4267 existing, 3 other (complete)");
    assert!(message.bottom() <= photos.top());
    assert!(photos.bottom() <= scan.top());
    assert!((scan.center().y - folder_row.center().y).abs() < 2.0);
    assert!((name.center().y - photos.center().y).abs() < 2.0);
    assert!(name.right() < photos.left(), "{name:?} {photos:?}");
    assert!(
        scan.right() < one(&context, "No photos selected").left(),
        "scan left, selection right"
    );
    assert!(
        folder_row.bottom() <= target.top(),
        "{folder_row:?} {target:?}"
    );

    // Removing notices reclaims space above the folder and photo details.
    app.job_error = None;
    settle(&mut app, &context);
    assert!(widgets(&context, ERROR).is_empty());
    one(&context, MESSAGE);
    let one_notice = panel("status-bar").unwrap();
    assert!(one_notice.top() > status.top());
    app.job_message = None;
    settle(&mut app, &context);
    assert!(widgets(&context, MESSAGE).is_empty());
    assert!(app.status_messages().is_empty());
    let no_notices = panel("status-bar").unwrap();
    assert!(no_notices.top() > one_notice.top());
    assert_eq!(no_notices.bottom(), status.bottom());
    assert_eq!(one(&context, "Clear selection"), folder_row);
    assert_eq!(one(&context, &app.edit_target_text()), target);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_folder_row_shows_the_photo_position_or_the_selected_count_and_long_messages_wrap() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let root = scratch("status-position");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    for (name, time) in [
        ("a.ARW", b"2026:09:29 12:00:01\0"),
        ("b.ARW", b"2026:09:29 12:00:02\0"),
        ("c.ARW", b"2026:09:29 12:00:03\0"),
    ] {
        fs::write(folder.join(name), synthetic_arw_header_at(time)).unwrap();
    }
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    settle(&mut app, &context);

    let listed = app.photo_page.clone();
    assert_eq!(listed.len(), 3);
    app.select_in_grid(listed[1].clone(), crate::grid::SelectMode::Only);
    settle(&mut app, &context);
    let position = format!(
        "Photo {} of 3",
        listed
            .iter()
            .position(
                |photo| photo.relative_path == app.selected_photo.as_ref().unwrap().relative_path
            )
            .unwrap()
            + 1
    );
    assert_eq!(app.position_text(3), position);
    one(&context, &position);

    app.select_in_grid(listed[2].clone(), crate::grid::SelectMode::Toggle);
    settle(&mut app, &context);
    assert_eq!(app.position_text(3), "2 of 3 selected");
    one(&context, "2 of 3 selected");

    // A long message wraps to at most three rows instead of one truncated row.
    let long = "Copy stopped: ".to_owned() + &"the destination folder refused a file. ".repeat(60);
    app.job_message = Some(long.clone());
    settle(&mut app, &context);
    let wrapped = one(&context, &long);
    let row = context.global_style().text_styles[&eframe::egui::TextStyle::Body].size;
    assert!(wrapped.height() > 1.5 * row, "{wrapped:?}");
    assert!(wrapped.height() < 4.0 * row, "{wrapped:?}");

    app.group_gap = "2000".into();
    app.change_groups(GroupAction::Bursts);
    app.select_in_grid(app.photo_page[0].clone(), crate::grid::SelectMode::Only);
    app.clear_selection();
    app.scan_progress = Some(DiscoveryProgress {
        existing: 3,
        unchanged: 3,
        complete: true,
        ..Default::default()
    });
    settle(&mut app, &context);
    let position = one(&context, &app.position_text(3));
    let group = one(&context, "Group 1 of 1");
    let scan = one(&context, "Scan: 0 new, 3 existing (complete)");
    let selection = one(&context, "No photos selected");
    assert!(position.right() < group.left());
    assert!((position.center().y - group.center().y).abs() < 2.0);
    assert!(group.bottom() <= selection.top().min(scan.top()));

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn status_bar_settings_hide_messages_and_elements_and_reorder_within_a_row() {
    use turbocull_core::settings::status_bar::{StatusElement, StatusRow};
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let root = scratch("status-settings");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    app.settings.auto_advance = true;
    settle(&mut app, &context);
    let note = one(&context, "Auto-advance on");
    let target = one(&context, &app.edit_target_text());
    assert!(
        note.right() <= target.left(),
        "default: note left of target"
    );

    // Messages hidden: the message goes, the error stays.
    app.job_error = Some(ERROR.into());
    app.job_message = Some(MESSAGE.into());
    app.settings.status_bar.messages = false;
    settle(&mut app, &context);
    one(&context, ERROR);
    assert!(widgets(&context, MESSAGE).is_empty());

    // A hidden element goes; the rest of its row stays.
    let position = app.position_text(1);
    one(&context, &position);
    let index = app
        .settings
        .status_bar
        .folder_row
        .iter()
        .position(|item| item.element == StatusElement::Position)
        .unwrap();
    app.settings.status_bar.folder_row[index].visible = false;
    settle(&mut app, &context);
    assert!(widgets(&context, &position).is_empty());
    assert!(widgets(&context, "🗁 photos").is_empty());
    one(&context, "Clear selection");

    // Edit target moved up past the auto-advance note: it is drawn left of the note now.
    let last = app.settings.status_bar.photo_row.len() - 1;
    assert_eq!(
        app.settings.status_bar.photo_row[last].element,
        StatusElement::EditTarget
    );
    app.settings
        .status_bar
        .move_item(StatusRow::Photo, last, true);
    settle(&mut app, &context);
    let note = one(&context, "Auto-advance on");
    let target = one(&context, &app.edit_target_text());
    assert!(target.right() <= note.left(), "{target:?} {note:?}");

    // Every element of both rows hidden: neither row is drawn.
    for item in app
        .settings
        .status_bar
        .folder_row
        .iter_mut()
        .chain(app.settings.status_bar.photo_row.iter_mut())
    {
        item.visible = false;
    }
    settle(&mut app, &context);
    assert!(widgets(&context, "Clear selection").is_empty());
    assert!(widgets(&context, &app.edit_target_text()).is_empty());
    one(&context, ERROR);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

/// Batch FB (design 13.4): status-bar rows have no fixed height, so each row grows with the
/// text size and the rows stay stacked without overlap.
#[test]
fn status_rows_grow_with_the_text_size_and_do_not_overlap() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let root = scratch("status-text-size");
    let folder = root.join("photos");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("one.ARW"),
        synthetic_arw_header_at(b"2026:09:29 12:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.lock_directory = Some(locks);
    app.folder = Some(owner);
    app.refresh_photos(&context);
    app.job_error = Some(ERROR.into());
    app.job_message = Some(MESSAGE.into());

    app.scan_progress = Some(DiscoveryProgress {
        existing: 4267,
        unchanged: 4200,
        conflicts: 12,
        unknown: 3,
        name_keyed: 4,
        invalid: 2,
        skipped: 3,
        missing: 5,
        complete: true,
        ..Default::default()
    });
    let mut rows = Vec::new();
    for percent in [100, 200] {
        app.settings.appearance.text_size_percent = percent;
        settle(&mut app, &context);
        let screen = context.content_rect();
        let error = one(&context, ERROR);
        let message = one(&context, MESSAGE);
        let selection = one(&context, "Clear selection");
        let summary = one(&context, "No photos selected");
        let scan = one(
            &context,
            "Scan: 0 new, 4267 existing (4200 not re-read), 12 conflicts, 3 unknown, 4 by name, 2 unreadable, 3 other, 5 missing (complete)",
        );
        let target = one(&context, &app.edit_target_text());
        assert!(
            !scan.intersects(summary),
            "{percent} %: {scan:?} {summary:?}"
        );
        assert!(scan.bottom() <= target.top(), "{percent} %");
        assert!(error.bottom() <= message.top(), "{percent} %");
        assert!(message.bottom() <= selection.top(), "{percent} %");
        assert!(selection.bottom() <= target.top(), "{percent} %");
        assert!(
            target.bottom() <= screen.bottom(),
            "{percent} %: {target:?}"
        );
        rows.push([error, message, selection, target].map(|rect| rect.height()));
    }
    for (normal, large) in rows[0].iter().zip(&rows[1]) {
        assert!(*large >= 1.8 * normal, "{rows:?}");
    }

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
