//! Text and icon sizes (owner decision 2026-10-31 (c)), settings JSON block `appearance`.
//! Thumbnail size is a separate setting and does not follow either value.

use serde_json::{Value, json};

use super::SettingsError;

const FIELDS: [&str; 2] = ["text_size_percent", "icon_size_percent"];
pub const DEFAULT_SIZE_PERCENT: u16 = 100;
pub const MIN_SIZE_PERCENT: u16 = 75;
pub const MAX_SIZE_PERCENT: u16 = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppearanceSettings {
    /// Size of all interface text, as a share of the normal size.
    pub text_size_percent: u16,
    /// Size of the toolbar icons and the viewer's rating and Keep marks.
    pub icon_size_percent: u16,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            text_size_percent: DEFAULT_SIZE_PERCENT,
            icon_size_percent: DEFAULT_SIZE_PERCENT,
        }
    }
}

fn scale(percent: u16) -> f32 {
    f32::from(percent.clamp(MIN_SIZE_PERCENT, MAX_SIZE_PERCENT)) / 100.0
}

impl AppearanceSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        let range = MIN_SIZE_PERCENT..=MAX_SIZE_PERCENT;
        if range.contains(&self.text_size_percent) && range.contains(&self.icon_size_percent) {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("appearance"))
        }
    }

    /// Text scale: 1.0 is the normal size.
    pub fn text_scale(&self) -> f32 {
        scale(self.text_size_percent)
    }

    /// Icon scale: 1.0 is the normal size.
    pub fn icon_scale(&self) -> f32 {
        scale(self.icon_size_percent)
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "text_size_percent": self.text_size_percent,
            "icon_size_percent": self.icon_size_percent,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let invalid = || SettingsError::InvalidValue("appearance");
        let object = value.as_object().ok_or_else(invalid)?;
        if object.len() != FIELDS.len() || object.keys().any(|key| !FIELDS.contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let percent = |name: &str| {
            object
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let settings = Self {
            text_size_percent: percent("text_size_percent")?,
            icon_size_percent: percent("icon_size_percent")?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_bounds_are_checked() {
        let settings = AppearanceSettings::default();
        assert_eq!(settings.text_size_percent, 100);
        assert_eq!(settings.icon_size_percent, 100);
        assert_eq!(
            AppearanceSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
        for field in FIELDS {
            for value in [0, 74, 201, 70_000] {
                let mut bad = settings.as_value();
                bad[field] = value.into();
                assert!(
                    AppearanceSettings::from_value(&bad).is_err(),
                    "{field} {value}"
                );
            }
            let mut missing = settings.as_value();
            missing.as_object_mut().unwrap().remove(field);
            assert!(AppearanceSettings::from_value(&missing).is_err(), "{field}");
        }
        let mut extra = settings.as_value();
        extra["ui_scale"] = 100.into();
        assert!(AppearanceSettings::from_value(&extra).is_err());
    }

    #[test]
    fn text_and_icon_scales_are_independent() {
        let settings = AppearanceSettings {
            text_size_percent: MAX_SIZE_PERCENT,
            icon_size_percent: MIN_SIZE_PERCENT,
        };
        assert_eq!(settings.text_scale(), 2.0);
        assert_eq!(settings.icon_scale(), 0.75);
        assert_eq!(AppearanceSettings::default().text_scale(), 1.0);
    }
}
