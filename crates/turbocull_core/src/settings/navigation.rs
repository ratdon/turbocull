use serde_json::{Map, Value, json};

use super::SettingsError;

const FIELDS: [&str; 7] = [
    "skim_start_delay_ms",
    "skim_interval_ms",
    "show_every_photo",
    "thumbnail_views_ahead",
    "thumbnail_views_behind",
    "load_all_thumbnails",
    "ignore_thumbnail_limits",
];
pub const MIN_SKIM_START_DELAY_MS: u32 = 100;
pub const MAX_SKIM_START_DELAY_MS: u32 = 10_000;
/// Shortest skim interval (20 photos per second); there is no maximum (design Section 13.2).
pub const MIN_SKIM_INTERVAL_MS: u32 = 50;
pub const MAX_THUMBNAIL_VIEWS: u8 = 10;

/// Paced skimming and thumbnail loading (design Sections 13.2 and 5.2), settings JSON v4.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NavigationSettings {
    /// A held previous/next key starts skimming after this delay, so a slow tap is one step.
    pub skim_start_delay_ms: u32,
    /// One photo per interval while skimming.
    pub skim_interval_ms: u32,
    /// Legacy saved setting, retained for settings-file compatibility. Navigation always waits.
    pub show_every_photo: bool,
    /// Grid views loaded beyond the current one in the travel direction.
    pub thumbnail_views_ahead: u8,
    /// Grid views loaded beyond the current one against the travel direction.
    pub thumbnail_views_behind: u8,
    /// After the views, load the rest of the folder's thumbnails up to the cache limits.
    pub load_all_thumbnails: bool,
    /// Load every thumbnail of the folder while leaving the saved limits unchanged. The
    /// available-memory headroom still applies, and the extra thumbnails go when the folder
    /// closes (design Section 5.2 limit override).
    pub ignore_thumbnail_limits: bool,
}

impl Default for NavigationSettings {
    fn default() -> Self {
        Self {
            skim_start_delay_ms: 400,
            skim_interval_ms: 200,
            show_every_photo: true,
            thumbnail_views_ahead: 1,
            thumbnail_views_behind: 1,
            load_all_thumbnails: false,
            ignore_thumbnail_limits: false,
        }
    }
}

impl NavigationSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        let valid = (MIN_SKIM_START_DELAY_MS..=MAX_SKIM_START_DELAY_MS)
            .contains(&self.skim_start_delay_ms)
            && self.skim_interval_ms >= MIN_SKIM_INTERVAL_MS
            && self.thumbnail_views_ahead <= MAX_THUMBNAIL_VIEWS
            && self.thumbnail_views_behind <= MAX_THUMBNAIL_VIEWS;
        if valid {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("navigation"))
        }
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "skim_start_delay_ms": self.skim_start_delay_ms,
            "skim_interval_ms": self.skim_interval_ms,
            "show_every_photo": self.show_every_photo,
            "thumbnail_views_ahead": self.thumbnail_views_ahead,
            "thumbnail_views_behind": self.thumbnail_views_behind,
            "load_all_thumbnails": self.load_all_thumbnails,
            "ignore_thumbnail_limits": self.ignore_thumbnail_limits,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let invalid = || SettingsError::InvalidValue("navigation");
        let object = value.as_object().ok_or_else(invalid)?;
        if object.len() != FIELDS.len() || object.keys().any(|key| !FIELDS.contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let flag = |name| get(object, name)?.as_bool().ok_or_else(invalid);
        let number = |name| {
            get(object, name)?
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let views = |name| u8::try_from(number(name)?).map_err(|_| invalid());
        let settings = Self {
            skim_start_delay_ms: number("skim_start_delay_ms")?,
            skim_interval_ms: number("skim_interval_ms")?,
            show_every_photo: flag("show_every_photo")?,
            thumbnail_views_ahead: views("thumbnail_views_ahead")?,
            thumbnail_views_behind: views("thumbnail_views_behind")?,
            load_all_thumbnails: flag("load_all_thumbnails")?,
            ignore_thumbnail_limits: flag("ignore_thumbnail_limits")?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

fn get<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, SettingsError> {
    object
        .get(name)
        .ok_or(SettingsError::InvalidValue("navigation"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_round_trips_and_rejects_out_of_range_values() {
        let settings = NavigationSettings {
            skim_interval_ms: u32::MAX,
            show_every_photo: false,
            thumbnail_views_ahead: 0,
            thumbnail_views_behind: MAX_THUMBNAIL_VIEWS,
            load_all_thumbnails: true,
            ignore_thumbnail_limits: true,
            ..NavigationSettings::default()
        };
        assert_eq!(
            NavigationSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
        for (field, value) in [
            ("skim_interval_ms", json!(MIN_SKIM_INTERVAL_MS - 1)),
            ("skim_interval_ms", json!(u64::from(u32::MAX) + 1)),
            ("skim_start_delay_ms", json!(MIN_SKIM_START_DELAY_MS - 1)),
            ("skim_start_delay_ms", json!(MAX_SKIM_START_DELAY_MS + 1)),
            ("thumbnail_views_ahead", json!(MAX_THUMBNAIL_VIEWS + 1)),
            ("thumbnail_views_behind", json!(256)),
            ("show_every_photo", json!(1)),
        ] {
            let mut bad = settings.as_value();
            bad[field] = value;
            assert!(NavigationSettings::from_value(&bad).is_err(), "{field}");
        }
        let mut extra = settings.as_value();
        extra["slideshow"] = json!(true);
        assert!(NavigationSettings::from_value(&extra).is_err());
        let mut missing = settings.as_value();
        missing
            .as_object_mut()
            .unwrap()
            .remove("load_all_thumbnails");
        assert!(NavigationSettings::from_value(&missing).is_err());
    }
}
