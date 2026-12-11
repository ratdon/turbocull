//! Shortcut rows, key parsing and matching, and settings error text.

use super::*;

pub(crate) const SHIFT_LABEL: &str = if cfg!(target_os = "macos") {
    "Shift (⇧)"
} else {
    "Shift"
};
pub(crate) const CONTROL_LABEL: &str = if cfg!(target_os = "macos") {
    "Control (⌃)"
} else {
    "Ctrl"
};
pub(crate) const ALT_LABEL: &str = if cfg!(target_os = "macos") {
    "Option (⌥)"
} else {
    "Alt"
};
pub(crate) const COMMAND_LABEL: &str = if cfg!(target_os = "macos") {
    "Command (⌘)"
} else {
    "Cmd"
};
pub(crate) const SELECT_ALL_HINT: &str = if cfg!(target_os = "macos") {
    "Command (⌘)+A"
} else {
    "Cmd/Ctrl+A"
};

pub(super) fn shortcut_rows(bindings: &[ShortcutBinding]) -> Vec<ShortcutRow> {
    ShortcutAction::ALL
        .iter()
        .map(|&action| {
            let binding = bindings.iter().find(|binding| binding.action == action);
            ShortcutRow {
                action,
                key: binding.map_or_else(String::new, |binding| binding.key.name()),
                shift: binding.is_some_and(|binding| binding.shift),
                control: binding.is_some_and(|binding| binding.control),
                alt: binding.is_some_and(|binding| binding.alt),
                command: binding.is_some_and(|binding| binding.command),
            }
        })
        .collect()
}

/// What a shortcut key field accepts.
pub(crate) const KEY_HELP: &str = "use one letter, digit or symbol, F1-F24, or Left, Right, Up, Down, Space, Enter, Escape, Tab, Home, End, PageUp, PageDown, Insert, Delete or Backspace (any letter case).";

/// Accepts stored names and other spellings such as `left`, `f5` or `pageup`.
pub(super) fn parse_key(text: &str) -> Option<Key> {
    Key::parse(text)
}

pub(crate) fn action_label(action: ShortcutAction) -> String {
    match action {
        ShortcutAction::Rate(0) => "Clear rating (0)".into(),
        ShortcutAction::Rate(value) => format!("Rate {value} stars"),
        ShortcutAction::ToggleKeep => "Toggle Keep".into(),
        ShortcutAction::ToggleFullscreen => "Toggle fullscreen".into(),
        ShortcutAction::Previous => "Previous photo".into(),
        ShortcutAction::Next => "Next photo".into(),
        ShortcutAction::PreviousRow => "Photo one grid row up".into(),
        ShortcutAction::NextRow => "Photo one grid row down".into(),
        ShortcutAction::StackToggle => "Show or hide groups".into(),
        ShortcutAction::AutoAdvanceToggle => "Turn auto-advance on or off".into(),
        ShortcutAction::PeakingHold => "Focus peaking while held".into(),
        ShortcutAction::PeakingToggle => "Focus peaking on or off".into(),
        ShortcutAction::HistogramToggle => "Histogram on or off".into(),
        ShortcutAction::SkimFaster => "Skim faster (this session)".into(),
        ShortcutAction::SkimSlower => "Skim slower (this session)".into(),
        ShortcutAction::ZoomToggle => "Initial view or 100 %".into(),
        ShortcutAction::ZoomIn => "Zoom in (half step)".into(),
        ShortcutAction::ZoomOut => "Zoom out (half step)".into(),
        ShortcutAction::PanLeft => "Pan left when zoomed".into(),
        ShortcutAction::PanRight => "Pan right when zoomed".into(),
        ShortcutAction::PanUp => "Pan up when zoomed".into(),
        ShortcutAction::PanDown => "Pan down when zoomed".into(),
        ShortcutAction::RotateClockwise => {
            "Rotate 90° clockwise (saved only for a JPEG without an orientation tag)".into()
        }
        ShortcutAction::RenameDialog => "Rename... (Tools)".into(),
        ShortcutAction::CopyDialog => "Copy... (Tools)".into(),
        ShortcutAction::MoveDialog => "Move... (Tools)".into(),
        ShortcutAction::ConvertDialog => "Convert to JPEG... (Tools)".into(),
        ShortcutAction::TimezoneDialog => "Convert Timezone... (Tools)".into(),
        ShortcutAction::OpenFolder => "Open folder...".into(),
        ShortcutAction::ScanPhotos => "Scan photos again".into(),
        ShortcutAction::SyncNow => "Sync Now (folder database)".into(),
        ShortcutAction::OpenSettings => "Settings...".into(),
        ShortcutAction::CloseFolder => "Close folder".into(),
        ShortcutAction::Quit => "Quit TurboCull".into(),
        ShortcutAction::ToggleBrowser => "Show or hide the folder browser".into(),
        ShortcutAction::TogglePreview => "Show or hide the preview pane".into(),
        ShortcutAction::PreviewWider => "Preview pane wider".into(),
        ShortcutAction::PreviewNarrower => "Preview pane narrower".into(),
        ShortcutAction::BrowserWider => "Folder browser wider".into(),
        ShortcutAction::BrowserNarrower => "Folder browser narrower".into(),
        ShortcutAction::GroupSelected => "Group selected photos".into(),
        ShortcutAction::UngroupSelected => "Ungroup selected photos".into(),
        ShortcutAction::ShortcutHelp => "Keyboard shortcuts help".into(),
    }
}

