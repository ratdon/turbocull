use super::peaking::PeakingStyle;
use super::sizing::SizingPolicy;
use super::tuning::ProfiledSettings;
use super::{CollisionAction, GraphicsAdapter, Settings, SettingsError, SqliteDurability, VERSION};
use serde_json::Value;

#[test]
fn settings_from_other_versions_keep_known_values_and_fill_missing_fields() {
    let settings = Settings {
        read_only_source: true,
        ..Settings::default()
    };
    let mut document: Value = serde_json::from_slice(&settings.to_json().unwrap()).unwrap();
    for version in [VERSION - 1, VERSION + 1] {
        document["version"] = version.into();
        document["obsolete_option"] = true.into();
        document["always_load_full_preview"] = true.into();
        document["viewer"]["future_option"] = true.into();
        document["viewer"]
            .as_object_mut()
            .unwrap()
            .remove("zoom_step_percent");
        let loaded = Settings::from_json_with_report(document.to_string().as_bytes()).unwrap();
        assert!(loaded.settings.read_only_source);
        assert_eq!(
            loaded.settings.viewer.zoom_step_percent,
            Settings::default().viewer.zoom_step_percent
        );
        let saved: Value = serde_json::from_slice(&loaded.settings.to_json().unwrap()).unwrap();
        assert!(saved.get("obsolete_option").is_none());
        assert!(saved.get("always_load_full_preview").is_none());
        assert!(saved["viewer"].get("future_option").is_none());
    }
}

#[test]
fn compatibility_preserves_status_order_and_defaults_new_items() {
    let mut document: Value =
        serde_json::from_slice(&Settings::default().to_json().unwrap()).unwrap();
    document["version"] = (VERSION + 1).into();
    let row = document["status_bar"]["folder_row"].as_array_mut().unwrap();
    row.swap(0, 1);
    row[0]["visible"] = false.into();
    row.remove(2);
    row.push(serde_json::json!({"element": "future", "visible": true}));
    document["layout"]["info_fields"]
        .as_array_mut()
        .unwrap()
        .push("future".into());
    let loaded = Settings::from_json(document.to_string().as_bytes()).unwrap();
    let row = &loaded.status_bar.folder_row;
    assert_eq!(row[0].element, super::status_bar::StatusElement::ScanCounts);
    assert!(!row[0].visible);
    assert_eq!(
        row.len(),
        super::status_bar::StatusElement::FOLDER_ROW.len()
    );
    assert_eq!(
        loaded.layout.info_fields,
        Settings::default().layout.info_fields
    );

    document["status_bar"]["folder_row"][0]["visible"] = "invalid".into();
    assert!(matches!(
        Settings::from_json(document.to_string().as_bytes()),
        Err(SettingsError::InvalidValue("status_bar"))
    ));
}

#[test]
fn missing_shortcuts_use_defaults_unless_they_conflict_or_were_explicitly_unbound() {
    use super::shortcuts::{ShortcutAction, ShortcutBinding};
    let mut settings = Settings::default();
    settings
        .shortcuts
        .retain(|binding| binding.action != ShortcutAction::ZoomIn);
    let mut document: Value = serde_json::from_slice(&settings.to_json().unwrap()).unwrap();
    let loaded = Settings::from_json_with_report(document.to_string().as_bytes()).unwrap();
    assert!(
        !loaded
            .settings
            .shortcuts
            .iter()
            .any(|binding| binding.action == ShortcutAction::ZoomIn)
    );

    document["version"] = (VERSION - 1).into();
    let bindings = document["shortcuts"].as_array_mut().unwrap();
    bindings.retain(|binding| binding["action"] != "zoom_in");
    let default = super::shortcuts::defaults()
        .into_iter()
        .find(|binding| binding.action == ShortcutAction::ZoomIn)
        .unwrap();
    let other = ShortcutBinding::new(ShortcutAction::ZoomOut, default.key);
    let replacement = other.as_value();
    let saved_other = bindings
        .iter_mut()
        .find(|binding| binding["action"] == "zoom_out")
        .unwrap();
    *saved_other = replacement;
    let loaded = Settings::from_json_with_report(document.to_string().as_bytes()).unwrap();
    assert!(
        !loaded
            .settings
            .shortcuts
            .iter()
            .any(|binding| binding.action == ShortcutAction::ZoomIn)
    );
    assert!(loaded.shortcut_conflicts.iter().any(|(missing, existing)| {
        *missing == ShortcutAction::ZoomIn && *existing == ShortcutAction::ZoomOut
    }));
    document["shortcuts"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"action": "zoom_in"}));
    let loaded = Settings::from_json_with_report(document.to_string().as_bytes()).unwrap();
    assert!(
        loaded
            .shortcut_conflicts
            .contains(&(ShortcutAction::ZoomIn, ShortcutAction::ZoomOut))
    );
}

