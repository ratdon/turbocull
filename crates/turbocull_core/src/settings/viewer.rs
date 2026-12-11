use serde_json::{Map, Value, json};

use super::SettingsError;

const FIELDS: [&str; 7] = [
    "initial_view",
    "fixed_zoom_percent",
    "zoom_step_percent",
    "pan_step_percent",
    "large_preview_mode",
    "hide_pointer_secs",
    "pinned_cache_slots",
];
/// Fixed initial zoom range; 800 % is the deepest zoom (8 physical pixels per preview pixel).
pub const MIN_FIXED_ZOOM_PERCENT: u16 = 1;
pub const MAX_FIXED_ZOOM_PERCENT: u16 = 800;
pub const MIN_ZOOM_STEP_PERCENT: u16 = 1;
pub const MAX_ZOOM_STEP_PERCENT: u16 = 300;
pub const MIN_PAN_STEP_PERCENT: u8 = 1;
pub const MAX_PAN_STEP_PERCENT: u8 = 100;
/// Longest pointer idle time before fullscreen hides the pointer; 0 never hides it.
pub const MAX_HIDE_POINTER_SECS: u8 = 60;
pub const MIN_PINNED_CACHE_SLOTS: u8 = 5;
pub const MAX_PINNED_CACHE_SLOTS: u8 = 15;

/// How to handle viewer fits that exceed the largest intermediate embedded preview
/// (design Section 5.5, option 1: present small preview and refine).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LargePreviewMode {
    /// Show the medium (display-tier) preview at native size with padding, and ask before
    /// decoding the full preview. The user's choice is remembered for the session unless
    /// "remember" is selected, in which case this mode becomes the permanent setting.
    #[default]
    Ask,
    /// Always show the medium preview at native size; never decode the full preview for
    /// viewer-sized images (inspection still uses the full preview).
    MediumOnly,
    /// Always decode the full preview when the viewer fit exceeds the medium preview.
    FullPreview,
}

impl LargePreviewMode {
    pub const ALL: [Self; 3] = [Self::Ask, Self::MediumOnly, Self::FullPreview];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::MediumOnly => "medium_only",
            Self::FullPreview => "full_preview",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

/// How each newly displayed photo first appears (design Section 5.3 item 6).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InitialView {
    /// Whole photo, never enlarged beyond 100 %.
    #[default]
    BestFit,
    /// Whole photo; small previews are enlarged.
    FitWindow,
    FitWidth,
    FitHeight,
    /// Covers the viewer; edges are cropped from view only.
    Fill,
    /// One preview pixel per physical screen pixel.
    Actual,
    /// [`ViewerSettings::fixed_zoom_percent`] of preview pixels.
    Fixed,
}

impl InitialView {
    pub const ALL: [Self; 7] = [
        Self::BestFit,
        Self::FitWindow,
        Self::FitWidth,
        Self::FitHeight,
        Self::Fill,
        Self::Actual,
        Self::Fixed,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::BestFit => "best_fit",
            Self::FitWindow => "fit_window",
            Self::FitWidth => "fit_width",
            Self::FitHeight => "fit_height",
            Self::Fill => "fill",
            Self::Actual => "actual",
            Self::Fixed => "fixed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BestFit => "Best fit",
            Self::FitWindow => "Fit to window",
            Self::FitWidth => "Fit width",
            Self::FitHeight => "Fit height",
            Self::Fill => "Fill window",
            Self::Actual => "100 %",
            Self::Fixed => "Fixed zoom %",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }
}

/// Viewer zoom and pan (design Section 5.3 items 5-6), settings JSON v6.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewerSettings {
    pub initial_view: InitialView,
    /// Used by [`InitialView::Fixed`]; kept while another view is chosen.
    pub fixed_zoom_percent: u16,
    /// One zoom step multiplies the magnification by `1 + step / 100`.
    pub zoom_step_percent: u16,
    /// One keyboard pan moves this share of the visible area.
    pub pan_step_percent: u8,
    /// How to handle viewer fits exceeding the largest intermediate embedded preview.
    pub large_preview_mode: LargePreviewMode,
    /// Fullscreen hides the pointer after this many seconds without pointer input; 0 never
    /// hides it (owner decision 2026-10-26, new_bugs item 4).
    pub hide_pointer_secs: u8,
    pub pinned_cache_slots: u8,
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            initial_view: InitialView::BestFit,
            fixed_zoom_percent: 100,
            zoom_step_percent: 25,
            pan_step_percent: 10,
            large_preview_mode: LargePreviewMode::Ask,
            hide_pointer_secs: 3,
            pinned_cache_slots: MIN_PINNED_CACHE_SLOTS,
        }
    }
}

