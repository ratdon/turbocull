//! Settings pages (owner decision 2026-10-19 (c), items 2 and 4): Basic hides the Advanced
//! rows and sections, and the info-bar choices sit in a fixed grid above the next row.

use super::paths::{click, debug_context, frame_with, widgets};
use super::*;
use eframe::egui::{Context, Rect};
use turbocull_core::settings::layout::InfoField;

fn settle(app: &mut DesktopApp, context: &Context) {
    for _ in 0..6 {
        frame_with(app, context, Vec::new());
    }
}

/// The rect of the numeric field `label` of the open draft, when it was drawn.
fn number_field(app: &DesktopApp, context: &Context, label: &str) -> Option<Rect> {
    let scope = app.settings_dialog.as_ref().unwrap().scope();
    let id = eframe::egui::Id::new(("numeric", scope, label));
    context.viewport(|viewport| {
        [&viewport.this_pass.widgets, &viewport.prev_pass.widgets]
            .into_iter()
            .find(|widgets| widgets.layers().next().is_some())
            .and_then(|widgets| widgets.get(id).map(|widget| widget.rect))
    })
}

fn shown(context: &Context, name: &str) -> bool {
    !widgets(context, name).is_empty()
}

#[test]
fn shortcut_rows_space_and_top_align_wrapped_labels() {
    use crate::settings_window::SHIFT_LABEL;

    let context = debug_context();
    #[cfg(target_os = "macos")]
    crate::appearance::install_shortcut_symbols(&context).unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Keyboard shortcuts");
    settle(&mut app, &context);

    let clear = widgets(&context, "Clear rating\n(0)")[0];
    let rate = widgets(&context, "Rate 1 stars")[0];
    let shift = widgets(&context, &SHIFT_LABEL.replace(" (", "\n("))[0];
    let key = context
        .viewport(|viewport| {
            let widgets = &viewport.prev_pass.widgets;
            widgets
                .layers()
                .flat_map(|(_, rects)| rects)
                .find(|widget| {
                    widgets.info(widget.id).is_some_and(|info| {
                        info.current_text_value.as_deref() == Some("0")
                            && widget.rect.left() >= clear.right()
                            && widget.rect.right() <= shift.left()
                    })
                })
                .map(|widget| widget.rect)
        })
        .expect("clear rating key field");

    assert!(clear.height() > rate.height());
    assert!(
        (key.top() - shift.top()).abs() <= 1.0,
        "{key:?} vs {shift:?}"
    );
    assert!(rate.top() - clear.bottom() >= rate.height() * 0.5);
}

