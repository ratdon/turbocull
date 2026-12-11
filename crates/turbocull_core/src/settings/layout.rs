use serde_json::{Map, Value, json};

use super::SettingsError;

const FIELDS: [&str; 10] = [
    "folder_browser",
    "preview_pane",
    "filmstrip",
    "exif_pane",
    "status_strip",
    "hide_delay_ms",
    "info_bar",
    "opacity",
    "info_fields",
    "info_rows",
];
const OPACITY_FIELDS: [&str; 4] = ["filmstrip", "exif_pane", "status_strip", "info_bar"];
pub const MAX_HIDE_DELAY_MS: u32 = 60_000;
pub const MAX_OPACITY_PERCENT: u8 = 100;
pub const DEFAULT_OPACITY_PERCENT: u8 = 85;
pub const MAX_INFO_ROWS: u8 = 4;

/// How a fullscreen panel appears (design Section 13.1): never, when the pointer reaches its
/// edge, or always. Only the rating and Keep indicator is always shown unless the user pins
/// a panel (owner decisions 2026-10-01).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelMode {
    Hidden,
    AutoHide,
    Pinned,
}

impl PanelMode {
    pub const ALL: [Self; 3] = [Self::Hidden, Self::AutoHide, Self::Pinned];

    fn name(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::AutoHide => "auto_hide",
            Self::Pinned => "pinned",
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        let value = value.as_str()?;
        Self::ALL.into_iter().find(|mode| mode.name() == value)
    }
}

/// One value the fullscreen info bar can show, in display order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InfoField {
    FileName,
    OriginalName,
    CaptureTime,
    Camera,
    Iso,
    Shutter,
    Aperture,
    FocalLength,
}

impl InfoField {
    pub const ALL: [Self; 8] = [
        Self::FileName,
        Self::OriginalName,
        Self::CaptureTime,
        Self::Camera,
        Self::Iso,
        Self::Shutter,
        Self::Aperture,
        Self::FocalLength,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FileName => "File name",
            Self::OriginalName => "Original file name",
            Self::CaptureTime => "Capture date and time",
            Self::Camera => "Camera",
            Self::Iso => "ISO",
            Self::Shutter => "Shutter",
            Self::Aperture => "Aperture",
            Self::FocalLength => "Focal length",
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::FileName => "file_name",
            Self::OriginalName => "original_name",
            Self::CaptureTime => "capture_time",
            Self::Camera => "camera",
            Self::Iso => "iso",
            Self::Shutter => "shutter",
            Self::Aperture => "aperture",
            Self::FocalLength => "focal_length",
        }
    }

    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

/// The chosen info-bar fields; always shown in `InfoField::ALL` order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InfoFields(u16);

impl InfoFields {
    pub fn contains(self, field: InfoField) -> bool {
        self.0 & field.bit() != 0
    }

    pub fn set(&mut self, field: InfoField, on: bool) {
        if on {
            self.0 |= field.bit();
        } else {
            self.0 &= !field.bit();
        }
    }

    pub fn iter(self) -> impl Iterator<Item = InfoField> {
        InfoField::ALL
            .into_iter()
            .filter(move |field| self.contains(*field))
    }
}

impl Default for InfoFields {
    fn default() -> Self {
        let mut fields = Self(0);
        for field in [
            InfoField::OriginalName,
            InfoField::CaptureTime,
            InfoField::Iso,
            InfoField::Shutter,
            InfoField::Aperture,
            InfoField::FocalLength,
        ] {
            fields.set(field, true);
        }
        fields
    }
}

/// Background opacity of each fullscreen panel, in percent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PanelOpacity {
    pub filmstrip: u8,
    pub exif_pane: u8,
    pub status_strip: u8,
    pub info_bar: u8,
}

impl Default for PanelOpacity {
    fn default() -> Self {
        Self {
            filmstrip: DEFAULT_OPACITY_PERCENT,
            exif_pane: DEFAULT_OPACITY_PERCENT,
            status_strip: DEFAULT_OPACITY_PERCENT,
            info_bar: DEFAULT_OPACITY_PERCENT,
        }
    }
}

impl PanelOpacity {
    fn values(self) -> [u8; 4] {
        [
            self.filmstrip,
            self.exif_pane,
            self.status_strip,
            self.info_bar,
        ]
    }
}

/// Pane and fullscreen panel defaults; the window can change them for the session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutSettings {
    pub folder_browser: bool,
    pub preview_pane: bool,
    pub filmstrip: PanelMode,
    pub exif_pane: PanelMode,
    pub status_strip: PanelMode,
    pub info_bar: PanelMode,
    /// How long an auto-hiding panel stays after the pointer leaves it.
    pub hide_delay_ms: u32,
    pub opacity: PanelOpacity,
    pub info_fields: InfoFields,
    /// The chosen fields are split over this many rows (1 = one row).
    pub info_rows: u8,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            folder_browser: true,
            preview_pane: true,
            filmstrip: PanelMode::AutoHide,
            exif_pane: PanelMode::AutoHide,
            status_strip: PanelMode::AutoHide,
            info_bar: PanelMode::AutoHide,
            hide_delay_ms: 1_500,
            opacity: PanelOpacity::default(),
            info_fields: InfoFields::default(),
            info_rows: 1,
        }
    }
}

impl LayoutSettings {
    /// Touchscreen mode (owner decision 2026-10-23 (b)): a pointer that follows a finger
    /// would reveal panels on every tap near an edge, so auto-hiding panels become hidden.
    /// Pinned and hidden panels keep the user's choice.
    pub fn hide_auto_hiding_panels(&mut self) {
        for mode in [
            &mut self.filmstrip,
            &mut self.exif_pane,
            &mut self.status_strip,
            &mut self.info_bar,
        ] {
            if *mode == PanelMode::AutoHide {
                *mode = PanelMode::Hidden;
            }
        }
    }

