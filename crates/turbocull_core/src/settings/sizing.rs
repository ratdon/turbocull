use serde_json::{Value, json};

use super::SettingsError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizingPolicy {
    Adaptive,
    FixedPixels { width: u16, height: u16 },
    Fraction(u8),
    FullPreview,
}

impl SizingPolicy {
    pub fn validate(self, allow_full: bool, name: &'static str) -> Result<(), SettingsError> {
        let valid = match self {
            Self::Adaptive => true,
            Self::FixedPixels { width, height } => {
                width > 0
                    && height > 0
                    && width <= 8192
                    && height <= 8192
                    && u32::from(width) * u32::from(height) <= 16_777_216
            }
            Self::Fraction(percent) => (1..=100).contains(&percent),
            Self::FullPreview => allow_full,
        };
        valid.then_some(()).ok_or(SettingsError::InvalidValue(name))
    }

    pub(super) fn as_value(self) -> Value {
        match self {
            Self::Adaptive => json!({ "mode": "adaptive" }),
            Self::FixedPixels { width, height } => {
                json!({ "mode": "fixed", "width": width, "height": height })
            }
            Self::Fraction(percent) => json!({ "mode": "fraction", "percent": percent }),
            Self::FullPreview => json!({ "mode": "full_preview" }),
        }
    }

    pub(super) fn from_value(value: &Value, name: &'static str) -> Result<Self, SettingsError> {
        let object = value.as_object().ok_or(SettingsError::InvalidValue(name))?;
        let mode = object
            .get("mode")
            .and_then(Value::as_str)
            .ok_or(SettingsError::InvalidValue(name))?;
        let (policy, keys): (Self, &[&str]) = match mode {
            "adaptive" => (Self::Adaptive, &["mode"]),
            "full_preview" => (Self::FullPreview, &["mode"]),
            "fixed" => {
                let dimension = |field| {
                    object
                        .get(field)
                        .and_then(Value::as_u64)
                        .and_then(|value| u16::try_from(value).ok())
                        .ok_or(SettingsError::InvalidValue(name))
                };
                (
                    Self::FixedPixels {
                        width: dimension("width")?,
                        height: dimension("height")?,
                    },
                    &["mode", "width", "height"],
                )
            }
            "fraction" => {
                let percent = object
                    .get("percent")
                    .and_then(Value::as_u64)
                    .and_then(|value| u8::try_from(value).ok())
                    .ok_or(SettingsError::InvalidValue(name))?;
                (Self::Fraction(percent), &["mode", "percent"])
            }
            _ => return Err(SettingsError::InvalidValue(name)),
        };
        if object.len() != keys.len() || object.keys().any(|key| !keys.contains(&key.as_str())) {
            return Err(SettingsError::InvalidValue(name));
        }
        Ok(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_fraction_sizing_are_bounded() {
        let invalid = [
            SizingPolicy::FixedPixels {
                width: 0,
                height: 200,
            },
            SizingPolicy::FixedPixels {
                width: 8192,
                height: 8192,
            },
            SizingPolicy::Fraction(0),
            SizingPolicy::Fraction(101),
        ];
        for policy in invalid {
            assert!(matches!(
                policy.validate(true, "inspection_sizing"),
                Err(SettingsError::InvalidValue("inspection_sizing"))
            ));
        }
        assert!(
            SizingPolicy::FullPreview
                .validate(true, "inspection_sizing")
                .is_ok()
        );
        assert!(
            SizingPolicy::FullPreview
                .validate(false, "preview_sizing")
                .is_err()
        );
    }

    #[test]
    fn structured_sizing_rejects_unknown_fields() {
        let value = json!({ "mode": "adaptive", "bypass_limits": true });
        assert!(SizingPolicy::from_value(&value, "preview_sizing").is_err());
    }
}
