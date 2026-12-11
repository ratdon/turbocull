use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temporary_directory(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "turbocull-settings-window-{name}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn row(dialog: &mut SettingsDialog, action: ShortcutAction) -> &mut ShortcutRow {
    dialog
        .rows
        .iter_mut()
        .find(|row| row.action == action)
        .unwrap()
}

#[test]
fn a_typed_out_of_range_number_blocks_save_until_corrected_or_reset() {
    let directory = temporary_directory("numbers");
    let default = directory.join("settings.json");
    platform::save_settings(&default, &Settings::default()).unwrap();
    let before = fs::read(&default).unwrap();
    let mut app = DesktopApp::new(Settings::default());
    app.settings_path = Some(default.clone());
    app.open_settings();
    app.settings_dialog.as_mut().unwrap().section = Section::Viewer;
    let context = egui::Context::default();
    let frame = |app: &mut DesktopApp, events: Vec<egui::Event>| {
        let mut output = context.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| app.settings_window(ui.ctx()),
        );
        output.textures_delta.clear();
    };
    let type_text = |text: &str| {
        vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text(text.into()),
        ]
    };
    frame(&mut app, Vec::new());
    let scope = app.settings_dialog.as_ref().unwrap().scope();
    let id = egui::Id::new(("numeric", scope, "Skim interval"));
    context.memory_mut(|memory| memory.request_focus(id));
    frame(&mut app, Vec::new());
    frame(&mut app, type_text("20"));
    frame(&mut app, Vec::new());
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert_eq!(dialog.draft.navigation.skim_interval_ms, 200, "not clamped");
    assert_eq!(
        dialog.invalid,
        vec![format!("Skim interval (accepted 50-{} ms)", u32::MAX)]
    );
    app.settings_command(SettingsCommand::Save);
    let error = app.settings_dialog.as_ref().unwrap().error.clone().unwrap();
    assert!(error.contains("Skim interval"), "{error}");
    assert_eq!(fs::read(&default).unwrap(), before);
    assert_eq!(app.settings, Settings::default());

    // A valid entry is used at once.
    frame(&mut app, type_text("120"));
    frame(&mut app, Vec::new());
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.invalid.is_empty());
    assert_eq!(dialog.draft.navigation.skim_interval_ms, 120);

    // Reset discards a pending invalid entry too.
    frame(&mut app, type_text("x"));
    frame(&mut app, Vec::new());
    assert_eq!(app.settings_dialog.as_ref().unwrap().invalid.len(), 1);
    app.settings_command(SettingsCommand::Reset);
    frame(&mut app, Vec::new());
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.invalid.is_empty(), "{:?}", dialog.invalid);
    assert_eq!(dialog.draft, Settings::default());
    app.settings_command(SettingsCommand::Save);
    assert!(app.settings_dialog.is_none() || app.settings_dialog.as_ref().unwrap().error.is_none());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_draft_is_used_only_after_save_writes_the_default_file() {
    let directory = temporary_directory("save");
    let default = directory.join("settings.json");
    let mut app = DesktopApp::new(Settings::default());
    app.settings_path = Some(default.clone());

    // Close discards the draft.
    app.open_settings();
    let dialog = app.settings_dialog.as_mut().unwrap();
    dialog.draft.auto_advance = true;
    dialog.draft.thumbnail_width = 200;
    app.settings_command(SettingsCommand::Close);
    assert!(app.settings_dialog.is_none());
    assert_eq!(app.settings, Settings::default());
    assert!(!default.exists());

    // Save writes, then applies, including the settings-derived window defaults.
    app.open_settings();
    let dialog = app.settings_dialog.as_mut().unwrap();
    assert!(
        !dialog.draft.auto_advance,
        "a new draft starts from the settings in use"
    );
    dialog.draft.auto_advance = true;
    dialog.draft.thumbnail_width = 200;
    dialog.draft.collision_action = CollisionAction::Skip;
    dialog.draft.jpeg_max_edge = 10_000;
    dialog.draft.profiled.shutdown_sync_timeout_ms = Some(5_000);
    row(dialog, ShortcutAction::Rate(3)).key = "g".into();
    row(dialog, ShortcutAction::AutoAdvanceToggle).key = "a".into();
    let style = PeakingStyle {
        rgb: [0, 200, 255],
        opacity_percent: 60,
        threshold: 35,
    };
    dialog.draft.peaking_style = Some(style);
    app.settings_command(SettingsCommand::Save);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.error.is_none(), "{:?}", dialog.error);
    let saved = platform::load_settings_file(&default).unwrap();
    assert_eq!(saved, app.settings);
    assert_eq!(app.peaking_style(), style);
    assert!(app.settings.auto_advance);
    assert_eq!(app.settings.thumbnail_width, 200);
    assert!(app.settings.shortcuts.iter().any(|binding| {
        binding.action == ShortcutAction::Rate(3) && binding.key == Key::Character('G')
    }));
    assert!(app.settings.shortcuts.iter().any(|binding| {
        binding.action == ShortcutAction::AutoAdvanceToggle && binding.key == Key::Character('A')
    }));
    assert_eq!(app.collision_policy, CollisionPolicy::Skip);
    assert_eq!(app.convert.size_pixels, 10_000);
    assert_eq!(app.final_sync_wait(), std::time::Duration::from_secs(5));

    // Reset only changes the draft.
    app.settings_command(SettingsCommand::Reset);
    assert_eq!(
        app.settings_dialog.as_ref().unwrap().checked().unwrap(),
        Settings::default()
    );
    assert!(app.settings.auto_advance);
    app.settings_command(SettingsCommand::Close);
    assert_eq!(
        platform::load_settings_file(&default).unwrap(),
        app.settings
    );

    // The window renders every section headlessly.
    app.open_settings();
    let context = egui::Context::default();
    for section in Section::ALL {
        app.settings_dialog.as_mut().unwrap().section = section;
        let mut output = context.run_ui(Default::default(), |ui| app.settings_window(ui.ctx()));
        output.textures_delta.clear();
    }
    assert!(app.settings_dialog.is_some());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn shortcut_text_names_the_bound_keys_and_modifiers() {
    let mut bindings = turbocull_core::settings::shortcuts::defaults();
    assert_eq!(
        shortcut_text(&bindings, ShortcutAction::Rate(3)).as_deref(),
        Some("3")
    );
    assert_eq!(
        shortcut_text(&bindings, ShortcutAction::Next).as_deref(),
        Some("Right")
    );
    assert_eq!(
        shortcut_text(&bindings, ShortcutAction::AutoAdvanceToggle),
        None
    );
    // Hold bindings are not menu shortcuts, but help names them.
    assert_eq!(shortcut_text(&bindings, ShortcutAction::PeakingHold), None);
    assert_eq!(
        help_shortcut_text(&bindings, ShortcutAction::PeakingHold).as_deref(),
        Some("hold Space")
    );
    assert_eq!(
        help_shortcut_text(&bindings, ShortcutAction::PeakingToggle).as_deref(),
        Some(if cfg!(target_os = "macos") {
            "Shift (⇧)+Space"
        } else {
            "Shift+Space"
        })
    );
    let mut binding = ShortcutBinding::new(ShortcutAction::AutoAdvanceToggle, Key::Character('A'));
    binding.shift = true;
    binding.command = true;
    bindings.push(binding);
    let expected = if cfg!(target_os = "macos") {
        "Shift (⇧)+Command (⌘)+A"
    } else {
        "Ctrl+Shift+A"
    };
    assert_eq!(
        shortcut_text(&bindings, ShortcutAction::AutoAdvanceToggle).as_deref(),
        Some(expected)
    );
}