/// Settings section of a shortcut row, so related keys are listed together.
pub(crate) fn action_group(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::Rate(_)
        | ShortcutAction::ToggleKeep
        | ShortcutAction::AutoAdvanceToggle => "Rating and Keep",
        ShortcutAction::Previous
        | ShortcutAction::Next
        | ShortcutAction::PreviousRow
        | ShortcutAction::NextRow
        | ShortcutAction::SkimFaster
        | ShortcutAction::SkimSlower => "Moving between photos",
        ShortcutAction::ZoomToggle
        | ShortcutAction::ZoomIn
        | ShortcutAction::ZoomOut
        | ShortcutAction::PanLeft
        | ShortcutAction::PanRight
        | ShortcutAction::PanUp
        | ShortcutAction::PanDown
        | ShortcutAction::RotateClockwise
        | ShortcutAction::PeakingHold
        | ShortcutAction::PeakingToggle
        | ShortcutAction::HistogramToggle => "Zoom, pan and focus aids",
        ShortcutAction::ToggleFullscreen
        | ShortcutAction::ToggleBrowser
        | ShortcutAction::TogglePreview
        | ShortcutAction::PreviewWider
        | ShortcutAction::PreviewNarrower
        | ShortcutAction::BrowserWider
        | ShortcutAction::BrowserNarrower
        | ShortcutAction::StackToggle
        | ShortcutAction::GroupSelected
        | ShortcutAction::UngroupSelected => "Window, panes and groups",
        ShortcutAction::RenameDialog
        | ShortcutAction::CopyDialog
        | ShortcutAction::MoveDialog
        | ShortcutAction::ConvertDialog
        | ShortcutAction::TimezoneDialog => "Tools",
        ShortcutAction::OpenFolder
        | ShortcutAction::ScanPhotos
        | ShortcutAction::SyncNow
        | ShortcutAction::OpenSettings
        | ShortcutAction::CloseFolder
        | ShortcutAction::Quit
        | ShortcutAction::ShortcutHelp => "Folder and application",
    }
}

pub(crate) fn settings_error_text(error: &SettingsError) -> String {
    match error {
        SettingsError::InvalidValue(name) => {
            format!(
                "{} has an invalid or out-of-range value.",
                field_label(name)
            )
        }
        SettingsError::MissingField(name) => format!("The file lacks the setting \"{name}\"."),
        SettingsError::MissingVersion => {
            "The file has no settings version. Nothing was imported.".into()
        }
        SettingsError::TooLarge => "The file is larger than any settings file (64 KiB).".into(),
        SettingsError::Json(error) => format!("The file is not valid settings JSON: {error}"),
        SettingsError::ShortcutConflict(first, second) => format!(
            "{} and {} use the same keys.",
            action_label(*first),
            action_label(*second)
        ),
        SettingsError::DuplicateShortcut(action) => {
            format!("{} has more than one shortcut.", action_label(*action))
        }
    }
}

pub(super) fn field_label(name: &str) -> String {
    let text = name.replace('_', " ");
    let mut characters = text.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

pub(super) fn store_error_text(error: SettingsStoreError, path: &Path) -> String {
    match error {
        SettingsStoreError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            format!("There is no file at {}.", path.display())
        }
        SettingsStoreError::Io(error) => format!("Cannot use {}: {error}", path.display()),
        SettingsStoreError::Settings(error) => settings_error_text(&error),
        SettingsStoreError::InvalidPath => format!("{} is not a usable file path.", path.display()),
    }
}

pub(crate) fn collision_default(action: CollisionAction) -> CollisionPolicy {
    match action {
        CollisionAction::Ask => CollisionPolicy::Ask,
        CollisionAction::Skip => CollisionPolicy::Skip,
        CollisionAction::Rename => CollisionPolicy::KeepBoth,
    }
}

pub(crate) fn conversion_edge(settings: &Settings) -> u32 {
    u32::from(settings.jpeg_max_edge).clamp(MIN_MAX_EDGE, MAX_MAX_EDGE)
}

pub(super) fn egui_key(key: Key) -> Option<egui::Key> {
    match key {
        Key::Character(character) => egui::Key::from_name(&character.to_string()),
        Key::Left => Some(egui::Key::ArrowLeft),
        Key::Right => Some(egui::Key::ArrowRight),
        Key::Up => Some(egui::Key::ArrowUp),
        Key::Down => Some(egui::Key::ArrowDown),
        named => egui::Key::from_name(&named.name()),
    }
}

/// The egui keys of a binding. `+` also answers to `=` (the unshifted plus key on many
/// layouts), as before zoom keys became configurable.
pub(super) fn egui_keys(key: Key) -> impl Iterator<Item = egui::Key> {
    let plus = key == Key::Character('+');
    egui_key(key)
        .into_iter()
        .chain(plus.then_some(egui::Key::Equals))
}

