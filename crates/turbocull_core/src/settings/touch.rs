//! Touchscreen mode (design Section 13.6, owner decisions 2026-10-23 and 2026-10-23 (b)),
//! settings JSON block `touch`.

use serde_json::{Value, json};

use super::SettingsError;

const FIELDS: [&str; 4] = [
    "enabled",
    "arrow_transparency_percent",
    "tap_zone_percent",
    "control_size_percent",
];
pub const DEFAULT_ARROW_TRANSPARENCY_PERCENT: u8 = 70;
pub const MAX_ARROW_TRANSPARENCY_PERCENT: u8 = 100;
pub const DEFAULT_TAP_ZONE_PERCENT: u8 = 15;
pub const MIN_TAP_ZONE_PERCENT: u8 = 5;
pub const MAX_TAP_ZONE_PERCENT: u8 = 40;
pub const DEFAULT_CONTROL_SIZE_PERCENT: u16 = 100;
pub const MIN_CONTROL_SIZE_PERCENT: u16 = 50;
pub const MAX_CONTROL_SIZE_PERCENT: u16 = 300;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchSettings {
    /// Touch rating rows and fullscreen side arrows; off by default.
    pub enabled: bool,
    /// 0 draws the side arrows fully visible; 100 draws nothing (the tap zones still work).
    pub arrow_transparency_percent: u8,
    /// Width of each fullscreen side tap zone, as a share of the screen width.
    pub tap_zone_percent: u8,
    /// Size of the touch stars, Keep flag and side arrows, as a share of their normal size.
    pub control_size_percent: u16,
}

impl Default for TouchSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            arrow_transparency_percent: DEFAULT_ARROW_TRANSPARENCY_PERCENT,
            tap_zone_percent: DEFAULT_TAP_ZONE_PERCENT,
            control_size_percent: DEFAULT_CONTROL_SIZE_PERCENT,
        }
    }
}

impl TouchSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        let valid = self.arrow_transparency_percent <= MAX_ARROW_TRANSPARENCY_PERCENT
            && (MIN_TAP_ZONE_PERCENT..=MAX_TAP_ZONE_PERCENT).contains(&self.tap_zone_percent)
            && (MIN_CONTROL_SIZE_PERCENT..=MAX_CONTROL_SIZE_PERCENT)
                .contains(&self.control_size_percent);
        if valid {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("touch"))
        }
    }

    /// Opacity of the side arrows, 0.0-1.0.
    pub fn arrow_opacity(&self) -> f32 {
        f32::from(MAX_ARROW_TRANSPARENCY_PERCENT - self.arrow_transparency_percent.min(100)) / 100.0
    }

    /// Scale of the touch controls: 1.0 is their normal size.
    pub fn control_scale(&self) -> f32 {
        f32::from(
            self.control_size_percent
                .clamp(MIN_CONTROL_SIZE_PERCENT, MAX_CONTROL_SIZE_PERCENT),
        ) / 100.0
    }

    /// Width of each fullscreen side tap zone for a screen `width` points wide.
    pub fn zone_width(&self, width: f32) -> f32 {
        width.max(0.0) * f32::from(self.tap_zone_percent) / 100.0
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "arrow_transparency_percent": self.arrow_transparency_percent,
            "tap_zone_percent": self.tap_zone_percent,
            "control_size_percent": self.control_size_percent,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let invalid = || SettingsError::InvalidValue("touch");
        let object = value.as_object().ok_or_else(invalid)?;
        if object.len() != FIELDS.len() || object.keys().any(|key| !FIELDS.contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let percent = |name: &str| {
            object
                .get(name)
                .and_then(Value::as_u64)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let settings = Self {
            enabled: object
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?,
            arrow_transparency_percent: percent("arrow_transparency_percent")?,
            tap_zone_percent: percent("tap_zone_percent")?,
            control_size_percent: object
                .get("control_size_percent")
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(invalid)?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

/// The rating a tap on star `tapped` (1-5) gives: that rating, or 0 when it is already set.
pub fn tapped_rating(current: u8, tapped: u8) -> u8 {
    if current == tapped { 0 } else { tapped }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_bounds_are_checked() {
        let settings = TouchSettings::default();
        assert!(!settings.enabled);
        assert_eq!(settings.arrow_transparency_percent, 70);
        assert_eq!(settings.tap_zone_percent, 15);
        assert_eq!(settings.control_size_percent, 100);
        assert_eq!(
            TouchSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
        for (field, value) in [
            ("arrow_transparency_percent", 101),
            ("tap_zone_percent", 4),
            ("tap_zone_percent", 41),
            ("control_size_percent", 49),
            ("control_size_percent", 301),
            ("control_size_percent", 70_000),
        ] {
            let mut bad = settings.as_value();
            bad[field] = value.into();
            assert!(TouchSettings::from_value(&bad).is_err(), "{field} {value}");
        }
        let mut extra = settings.as_value();
        extra["size"] = 1.into();
        assert!(TouchSettings::from_value(&extra).is_err());
        let mut missing = settings.as_value();
        missing.as_object_mut().unwrap().remove("enabled");
        assert!(TouchSettings::from_value(&missing).is_err());
    }

    #[test]
    fn control_scale_follows_the_size_percent() {
        let mut settings = TouchSettings::default();
        assert_eq!(settings.control_scale(), 1.0);
        settings.control_size_percent = MAX_CONTROL_SIZE_PERCENT;
        assert_eq!(settings.control_scale(), 3.0);
        settings.control_size_percent = MIN_CONTROL_SIZE_PERCENT;
        assert_eq!(settings.control_scale(), 0.5);
    }

    #[test]
    fn arrow_opacity_is_the_complement_of_transparency() {
        let mut settings = TouchSettings::default();
        assert!((settings.arrow_opacity() - 0.3).abs() < 1e-6);
        settings.arrow_transparency_percent = 100;
        assert_eq!(settings.arrow_opacity(), 0.0);
        settings.arrow_transparency_percent = 0;
        assert_eq!(settings.arrow_opacity(), 1.0);
    }

    #[test]
    fn a_tap_on_the_current_star_clears_the_rating() {
        assert_eq!(tapped_rating(0, 3), 3);
        assert_eq!(tapped_rating(4, 3), 3);
        assert_eq!(tapped_rating(3, 3), 0);
        assert_eq!(tapped_rating(5, 5), 0);
    }

    #[test]
    fn side_zones_cover_the_chosen_share_of_the_width() {
        let mut settings = TouchSettings::default();
        assert!((settings.zone_width(1000.0) - 150.0).abs() < 1e-3);
        settings.tap_zone_percent = MAX_TAP_ZONE_PERCENT;
        assert!((settings.zone_width(1000.0) - 400.0).abs() < 1e-3);
        assert_eq!(settings.zone_width(-5.0), 0.0);
    }
}