#[test]
fn shortcut_modifier_labels_edit_the_existing_bindings() {
    use crate::settings_window::{
        ALT_LABEL, COMMAND_LABEL, CONTROL_LABEL, SHIFT_LABEL, SettingsCommand, shortcut_pressed,
    };
    use eframe::egui::{Event, Key, Modifiers};

    let directory = super::paths::scratch("shortcut-modifiers");
    let context = debug_context();
    #[cfg(target_os = "macos")]
    crate::appearance::install_shortcut_symbols(&context).unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.settings_path = Some(directory.join("settings.json"));
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Keyboard shortcuts");
    settle(&mut app, &context);
    let clear = widgets(&context, "Clear rating\n(0)")[0];
    let rate = widgets(&context, "Rate 1 stars")[0];
    assert!(clear.height() > rate.height());
    let [shift, control, alt, command] = [SHIFT_LABEL, CONTROL_LABEL, ALT_LABEL, COMMAND_LABEL]
        .map(|label| label.replace(" (", "\n("));
    let modifiers = widgets(&context, &shift);
    assert!(
        modifiers
            .iter()
            .all(|rect| (rect.left() - modifiers[0].left()).abs() < 1.0)
    );
    for label in [&shift, &control, &alt, &command] {
        assert!(shown(&context, label), "missing {label}");
    }

    let first = widgets(&context, &alt)[0];
    super::paths::click_at(&mut app, &context, first.center());
    app.settings_command(SettingsCommand::Save);
    let binding = app
        .settings
        .shortcuts
        .iter()
        .find(|binding| binding.action == ShortcutAction::Rate(0))
        .unwrap();
    assert!(binding.alt);
    assert!(!binding.control && !binding.command);

    let modifiers = Modifiers::ALT;
    let mut pressed = false;
    let mut output = context.run_ui(
        eframe::egui::RawInput {
            events: vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key: Key::Num0,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        },
        |ui| {
            pressed = shortcut_pressed(ui.ctx(), &app.settings.shortcuts, ShortcutAction::Rate(0));
        },
    );
    output.textures_delta.clear();
    assert!(pressed);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
#[cfg(target_os = "macos")]
fn macos_default_shortcuts_toggle_fullscreen_and_select_scan() {
    use crate::commands::Command;
    use eframe::egui::{Event, Key, Modifiers};

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    let press = |key, modifiers| {
        vec![
            Event::ModifiersChanged(modifiers),
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
        ]
    };
    frame_with(&mut app, &context, press(Key::F, Modifiers::NONE));
    assert!(app.layout.fullscreen);
    frame_with(&mut app, &context, Vec::new());
    frame_with(&mut app, &context, press(Key::F11, Modifiers::NONE));
    assert!(app.layout.fullscreen);

    let directory = super::paths::scratch("macos-default-shortcuts");
    let folder = directory.join("photos");
    let locks = directory.join("locks");
    fs::create_dir_all(&folder).unwrap();
    let mut session = FolderSession::open_in(&folder, &locks).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    app.folder = Some(session);

    for (key, modifiers, expected) in [
        (Key::R, Modifiers::COMMAND, Some(Command::ScanPhotos)),
        (Key::R, Modifiers::NONE, None),
        (Key::F5, Modifiers::NONE, None),
    ] {
        let context = debug_context();
        let mut command = None;
        let mut output = context.run_ui(
            eframe::egui::RawInput {
                events: press(key, modifiers),
                ..Default::default()
            },
            |ui| command = app.window_shortcut(ui.ctx()),
        );
        output.textures_delta.clear();
        assert_eq!(command, expected);
    }
    drop(app);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn keyboard_shortcuts_remain_visible_when_scrolled() {
    use crate::settings_window::SettingsCommand;
    use eframe::egui::{Event, Key, Modifiers, MouseWheelUnit, WidgetInfo, vec2};

    let context = debug_context();
    #[cfg(target_os = "macos")]
    crate::appearance::install_shortcut_symbols(&context).unwrap();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Keyboard shortcuts");
    settle(&mut app, &context);

    let find_visible = |matches: &dyn Fn(&WidgetInfo) -> bool| {
        context.viewport(|viewport| {
            let widgets = &viewport.prev_pass.widgets;
            widgets
                .layers()
                .flat_map(|(_, rects)| rects)
                .find_map(|widget| {
                    (widget.interact_rect.is_positive() && matches(widgets.info(widget.id)?))
                        .then_some(widget.interact_rect)
                })
        })
    };
    let visible_rect = |label: &str| find_visible(&|info| info.label.as_deref() == Some(label));
    let start = visible_rect("Rate 1 stars").expect("first group is visible");
    let press = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let scroll = |app: &mut DesktopApp, direction: f32| {
        frame_with(
            app,
            &context,
            vec![
                Event::PointerMoved(start.center()),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, direction),
                    modifiers: Modifiers::NONE,
                    phase: eframe::egui::TouchPhase::Move,
                },
            ],
        );
        settle(app, &context);
    };
    let default_fullscreen = if cfg!(target_os = "macos") {
        "F"
    } else {
        "F11"
    };
    for (mode, old, new) in [
        ("Basic", default_fullscreen, "F9"),
        ("Advanced", "F9", "F10"),
    ] {
        click(&mut app, &context, mode);
        for _ in 0..40 {
            if visible_rect("Toggle fullscreen").is_some()
                && find_visible(&|info| info.current_text_value.as_deref() == Some(old)).is_some()
            {
                break;
            }
            scroll(&mut app, -55.0);
        }
        assert!(visible_rect("Toggle fullscreen").is_some(), "{mode}");
        let field = find_visible(&|info| info.current_text_value.as_deref() == Some(old))
            .expect("fullscreen key field is visible");
        super::paths::click_at(&mut app, &context, field.center());
        frame_with(
            &mut app,
            &context,
            vec![press(Key::A, Modifiers::COMMAND), Event::Text(new.into())],
        );
        app.settings_command(SettingsCommand::Save);
        assert_eq!(
            app.settings
                .shortcuts
                .iter()
                .find(|binding| binding.action == ShortcutAction::ToggleFullscreen)
                .map(|binding| binding.key.name())
                .as_deref(),
            Some(new),
            "{mode}"
        );
        let mut tool_labels = [
            "Rename",
            "Copy",
            "Move",
            "Convert to JPEG",
            "Convert Timezone",
        ]
        .map(|label| (label, false));
        for _ in 0..30 {
            for (label, seen) in &mut tool_labels {
                *seen |= visible_rect(label).is_some();
            }
            scroll(&mut app, -220.0);
        }
        for (label, seen) in tool_labels {
            assert!(seen, "{mode}: missing {label} shortcut label");
        }
        assert!(visible_rect("Keyboard shortcuts help").is_some(), "{mode}");
        for _ in 0..30 {
            scroll(&mut app, 220.0);
        }
        assert!(visible_rect("Rate 1 stars").is_some(), "{mode}");
    }
    app.settings_command(SettingsCommand::Close);
    settle(&mut app, &context);
    let old_key = if cfg!(target_os = "macos") {
        Key::F
    } else {
        Key::F11
    };
    frame_with(&mut app, &context, vec![press(old_key, Modifiers::NONE)]);
    assert!(!app.layout.fullscreen, "the old key no longer toggles");
    frame_with(&mut app, &context, vec![press(Key::F10, Modifiers::NONE)]);
    assert!(app.layout.fullscreen, "the saved key toggles fullscreen");
}