/// `+` usually needs Shift, so an unshifted `+` binding ignores Shift.
pub(super) fn chord_matches(mut modifiers: egui::Modifiers, binding: &ShortcutBinding) -> bool {
    if binding.key == Key::Character('+') && !binding.shift {
        modifiers.shift = false;
    }
    modifiers_match(modifiers, binding)
}

/// Modifiers must match exactly. `command` is Cmd on macOS; elsewhere Ctrl serves both.
pub(super) fn modifiers_match(modifiers: egui::Modifiers, binding: &ShortcutBinding) -> bool {
    modifiers.shift == binding.shift
        && modifiers.alt == binding.alt
        && if cfg!(target_os = "macos") {
            // egui-winit sets both `mac_cmd` and the logical `command` for Cmd; either one
            // means Cmd, as `egui::Modifiers::COMMAND` alone does.
            modifiers.ctrl == binding.control
                && (modifiers.mac_cmd || modifiers.command) == binding.command
        } else {
            // egui sets `command` together with Ctrl here; either one means Ctrl.
            (modifiers.ctrl || modifiers.command) == (binding.control || binding.command)
        }
}

/// Menu and tooltip text of the first press binding for `action`, such as `Shift+3`.
pub(crate) fn shortcut_text(
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> Option<String> {
    let binding = bindings
        .iter()
        .find(|binding| binding.action == action && binding.activation == Activation::Press)?;
    Some(binding_text(binding))
}

/// Help text of the first binding for `action`, with "hold" for a hold binding.
pub(crate) fn help_shortcut_text(
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> Option<String> {
    let binding = bindings.iter().find(|binding| binding.action == action)?;
    Some(match binding.activation {
        Activation::Press => binding_text(binding),
        Activation::Hold => format!("hold {}", binding_text(binding)),
    })
}

pub(super) fn binding_text(binding: &ShortcutBinding) -> String {
    let mac = cfg!(target_os = "macos");
    let mut parts = Vec::new();
    if binding.control || (!mac && binding.command) {
        parts.push(CONTROL_LABEL.to_owned());
    }
    if binding.alt {
        parts.push(ALT_LABEL.to_owned());
    }
    if binding.shift {
        parts.push(SHIFT_LABEL.to_owned());
    }
    if mac && binding.command {
        parts.push(COMMAND_LABEL.to_owned());
    }
    parts.push(binding.key.name());
    parts.join("+")
}

/// True when a press shortcut for `action` was pressed this frame.
pub(crate) fn shortcut_pressed(
    context: &egui::Context,
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> bool {
    bindings
        .iter()
        .filter(|binding| binding.action == action && binding.activation == Activation::Press)
        .any(|binding| {
            context.input(|input| {
                egui_keys(binding.key).any(|key| input.key_pressed(key))
                    && chord_matches(input.modifiers, binding)
            })
        })
}

/// True while a key bound to `action` is down with exactly its modifiers (press or hold).
pub(crate) fn shortcut_held(
    context: &egui::Context,
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> bool {
    bindings
        .iter()
        .filter(|binding| binding.action == action)
        .any(|binding| {
            context.input(|input| {
                egui_keys(binding.key).any(|key| input.key_down(key))
                    && chord_matches(input.modifiers, binding)
            })
        })
}

/// True when this frame has a new press (not an operating-system auto-repeat) of a key bound
/// to `action`; TurboCull paces held navigation keys itself (design Section 13.2).
pub(crate) fn shortcut_tapped(
    context: &egui::Context,
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> bool {
    tapped_with(context, bindings, action, false)
}

pub(crate) fn is_navigation_key(bindings: &[ShortcutBinding], key: egui::Key) -> bool {
    bindings.iter().any(|binding| {
        matches!(
            binding.action,
            ShortcutAction::Previous | ShortcutAction::Next
        ) && egui_keys(binding.key).any(|bound| bound == key)
    })
}

/// [`shortcut_tapped`] with Shift added to a binding without Shift: Shift+arrow extends the
/// selection (owner decision 2026-10-14 (c)). Auto-repeat counts, as in a file manager.
pub(crate) fn shortcut_tapped_shifted(
    context: &egui::Context,
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
) -> bool {
    tapped_with(context, bindings, action, true)
}

fn tapped_with(
    context: &egui::Context,
    bindings: &[ShortcutBinding],
    action: ShortcutAction,
    add_shift: bool,
) -> bool {
    context.input(|input| {
        input.events.iter().any(|event| match event {
            egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if !*repeat || add_shift => bindings
                .iter()
                .filter(|binding| {
                    binding.action == action
                        && binding.activation == Activation::Press
                        && !(add_shift && binding.shift)
                })
                .any(|binding| {
                    let mut modifiers = *modifiers;
                    if add_shift {
                        if !modifiers.shift {
                            return false;
                        }
                        modifiers.shift = false;
                    }
                    egui_keys(binding.key).any(|bound| bound == *key)
                        && chord_matches(modifiers, binding)
                }),
            _ => false,
        })
    })
}
