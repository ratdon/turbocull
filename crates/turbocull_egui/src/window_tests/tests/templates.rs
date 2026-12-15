//! Name-template fields (owner decisions 2026-10-19 (c), items 8-10): the fixed extension of
//! the folder's first photo, Sequence start only for numbered templates, and the recent
//! templates remembered when a job starts.

use super::paths::{
    click, click_at, copy_dialog_app, debug_context, finish_job, frame_with, scratch, stop_app,
    widgets,
};
use super::*;
use turbocull_core::recent_templates::TemplateKind;

fn settle(app: &mut DesktopApp, context: &eframe::egui::Context) {
    for _ in 0..3 {
        frame_with(app, context, Vec::new());
    }
}

#[test]
fn the_copy_form_shows_the_photo_extension_and_sequence_start_only_for_numbered_names() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("template-form");
    let target = root.join("culled");
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    fs::write(root.join("photos").join(".turbocull.db"), b"x").unwrap();
    app.folder_extension =
        turbocull_egui::platform::locations::first_photo_extension(&root.join("photos"));
    assert_eq!(app.folder_extension.as_deref(), Some(".ARW"));

    let collisions_top = || {
        let [label] = widgets(&context, "When a name is taken")
            .try_into()
            .unwrap();
        label.top()
    };
    settle(&mut app, &context);
    let before = collisions_top();
    let shown = |app: &mut DesktopApp, leaf: &str, rename: bool, name: &str| {
        app.leaf_template = leaf.into();
        app.rename_during_transfer = rename;
        app.name_template = name.into();
        settle(app, &context);
        assert!((collisions_top() - before).abs() < 0.5);
        (
            !widgets(&context, ".ARW").is_empty(),
            !widgets(&context, "Sequence start").is_empty(),
        )
    };
    // Without new names there is no file-name field, so no extension either.
    assert_eq!(shown(&mut app, "", false, "{seq:4}"), (false, false));
    assert_eq!(shown(&mut app, "", true, "{name}"), (true, false));
    assert_eq!(shown(&mut app, "", true, "{date}_{seq:4}"), (true, true));
    assert_eq!(shown(&mut app, "", true, "{seq}"), (true, true));
    // A numbered folder name needs a start even when the photos keep their names.
    assert_eq!(shown(&mut app, "{seq}", false, "{name}"), (false, true));
    assert_eq!(shown(&mut app, "{date}", false, "{name}"), (false, false));
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn conversion_options_keep_subsequent_fields_and_actions_in_place() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("convert-layout");
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &root.join("culled"), &context);
    app.tool_dialog = None;
    app.convert_dialog = true;
    app.convert.naming = "{name}".into();
    app.convert.full_resolution = true;
    settle(&mut app, &context);
    let top = |text| {
        let [widget] = widgets(&context, text).try_into().unwrap();
        widget.top()
    };
    let before = (top("JPEG quality"), top("Not Now"));
    app.convert.full_resolution = false;
    app.convert.naming = "{seq:4}".into();
    settle(&mut app, &context);
    assert!(!widgets(&context, "Sequence start").is_empty());
    assert!((top("JPEG quality") - before.0).abs() < 0.5);
    assert_eq!(top("Not Now"), before.1);
    click(&mut app, &context, "More options");
    settle(&mut app, &context);
    assert!((top("JPEG quality") - before.0).abs() < 0.5);
    assert_eq!(top("Not Now"), before.1);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn templates_are_remembered_only_when_a_job_starts_and_offered_again() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("template-recent");
    let target = root.join("culled");
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    let file = root.join("recent-templates.json");
    app.recent_templates_file = Some(file.clone());
    app.leaf_template = "{date:yyyy}".into();
    app.rename_during_transfer = true;
    app.name_template = "{name}_a".into();
    settle(&mut app, &context);

    // A job that stops at the create-folder question has not started: nothing is kept.
    click(&mut app, &context, "Copy & Rename");
    assert!(app.create_folder_prompt.is_some(), "{:?}", app.job_error);
    assert!(app.pending_job.is_none());
    app.create_folder_prompt = None;
    assert!(app.recent_templates.list(TemplateKind::Folder).is_empty());
    assert!(app.recent_templates.list(TemplateKind::File).is_empty());
    assert!(!file.exists());

    // A started job keeps both templates in the shared file.
    fs::create_dir_all(&target).unwrap();
    settle(&mut app, &context);
    click(&mut app, &context, "Copy & Rename");
    finish_job(&mut app, &context);
    assert!(app.job_error.is_none(), "{:?}", app.job_error);
    assert!(target.join("2026").join("one_a.ARW").is_file());
    assert_eq!(
        app.recent_templates.list(TemplateKind::Folder),
        ["{date:yyyy}"]
    );
    assert_eq!(app.recent_templates.list(TemplateKind::File), ["{name}_a"]);
    assert_eq!(
        turbocull_egui::platform::load_recent_templates(&file).unwrap(),
        app.recent_templates
    );

    // Each field lists only its own kind; a pick fills that field.
    app.open_tool(crate::commands::Tool::Copy);
    app.leaf_template.clear();
    app.name_template.clear();
    settle(&mut app, &context);
    let mut buttons = widgets(&context, "⏷");
    buttons.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert_eq!(buttons.len(), 2, "{buttons:?}");
    click_at(&mut app, &context, buttons[0].center());
    assert!(widgets(&context, "{name}_a").is_empty());
    click(&mut app, &context, "{date:yyyy}");
    assert_eq!(app.leaf_template, "{date:yyyy}");
    click_at(&mut app, &context, buttons[1].center());
    click(&mut app, &context, "{name}_a");
    assert_eq!(app.name_template, "{name}_a");

    // A click in a box lists the plain names of its kind (item 12); the button does not.
    app.remember_templates(Some("Selected"), Some("Holiday"));
    app.leaf_template.clear();
    settle(&mut app, &context);
    let boxes = |context: &eframe::egui::Context| {
        let mut found = widgets(context, "optional, e.g. {date}");
        found.extend(widgets(context, "e.g. {date}_{seq:4}"));
        found.sort_by(|a, b| a.top().total_cmp(&b.top()));
        found
    };
    click_at(&mut app, &context, boxes(&context)[0].center());
    assert!(widgets(&context, "Holiday").is_empty());
    assert!(widgets(&context, "{date:yyyy}").is_empty());
    click(&mut app, &context, "Selected");
    assert_eq!(app.leaf_template, "Selected");
    app.name_template.clear();
    settle(&mut app, &context);
    click_at(&mut app, &context, boxes(&context)[1].center());
    click(&mut app, &context, "Holiday");
    assert_eq!(app.name_template, "Holiday");
    click_at(&mut app, &context, buttons[1].center());
    assert!(widgets(&context, "Holiday").is_empty());
    assert_eq!(widgets(&context, "{name}_a").len(), 1);
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_extension_box_is_prefilled_shapes_the_example_refuses_an_unsupported_one_and_resets() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("template-extension");
    let target = root.join("culled");
    let context = debug_context();
    let mut app = copy_dialog_app(&root, &target, &context);
    fs::create_dir_all(&target).unwrap();
    app.rename_during_transfer = true;
    app.name_template = "{name}".into();
    settle(&mut app, &context);
    click(&mut app, &context, "More options");
    settle(&mut app, &context);
    assert_eq!(app.extension_form.text, "ARW");
    assert_eq!(app.name_examples().unwrap(), ["one.ARW (unchanged)"]);

    app.extension_form.text = "arw".into();
    settle(&mut app, &context);
    assert_eq!(app.name_examples().unwrap(), ["one.ARW -> one.arw"]);

    app.extension_form.text = "txt".into();
    settle(&mut app, &context);
    assert!(app.name_examples().is_err());
    click(&mut app, &context, "Copy & Rename");
    assert!(app.pending_job.is_none());
    assert!(
        app.job_error
            .as_deref()
            .is_some_and(|error| error.contains("not a supported photo extension")),
        "{:?}",
        app.job_error
    );

    app.close_folder(false);
    assert!(app.extension_form.text.is_empty());
    assert!(!app.extension_form.edited());
    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