#[test]
fn basic_hides_advanced_rows_and_sections_until_advanced_is_chosen() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    assert!(
        !app.settings_dialog.as_ref().unwrap().advanced,
        "Basic is the default"
    );

    // Basic lists only the sections that have a Basic row.
    for section in ["Rating and culling", "Photo viewer", "Panes and fullscreen"] {
        assert!(shown(&context, section), "{section}");
    }
    for section in ["Folders and files", "Focus peaking", "Performance"] {
        assert!(!shown(&context, section), "{section} is Advanced only");
    }

    click(&mut app, &context, "Panes and fullscreen");
    settle(&mut app, &context);
    assert!(shown(&context, "Folder browser"));
    assert!(number_field(&app, &context, "Info bar rows").is_some());
    for advanced in [
        "Hide auto-hiding panels after",
        "Filmstrip background opacity",
    ] {
        assert!(
            number_field(&app, &context, advanced).is_none(),
            "{advanced}"
        );
    }

    // Advanced adds the rows and the sections; the open section stays.
    click(&mut app, &context, "Advanced");
    settle(&mut app, &context);
    for advanced in [
        "Hide auto-hiding panels after",
        "Filmstrip background opacity",
    ] {
        assert!(
            number_field(&app, &context, advanced).is_some(),
            "{advanced}"
        );
    }
    for section in ["Folders and files", "Focus peaking", "Performance"] {
        assert!(shown(&context, section), "{section}");
    }

    // Back to Basic from an Advanced-only section opens the first section.
    click(&mut app, &context, "Performance");
    click(&mut app, &context, "Basic");
    settle(&mut app, &context);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(!dialog.advanced);
    assert_eq!(dialog.section, crate::settings_window::Section::Culling);
    assert!(!shown(&context, "Performance"));
    // Hidden rows keep their values: Basic changes what is shown, not the draft.
    assert_eq!(dialog.draft, app.settings);
}

