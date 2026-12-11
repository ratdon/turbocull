use std::ops::RangeInclusive;

use serde_json::{Map, Value, json};

pub mod appearance;
mod compatibility;
pub mod layout;
pub mod navigation;
pub mod peaking;
pub mod shortcuts;
pub mod sizing;
pub mod status_bar;
pub mod touch;
pub mod tuning;
pub mod viewer;

use appearance::AppearanceSettings;
use layout::LayoutSettings;
use navigation::NavigationSettings;
use peaking::PeakingStyle;
use shortcuts::{ShortcutBinding, validate_bindings};
use sizing::SizingPolicy;
use status_bar::StatusBarSettings;
use touch::TouchSettings;
use tuning::ProfiledSettings;
use viewer::ViewerSettings;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
/// The version written by this build. Compatible fields are loaded across versions.
pub const VERSION: u64 = 24;
pub const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollisionAction {
    Ask,
    Skip,
    Rename,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SqliteDurability {
    Full,
    Normal,
}

/// The graphics adapter asked for at the next start (design SET-53).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphicsAdapter {
    PowerSaving,
    HighPerformance,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub neighbor_previews: u16,
    pub thumbnail_width: u16,
    pub thumbnail_height: u16,
    pub thumbnail_limit: u32,
    pub thumbnail_memory_bytes: u64,
    pub overscan_rows: u8,
    pub inspection_dwell_ms: u32,
    pub auto_advance: bool,
    /// Folders open read-only: no database sync, move, rename or XMP in them.
    pub read_only_source: bool,
    /// Copy and move never write into target folders (every such job is refused).
    pub read_only_targets: bool,
    /// Direct mode shows the database status and **Database** menu too (design 13.1).
    pub show_database_actions: bool,
    pub copy_buffer_bytes: u64,
    pub collision_action: CollisionAction,
    pub idle_sync_secs: u32,
    pub unsynced_prompt_bytes: u64,
    pub jpeg_max_edge: u16,
    /// After a folder with RAW files opens, offer Convert Folder to JPEG (design 14.1 step 6).
    pub offer_conversion_on_open: bool,
    pub shortcuts: Vec<ShortcutBinding>,
    pub sqlite_durability: SqliteDurability,
    pub graphics_adapter: GraphicsAdapter,
    pub preview_sizing: SizingPolicy,
    pub inspection_sizing: SizingPolicy,
    pub peaking_style: Option<PeakingStyle>,
    pub profiled: ProfiledSettings,
    pub layout: LayoutSettings,
    pub navigation: NavigationSettings,
    pub viewer: ViewerSettings,
    /// Touchscreen mode (design 13.6).
    pub touch: TouchSettings,
    /// Status-bar elements and their order (owner decision 2026-10-26 (h)).
    pub status_bar: StatusBarSettings,
    /// Text and icon sizes (owner decision 2026-10-31 (c)); thumbnails have their own size.
    pub appearance: AppearanceSettings,
}

pub struct SettingsLoad {
    pub settings: Settings,
    pub shortcut_conflicts: shortcuts::ShortcutConflicts,
}

#[derive(Debug)]
pub enum SettingsError {
    InvalidValue(&'static str),
    MissingField(&'static str),
    /// The file is a JSON object without a usable `version` number.
    MissingVersion,
    TooLarge,
    Json(serde_json::Error),
    ShortcutConflict(shortcuts::ShortcutAction, shortcuts::ShortcutAction),
    DuplicateShortcut(shortcuts::ShortcutAction),
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            neighbor_previews: 10,
            // A fixed square tile: the image is fitted inside it and the rest is padding
            // (design Section 5.2, owner decision 2026-10-03). A settings file that already
            // stores a tile size keeps it; only the default changed.
            thumbnail_width: 120,
            thumbnail_height: 120,
            thumbnail_limit: 5_000,
            thumbnail_memory_bytes: GIB,
            overscan_rows: 3,
            inspection_dwell_ms: 1_000,
            auto_advance: false,
            read_only_source: false,
            read_only_targets: false,
            show_database_actions: false,
            copy_buffer_bytes: 64 * MIB,
            collision_action: CollisionAction::Ask,
            idle_sync_secs: 5 * 60,
            unsynced_prompt_bytes: 500 * MIB,
            jpeg_max_edge: 2048,
            offer_conversion_on_open: false,
            shortcuts: shortcuts::defaults(),
            sqlite_durability: SqliteDurability::Full,
            graphics_adapter: GraphicsAdapter::PowerSaving,
            preview_sizing: SizingPolicy::Adaptive,
            inspection_sizing: SizingPolicy::Adaptive,
            peaking_style: None,
            profiled: ProfiledSettings::default(),
            layout: LayoutSettings::default(),
            navigation: NavigationSettings::default(),
            viewer: ViewerSettings::default(),
            touch: TouchSettings::default(),
            status_bar: StatusBarSettings::default(),
            appearance: AppearanceSettings::default(),
        }
    }
}