#[test]
#[cfg(target_os = "macos")]
fn macos_modifier_symbols_are_available_in_system_font() {
    let context = egui::Context::default();
    crate::appearance::install_shortcut_symbols(&context).unwrap();
    let mut output = context.run_ui(Default::default(), |ui| {
        let font = egui::TextStyle::Button.resolve(ui.style());
        for symbol in ["⌘", "⌥", "⌃", "⇧"] {
            assert!(
                ui.ctx().fonts_mut(|fonts| fonts.has_glyphs(&font, symbol)),
                "missing modifier symbol {symbol}"
            );
        }
    });
    output.textures_delta.clear();
}

#[test]
fn shortcut_text_distinguishes_all_macos_modifiers() {
    let mut binding = ShortcutBinding::new(ShortcutAction::OpenFolder, Key::Character('O'));
    binding.control = true;
    binding.alt = true;
    binding.shift = true;
    binding.command = true;
    let expected = if cfg!(target_os = "macos") {
        "Control (⌃)+Option (⌥)+Shift (⇧)+Command (⌘)+O"
    } else {
        "Ctrl+Alt+Shift+O"
    };
    assert_eq!(binding_text(&binding), expected);
}

#[test]
#[cfg(target_os = "macos")]
fn macos_shortcut_modifiers_keep_their_distinct_keys() {
    let mut binding = ShortcutBinding::new(ShortcutAction::OpenFolder, Key::Character('O'));
    binding.control = true;
    binding.alt = true;
    binding.command = true;
    let modifiers = egui::Modifiers {
        ctrl: true,
        alt: true,
        command: true,
        mac_cmd: true,
        ..Default::default()
    };
    assert!(modifiers_match(modifiers, &binding));
    assert!(!modifiers_match(
        egui::Modifiers {
            ctrl: false,
            ..modifiers
        },
        &binding
    ));
    assert!(!modifiers_match(
        egui::Modifiers {
            command: false,
            mac_cmd: false,
            ..modifiers
        },
        &binding
    ));
}