#[test]
fn defaults_are_valid_and_reset_restores_safety_defaults() {
    let mut settings = Settings::default();
    settings.validate().unwrap();
    settings.auto_advance = true;
    settings.read_only_source = true;
    settings.read_only_targets = true;
    settings.show_database_actions = true;
    settings.collision_action = CollisionAction::Rename;
    settings.reset();
    assert_eq!(settings, Settings::default());
    // Owner decision 2026-10-19 (c): folders and targets are writable by default.
    assert!(!settings.read_only_source && !settings.read_only_targets);
    // Owner decision 2026-10-20 (e): direct mode hides the database actions by default.
    assert!(!settings.show_database_actions);
    assert_eq!(settings.collision_action, CollisionAction::Ask);
}

#[test]
fn unbounded_resource_settings_are_rejected() {
    let mut settings = Settings::default();
    settings.thumbnail_memory_bytes += 1;
    assert!(matches!(
        settings.validate(),
        Err(SettingsError::InvalidValue("thumbnail_memory_bytes"))
    ));
    settings.reset();
    settings.copy_buffer_bytes = 0;
    assert!(matches!(
        settings.validate(),
        Err(SettingsError::InvalidValue("copy_buffer_bytes"))
    ));
}

#[test]
fn persisted_settings_round_trip_and_reset() {
    let mut settings = Settings {
        read_only_source: false,
        collision_action: CollisionAction::Skip,
        sqlite_durability: SqliteDurability::Normal,
        graphics_adapter: GraphicsAdapter::HighPerformance,
        preview_sizing: SizingPolicy::Fraction(30),
        inspection_sizing: SizingPolicy::FixedPixels {
            width: 2048,
            height: 1536,
        },
        peaking_style: Some(PeakingStyle {
            rgb: [0, 255, 0],
            opacity_percent: 60,
            threshold: 90,
        }),
        profiled: ProfiledSettings {
            worker_count: Some(2),
            ..Default::default()
        },
        ..Default::default()
    };
    let json = settings.to_json().unwrap();
    assert_eq!(Settings::from_json(&json).unwrap(), settings);
    settings.reset();
    assert_eq!(
        Settings::from_json(&settings.to_json().unwrap()).unwrap(),
        settings
    );
    assert_eq!(settings.sqlite_durability, SqliteDurability::Full);
    // Design SET-53 (owner 2026-11-27): power saving unless the user chooses otherwise.
    assert_eq!(settings.graphics_adapter, GraphicsAdapter::PowerSaving);
}

#[test]
fn saved_previous_shortcuts_and_other_settings_are_preserved() {
    use super::shortcuts::{Key, ShortcutAction, ShortcutBinding};

    for (fullscreen_key, scan_key) in [(11, 5), (9, 8)] {
        let mut settings = Settings {
            auto_advance: true,
            ..Settings::default()
        };
        for binding in &mut settings.shortcuts {
            match binding.action {
                ShortcutAction::ToggleFullscreen => {
                    *binding = ShortcutBinding::new(binding.action, Key::Function(fullscreen_key));
                }
                ShortcutAction::ScanPhotos => {
                    *binding = ShortcutBinding::new(binding.action, Key::Function(scan_key));
                }
                _ => {}
            }
        }
        let loaded = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(loaded, settings);
        let mut reset = loaded;
        reset.reset();
        assert_eq!(reset, Settings::default());
    }
}

#[test]
fn settings_require_a_valid_version_and_default_missing_fields() {
    let mut value: Value = serde_json::from_slice(&Settings::default().to_json().unwrap()).unwrap();
    assert_eq!(value["version"], VERSION);
    for version in [0, 1, 12, VERSION - 1, VERSION + 1, u64::MAX] {
        value["version"] = version.into();
        assert_eq!(
            Settings::from_json(value.to_string().as_bytes()).unwrap(),
            Settings::default()
        );
    }
    for version in [Value::Null, "14".into(), (-1).into(), 14.5.into()] {
        value["version"] = version;
        let error = Settings::from_json(value.to_string().as_bytes()).unwrap_err();
        assert!(matches!(error, SettingsError::MissingVersion));
    }
    value.as_object_mut().unwrap().remove("version");
    assert!(matches!(
        Settings::from_json(value.to_string().as_bytes()),
        Err(SettingsError::MissingVersion)
    ));
    value["version"] = VERSION.into();
    for field in [
        "touch",
        "offer_conversion_on_open",
        "navigation",
        "viewer",
        "status_bar",
    ] {
        let mut damaged = value.clone();
        damaged.as_object_mut().unwrap().remove(field);
        assert_eq!(
            Settings::from_json(damaged.to_string().as_bytes()).unwrap(),
            Settings::default()
        );
    }
    let mut damaged = value.clone();
    damaged["navigation"]
        .as_object_mut()
        .unwrap()
        .remove("ignore_thumbnail_limits");
    assert_eq!(
        Settings::from_json(damaged.to_string().as_bytes()).unwrap(),
        Settings::default()
    );
}

