//! Timezone field: a text box plus a list of fixed UTC offsets and every bundled IANA zone,
//! grouped by region, so a zone or an offset is reachable without leaving the dialog.

use eframe::egui;
use turbocull_core::naming::{
    COMMON_UTC_OFFSETS, parse_utc_offset, search_time_zones, split_zone_label,
    time_zones_by_region, zone_offset_label,
};

/// Height of the open list, in text units (design 13.4); long enough for several regions
/// without covering the dialog.
const LIST_HEIGHT: f32 = 30.5;
/// Text box and "Pick..." button widths, in text units.
const BOX_WIDTH: f32 = 14.5;
const PICK_WIDTH: f32 = 9.0;

/// One labelled zone row. An empty box lists the UTC offsets, then each region as a
/// collapsible group; typed text lists a valid typed offset first, then every matching zone.
pub fn zone_row(ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str) {
    // One text unit is the Body size, as `appearance::em` in the binary crate.
    let em = egui::TextStyle::Body.resolve(ui.style()).size;
    let units = |n: f32| n * em;
    let (box_width, pick_width, list_height) =
        (units(BOX_WIDTH), units(PICK_WIDTH), units(LIST_HEIGHT));
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(text).desired_width(box_width))
            .on_hover_text(hint);
        egui::ComboBox::from_id_salt(("timezone-picker", label))
            .selected_text("Pick...")
            .width(pick_width)
            .height(list_height)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| zone_list(ui, label, text));
    });
}

fn zone_list(ui: &mut egui::Ui, label: &str, text: &mut String) {
    let now = now_seconds();
    let query = text.trim().to_owned();
    if query.is_empty() {
        egui::CollapsingHeader::new("UTC offsets")
            .id_salt(("timezone-offsets", label))
            .show(ui, |ui| {
                for offset in COMMON_UTC_OFFSETS {
                    pick(ui, text, offset, offset.to_owned());
                }
            });
        for (region, names) in time_zones_by_region() {
            egui::CollapsingHeader::new(format!("{region} ({})", names.len()))
                .id_salt(("timezone-region", label, *region))
                .show(ui, |ui| {
                    for name in names {
                        let row = zone_row_text(name, now);
                        pick(ui, text, &row, row.clone());
                    }
                });
        }
        return;
    }
    let offset_ok = parse_utc_offset(&query).is_ok();
    if offset_ok {
        pick(ui, text, &query, query.clone());
    }
    // A picked row such as `Asia/Kolkata (UTC+05:30)` searches by its zone name.
    let matches = search_time_zones(split_zone_label(&query).0);
    if matches.is_empty() && !offset_ok {
        ui.weak("No zone name matches");
    }
    for name in matches {
        let row = zone_row_text(name, now);
        pick(ui, text, &row, row.clone());
    }
}

/// `Europe/Berlin (UTC+01:00)`: the zone name with the offset it keeps now. The box gets this
/// text too; core parsing reads the zone name from it and checks the shown offset.
fn zone_row_text(name: &str, now: i64) -> String {
    zone_offset_label(name, now)
        .map_or_else(|| name.to_owned(), |offset| format!("{name} ({offset})"))
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn pick(ui: &mut egui::Ui, text: &mut String, value: &str, row: String) {
    let response = ui.selectable_label(text.as_str() == value, row);
    if response.clicked() {
        *text = value.to_owned();
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

    fn frame(context: &Context, text: &mut String, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 900.0))),
            events,
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| zone_row(ui, "From", text, "hint"));
        output.textures_delta.clear();
    }

    /// Labels (or current values, for a combo box) of the last frame's widgets, with rects.
    fn widgets(context: &Context) -> Vec<(String, Rect)> {
        context.viewport(|viewport| {
            [&viewport.this_pass.widgets, &viewport.prev_pass.widgets]
                .into_iter()
                .find(|widgets| widgets.layers().next().is_some())
                .map(|widgets| {
                    widgets
                        .layers()
                        .flat_map(|(_, rects)| rects.iter())
                        .filter_map(|widget| {
                            let info = widgets.info(widget.id)?;
                            let name = info.label.clone().or(info.current_text_value.clone())?;
                            Some((name, widget.rect))
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    fn find(context: &Context, label: &str) -> Option<Rect> {
        widgets(context)
            .into_iter()
            .find(|(name, _)| name == label)
            .map(|(_, rect)| rect)
    }

    fn click(context: &Context, text: &mut String, label: &str) {
        let pos = find(context, label)
            .unwrap_or_else(|| panic!("{label}: {:?}", widgets(context)))
            .center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(context, text, vec![Event::PointerMoved(pos), button(true)]);
        frame(context, text, vec![button(false)]);
        for _ in 0..3 {
            frame(context, text, Vec::new());
        }
    }

    fn debug_context() -> Context {
        let context = Context::default();
        context.all_styles_mut(|style| style.debug.show_interactive_widgets = true);
        context
    }

    #[test]
    fn an_empty_box_lists_offsets_and_every_region_and_a_pick_fills_the_box() {
        let context = debug_context();
        let mut text = String::new();
        for _ in 0..2 {
            frame(&context, &mut text, Vec::new());
        }
        click(&context, &mut text, "Pick...");
        assert!(find(&context, "UTC offsets").is_some());
        let regions = time_zones_by_region();
        assert!(regions.len() > 1, "{regions:?}");
        for (region, names) in regions {
            let header = format!("{region} ({})", names.len());
            assert!(find(&context, &header).is_some(), "{header}");
        }
        // Groups start closed: no zone row until its region opens.
        let (_, asia) = regions
            .iter()
            .find(|(region, _)| *region == "Asia")
            .unwrap();
        let first = zone_row_text(asia[0], now_seconds());
        assert!(first.starts_with(&format!("{} (UTC", asia[0])), "{first}");
        assert!(find(&context, &first).is_none());
        click(&context, &mut text, &format!("Asia ({})", asia.len()));
        click(&context, &mut text, &first);
        assert_eq!(
            text, first,
            "the box gets the row text, with the zone's current UTC offset"
        );
        // A pick closes the list.
        assert!(find(&context, "UTC offsets").is_none());
    }

    #[test]
    fn typed_text_lists_a_valid_offset_or_the_matching_zones() {
        let context = debug_context();
        let mut text = "kolk".to_owned();
        frame(&context, &mut text, Vec::new());
        click(&context, &mut text, "Pick...");
        assert!(find(&context, "UTC offsets").is_none());
        // Kolkata keeps no daylight saving, so its row text never changes.
        let kolkata = "Asia/Kolkata (UTC+05:30)";
        assert!(find(&context, kolkata).is_some());
        click(&context, &mut text, kolkata);
        assert_eq!(text, kolkata);
        // The picked row searches by its zone name, so the list still offers it.
        frame(&context, &mut text, Vec::new());
        click(&context, &mut text, "Pick...");
        assert!(find(&context, kolkata).is_some());

        let context = debug_context();
        text = "+05:30".into();
        frame(&context, &mut text, Vec::new());
        click(&context, &mut text, "Pick...");
        assert!(find(&context, "+05:30").is_some());
        click(&context, &mut text, "+05:30");
        assert_eq!(text, "+05:30");

        text = "nowhere-zone".into();
        frame(&context, &mut text, Vec::new());
        click(&context, &mut text, "Pick...");
        assert!(
            widgets(&context)
                .iter()
                .all(|(name, _)| !name.contains('/'))
        );
    }
}