#[test]
fn function_and_named_keys_reach_egui_and_command_keys_match_ctrl() {
    let expected = [
        (Key::Function(1), egui::Key::F1),
        (Key::Function(11), egui::Key::F11),
        (Key::Function(24), egui::Key::F24),
        (Key::Home, egui::Key::Home),
        (Key::End, egui::Key::End),
        (Key::PageUp, egui::Key::PageUp),
        (Key::PageDown, egui::Key::PageDown),
        (Key::Insert, egui::Key::Insert),
        (Key::Delete, egui::Key::Delete),
        (Key::Backspace, egui::Key::Backspace),
        (Key::Escape, egui::Key::Escape),
        (Key::Character('['), egui::Key::OpenBracket),
        (Key::Character(','), egui::Key::Comma),
    ];
    for (key, egui_key_expected) in expected {
        assert_eq!(egui_key(key), Some(egui_key_expected), "{key:?}");
    }
    for binding in turbocull_core::settings::shortcuts::defaults() {
        assert!(egui_key(binding.key).is_some(), "{:?}", binding.action);
    }
    // Typed spellings reach the same egui key.
    assert_eq!(parse_key("f11").and_then(egui_key), Some(egui::Key::F11));
    assert_eq!(
        parse_key("pageup").and_then(egui_key),
        Some(egui::Key::PageUp)
    );
    assert_eq!(parse_key("F25"), None);

    let ungroup = turbocull_core::settings::shortcuts::defaults()
        .into_iter()
        .find(|binding| binding.action == ShortcutAction::UngroupSelected)
        .unwrap();
    let pressed = |modifiers| {
        let context = egui::Context::default();
        let mut pressed = false;
        let mut output = context.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key: egui::Key::G,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            },
            |ui| {
                pressed = shortcut_pressed(ui.ctx(), &[ungroup], ShortcutAction::UngroupSelected);
            },
        );
        output.textures_delta.clear();
        pressed
    };
    assert!(pressed(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT));
    assert!(!pressed(egui::Modifiers::COMMAND));
    assert!(!pressed(egui::Modifiers::SHIFT));
    if !cfg!(target_os = "macos") {
        // A plain Ctrl flag (no `command`) also counts as Ctrl outside macOS.
        assert!(pressed(egui::Modifiers::CTRL | egui::Modifiers::SHIFT));
    }
}