#[test]
fn inspection_dwell_round_trips() {
    let defaults = Settings::default();
    assert_eq!(defaults.inspection_dwell_ms, 1_000);
    for inspection_dwell_ms in [0, 999, 1_000] {
        let settings = Settings {
            inspection_dwell_ms,
            ..defaults.clone()
        };
        assert_eq!(
            Settings::from_json(&settings.to_json().unwrap()).unwrap(),
            settings
        );
    }

    let mut value: Value = serde_json::from_slice(&defaults.to_json().unwrap()).unwrap();
    value["inspection_dwell_ms"] = (-1).into();
    assert!(matches!(
        Settings::from_json(value.to_string().as_bytes()),
        Err(SettingsError::InvalidValue("inspection_dwell_ms"))
    ));
}

/// FNV-1a over the document with sorted object keys, so the map order of `serde_json`
/// features cannot change it.
fn fingerprint(value: &Value) -> u64 {
    fn canonical(value: &Value, out: &mut String) {
        match value {
            Value::Object(object) => {
                let mut keys: Vec<&String> = object.keys().collect();
                keys.sort();
                out.push('{');
                for key in keys {
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    canonical(&object[key], out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for item in items {
                    canonical(item, out);
                    out.push(',');
                }
                out.push(']');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut text = String::new();
    canonical(value, &mut text);
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn changed_settings_defaults_or_fields_need_a_new_version() {
    // Changes to the settings fields or defaults raise `VERSION`. When this fails, raise
    // `VERSION` in settings.rs and record the new version and fingerprint here together.
    // The owner approved retaining version 20 for the two macOS shortcut defaults.
    let mut settings = Settings::default();
    if cfg!(target_os = "macos") {
        use super::shortcuts::{Key, ShortcutAction, ShortcutBinding};
        for binding in &mut settings.shortcuts {
            match binding.action {
                ShortcutAction::ToggleFullscreen => {
                    *binding = ShortcutBinding::new(binding.action, Key::Function(11));
                }
                ShortcutAction::ScanPhotos => {
                    *binding = ShortcutBinding::new(binding.action, Key::Function(5));
                }
                _ => {}
            }
        }
    }
    let document: Value = serde_json::from_slice(&settings.to_json().unwrap()).unwrap();
    assert_eq!(
        (VERSION, format!("{:016x}", fingerprint(&document))),
        (24, "047ba45e2e50feff".to_owned()),
        "settings defaults changed: raise VERSION and update this pair"
    );
}

#[test]
fn pinned_cache_slots_default_for_older_settings_and_reject_invalid_values() {
    let mut value: Value = serde_json::from_slice(&Settings::default().to_json().unwrap()).unwrap();
    value["version"] = 22.into();
    value["viewer"]
        .as_object_mut()
        .unwrap()
        .remove("pinned_cache_slots");
    let load = |value: &Value| Settings::from_json(value.to_string().as_bytes());
    assert_eq!(load(&value).unwrap().viewer.pinned_cache_slots, 5);
    for slots in [4, 10, 15, 16] {
        value["viewer"]["pinned_cache_slots"] = slots.into();
        if matches!(slots, 10 | 15) {
            let settings = load(&value).unwrap();
            assert_eq!(
                Settings::from_json(&settings.to_json().unwrap())
                    .unwrap()
                    .viewer
                    .pinned_cache_slots,
                slots as u8
            );
        } else {
            assert!(matches!(
                load(&value),
                Err(SettingsError::InvalidValue("viewer"))
            ));
        }
    }
}

#[test]
fn invalid_settings_of_the_current_version_are_not_silently_replaced() {
    let mut value: Value = serde_json::from_slice(&Settings::default().to_json().unwrap()).unwrap();
    value["jpeg_max_edge"] = 0.into();
    let error = Settings::from_json(value.to_string().as_bytes()).unwrap_err();
    assert!(matches!(
        error,
        SettingsError::InvalidValue("jpeg_max_edge")
    ));
    value["jpeg_max_edge"] = 2048.into();
    value["graphics_adapter"] = "discrete".into();
    assert!(matches!(
        Settings::from_json(value.to_string().as_bytes()),
        Err(SettingsError::InvalidValue("graphics_adapter"))
    ));
    value["graphics_adapter"] = "power_saving".into();
    value["allow_upscale"] = true.into();
    assert!(Settings::from_json(value.to_string().as_bytes()).is_ok());
    assert!(matches!(
        Settings::from_json(b"{"),
        Err(SettingsError::Json(_))
    ));
    assert!(matches!(
        Settings::from_json(b"[14]"),
        Err(SettingsError::InvalidValue("root"))
    ));
    assert!(matches!(
        Settings::from_json(&vec![b' '; 64 * 1024 + 1]),
        Err(SettingsError::TooLarge)
    ));
}