#[test]
fn every_settings_page_keeps_the_scroll_bar_width_free_right_of_its_content() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Advanced");
    let scroll = context.global_style().spacing.scroll;
    let bar = scroll.bar_inner_margin + scroll.bar_width + scroll.bar_outer_margin;
    for section in crate::settings_window::Section::ALL {
        app.settings_dialog.as_mut().unwrap().section = section;
        settle(&mut app, &context);
        let gutter: f32 = context
            .data(|data| {
                data.get_temp(eframe::egui::Id::new(
                    crate::settings_window::PAGE_GUTTER_ID,
                ))
            })
            .expect("the page was drawn");
        assert!(
            gutter >= bar,
            "{section:?}: {gutter} free for a {bar} wide scroll bar"
        );
    }
}

#[test]
fn performance_chooses_the_graphics_adapter_for_the_next_start() {
    use crate::settings_window::SettingsCommand;
    use turbocull_core::settings::GraphicsAdapter;
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Advanced");
    click(&mut app, &context, "Performance");
    settle(&mut app, &context);
    assert!(
        shown(&context, "Power saving"),
        "the default choice is shown"
    );
    assert!(shown(
        &context,
        "Power saving prefers integrated graphics to use less power."
    ));
    assert!(shown(
        &context,
        "High performance prefers a dedicated GPU for drawing and may use more power."
    ));
    assert!(shown(&context, "Both modes decode JPEGs on the CPU."));
    click(&mut app, &context, "High performance");
    let draft = &app.settings_dialog.as_ref().unwrap().draft;
    assert_eq!(draft.graphics_adapter, GraphicsAdapter::HighPerformance);
    assert_eq!(app.settings.graphics_adapter, GraphicsAdapter::PowerSaving);

    app.settings_command(SettingsCommand::Save);
    assert_eq!(
        app.settings.graphics_adapter,
        GraphicsAdapter::HighPerformance
    );
    let message = app.settings_dialog.as_ref().unwrap().message.clone();
    assert!(
        message
            .as_deref()
            .is_some_and(|text| text.ends_with("changes at the next start.")),
        "{message:?}"
    );
    // A Save that keeps the adapter does not repeat the note.
    app.settings_command(SettingsCommand::Save);
    let message = app.settings_dialog.as_ref().unwrap().message.clone();
    assert!(
        !message.as_deref().unwrap().contains("next start"),
        "{message:?}"
    );
}

#[test]
fn performance_disables_adapter_choice_without_a_dedicated_gpu() {
    use turbocull_core::settings::GraphicsAdapter;
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.no_dedicated_gpu = true;
    app.settings.graphics_adapter = GraphicsAdapter::HighPerformance;
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Advanced");
    click(&mut app, &context, "Performance");
    settle(&mut app, &context);
    assert!(shown(
        &context,
        "No dedicated GPU detected. There is no dedicated GPU to switch to."
    ));
    click(&mut app, &context, "Power saving");
    assert_eq!(
        app.settings_dialog.as_ref().unwrap().draft.graphics_adapter,
        GraphicsAdapter::HighPerformance
    );
}