#[test]
fn invalid_or_conflicting_drafts_change_no_file_and_no_setting() {
    let directory = temporary_directory("invalid");
    let default = directory.join("settings.json");
    platform::save_settings(&default, &Settings::default()).unwrap();
    let before = fs::read(&default).unwrap();
    let mut app = DesktopApp::new(Settings::default());
    app.settings_path = Some(default.clone());
    app.open_settings();

    let cases: [(&str, ShortcutAction, &str); 5] = [
        ("1", ShortcutAction::Next, "use the same keys"),
        // Zoom keys are ordinary shortcuts now; `=` is the `+` key.
        ("z", ShortcutAction::Next, "use the same keys"),
        ("=", ShortcutAction::Next, "use the same keys"),
        ("F25", ShortcutAction::Next, "is not a key"),
        ("é", ShortcutAction::Next, "is not a key"),
    ];
    for (key, action, expected) in cases {
        let dialog = app.settings_dialog.as_mut().unwrap();
        row(dialog, action).key = key.into();
        let problem = dialog.checked().unwrap_err();
        assert!(problem.contains(expected), "{key}: {problem}");
        app.settings_command(SettingsCommand::Save);
        let error = app.settings_dialog.as_ref().unwrap().error.clone().unwrap();
        assert!(error.contains(expected), "{error}");
    }
    // A modifier makes Z usable, and a bad numeric value is reported by name.
    let dialog = app.settings_dialog.as_mut().unwrap();
    row(dialog, ShortcutAction::Next).key = "z".into();
    row(dialog, ShortcutAction::Next).shift = true;
    dialog.checked().unwrap();
    dialog.draft.thumbnail_limit = 0;
    let problem = dialog.checked().unwrap_err();
    assert!(problem.contains("Thumbnail limit"), "{problem}");
    dialog.draft.thumbnail_limit = Settings::default().thumbnail_limit;
    dialog.draft.peaking_style = Some(PeakingStyle {
        opacity_percent: 0,
        ..PeakingStyle::DEFAULT
    });
    let problem = dialog.checked().unwrap_err();
    assert!(problem.contains("Peaking style"), "{problem}");
    app.settings_command(SettingsCommand::Save);
    assert_eq!(fs::read(&default).unwrap(), before);
    assert_eq!(app.settings, Settings::default());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn files_are_saved_and_loaded_without_touching_the_default_or_active_settings() {
    let directory = temporary_directory("files");
    let default = directory.join("settings.json");
    platform::save_settings(&default, &Settings::default()).unwrap();
    let before = fs::read(&default).unwrap();
    let mut app = DesktopApp::new(Settings::default());
    app.settings_path = Some(default.clone());
    app.open_settings();
    let exported = directory.join("studio.json");

    let dialog = app.settings_dialog.as_mut().unwrap();
    dialog.draft.idle_sync_secs = 60;
    dialog.file_path = "relative.json".into();
    app.settings_command(SettingsCommand::SaveToFile);
    assert!(app.settings_dialog.as_ref().unwrap().error.is_some());
    let dialog = app.settings_dialog.as_mut().unwrap();
    dialog.file_path = default.display().to_string();
    app.settings_command(SettingsCommand::SaveToFile);
    assert!(
        app.settings_dialog
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("use Save")
    );
    let dialog = app.settings_dialog.as_mut().unwrap();
    dialog.file_path = directory.join("missing/studio.json").display().to_string();
    app.settings_command(SettingsCommand::SaveToFile);
    assert!(!directory.join("missing").exists());

    let dialog = app.settings_dialog.as_mut().unwrap();
    dialog.file_path = exported.display().to_string();
    app.settings_command(SettingsCommand::SaveToFile);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.error.is_none(), "{:?}", dialog.error);
    assert_eq!(
        platform::load_settings_file(&exported)
            .unwrap()
            .idle_sync_secs,
        60
    );
    assert_eq!(fs::read(&default).unwrap(), before);
    assert_eq!(app.settings, Settings::default());

    // An existing file is replaced only after confirmation.
    app.settings_dialog.as_mut().unwrap().draft.idle_sync_secs = 90;
    app.settings_command(SettingsCommand::SaveToFile);
    assert_eq!(
        app.settings_dialog.as_ref().unwrap().replace_file.as_ref(),
        Some(&exported)
    );
    assert_eq!(
        platform::load_settings_file(&exported)
            .unwrap()
            .idle_sync_secs,
        60
    );
    app.settings_command(SettingsCommand::CancelReplace);
    app.settings_command(SettingsCommand::ConfirmReplace);
    assert_eq!(
        platform::load_settings_file(&exported)
            .unwrap()
            .idle_sync_secs,
        60,
        "a confirmation without a pending question replaces nothing"
    );
    app.settings_command(SettingsCommand::SaveToFile);
    app.settings_command(SettingsCommand::ConfirmReplace);
    assert_eq!(
        platform::load_settings_file(&exported)
            .unwrap()
            .idle_sync_secs,
        90
    );

    // Loading fills the draft only and leaves the chosen older file unchanged.
    app.settings_command(SettingsCommand::Reset);
    let broken = directory.join("broken.json");
    fs::write(&broken, b"{\"version\": 13}").unwrap();
    app.settings_dialog.as_mut().unwrap().file_path = broken.display().to_string();
    app.settings_command(SettingsCommand::LoadFromFile);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.error.is_none());
    assert_eq!(dialog.checked().unwrap(), Settings::default());
    assert_eq!(fs::read(&broken).unwrap(), b"{\"version\": 13}");
    fs::write(&broken, b"{}").unwrap();
    app.settings_command(SettingsCommand::LoadFromFile);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap()
            .contains("no settings version")
    );
    assert_eq!(fs::read(&broken).unwrap(), b"{}");
    assert_eq!(dialog.checked().unwrap(), Settings::default());
    app.settings_dialog.as_mut().unwrap().file_path =
        directory.join("none.json").display().to_string();
    app.settings_command(SettingsCommand::LoadFromFile);
    assert!(
        app.settings_dialog
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap()
            .contains("no file")
    );
    app.settings_dialog.as_mut().unwrap().file_path = exported.display().to_string();
    app.settings_command(SettingsCommand::LoadFromFile);
    assert_eq!(
        app.settings_dialog
            .as_ref()
            .unwrap()
            .checked()
            .unwrap()
            .idle_sync_secs,
        90
    );
    assert_eq!(app.settings, Settings::default());
    assert_eq!(fs::read(&default).unwrap(), before);
    app.settings_command(SettingsCommand::Save);
    assert_eq!(app.settings.idle_sync_secs, 90);
    assert_eq!(
        platform::load_settings_file(&default)
            .unwrap()
            .idle_sync_secs,
        90
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn importing_conflicting_missing_shortcut_records_a_problem_and_keeps_it_unbound() {
    let directory = temporary_directory("shortcut-compatibility");
    let path = directory.join("older.json");
    let log = directory.join("problems.log");
    let mut document: serde_json::Value =
        serde_json::from_slice(&Settings::default().to_json().unwrap()).unwrap();
    document["version"] = (turbocull_core::settings::VERSION - 1).into();
    let bindings = document["shortcuts"].as_array_mut().unwrap();
    bindings.retain(|binding| binding["action"] != "zoom_in");
    let other = bindings
        .iter_mut()
        .find(|binding| binding["action"] == "zoom_out")
        .unwrap();
    other["key"] = "+".into();
    let original = serde_json::to_vec(&document).unwrap();
    fs::write(&path, &original).unwrap();

    let mut app = DesktopApp::new(Settings::default());
    app.problem_log = Some(log.clone());
    app.open_settings();
    app.settings_dialog.as_mut().unwrap().file_path = path.display().to_string();
    app.settings_command(SettingsCommand::LoadFromFile);
    let dialog = app.settings_dialog.as_ref().unwrap();
    assert!(dialog.error.is_none());
    assert!(
        dialog
            .rows
            .iter()
            .find(|row| row.action == ShortcutAction::ZoomIn)
            .unwrap()
            .key
            .is_empty()
    );
    assert!(app.problems.entries().any(|(_, problem)| {
        problem.kind == turbocull_core::problems::ProblemKind::ShortcutConflict
    }));
    assert!(
        fs::read_to_string(&log)
            .unwrap()
            .contains("Shortcut conflict")
    );
    app.run_command(
        crate::commands::Command::CopyDiagnostics,
        &egui::Context::default(),
    );
    assert!(app.diagnostic_text.contains("Shortcut conflict"));
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::remove_dir_all(directory).unwrap();
}
