//! Numeric inputs as validated text fields (design Section 13.4 "Numeric input"): the value
//! is typed, with its unit and default beside it. An entry that is not a number or is out of
//! range is marked with the accepted range, keeps the last valid value in effect and is
//! listed by [`problems`], so the form can block Save or its action. Nothing is clamped.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::str::FromStr;

use eframe::egui;

pub(super) trait Number:
    Copy + PartialOrd + PartialEq + Display + FromStr + Send + Sync + 'static
{
}

impl<T: Copy + PartialOrd + PartialEq + Display + FromStr + Send + Sync + 'static> Number for T {}

/// The value `text` stands for, or `None` when it is not a whole number in `range`.
pub(super) fn parse<T: Number>(text: &str, range: &RangeInclusive<T>) -> Option<T> {
    let value = text.trim().parse::<T>().ok()?;
    range.contains(&value).then_some(value)
}

/// Text being edited and the value in effect when it was typed; dropped when the value is
/// changed elsewhere (Reset, Load, another control).
#[derive(Clone)]
struct Editing<T> {
    text: String,
    value: T,
}

/// Invalid fields of one form, by label: label and accepted range.
type Problems = BTreeMap<String, String>;

fn problems_id(scope: impl Hash + std::fmt::Debug) -> egui::Id {
    egui::Id::new(("numeric-problems", scope))
}

/// One numeric text field in the form `scope`. `label` names the field in [`problems`].
pub(super) fn number<T: Number>(
    ui: &mut egui::Ui,
    scope: impl Hash + std::fmt::Debug + Copy,
    label: &str,
    value: &mut T,
    range: RangeInclusive<T>,
    unit: &str,
    default: Option<T>,
) -> egui::Response {
    let id = egui::Id::new(("numeric", scope, label));
    ui.horizontal(|ui| {
        let mut editing: Option<Editing<T>> = ui.data(|data| data.get_temp(id));
        if editing.as_ref().is_some_and(|edit| edit.value != *value) {
            editing = None;
        }
        let mut text = editing
            .as_ref()
            .map_or_else(|| value.to_string(), |edit| edit.text.clone());
        let response = ui.add(
            egui::TextEdit::singleline(&mut text)
                .id(id)
                .desired_width(crate::appearance::text_units(ui.ctx(), 6.0)),
        );
        let parsed = parse(&text, &range);
        if let Some(parsed) = parsed {
            *value = parsed;
        }
        if parsed.is_some() && !response.has_focus() {
            ui.data_mut(|data| data.remove::<Editing<T>>(id));
        } else {
            ui.data_mut(|data| {
                data.insert_temp(
                    id,
                    Editing {
                        text,
                        value: *value,
                    },
                );
            });
        }
        if !unit.is_empty() {
            ui.label(unit.trim());
        }
        if let Some(default) = default {
            ui.weak(format!("(default {default})"));
        }
        let accepted = format!("{}-{}", range.start(), range.end());
        ui.data_mut(|data| {
            let problems = data.get_temp_mut_or_default::<Problems>(problems_id(scope));
            if parsed.is_some() {
                problems.remove(label);
            } else {
                problems.insert(
                    label.to_owned(),
                    format!("{label} (accepted {accepted}{unit})"),
                );
            }
        });
        if parsed.is_none() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Enter {accepted}; {} stays in effect", value),
            );
        }
    })
    .response
}

/// Fields of `scope` holding an invalid entry, as "label (accepted range)".
pub(super) fn problems(context: &egui::Context, scope: impl Hash + std::fmt::Debug) -> Vec<String> {
    context.data(|data| {
        data.get_temp::<Problems>(problems_id(scope))
            .map(|problems| problems.into_values().collect())
            .unwrap_or_default()
    })
}

/// Forgets every entry of `scope`, for example after the form was reset.
#[cfg(test)]
pub(super) fn clear(context: &egui::Context, scope: impl Hash + std::fmt::Debug) {
    context.data_mut(|data| data.remove::<Problems>(problems_id(scope)));
}

/// A field that is no longer shown (its option was switched off) no longer blocks the form.
pub(super) fn forget(context: &egui::Context, scope: impl Hash + std::fmt::Debug, label: &str) {
    context.data_mut(|data| {
        data.get_temp_mut_or_default::<Problems>(problems_id(scope))
            .remove(label);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_numbers_in_range_are_values() {
        let range = 50_u32..=u32::MAX;
        assert_eq!(parse(" 200 ", &range), Some(200));
        assert_eq!(parse("50", &range), Some(50));
        assert_eq!(parse("49", &range), None, "never clamped");
        assert_eq!(parse("", &range), None);
        assert_eq!(parse("2.5", &range), None);
        assert_eq!(parse("-1", &range), None);
        assert_eq!(parse("4294967296", &range), None);
        assert_eq!(parse("1e3", &range), None);
    }

    #[test]
    fn an_invalid_entry_keeps_the_last_value_and_is_reported_until_fixed() {
        let context = egui::Context::default();
        let scope = "form";
        let mut value = 200_u32;
        let id = egui::Id::new(("numeric", scope, "Skim interval"));
        let frame = |events: Vec<egui::Event>, value: &mut u32| {
            let mut output = context.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    number(
                        ui,
                        scope,
                        "Skim interval",
                        value,
                        50..=10_000,
                        " ms",
                        Some(200),
                    );
                },
            );
            output.textures_delta.clear();
        };
        frame(Vec::new(), &mut value);
        assert!(problems(&context, scope).is_empty());
        context.memory_mut(|memory| memory.request_focus(id));
        frame(Vec::new(), &mut value);
        // Select all and type an out-of-range value.
        let select_all = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        frame(
            vec![select_all.clone(), egui::Event::Text("20".into())],
            &mut value,
        );
        assert_eq!(value, 200, "the last valid value stays in effect");
        assert_eq!(
            problems(&context, scope),
            vec!["Skim interval (accepted 50-10000 ms)".to_owned()]
        );
        frame(
            vec![select_all.clone(), egui::Event::Text("abc".into())],
            &mut value,
        );
        assert_eq!(value, 200);
        assert_eq!(problems(&context, scope).len(), 1);
        frame(
            vec![select_all, egui::Event::Text("120".into())],
            &mut value,
        );
        assert_eq!(value, 120);
        assert!(problems(&context, scope).is_empty());
        // A change made elsewhere replaces the text.
        let mut changed = 300;
        context.memory_mut(|memory| memory.surrender_focus(id));
        frame(Vec::new(), &mut changed);
        assert_eq!(changed, 300);
        clear(&context, scope);
        assert!(problems(&context, scope).is_empty());
    }
}