#[test]
fn folders_and_files_opens_the_local_decision_copies_list() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    // An earlier "not now" must not hide a list the user asks for.
    app.retained_dismissed = true;
    app.open_settings();
    settle(&mut app, &context);
    assert!(!shown(&context, "Local Decision Copies"), "Advanced only");
    click(&mut app, &context, "Advanced");
    click(&mut app, &context, "Folders and files");
    settle(&mut app, &context);
    assert!(!app.retained_prompt);
    // The direct-mode database row sits on the same Advanced page and changes only its field.
    click(&mut app, &context, "Show database actions in direct mode");
    let dialog = app.settings_dialog.as_mut().unwrap();
    assert!(dialog.draft.show_database_actions);
    dialog.draft.show_database_actions = false;
    click(&mut app, &context, "Local Decision Copies");
    assert!(app.retained_prompt && !app.retained_dismissed);
    let dialog = app.settings_dialog.as_ref().expect("Settings stays open");
    assert!(!dialog.open_local_copies, "the request is used once");
    assert_eq!(dialog.draft, app.settings, "nothing changed in the draft");
}

#[test]
fn info_bar_choices_form_three_columns_above_the_info_bar_rows() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Panes and fullscreen");
    settle(&mut app, &context);

    let boxes: Vec<Rect> = InfoField::ALL
        .into_iter()
        .map(|field| {
            let found = widgets(&context, field.label());
            assert_eq!(found.len(), 1, "{}: {found:?}", field.label());
            found[0]
        })
        .collect();
    // Field i is in column i % 3 and centered in row i / 3, even if its label wraps.
    for (index, rect) in boxes.iter().enumerate() {
        let column = boxes[index % 3].left();
        let row = boxes[(index / 3) * 3].center().y;
        assert!((rect.left() - column).abs() < 0.5, "{index}: {boxes:?}");
        assert!((rect.center().y - row).abs() < 0.5, "{index}: {boxes:?}");
    }
    assert!(boxes[0].right() <= boxes[1].left() && boxes[1].right() <= boxes[2].left());
    let lowest = boxes.iter().map(Rect::bottom).fold(f32::MIN, f32::max);
    let rows = number_field(&app, &context, "Info bar rows").unwrap();
    assert!(
        rows.top() >= lowest,
        "Info bar rows {rows:?} overlaps {lowest}"
    );

    // Each checkbox still changes only its own field.
    let before = app
        .settings_dialog
        .as_ref()
        .unwrap()
        .draft
        .layout
        .info_fields;
    let camera = widgets(&context, InfoField::Camera.label())[0];
    super::paths::click_at(&mut app, &context, camera.center());
    let after = app
        .settings_dialog
        .as_ref()
        .unwrap()
        .draft
        .layout
        .info_fields;
    for field in InfoField::ALL {
        let flipped = field == InfoField::Camera;
        assert_eq!(
            after.contains(field),
            before.contains(field) != flipped,
            "{field:?}"
        );
    }
}

#[test]
fn viewer_preview_settings_warn_below_one_second() {
    use eframe::egui::{Event, Key, Modifiers};

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Advanced");
    click(&mut app, &context, "Photo viewer");
    settle(&mut app, &context);

    assert!(number_field(&app, &context, "Pinned zoom cache slots").is_some());
    let timing_warning = "A shorter delay may slow culling. The sharper image may take longer than this delay, depending on your hardware and system load.";
    assert!(!shown(&context, timing_warning));
    for (text, expected, warning) in [("999", 999, true), ("1000", 1_000, false), ("0", 0, true)] {
        let field = number_field(&app, &context, "Sharper image after").unwrap();
        super::paths::click_at(&mut app, &context, field.center());
        frame_with(
            &mut app,
            &context,
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
                Event::Text(text.into()),
            ],
        );
        settle(&mut app, &context);
        assert_eq!(
            app.settings_dialog
                .as_ref()
                .unwrap()
                .draft
                .inspection_dwell_ms,
            expected
        );
        assert_eq!(shown(&context, timing_warning), warning);
    }

    assert!(!shown(
        &context,
        "Always load full-resolution embedded previews"
    ));
}