impl ViewerSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        let valid = (MIN_FIXED_ZOOM_PERCENT..=MAX_FIXED_ZOOM_PERCENT)
            .contains(&self.fixed_zoom_percent)
            && (MIN_ZOOM_STEP_PERCENT..=MAX_ZOOM_STEP_PERCENT).contains(&self.zoom_step_percent)
            && (MIN_PAN_STEP_PERCENT..=MAX_PAN_STEP_PERCENT).contains(&self.pan_step_percent)
            && self.hide_pointer_secs <= MAX_HIDE_POINTER_SECS
            && (MIN_PINNED_CACHE_SLOTS..=MAX_PINNED_CACHE_SLOTS).contains(&self.pinned_cache_slots);
        if valid {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("viewer"))
        }
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "initial_view": self.initial_view.name(),
            "fixed_zoom_percent": self.fixed_zoom_percent,
            "zoom_step_percent": self.zoom_step_percent,
            "pan_step_percent": self.pan_step_percent,
            "large_preview_mode": self.large_preview_mode.name(),
            "hide_pointer_secs": self.hide_pointer_secs,
            "pinned_cache_slots": self.pinned_cache_slots,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let invalid = || SettingsError::InvalidValue("viewer");
        let object = value
            .as_object()
            .filter(|object| object.len() == FIELDS.len())
            .ok_or_else(invalid)?;
        if object.keys().any(|key| !FIELDS.contains(&key.as_str())) {
            return Err(invalid());
        }
        let number = |name| {
            get(object, name)?
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let large_preview_mode = get(object, "large_preview_mode")?
            .as_str()
            .and_then(LargePreviewMode::parse)
            .ok_or_else(invalid)?;
        let settings = Self {
            initial_view: get(object, "initial_view")?
                .as_str()
                .and_then(InitialView::parse)
                .ok_or_else(invalid)?,
            fixed_zoom_percent: number("fixed_zoom_percent")?,
            zoom_step_percent: number("zoom_step_percent")?,
            pan_step_percent: u8::try_from(number("pan_step_percent")?).map_err(|_| invalid())?,
            large_preview_mode,
            hide_pointer_secs: u8::try_from(number("hide_pointer_secs")?).map_err(|_| invalid())?,
            pinned_cache_slots: u8::try_from(number("pinned_cache_slots")?)
                .map_err(|_| invalid())?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

fn get<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, SettingsError> {
    object
        .get(name)
        .ok_or(SettingsError::InvalidValue("viewer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_settings_round_trip_and_reject_out_of_range_values() {
        for initial_view in InitialView::ALL {
            let settings = ViewerSettings {
                initial_view,
                fixed_zoom_percent: MAX_FIXED_ZOOM_PERCENT,
                zoom_step_percent: MIN_ZOOM_STEP_PERCENT,
                pan_step_percent: MAX_PAN_STEP_PERCENT,
                large_preview_mode: LargePreviewMode::Ask,
                hide_pointer_secs: MAX_HIDE_POINTER_SECS,
                pinned_cache_slots: MAX_PINNED_CACHE_SLOTS,
            };
            assert_eq!(
                ViewerSettings::from_value(&settings.as_value()).unwrap(),
                settings
            );
        }
        let settings = ViewerSettings::default();
        for (field, value) in [
            ("initial_view", json!("zoom")),
            ("initial_view", json!(1)),
            ("fixed_zoom_percent", json!(0)),
            ("fixed_zoom_percent", json!(MAX_FIXED_ZOOM_PERCENT + 1)),
            ("zoom_step_percent", json!(0)),
            ("zoom_step_percent", json!(MAX_ZOOM_STEP_PERCENT + 1)),
            ("pan_step_percent", json!(0)),
            ("pan_step_percent", json!(101)),
            ("pan_step_percent", json!(300)),
            ("hide_pointer_secs", json!(MAX_HIDE_POINTER_SECS + 1)),
            ("hide_pointer_secs", json!(-1)),
        ] {
            let mut bad = settings.as_value();
            bad[field] = value;
            assert!(ViewerSettings::from_value(&bad).is_err(), "{field}");
        }
        let mut extra = settings.as_value();
        extra["anchor"] = json!("pointer");
        assert!(ViewerSettings::from_value(&extra).is_err());
        let mut missing = settings.as_value();
        missing.as_object_mut().unwrap().remove("pan_step_percent");
        assert!(ViewerSettings::from_value(&missing).is_err());
    }
}
