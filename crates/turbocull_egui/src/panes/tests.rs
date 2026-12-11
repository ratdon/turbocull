use super::*;

#[test]
fn panel_opacity_scales_the_background_and_the_pin_shows_its_state() {
    let style = egui::Style::default();
    let opaque = panel_frame(&style, 100);
    assert_eq!(opaque.fill, egui::Frame::popup(&style).fill);
    let half = panel_frame(&style, 50);
    assert!(half.fill.a() < opaque.fill.a() && half.fill.a() > 0);
    assert!(half.shadow.color.a() < opaque.shadow.color.a());
    let clear = panel_frame(&style, 0);
    assert_eq!(clear.fill, egui::Color32::TRANSPARENT);
    assert_eq!(clear.stroke.color, egui::Color32::TRANSPARENT);
    let visuals = egui::Visuals::dark();
    assert_ne!(pin_colour(true, &visuals), pin_colour(false, &visuals));
}

#[test]
fn plain_wheel_notches_zoom_and_modified_scrolling_is_left_to_egui() {
    let wheel = |unit, y: f32, modifiers| egui::Event::MouseWheel {
        unit,
        delta: egui::vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers,
    };
    let notches = |events: Vec<egui::Event>| {
        let context = egui::Context::default();
        let mut counted = 0.0;
        let mut output = context.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| counted = ui.input(wheel_notches),
        );
        output.textures_delta.clear();
        counted
    };
    let none = egui::Modifiers::NONE;
    assert_eq!(
        notches(vec![wheel(egui::MouseWheelUnit::Line, 1.0, none)]),
        1.0
    );
    assert_eq!(
        notches(vec![
            wheel(egui::MouseWheelUnit::Line, 2.0, none),
            wheel(egui::MouseWheelUnit::Line, -1.0, none),
        ]),
        1.0
    );
    // Trackpad points count in proportion: 20 points are half a notch.
    assert_eq!(
        notches(vec![wheel(egui::MouseWheelUnit::Point, 20.0, none)]),
        0.5
    );
    assert_eq!(
        notches(vec![wheel(
            egui::MouseWheelUnit::Line,
            1.0,
            egui::Modifiers::COMMAND
        )]),
        0.0
    );
    // One notch is a quarter step: four make one button step.
    let notch = zoom_multiplier(25, 1.0 / 4.0);
    assert!((notch.powi(4) - 1.25).abs() < 1e-5);
}

#[test]
fn side_pane_widths_are_kept_in_text_units() {
    let mut layout = LayoutState::new(&LayoutSettings::default());
    layout.total_width = 4000.0;
    // 75, 100 and 200 % text: the default widths and a keyboard step scale with the unit.
    for unit in [9.75, 13.0, 26.0] {
        layout.unit = unit;
        let browser = layout.width(Pane::Browser);
        assert!(
            (browser - DEFAULT_BROWSER_WIDTH * unit).abs() < 1e-3,
            "{unit}"
        );
        assert!((layout.width(Pane::Preview) - DEFAULT_PREVIEW_WIDTH * unit).abs() < 1e-3);
        layout.step(Pane::Browser, 1);
        let step = turbocull_core::layout::PANE_STEP * unit;
        assert!(
            (layout.width(Pane::Browser) - (browser + step)).abs() < 1e-3,
            "{unit}"
        );
        layout.step(Pane::Browser, -1);
    }
    // A dragged width keeps its share of the text size.
    layout.unit = 13.0;
    layout.set_width(Pane::Preview, 650.0);
    layout.unit = 26.0;
    assert!((layout.width(Pane::Preview) - 1300.0).abs() < 1e-3);
}
