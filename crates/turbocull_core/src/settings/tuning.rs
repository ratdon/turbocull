use serde_json::{Map, Value, json};

use super::{GIB, SettingsError};

const FIELDS: [&str; 7] = [
    "worker_count",
    "analysis_quiet_ms",
    "analysis_rate_hz",
    "stack_gap_ms",
    "progress_rate_hz",
    "shutdown_sync_timeout_ms",
    "preview_cache_bytes",
];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfiledSettings {
    pub worker_count: Option<u16>,
    pub analysis_quiet_ms: Option<u32>,
    pub analysis_rate_hz: Option<u16>,
    pub stack_gap_ms: Option<u32>,
    pub progress_rate_hz: Option<u16>,
    pub shutdown_sync_timeout_ms: Option<u32>,
    pub preview_cache_bytes: Option<u64>,
}

impl ProfiledSettings {
    pub fn validate(&self) -> Result<(), SettingsError> {
        check(self.worker_count.map(u64::from), 1..=64)?;
        check(self.analysis_quiet_ms.map(u64::from), 1..=60_000)?;
        check(self.analysis_rate_hz.map(u64::from), 1..=240)?;
        check(self.stack_gap_ms.map(u64::from), 0..=120_000)?;
        check(self.progress_rate_hz.map(u64::from), 1..=120)?;
        check(self.shutdown_sync_timeout_ms.map(u64::from), 1..=300_000)?;
        check(self.preview_cache_bytes, 1..=GIB)
    }

    pub(super) fn as_value(&self) -> Value {
        json!({
            "worker_count": self.worker_count,
            "analysis_quiet_ms": self.analysis_quiet_ms,
            "analysis_rate_hz": self.analysis_rate_hz,
            "stack_gap_ms": self.stack_gap_ms,
            "progress_rate_hz": self.progress_rate_hz,
            "shutdown_sync_timeout_ms": self.shutdown_sync_timeout_ms,
            "preview_cache_bytes": self.preview_cache_bytes,
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let object = value
            .as_object()
            .filter(|object| object.len() == FIELDS.len())
            .ok_or(SettingsError::InvalidValue("profiled"))?;
        if object.keys().any(|key| !FIELDS.contains(&key.as_str())) {
            return Err(SettingsError::InvalidValue("profiled"));
        }
        let settings = Self {
            worker_count: optional_number(object, "worker_count")?,
            analysis_quiet_ms: optional_number(object, "analysis_quiet_ms")?,
            analysis_rate_hz: optional_number(object, "analysis_rate_hz")?,
            stack_gap_ms: optional_number(object, "stack_gap_ms")?,
            progress_rate_hz: optional_number(object, "progress_rate_hz")?,
            shutdown_sync_timeout_ms: optional_number(object, "shutdown_sync_timeout_ms")?,
            preview_cache_bytes: optional_number(object, "preview_cache_bytes")?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

fn check(value: Option<u64>, range: std::ops::RangeInclusive<u64>) -> Result<(), SettingsError> {
    if value.is_none_or(|value| range.contains(&value)) {
        Ok(())
    } else {
        Err(SettingsError::InvalidValue("profiled"))
    }
}

fn optional_number<T: TryFrom<u64>>(
    object: &Map<String, Value>,
    name: &str,
) -> Result<Option<T>, SettingsError> {
    let value = object
        .get(name)
        .ok_or(SettingsError::InvalidValue("profiled"))?;
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_u64()
        .and_then(|number| T::try_from(number).ok())
        .map(Some)
        .ok_or(SettingsError::InvalidValue("profiled"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_profile_data_remains_unselected_after_round_trip() {
        let unset = ProfiledSettings::default();
        assert!(unset.validate().is_ok());
        assert_eq!(
            ProfiledSettings::from_value(&unset.as_value()).unwrap(),
            unset
        );
    }

    #[test]
    fn explicit_profile_values_are_bounded_and_structured() {
        let mut settings = ProfiledSettings {
            worker_count: Some(2),
            stack_gap_ms: Some(0),
            ..Default::default()
        };
        assert_eq!(
            ProfiledSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
        settings.worker_count = Some(0);
        assert!(matches!(
            settings.validate(),
            Err(SettingsError::InvalidValue("profiled"))
        ));
        let mut value = ProfiledSettings::default().as_value();
        value["analysis_rate_hz"] = true.into();
        assert!(ProfiledSettings::from_value(&value).is_err());
    }
}