impl Settings {
    pub fn from_json(input: &[u8]) -> Result<Self, SettingsError> {
        let loaded = Self::from_json_with_report(input)?;
        if let Some((missing, existing)) = loaded.shortcut_conflicts.first() {
            return Err(SettingsError::ShortcutConflict(*missing, *existing));
        }
        Ok(loaded.settings)
    }

    pub fn from_json_with_report(input: &[u8]) -> Result<SettingsLoad, SettingsError> {
        if input.len() > MAX_DOCUMENT_BYTES {
            return Err(SettingsError::TooLarge);
        }
        let value: Value = serde_json::from_slice(input).map_err(SettingsError::Json)?;
        let object = value
            .as_object()
            .ok_or(SettingsError::InvalidValue("root"))?;
        object
            .get("version")
            .and_then(Value::as_u64)
            .ok_or(SettingsError::MissingVersion)?;
        let normalized = compatibility::normalize(object)?;
        let object = &normalized;
        let (shortcuts, shortcut_conflicts) =
            shortcuts::compatible_value(field(object, "shortcuts")?)?;
        let collision_action = match field(object, "collision_action")?.as_str() {
            Some("ask") => CollisionAction::Ask,
            Some("skip") => CollisionAction::Skip,
            Some("rename") => CollisionAction::Rename,
            _ => return Err(SettingsError::InvalidValue("collision_action")),
        };
        let settings = Self {
            neighbor_previews: number(object, "neighbor_previews")?,
            thumbnail_width: number(object, "thumbnail_width")?,
            thumbnail_height: number(object, "thumbnail_height")?,
            thumbnail_limit: number(object, "thumbnail_limit")?,
            thumbnail_memory_bytes: number(object, "thumbnail_memory_bytes")?,
            overscan_rows: number(object, "overscan_rows")?,
            inspection_dwell_ms: number(object, "inspection_dwell_ms")?,
            auto_advance: boolean(object, "auto_advance")?,
            read_only_source: boolean(object, "read_only_source")?,
            read_only_targets: boolean(object, "read_only_targets")?,
            show_database_actions: boolean(object, "show_database_actions")?,
            copy_buffer_bytes: number(object, "copy_buffer_bytes")?,
            collision_action,
            idle_sync_secs: number(object, "idle_sync_secs")?,
            unsynced_prompt_bytes: number(object, "unsynced_prompt_bytes")?,
            jpeg_max_edge: number(object, "jpeg_max_edge")?,
            offer_conversion_on_open: boolean(object, "offer_conversion_on_open")?,
            shortcuts,
            sqlite_durability: match field(object, "sqlite_durability")?.as_str() {
                Some("full") => SqliteDurability::Full,
                Some("normal") => SqliteDurability::Normal,
                _ => return Err(SettingsError::InvalidValue("sqlite_durability")),
            },
            graphics_adapter: match field(object, "graphics_adapter")?.as_str() {
                Some("power_saving") => GraphicsAdapter::PowerSaving,
                Some("high_performance") => GraphicsAdapter::HighPerformance,
                _ => return Err(SettingsError::InvalidValue("graphics_adapter")),
            },
            preview_sizing: SizingPolicy::from_value(
                field(object, "preview_sizing")?,
                "preview_sizing",
            )?,
            inspection_sizing: SizingPolicy::from_value(
                field(object, "inspection_sizing")?,
                "inspection_sizing",
            )?,
            peaking_style: PeakingStyle::from_value(field(object, "peaking_style")?)?,
            profiled: ProfiledSettings::from_value(field(object, "profiled")?)?,
            layout: LayoutSettings::from_value(field(object, "layout")?)?,
            navigation: NavigationSettings::from_value(field(object, "navigation")?)?,
            viewer: ViewerSettings::from_value(field(object, "viewer")?)?,
            touch: TouchSettings::from_value(field(object, "touch")?)?,
            status_bar: StatusBarSettings::from_value(field(object, "status_bar")?)?,
            appearance: AppearanceSettings::from_value(field(object, "appearance")?)?,
        };
        settings.validate()?;
        Ok(SettingsLoad {
            settings,
            shortcut_conflicts,
        })
    }

