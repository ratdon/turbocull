use serde_json::{Value, json};

use super::SettingsError;

const MAX_BINDINGS: usize = 64;
pub type ShortcutConflicts = Vec<(ShortcutAction, ShortcutAction)>;
const FIELDS: [&str; 7] = [
    "action",
    "key",
    "shift",
    "control",
    "alt",
    "command",
    "activation",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutAction {
    Rate(u8),
    ToggleKeep,
    ToggleFullscreen,
    Previous,
    Next,
    /// Moves the displayed photo one grid row up or down (settings version 16, owner
    /// decision 2026-10-26); the first or last row goes to the first or last photo.
    PreviousRow,
    NextRow,
    PeakingHold,
    PeakingToggle,
    HistogramToggle,
    StackToggle,
    /// Toggles the initial view and 100 % (design Section 5.3 item 5).
    ZoomToggle,
    /// Half a zoom step around the pointer.
    ZoomIn,
    ZoomOut,
    /// Pans a zoomed photo by the pan step; nothing at fit, never navigates.
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
    /// Turns the displayed photo a quarter clockwise; saved only for an untagged plain JPEG
    /// (settings version 11, owner decision 2026-10-22).
    RotateClockwise,
    /// Opens a Tools dialog for the selection (owner decision 2026-10-14).
    RenameDialog,
    CopyDialog,
    MoveDialog,
    ConvertDialog,
    /// The Rename dialog with timezone conversion on.
    TimezoneDialog,
    AutoAdvanceToggle,
    /// Shortens the skim interval for this session (design Section 13.2); unbound by default.
    SkimFaster,
    SkimSlower,
    /// Menu commands and pane sizes (settings version 9). Esc and Cmd/Ctrl+A stay fixed.
    OpenFolder,
    ScanPhotos,
    SyncNow,
    OpenSettings,
    CloseFolder,
    Quit,
    ToggleBrowser,
    TogglePreview,
    PreviewWider,
    PreviewNarrower,
    BrowserWider,
    BrowserNarrower,
    GroupSelected,
    UngroupSelected,
    ShortcutHelp,
}

impl ShortcutAction {
    /// Every configurable action, in the order of [`defaults`] (unbound ones last).
    pub const ALL: [Self; 47] = [
        Self::Rate(0),
        Self::Rate(1),
        Self::Rate(2),
        Self::Rate(3),
        Self::Rate(4),
        Self::Rate(5),
        Self::ToggleKeep,
        Self::ToggleFullscreen,
        Self::Previous,
        Self::Next,
        Self::PreviousRow,
        Self::NextRow,
        Self::PeakingHold,
        Self::PeakingToggle,
        Self::HistogramToggle,
        Self::StackToggle,
        Self::ZoomToggle,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::PanLeft,
        Self::PanRight,
        Self::PanUp,
        Self::PanDown,
        Self::RotateClockwise,
        Self::RenameDialog,
        Self::CopyDialog,
        Self::MoveDialog,
        Self::ConvertDialog,
        Self::TimezoneDialog,
        Self::OpenFolder,
        Self::ScanPhotos,
        Self::SyncNow,
        Self::OpenSettings,
        Self::CloseFolder,
        Self::Quit,
        Self::ToggleBrowser,
        Self::TogglePreview,
        Self::PreviewWider,
        Self::PreviewNarrower,
        Self::BrowserWider,
        Self::BrowserNarrower,
        Self::GroupSelected,
        Self::UngroupSelected,
        Self::ShortcutHelp,
        Self::AutoAdvanceToggle,
        Self::SkimFaster,
        Self::SkimSlower,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Rate(0) => "rate_0",
            Self::Rate(1) => "rate_1",
            Self::Rate(2) => "rate_2",
            Self::Rate(3) => "rate_3",
            Self::Rate(4) => "rate_4",
            Self::Rate(5) => "rate_5",
            Self::Rate(_) => "invalid",
            Self::ToggleKeep => "toggle_keep",
            Self::ToggleFullscreen => "toggle_fullscreen",
            Self::Previous => "previous",
            Self::Next => "next",
            Self::PreviousRow => "previous_row",
            Self::NextRow => "next_row",
            Self::PeakingHold => "peaking_hold",
            Self::PeakingToggle => "peaking_toggle",
            Self::HistogramToggle => "histogram_toggle",
            Self::StackToggle => "stack_toggle",
            Self::ZoomToggle => "zoom_toggle",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::PanLeft => "pan_left",
            Self::PanRight => "pan_right",
            Self::PanUp => "pan_up",
            Self::PanDown => "pan_down",
            Self::RotateClockwise => "rotate_clockwise",
            Self::RenameDialog => "rename_dialog",
            Self::CopyDialog => "copy_dialog",
            Self::MoveDialog => "move_dialog",
            Self::ConvertDialog => "convert_dialog",
            Self::TimezoneDialog => "timezone_dialog",
            Self::AutoAdvanceToggle => "auto_advance_toggle",
            Self::SkimFaster => "skim_faster",
            Self::SkimSlower => "skim_slower",
            Self::OpenFolder => "open_folder",
            Self::ScanPhotos => "scan_photos",
            Self::SyncNow => "sync_now",
            Self::OpenSettings => "open_settings",
            Self::CloseFolder => "close_folder",
            Self::Quit => "quit",
            Self::ToggleBrowser => "toggle_browser",
            Self::TogglePreview => "toggle_preview",
            Self::PreviewWider => "preview_wider",
            Self::PreviewNarrower => "preview_narrower",
            Self::BrowserWider => "browser_wider",
            Self::BrowserNarrower => "browser_narrower",
            Self::GroupSelected => "group_selected",
            Self::UngroupSelected => "ungroup_selected",
            Self::ShortcutHelp => "shortcut_help",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "rate_0" => Self::Rate(0),
            "rate_1" => Self::Rate(1),
            "rate_2" => Self::Rate(2),
            "rate_3" => Self::Rate(3),
            "rate_4" => Self::Rate(4),
            "rate_5" => Self::Rate(5),
            "toggle_keep" => Self::ToggleKeep,
            "toggle_fullscreen" => Self::ToggleFullscreen,
            "previous" => Self::Previous,
            "next" => Self::Next,
            "previous_row" => Self::PreviousRow,
            "next_row" => Self::NextRow,
            "peaking_hold" => Self::PeakingHold,
            "peaking_toggle" => Self::PeakingToggle,
            "histogram_toggle" => Self::HistogramToggle,
            "stack_toggle" => Self::StackToggle,
            "zoom_toggle" => Self::ZoomToggle,
            "zoom_in" => Self::ZoomIn,
            "zoom_out" => Self::ZoomOut,
            "pan_left" => Self::PanLeft,
            "pan_right" => Self::PanRight,
            "pan_up" => Self::PanUp,
            "pan_down" => Self::PanDown,
            "rotate_clockwise" => Self::RotateClockwise,
            "rename_dialog" => Self::RenameDialog,
            "copy_dialog" => Self::CopyDialog,
            "move_dialog" => Self::MoveDialog,
            "convert_dialog" => Self::ConvertDialog,
            "timezone_dialog" => Self::TimezoneDialog,
            "auto_advance_toggle" => Self::AutoAdvanceToggle,
            "skim_faster" => Self::SkimFaster,
            "skim_slower" => Self::SkimSlower,
            "open_folder" => Self::OpenFolder,
            "scan_photos" => Self::ScanPhotos,
            "sync_now" => Self::SyncNow,
            "open_settings" => Self::OpenSettings,
            "close_folder" => Self::CloseFolder,
            "quit" => Self::Quit,
            "toggle_browser" => Self::ToggleBrowser,
            "toggle_preview" => Self::TogglePreview,
            "preview_wider" => Self::PreviewWider,
            "preview_narrower" => Self::PreviewNarrower,
            "browser_wider" => Self::BrowserWider,
            "browser_narrower" => Self::BrowserNarrower,
            "group_selected" => Self::GroupSelected,
            "ungroup_selected" => Self::UngroupSelected,
            "shortcut_help" => Self::ShortcutHelp,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Character(char),
    Left,
    Right,
    Up,
    Down,
    Space,
    Enter,
    Escape,
    Tab,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Backspace,
    /// F1 to F24.
    Function(u8),
}

/// The named keys, as stored and as typed (any letter case).
const NAMED_KEYS: [(&str, Key); 15] = [
    ("Left", Key::Left),
    ("Right", Key::Right),
    ("Up", Key::Up),
    ("Down", Key::Down),
    ("Space", Key::Space),
    ("Enter", Key::Enter),
    ("Escape", Key::Escape),
    ("Tab", Key::Tab),
    ("Home", Key::Home),
    ("End", Key::End),
    ("PageUp", Key::PageUp),
    ("PageDown", Key::PageDown),
    ("Insert", Key::Insert),
    ("Delete", Key::Delete),
    ("Backspace", Key::Backspace),
];

/// Highest function key a binding may use.
pub const MAX_FUNCTION_KEY: u8 = 24;

impl Key {
    /// Stored name: an uppercase letter or other printable ASCII character, `F1`-`F24`, or a
    /// named key such as `PageUp`.
    pub fn name(self) -> String {
        match self {
            Self::Character(character) => character.to_string(),
            Self::Function(number) => format!("F{number}"),
            named => NAMED_KEYS
                .iter()
                .find(|(_, key)| *key == named)
                .map_or_else(String::new, |(name, _)| (*name).to_owned()),
        }
    }

    /// A stored or typed name; named and function keys match in any letter case, so `f5`,
    /// `pageup` and `Esc`-style spellings of the listed names are accepted.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        if let Some((_, key)) = NAMED_KEYS
            .iter()
            .find(|(named, _)| named.eq_ignore_ascii_case(name))
        {
            return Some(*key);
        }
        if name.len() > 1
            && let Some(number) = name
                .strip_prefix(['F', 'f'])
                .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u8>().ok())
        {
            return (1..=MAX_FUNCTION_KEY)
                .contains(&number)
                .then_some(Self::Function(number));
        }
        let mut characters = name.chars();
        let character = characters.next()?;
        if characters.next().is_some() || !character.is_ascii_graphic() {
            return None;
        }
        Some(Self::Character(character.to_ascii_uppercase()))
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Activation {
    Press,
    Hold,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShortcutBinding {
    pub action: ShortcutAction,
    pub key: Key,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub command: bool,
    pub activation: Activation,
}

impl ShortcutBinding {
    pub fn new(action: ShortcutAction, key: Key) -> Self {
        Self {
            action,
            key,
            shift: false,
            control: false,
            alt: false,
            command: false,
            activation: if action == ShortcutAction::PeakingHold {
                Activation::Hold
            } else {
                Activation::Press
            },
        }
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "action": self.action.name(),
            "key": self.key.name(),
            "shift": self.shift,
            "control": self.control,
            "alt": self.alt,
            "command": self.command,
            "activation": match self.activation { Activation::Press => "press", Activation::Hold => "hold" },
        })
    }
}

pub fn defaults() -> Vec<ShortcutBinding> {
    let mut bindings: Vec<_> = (0..=5)
        .map(|rating| {
            ShortcutBinding::new(
                ShortcutAction::Rate(rating),
                Key::Character(char::from(b'0' + rating)),
            )
        })
        .collect();
    bindings.extend([
        ShortcutBinding::new(ShortcutAction::ToggleKeep, Key::Character('.')),
        ShortcutBinding::new(
            ShortcutAction::ToggleFullscreen,
            if cfg!(target_os = "macos") {
                Key::Character('F')
            } else {
                Key::Function(11)
            },
        ),
        ShortcutBinding::new(ShortcutAction::Previous, Key::Left),
        ShortcutBinding::new(ShortcutAction::Next, Key::Right),
        ShortcutBinding::new(ShortcutAction::PreviousRow, Key::Up),
        ShortcutBinding::new(ShortcutAction::NextRow, Key::Down),
        ShortcutBinding::new(ShortcutAction::PeakingHold, Key::Space),
        ShortcutBinding {
            shift: true,
            ..ShortcutBinding::new(ShortcutAction::PeakingToggle, Key::Space)
        },
        ShortcutBinding::new(ShortcutAction::HistogramToggle, Key::Character('H')),
        ShortcutBinding::new(ShortcutAction::StackToggle, Key::Character('S')),
    ]);
    bindings.extend(view_defaults());
    bindings.push(rotate_default());
    bindings.extend(tool_defaults());
    bindings.extend(window_defaults());
    bindings
}

/// File, window, pane and group keys (owner decision 2026-10-19 (c)): Ctrl+O open, F5 scan,
/// Ctrl+S sync, Ctrl+, settings, Ctrl+W close folder, Ctrl+Q quit, B and P toggle the panes,
/// Ctrl+] / Ctrl+[ resize the preview pane and with Shift the folder browser, Ctrl+G group,
/// Ctrl+Shift+G ungroup, F1 shortcut help. Ctrl is Cmd on macOS, where Cmd+R scans.
fn window_defaults() -> [ShortcutBinding; 15] {
    let command = |action, key| ShortcutBinding {
        command: true,
        ..ShortcutBinding::new(action, key)
    };
    let command_shift = |action, key| ShortcutBinding {
        shift: true,
        ..command(action, key)
    };
    [
        command(ShortcutAction::OpenFolder, Key::Character('O')),
        if cfg!(target_os = "macos") {
            command(ShortcutAction::ScanPhotos, Key::Character('R'))
        } else {
            ShortcutBinding::new(ShortcutAction::ScanPhotos, Key::Function(5))
        },
        command(ShortcutAction::SyncNow, Key::Character('S')),
        command(ShortcutAction::OpenSettings, Key::Character(',')),
        command(ShortcutAction::CloseFolder, Key::Character('W')),
        command(ShortcutAction::Quit, Key::Character('Q')),
        ShortcutBinding::new(ShortcutAction::ToggleBrowser, Key::Character('B')),
        ShortcutBinding::new(ShortcutAction::TogglePreview, Key::Character('P')),
        command(ShortcutAction::PreviewWider, Key::Character(']')),
        command(ShortcutAction::PreviewNarrower, Key::Character('[')),
        command_shift(ShortcutAction::BrowserWider, Key::Character(']')),
        command_shift(ShortcutAction::BrowserNarrower, Key::Character('[')),
        command(ShortcutAction::GroupSelected, Key::Character('G')),
        command_shift(ShortcutAction::UngroupSelected, Key::Character('G')),
        ShortcutBinding::new(ShortcutAction::ShortcutHelp, Key::Function(1)),
    ]
}

/// Tools dialog keys (owner decision 2026-10-14): R rename, C copy, M move, J convert to
/// JPEG, T convert timezone.
fn tool_defaults() -> [ShortcutBinding; 5] {
    [
        ShortcutBinding::new(ShortcutAction::RenameDialog, Key::Character('R')),
        ShortcutBinding::new(ShortcutAction::CopyDialog, Key::Character('C')),
        ShortcutBinding::new(ShortcutAction::MoveDialog, Key::Character('M')),
        ShortcutBinding::new(ShortcutAction::ConvertDialog, Key::Character('J')),
        ShortcutBinding::new(ShortcutAction::TimezoneDialog, Key::Character('T')),
    ]
}

/// `]` turns the displayed photo a quarter clockwise (owner decision 2026-10-22).
fn rotate_default() -> ShortcutBinding {
    ShortcutBinding::new(ShortcutAction::RotateClockwise, Key::Character(']'))
}

/// Zoom and pan defaults (design Section 13.3): `Z`, `+`, `-` and `Shift` + arrows.
fn view_defaults() -> [ShortcutBinding; 7] {
    let shifted = |action, key| ShortcutBinding {
        shift: true,
        ..ShortcutBinding::new(action, key)
    };
    [
        ShortcutBinding::new(ShortcutAction::ZoomToggle, Key::Character('Z')),
        ShortcutBinding::new(ShortcutAction::ZoomIn, Key::Character('+')),
        ShortcutBinding::new(ShortcutAction::ZoomOut, Key::Character('-')),
        shifted(ShortcutAction::PanLeft, Key::Left),
        shifted(ShortcutAction::PanRight, Key::Right),
        shifted(ShortcutAction::PanUp, Key::Up),
        shifted(ShortcutAction::PanDown, Key::Down),
    ]
}

/// `+` and `=` share one key on common layouts, so they count as the same key.
fn same_key(left: Key, right: Key) -> bool {
    let plus = |key| matches!(key, Key::Character('+' | '='));
    left == right || (plus(left) && plus(right))
}

fn same_chord(left: &ShortcutBinding, right: &ShortcutBinding) -> bool {
    same_key(left.key, right.key)
        && left.shift == right.shift
        && left.control == right.control
        && left.alt == right.alt
        && left.command == right.command
}

pub fn validate_bindings(bindings: &[ShortcutBinding]) -> Result<(), SettingsError> {
    if bindings.len() > MAX_BINDINGS {
        return Err(SettingsError::InvalidValue("shortcuts"));
    }
    for (index, current) in bindings.iter().enumerate() {
        if current.action.name() == "invalid"
            || matches!(current.key, Key::Character(character) if !character.is_ascii_graphic() || (character.is_ascii_alphabetic() && !character.is_ascii_uppercase()))
            || matches!(current.key, Key::Function(number) if !(1..=MAX_FUNCTION_KEY).contains(&number))
            || (current.action == ShortcutAction::PeakingHold)
                != (current.activation == Activation::Hold)
        {
            return Err(SettingsError::InvalidValue("shortcuts"));
        }
        for earlier in &bindings[..index] {
            if earlier.action == current.action {
                return Err(SettingsError::DuplicateShortcut(current.action));
            }
            if same_chord(earlier, current) {
                return Err(SettingsError::ShortcutConflict(
                    earlier.action,
                    current.action,
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn from_value(value: &Value) -> Result<Vec<ShortcutBinding>, SettingsError> {
    let values = value
        .as_array()
        .filter(|values| values.len() <= MAX_BINDINGS)
        .ok_or(SettingsError::InvalidValue("shortcuts"))?;
    let mut bindings = Vec::with_capacity(values.len());
    for value in values {
        let object = value
            .as_object()
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        if object.keys().any(|key| !FIELDS.contains(&key.as_str())) {
            return Err(SettingsError::InvalidValue("shortcuts"));
        }
        let text = |name| object.get(name).and_then(Value::as_str);
        let boolean = |name| object.get(name).and_then(Value::as_bool);
        let action = text("action")
            .and_then(ShortcutAction::parse)
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        let key = text("key")
            .and_then(Key::parse)
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        let activation = match text("activation") {
            Some("press") => Activation::Press,
            Some("hold") => Activation::Hold,
            _ => return Err(SettingsError::InvalidValue("shortcuts")),
        };
        bindings.push(ShortcutBinding {
            action,
            key,
            shift: boolean("shift").ok_or(SettingsError::InvalidValue("shortcuts"))?,
            control: boolean("control").ok_or(SettingsError::InvalidValue("shortcuts"))?,
            alt: boolean("alt").ok_or(SettingsError::InvalidValue("shortcuts"))?,
            command: boolean("command").ok_or(SettingsError::InvalidValue("shortcuts"))?,
            activation,
        });
    }
    validate_bindings(&bindings)?;
    Ok(bindings)
}

pub(super) fn compatible_value(
    value: &Value,
) -> Result<(Vec<ShortcutBinding>, ShortcutConflicts), SettingsError> {
    let values = value
        .as_array()
        .ok_or(SettingsError::InvalidValue("shortcuts"))?;
    let defaults = defaults();
    let mut seen = Vec::new();
    let mut specified = Vec::new();
    let mut bound = Vec::new();
    for value in values {
        let object = value
            .as_object()
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        let name = object
            .get("action")
            .and_then(Value::as_str)
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        let Some(action) = ShortcutAction::parse(name) else {
            continue;
        };
        if seen.contains(&action) {
            return Err(SettingsError::DuplicateShortcut(action));
        }
        seen.push(action);
        let Some(key) = object.get("key") else {
            continue;
        };
        specified.push(action);
        if key.is_null() {
            continue;
        }
        let default = defaults
            .iter()
            .find(|binding| binding.action == action)
            .cloned()
            .unwrap_or_else(|| ShortcutBinding::new(action, Key::Character('A')));
        let mut normalized = default.as_value();
        let normalized_object = normalized
            .as_object_mut()
            .ok_or(SettingsError::InvalidValue("shortcuts"))?;
        for field in FIELDS {
            if let Some(value) = object.get(field) {
                normalized_object.insert(field.into(), value.clone());
            }
        }
        bound.push(normalized);
    }
    let mut bindings = from_value(&Value::Array(bound))?;
    let mut conflicts = Vec::new();
    for default in defaults {
        if specified.contains(&default.action) {
            continue;
        }
        if let Some(existing) = bindings
            .iter()
            .find(|binding| same_chord(binding, &default))
        {
            conflicts.push((default.action, existing.action));
        } else {
            bindings.push(default);
        }
    }
    Ok((bindings, conflicts))
}

pub(super) fn compatible_values(bindings: &[ShortcutBinding]) -> Vec<Value> {
    let mut values: Vec<_> = bindings.iter().map(ShortcutBinding::as_value).collect();
    values.extend(
        ShortcutAction::ALL
            .into_iter()
            .filter(|action| !bindings.iter().any(|binding| binding.action == *action))
            .map(|action| json!({ "action": action.name(), "key": null })),
    );
    values
}

#[cfg(test)]
mod tests;
