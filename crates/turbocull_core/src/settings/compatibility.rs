use serde_json::{Map, Value};

use super::{Settings, SettingsError, layout::InfoField, peaking::PeakingStyle};

pub(super) fn normalize(object: &Map<String, Value>) -> Result<Map<String, Value>, SettingsError> {
    let defaults: Value =
        serde_json::from_slice(&Settings::default().to_json()?).map_err(SettingsError::Json)?;
    let default_object = defaults
        .as_object()
        .ok_or(SettingsError::InvalidValue("root"))?;
    let mut result = Map::new();
    for (name, default) in default_object {
        let value = match object.get(name) {
            None => default.clone(),
            Some(value) => match name.as_str() {
                "shortcuts" => value.clone(),
                "preview_sizing" | "inspection_sizing" => sizing(value, default),
                "peaking_style" if value.is_object() => {
                    merge(value, &PeakingStyle::DEFAULT.as_value())
                }
                "layout" => layout(value, default),
                "status_bar" => status_bar(value, default),
                _ => merge(value, default),
            },
        };
        result.insert(name.clone(), value);
    }
    Ok(result)
}

fn layout(value: &Value, default: &Value) -> Value {
    let mut result = merge(value, default);
    if let Some(fields) = result.get_mut("info_fields").and_then(Value::as_array_mut) {
        fields.retain(|field| {
            field
                .as_str()
                .is_none_or(|name| InfoField::ALL.into_iter().any(|field| field.name() == name))
        });
    }
    result
}

fn merge(value: &Value, default: &Value) -> Value {
    let (Some(object), Some(defaults)) = (value.as_object(), default.as_object()) else {
        return value.clone();
    };
    Value::Object(
        defaults
            .iter()
            .map(|(name, fallback)| {
                let result = object
                    .get(name)
                    .map_or_else(|| fallback.clone(), |value| merge(value, fallback));
                (name.clone(), result)
            })
            .collect(),
    )
}

fn sizing(value: &Value, default: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };
    let mode = object.get("mode").or_else(|| default.get("mode"));
    let allowed: &[&str] = match mode.and_then(Value::as_str) {
        Some("fixed") => &["mode", "width", "height"],
        Some("fraction") => &["mode", "percent"],
        _ => &["mode"],
    };
    let mut result = Map::new();
    for name in allowed {
        if let Some(value) = object.get(*name).or_else(|| default.get(*name)) {
            result.insert((*name).to_owned(), value.clone());
        }
    }
    Value::Object(result)
}

fn status_bar(value: &Value, default: &Value) -> Value {
    let mut result = merge(value, default);
    let Some(object) = result.as_object_mut() else {
        return result;
    };
    for name in ["folder_row", "photo_row"] {
        let (Some(items), Some(defaults)) = (
            object.get(name).and_then(Value::as_array),
            default.get(name).and_then(Value::as_array),
        ) else {
            continue;
        };
        let mut normalized = Vec::new();
        for item in items {
            let Some(element) = item.get("element").and_then(Value::as_str) else {
                normalized.push(item.clone());
                continue;
            };
            if let Some(fallback) = defaults
                .iter()
                .find(|fallback| fallback.get("element").and_then(Value::as_str) == Some(element))
            {
                normalized.push(merge(item, fallback));
            } else if ["folder_row", "photo_row"].into_iter().any(|row| {
                default
                    .get(row)
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| item.get("element") == Some(&Value::from(element)))
                    })
            }) {
                normalized.push(item.clone());
            }
        }
        for fallback in defaults {
            if !normalized
                .iter()
                .any(|item| item.get("element") == fallback.get("element"))
            {
                normalized.push(fallback.clone());
            }
        }
        object.insert(name.into(), Value::Array(normalized));
    }
    result
}
