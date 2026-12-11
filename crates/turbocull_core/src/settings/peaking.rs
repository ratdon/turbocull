use serde_json::{Value, json};

use super::SettingsError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeakingStyle {
    pub rgb: [u8; 3],
    pub opacity_percent: u8,
    pub threshold: u8,
}

impl PeakingStyle {
    /// Provisional style used while `peaking_style` is unset; to be tuned on real samples.
    pub const DEFAULT: Self = Self {
        rgb: [255, 40, 40],
        opacity_percent: 90,
        threshold: 20,
    };

    pub fn validate(self) -> Result<(), SettingsError> {
        if (1..=100).contains(&self.opacity_percent) && self.threshold > 0 {
            Ok(())
        } else {
            Err(SettingsError::InvalidValue("peaking_style"))
        }
    }

    pub(super) fn as_value(self) -> Value {
        json!({
            "rgb": self.rgb,
            "opacity_percent": self.opacity_percent,
            "threshold": self.threshold,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Option<Self>, SettingsError> {
        if value.is_null() {
            return Ok(None);
        }
        let invalid = || SettingsError::InvalidValue("peaking_style");
        let object = value.as_object().ok_or_else(invalid)?;
        if object.len() != 3
            || object
                .keys()
                .any(|key| !["rgb", "opacity_percent", "threshold"].contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let color = object
            .get("rgb")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        let rgb: [u8; 3] = color
            .iter()
            .map(|component| {
                component
                    .as_u64()
                    .and_then(|value| u8::try_from(value).ok())
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>, _>>()?
            .try_into()
            .map_err(|_| invalid())?;
        let component = |field| {
            object
                .get(field)
                .and_then(Value::as_u64)
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let style = Self {
            rgb,
            opacity_percent: component("opacity_percent")?,
            threshold: component("threshold")?,
        };
        style.validate()?;
        Ok(Some(style))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_invisible_peaking_styles_are_rejected() {
        for value in [
            json!({ "rgb": [255, 0], "opacity_percent": 40, "threshold": 80 }),
            json!({ "rgb": [255, 0, 256], "opacity_percent": 40, "threshold": 80 }),
            json!({ "rgb": [255, 0, 0], "opacity_percent": 0, "threshold": 80 }),
            json!({ "rgb": [255, 0, 0], "opacity_percent": 40, "threshold": 0 }),
            json!({ "rgb": [255, 0, 0], "opacity_percent": 40, "threshold": 80, "unsafe": true }),
        ] {
            assert!(matches!(
                PeakingStyle::from_value(&value),
                Err(SettingsError::InvalidValue("peaking_style"))
            ));
        }
    }
}