#[test]
fn touchscreen_rows_expand_only_while_touch_controls_are_on() {
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Touchscreen");
    settle(&mut app, &context);
    assert!(shown(&context, "Touchscreen controls"));
    assert!(number_field(&app, &context, "Arrow transparency").is_none());
    assert!(number_field(&app, &context, "Touch control size").is_none());
    let pinned = turbocull_core::settings::layout::PanelMode::Pinned;
    app.settings_dialog.as_mut().unwrap().draft.layout.exif_pane = pinned;

    click(&mut app, &context, "Touchscreen controls");
    settle(&mut app, &context);
    assert!(app.settings_dialog.as_ref().unwrap().draft.touch.enabled);
    assert!(number_field(&app, &context, "Arrow transparency").is_some());
    assert!(
        number_field(&app, &context, "Touch control size").is_some(),
        "Basic"
    );
    // Turning touch on hides the auto-hiding fullscreen panels and keeps a pinned one.
    let layout = app.settings_dialog.as_ref().unwrap().draft.layout;
    let hidden = turbocull_core::settings::layout::PanelMode::Hidden;
    assert_eq!(
        [
            layout.filmstrip,
            layout.exif_pane,
            layout.status_strip,
            layout.info_bar
        ],
        [hidden, pinned, hidden, hidden]
    );
    assert!(
        number_field(&app, &context, "Tap zone width").is_none(),
        "Advanced only"
    );
    click(&mut app, &context, "Advanced");
    settle(&mut app, &context);
    assert!(number_field(&app, &context, "Tap zone width").is_some());

    // Unchecked, the rows collapse and keep their values.
    click(&mut app, &context, "Touchscreen controls");
    settle(&mut app, &context);
    assert!(number_field(&app, &context, "Arrow transparency").is_none());
    assert!(number_field(&app, &context, "Tap zone width").is_none());
    let draft = &app.settings_dialog.as_ref().unwrap().draft;
    assert!(!draft.touch.enabled);
    assert_eq!(draft.touch.arrow_transparency_percent, 70);
    assert_eq!(draft.touch.tap_zone_percent, 15);
    assert_eq!(draft.touch.control_size_percent, 100);
    // Turning touch off leaves the panels as they are now.
    assert_eq!(draft.layout.filmstrip, hidden);
}

#[test]
fn status_bar_rows_are_advanced_and_change_only_the_draft() {
    use super::paths::click_at;
    use turbocull_core::settings::status_bar::StatusElement;
    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.open_settings();
    settle(&mut app, &context);
    click(&mut app, &context, "Panes and fullscreen");
    settle(&mut app, &context);
    let messages = "Show messages\n(job done, sync, review)";
    assert!(!shown(&context, messages), "Advanced only");

    click(&mut app, &context, "Advanced");
    settle(&mut app, &context);
    click(&mut app, &context, messages);
    assert!(
        !app.settings_dialog
            .as_ref()
            .unwrap()
            .draft
            .status_bar
            .messages
    );
    assert!(app.settings.status_bar.messages, "not used before Save");

    // Up beside "Scan counts" moves it above "Photo position and count".
    use eframe::egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, vec2};
    frame_with(
        &mut app,
        &context,
        vec![
            Event::PointerMoved(widgets(&context, messages)[0].center()),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, -120.0),
                modifiers: Modifiers::NONE,
                phase: TouchPhase::Move,
            },
        ],
    );
    settle(&mut app, &context);
    let label = widgets(&context, StatusElement::ScanCounts.label());
    assert_eq!(label.len(), 1, "{label:?}");
    let up = widgets(&context, "Up")
        .into_iter()
        .find(|rect| (rect.center().y - label[0].center().y).abs() < 4.0)
        .expect("Up button on the Scan counts row");
    click_at(&mut app, &context, up.center());
    let draft = &app.settings_dialog.as_ref().unwrap().draft.status_bar;
    assert_eq!(draft.folder_row[0].element, StatusElement::ScanCounts);
    assert_eq!(draft.folder_row[1].element, StatusElement::Position);
    draft.validate().unwrap();
    assert_eq!(app.settings.status_bar, Default::default());
}
