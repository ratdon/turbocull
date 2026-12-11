use super::*;

#[test]
fn defaults_distinguish_hold_from_toggle_and_leave_auto_advance_unbound() {
    let bindings = defaults();
    assert_eq!(bindings.len(), 44);
    validate_bindings(&bindings).unwrap();
    for (action, key) in [
        (ShortcutAction::PreviousRow, Key::Up),
        (ShortcutAction::NextRow, Key::Down),
    ] {
        let binding = bindings.iter().find(|binding| binding.action == action);
        assert!(binding.is_some_and(|binding| binding.key == key && !binding.shift));
    }
    assert!(!bindings.iter().any(|binding| matches!(
        binding.action,
        ShortcutAction::AutoAdvanceToggle | ShortcutAction::SkimFaster | ShortcutAction::SkimSlower
    )));
    assert_eq!(
        bindings
            .iter()
            .find(|binding| binding.action == ShortcutAction::PeakingHold)
            .unwrap()
            .activation,
        Activation::Hold
    );
    assert_eq!(
        bindings
            .iter()
            .find(|binding| binding.action == ShortcutAction::PeakingToggle)
            .unwrap()
            .activation,
        Activation::Press
    );
}

#[test]
fn platform_defaults_set_fullscreen_and_scan_without_conflicts() {
    let bindings = defaults();
    let fullscreen = bindings
        .iter()
        .find(|binding| binding.action == ShortcutAction::ToggleFullscreen)
        .unwrap();
    let scan = bindings
        .iter()
        .find(|binding| binding.action == ShortcutAction::ScanPhotos)
        .unwrap();
    let expected_fullscreen = if cfg!(target_os = "macos") {
        Key::Character('F')
    } else {
        Key::Function(11)
    };
    let expected_scan = if cfg!(target_os = "macos") {
        ShortcutBinding {
            command: true,
            ..ShortcutBinding::new(ShortcutAction::ScanPhotos, Key::Character('R'))
        }
    } else {
        ShortcutBinding::new(ShortcutAction::ScanPhotos, Key::Function(5))
    };
    assert_eq!(
        *fullscreen,
        ShortcutBinding::new(ShortcutAction::ToggleFullscreen, expected_fullscreen)
    );
    assert_eq!(*scan, expected_scan);
    validate_bindings(&bindings).unwrap();
}

#[test]
fn duplicate_chords_conflict_across_press_and_hold() {
    let mut bindings = defaults();
    let toggle = bindings
        .iter_mut()
        .find(|binding| binding.action == ShortcutAction::PeakingToggle)
        .unwrap();
    toggle.shift = false;
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::ShortcutConflict(
            ShortcutAction::PeakingHold,
            ShortcutAction::PeakingToggle
        ))
    ));
}

#[test]
fn duplicate_actions_and_invalid_hold_modes_are_rejected() {
    let mut bindings = defaults();
    bindings.push(bindings[0]);
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::DuplicateShortcut(ShortcutAction::Rate(0)))
    ));
    bindings.pop();
    bindings[0].activation = Activation::Hold;
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::InvalidValue("shortcuts"))
    ));
}

#[test]
fn every_action_is_listed_once_and_key_names_round_trip() {
    for (index, action) in ShortcutAction::ALL.iter().enumerate() {
        assert_ne!(action.name(), "invalid");
        assert_eq!(ShortcutAction::parse(action.name()), Some(*action));
        assert!(!ShortcutAction::ALL[..index].contains(action));
    }
    assert!(
        defaults()
            .iter()
            .zip(ShortcutAction::ALL)
            .all(|(binding, action)| binding.action == action)
    );
    for key in [
        Key::Character('A'),
        Key::Character('.'),
        Key::Left,
        Key::Space,
        Key::Escape,
    ] {
        assert_eq!(Key::parse(&key.name()), Some(key));
    }
    assert_eq!(Key::parse("r"), Some(Key::Character('R')));
    assert_eq!(Key::parse(""), None);
    assert_eq!(Key::parse("RR"), None);
    assert_eq!(Key::parse("é"), None);
}

#[test]
fn function_and_named_keys_parse_in_any_case_and_out_of_range_keys_are_refused() {
    for number in 1..=MAX_FUNCTION_KEY {
        let key = Key::Function(number);
        assert_eq!(Key::parse(&key.name()), Some(key));
    }
    for (name, _) in NAMED_KEYS {
        let key = Key::parse(name).unwrap();
        assert_eq!(key.name(), name);
        assert_eq!(Key::parse(&name.to_ascii_lowercase()), Some(key));
    }
    assert_eq!(Key::parse("f11"), Some(Key::Function(11)));
    assert_eq!(Key::parse(" F5 "), Some(Key::Function(5)));
    assert_eq!(Key::parse("pageup"), Some(Key::PageUp));
    assert_eq!(Key::parse("BACKSPACE"), Some(Key::Backspace));
    assert_eq!(Key::parse("F"), Some(Key::Character('F')));
    for refused in ["F0", "F25", "F255", "F256", "F1a", "F+1", "Page Up", "Esc"] {
        assert_eq!(Key::parse(refused), None, "{refused}");
    }
    let mut bindings = defaults();
    bindings.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        Key::Function(25),
    ));
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::InvalidValue("shortcuts"))
    ));
    bindings.pop();
    bindings.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        if cfg!(target_os = "macos") {
            Key::Character('F')
        } else {
            Key::Function(11)
        },
    ));
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::ShortcutConflict(
            ShortcutAction::ToggleFullscreen,
            ShortcutAction::AutoAdvanceToggle
        ))
    ));
    // A stored lowercase function key name loads as the same key.
    let mut stored = defaults()[..1].to_vec();
    stored.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        Key::PageDown,
    ));
    let mut value = Value::Array(stored.iter().map(ShortcutBinding::as_value).collect());
    value[1]["key"] = "pagedown".into();
    assert_eq!(from_value(&value).unwrap(), stored);
    value[1]["key"] = "F25".into();
    assert!(matches!(
        from_value(&value),
        Err(SettingsError::InvalidValue("shortcuts"))
    ));
}

#[test]
fn plus_and_equals_are_one_key_for_conflicts() {
    let mut bindings = defaults();
    bindings.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        Key::Character('='),
    ));
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::ShortcutConflict(
            ShortcutAction::ZoomIn,
            ShortcutAction::AutoAdvanceToggle
        ))
    ));
    // Shift+Left pans; plain Left still navigates.
    let pan = defaults()
        .into_iter()
        .find(|binding| binding.action == ShortcutAction::PanLeft)
        .unwrap();
    assert!(pan.shift && pan.key == Key::Left);
}

#[test]
fn programmatic_lowercase_bindings_cannot_evade_conflict_detection() {
    let mut bindings = defaults();
    bindings.push(ShortcutBinding::new(
        ShortcutAction::AutoAdvanceToggle,
        Key::Character('h'),
    ));
    assert!(matches!(
        validate_bindings(&bindings),
        Err(SettingsError::InvalidValue("shortcuts"))
    ));
}