    pub fn to_json(&self) -> Result<Vec<u8>, SettingsError> {
        self.validate()?;
        let collision_action = match self.collision_action {
            CollisionAction::Ask => "ask",
            CollisionAction::Skip => "skip",
            CollisionAction::Rename => "rename",
        };
        let sqlite_durability = match self.sqlite_durability {
            SqliteDurability::Full => "full",
            SqliteDurability::Normal => "normal",
        };
        let graphics_adapter = match self.graphics_adapter {
            GraphicsAdapter::PowerSaving => "power_saving",
            GraphicsAdapter::HighPerformance => "high_performance",
        };
        let value = json!({
            "version": VERSION,
            "neighbor_previews": self.neighbor_previews,
            "thumbnail_width": self.thumbnail_width,
            "thumbnail_height": self.thumbnail_height,
            "thumbnail_limit": self.thumbnail_limit,
            "thumbnail_memory_bytes": self.thumbnail_memory_bytes,
            "overscan_rows": self.overscan_rows,
            "inspection_dwell_ms": self.inspection_dwell_ms,
            "auto_advance": self.auto_advance,
            "read_only_source": self.read_only_source,
            "read_only_targets": self.read_only_targets,
            "show_database_actions": self.show_database_actions,
            "copy_buffer_bytes": self.copy_buffer_bytes,
            "collision_action": collision_action,
            "idle_sync_secs": self.idle_sync_secs,
            "unsynced_prompt_bytes": self.unsynced_prompt_bytes,
            "jpeg_max_edge": self.jpeg_max_edge,
            "offer_conversion_on_open": self.offer_conversion_on_open,
            "shortcuts": shortcuts::compatible_values(&self.shortcuts),
            "sqlite_durability": sqlite_durability,
            "graphics_adapter": graphics_adapter,
            "preview_sizing": self.preview_sizing.as_value(),
            "inspection_sizing": self.inspection_sizing.as_value(),
            "peaking_style": self.peaking_style.map(PeakingStyle::as_value),
            "profiled": self.profiled.as_value(),
            "layout": self.layout.as_value(),
            "navigation": self.navigation.as_value(),
            "viewer": self.viewer.as_value(),
            "touch": self.touch.as_value(),
            "status_bar": self.status_bar.as_value(),
            "appearance": self.appearance.as_value(),
        });
        serde_json::to_vec_pretty(&value).map_err(SettingsError::Json)
    }

    pub fn validate(&self) -> Result<(), SettingsError> {
        check(self.neighbor_previews.into(), 0..=100, "neighbor_previews")?;
        check(self.thumbnail_width.into(), 1..=4096, "thumbnail_width")?;
        check(self.thumbnail_height.into(), 1..=4096, "thumbnail_height")?;
        check(self.thumbnail_limit.into(), 1..=5_000, "thumbnail_limit")?;
        check(
            self.thumbnail_memory_bytes,
            1..=GIB,
            "thumbnail_memory_bytes",
        )?;
        check(self.overscan_rows.into(), 0..=64, "overscan_rows")?;
        check(self.copy_buffer_bytes, 1..=64 * MIB, "copy_buffer_bytes")?;
        check(self.idle_sync_secs.into(), 1..=86_400, "idle_sync_secs")?;
        check(
            self.unsynced_prompt_bytes,
            1..=u64::MAX,
            "unsynced_prompt_bytes",
        )?;
        check(self.jpeg_max_edge.into(), 1..=16_384, "jpeg_max_edge")?;
        self.preview_sizing.validate(false, "preview_sizing")?;
        self.inspection_sizing.validate(true, "inspection_sizing")?;
        if let Some(style) = self.peaking_style {
            style.validate()?;
        }
        self.profiled.validate()?;
        self.layout.validate()?;
        self.navigation.validate()?;
        self.viewer.validate()?;
        self.touch.validate()?;
        self.status_bar.validate()?;
        self.appearance.validate()?;
        validate_bindings(&self.shortcuts)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn check(value: u64, range: RangeInclusive<u64>, name: &'static str) -> Result<(), SettingsError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(SettingsError::InvalidValue(name))
    }
}

fn field<'a>(
    object: &'a Map<String, Value>,
    name: &'static str,
) -> Result<&'a Value, SettingsError> {
    object.get(name).ok_or(SettingsError::MissingField(name))
}

fn number<T: TryFrom<u64>>(
    object: &Map<String, Value>,
    name: &'static str,
) -> Result<T, SettingsError> {
    field(object, name)?
        .as_u64()
        .and_then(|value| T::try_from(value).ok())
        .ok_or(SettingsError::InvalidValue(name))
}

fn boolean(object: &Map<String, Value>, name: &'static str) -> Result<bool, SettingsError> {
    field(object, name)?
        .as_bool()
        .ok_or(SettingsError::InvalidValue(name))
}

#[cfg(test)]
mod tests;