    pub fn validate(&self) -> Result<(), SettingsError> {
        let opacity_ok = self
            .opacity
            .values()
            .iter()
            .all(|value| *value <= MAX_OPACITY_PERCENT);
        if self.hide_delay_ms <= MAX_HIDE_DELAY_MS
            && opacity_ok
            && (1..=MAX_INFO_ROWS).contains(&self.info_rows)
        {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("layout"))
        }
    }

    pub(super) fn as_value(&self) -> Value {
        let opacity: Map<String, Value> = OPACITY_FIELDS
            .iter()
            .zip(self.opacity.values())
            .map(|(name, value)| ((*name).to_owned(), json!(value)))
            .collect();
        let fields: Vec<&str> = self.info_fields.iter().map(InfoField::name).collect();
        json!({
            "folder_browser": self.folder_browser,
            "preview_pane": self.preview_pane,
            "filmstrip": self.filmstrip.name(),
            "exif_pane": self.exif_pane.name(),
            "status_strip": self.status_strip.name(),
            "info_bar": self.info_bar.name(),
            "hide_delay_ms": self.hide_delay_ms,
            "opacity": opacity,
            "info_fields": fields,
            "info_rows": self.info_rows,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let invalid = || SettingsError::InvalidValue("layout");
        let object = value
            .as_object()
            .filter(|object| object.len() == FIELDS.len())
            .ok_or_else(invalid)?;
        if object.keys().any(|key| !FIELDS.contains(&key.as_str())) {
            return Err(invalid());
        }
        let flag = |name| get(object, name)?.as_bool().ok_or_else(invalid);
        let mode = |name| PanelMode::parse(get(object, name)?).ok_or_else(invalid);
        let small = |value: &Value| {
            value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let mut settings = Self {
            folder_browser: flag("folder_browser")?,
            preview_pane: flag("preview_pane")?,
            filmstrip: mode("filmstrip")?,
            exif_pane: mode("exif_pane")?,
            status_strip: mode("status_strip")?,
            hide_delay_ms: get(object, "hide_delay_ms")?
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(invalid)?,
            ..Self::default()
        };
        settings.info_bar = mode("info_bar")?;
        let opacity = get(object, "opacity")?
            .as_object()
            .filter(|object| {
                object.len() == OPACITY_FIELDS.len()
                    && object
                        .keys()
                        .all(|key| OPACITY_FIELDS.contains(&key.as_str()))
            })
            .ok_or_else(invalid)?;
        let percent = |name| small(get(opacity, name)?);
        settings.opacity = PanelOpacity {
            filmstrip: percent("filmstrip")?,
            exif_pane: percent("exif_pane")?,
            status_strip: percent("status_strip")?,
            info_bar: percent("info_bar")?,
        };
        let mut fields = InfoFields(0);
        for name in get(object, "info_fields")?.as_array().ok_or_else(invalid)? {
            let field = InfoField::ALL
                .into_iter()
                .find(|field| Some(field.name()) == name.as_str())
                .filter(|field| !fields.contains(*field))
                .ok_or_else(invalid)?;
            fields.set(field, true);
        }
        settings.info_fields = fields;
        settings.info_rows = small(get(object, "info_rows")?)?;
        settings.validate()?;
        Ok(settings)
    }
}

fn get<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, SettingsError> {
    object
        .get(name)
        .ok_or(SettingsError::InvalidValue("layout"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_round_trips_and_rejects_unknown_or_unbounded_values() {
        let mut fields = InfoFields(0);
        fields.set(InfoField::Camera, true);
        fields.set(InfoField::FileName, true);
        let layout = LayoutSettings {
            folder_browser: false,
            filmstrip: PanelMode::Pinned,
            exif_pane: PanelMode::Hidden,
            info_bar: PanelMode::Pinned,
            hide_delay_ms: 0,
            opacity: PanelOpacity {
                filmstrip: 0,
                info_bar: 100,
                ..PanelOpacity::default()
            },
            info_fields: fields,
            info_rows: MAX_INFO_ROWS,
            ..LayoutSettings::default()
        };
        let value = layout.as_value();
        assert_eq!(value["info_fields"], json!(["file_name", "camera"]));
        assert_eq!(LayoutSettings::from_value(&value).unwrap(), layout);
        for (field, bad_value) in [
            ("filmstrip", json!("floating")),
            ("preview_pane", json!(1)),
            ("hide_delay_ms", json!(MAX_HIDE_DELAY_MS + 1)),
            ("info_rows", json!(0)),
            ("info_rows", json!(MAX_INFO_ROWS + 1)),
            ("info_fields", json!(["iso", "iso"])),
            ("info_fields", json!(["lens"])),
            (
                "opacity",
                json!({"filmstrip": 101, "exif_pane": 1, "status_strip": 1, "info_bar": 1}),
            ),
            (
                "opacity",
                json!({"filmstrip": 1, "exif_pane": 1, "status_strip": 1}),
            ),
        ] {
            let mut bad = value.clone();
            bad[field] = bad_value;
            assert!(LayoutSettings::from_value(&bad).is_err(), "{field}");
        }
        let mut extra = value.clone();
        extra["histogram"] = json!("pinned");
        assert!(LayoutSettings::from_value(&extra).is_err());
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove("status_strip");
        assert!(LayoutSettings::from_value(&missing).is_err());
    }
}
