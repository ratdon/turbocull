//! Painted rating and Keep marks (owner decision 2026-10-14): one star filled with the
//! rating's colour and its number inside, no star for 0, and a green flag for Keep.

use eframe::egui;

/// Fill per rating 1-5: red, orange, yellow, green, blue.
pub(crate) fn rating_colour(rating: u8) -> egui::Color32 {
    match rating {
        1 => egui::Color32::from_rgb(214, 54, 54),
        2 => egui::Color32::from_rgb(238, 132, 32),
        3 => egui::Color32::from_rgb(236, 198, 32),
        4 => egui::Color32::from_rgb(52, 168, 83),
        5 => egui::Color32::from_rgb(52, 112, 222),
        _ => egui::Color32::GRAY,
    }
}

fn number_colour(rating: u8) -> egui::Color32 {
    match rating {
        2 | 3 => egui::Color32::from_rgb(30, 30, 30),
        _ => egui::Color32::WHITE,
    }
}

pub(crate) const KEEP_GREEN: egui::Color32 = egui::Color32::from_rgb(46, 176, 76);

/// A five-pointed star as a triangle fan, so its concave outline fills correctly.
pub(crate) fn paint_star(
    painter: &egui::Painter,
    centre: egui::Pos2,
    radius: f32,
    fill: egui::Color32,
    stroke: egui::Stroke,
) {
    let points: Vec<egui::Pos2> = (0..10)
        .map(|index| {
            let angle = std::f32::consts::PI * (index as f32) / 5.0 - std::f32::consts::FRAC_PI_2;
            let length = if index % 2 == 0 {
                radius
            } else {
                radius * 0.48
            };
            centre + egui::vec2(angle.cos(), angle.sin()) * length
        })
        .collect();
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(centre, fill);
    for point in &points {
        mesh.colored_vertex(*point, fill);
    }
    for index in 0..10 {
        mesh.add_triangle(0, 1 + index, 1 + (index + 1) % 10);
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.add(egui::Shape::closed_line(points, stroke));
}

/// The rating star with its number; nothing for 0.
pub(crate) fn paint_rating(painter: &egui::Painter, centre: egui::Pos2, radius: f32, rating: u8) {
    if rating == 0 {
        return;
    }
    paint_star(
        painter,
        centre,
        radius,
        rating_colour(rating),
        egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160)),
    );
    painter.text(
        centre + egui::vec2(0.0, radius * 0.08),
        egui::Align2::CENTER_CENTER,
        rating.to_string(),
        egui::FontId::proportional(radius * 0.9),
        number_colour(rating),
    );
}

/// A flag on a pole inside `rect`, filled with `fill`.
pub(crate) fn paint_flag(painter: &egui::Painter, rect: egui::Rect, fill: egui::Color32) {
    paint_flag_outlined(
        painter,
        rect,
        fill,
        egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160)),
    );
}

fn paint_flag_outlined(
    painter: &egui::Painter,
    rect: egui::Rect,
    fill: egui::Color32,
    outline: egui::Stroke,
) {
    let pole = egui::Stroke::new((rect.width() * 0.1).max(1.5), egui::Color32::from_gray(235));
    let left = rect.left() + rect.width() * 0.2;
    painter.line_segment(
        [
            egui::pos2(left, rect.top()),
            egui::pos2(left, rect.bottom()),
        ],
        pole,
    );
    let flag = vec![
        egui::pos2(left, rect.top()),
        egui::pos2(rect.right(), rect.top() + rect.height() * 0.28),
        egui::pos2(left, rect.top() + rect.height() * 0.56),
    ];
    painter.add(egui::Shape::convex_polygon(flag, fill, outline));
}

/// Largest touch target per star or flag at 100 % control size (design 13.6).
pub(crate) const TOUCH_SLOT: f32 = 44.0;
const TOUCH_MIN_SLOT: f32 = 16.0;
const TOUCH_GAP: f32 = 4.0;
const TOUCH_BACKING: egui::Color32 = egui::Color32::from_black_alpha(110);
/// Inset from the right and top edges of a docked or detached preview.
pub(crate) const TOUCH_PANE_MARGIN: egui::Vec2 = egui::vec2(10.0, 20.0);

/// Tap targets of the touch rating rows (design 13.6): stars 1-5 on row 1, Keep on row 2
/// under the 5 star. Slots shrink to fit a narrow viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TouchRows {
    pub(crate) stars: [egui::Rect; 5],
    pub(crate) keep: egui::Rect,
}

impl TouchRows {
    /// `margin` is the inset from the right and top edges (fullscreen keeps the rows out of
    /// the band that reveals its panels). `scale` is the **Touch control size** setting
    /// (1.0 = 100 %); it changes the largest slot and the gap, never the narrow-pane fit.
    pub(crate) fn new(viewer: egui::Rect, margin: egui::Vec2, scale: f32) -> Self {
        let gap = TOUCH_GAP * scale;
        let slot = ((viewer.width() - 2.0 * margin.x - 4.0 * gap) / 5.0)
            .clamp(TOUCH_MIN_SLOT, (TOUCH_SLOT * scale).max(TOUCH_MIN_SLOT));
        let right = viewer.right() - margin.x;
        let top = viewer.top() + margin.y;
        let at = |column: usize, row: usize| {
            let column_from_right = (4 - column) as f32;
            let max_x = right - column_from_right * (slot + gap);
            let min_y = top + row as f32 * (slot + gap);
            egui::Rect::from_min_size(egui::pos2(max_x - slot, min_y), egui::vec2(slot, slot))
        };
        Self {
            stars: std::array::from_fn(|index| at(index, 0)),
            keep: at(4, 1),
        }
    }
}

/// Paints the touch rows: every star shows its number; only the current rating's star is
/// filled. `active` false dims the rows (no editable target).
pub(crate) fn paint_touch_rows(
    painter: &egui::Painter,
    rows: &TouchRows,
    rating: u8,
    tagged: bool,
    active: bool,
) {
    let dim = |colour: egui::Color32| {
        if active {
            colour
        } else {
            colour.gamma_multiply(0.45)
        }
    };
    for (index, slot) in rows.stars.iter().enumerate() {
        let value = index as u8 + 1;
        let radius = slot.width() * 0.48;
        let colour = rating_colour(value);
        let set = value == rating;
        let (fill, outline, number) = if set {
            (
                colour,
                egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160)),
                number_colour(value),
            )
        } else {
            (TOUCH_BACKING, egui::Stroke::new(2.0, dim(colour)), colour)
        };
        paint_star(painter, slot.center(), radius, dim(fill), outline);
        painter.text(
            slot.center() + egui::vec2(0.0, radius * 0.08),
            egui::Align2::CENTER_CENTER,
            value.to_string(),
            egui::FontId::proportional(radius * 0.9),
            dim(number),
        );
    }
    let flag = rows.keep.shrink(rows.keep.width() * 0.12);
    painter.rect_filled(rows.keep, 6.0, dim(TOUCH_BACKING));
    if tagged {
        paint_flag(painter, flag, dim(KEEP_GREEN));
    } else {
        paint_flag_outlined(
            painter,
            flag,
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(2.0, dim(KEEP_GREEN)),
        );
    }
}

/// Stars and Keep in the top-right corner of `rect`, inset so a frame never hides them.
pub(crate) fn paint_corner_marks(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    rating: u8,
    tagged: bool,
) {
    let inset = radius + 6.0;
    let star = egui::pos2(rect.right() - inset, rect.top() + inset);
    paint_rating(painter, star, radius, rating);
    if tagged {
        let right = if rating == 0 {
            star.x + radius
        } else {
            star.x - radius - 6.0
        };
        let size = radius * 1.6;
        let flag = egui::Rect::from_min_max(
            egui::pos2(right - size * 0.8, star.y - size / 2.0),
            egui::pos2(right, star.y + size / 2.0),
        );
        paint_flag(painter, flag, KEEP_GREEN);
    }
}

pub(crate) fn paint_group_marks(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    members: turbocull_core::review::SelectionSummary,
) {
    let rating = members
        .rating_counts
        .iter()
        .rposition(|&count| count > 0)
        .unwrap_or(0) as u8;
    paint_corner_marks(painter, rect, radius, rating, members.tagged > 0);
    let right = rect.right() - radius - 6.0;
    let label = |x| {
        let center = egui::pos2(x, rect.top() + 2.0 * radius + 12.0);
        painter.rect_filled(
            egui::Rect::from_center_size(center, egui::vec2(20.0, 13.0)),
            2.0,
            egui::Color32::BLACK,
        );
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            "All",
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
    };
    if rating > 0 && members.rating_counts[0] == 0 {
        label(right);
    }
    if members.tagged > 0 && members.tagged == members.found {
        label(if rating > 0 {
            right - 2.0 * radius - 6.0
        } else {
            right
        });
    }
}

/// A warning label in the bottom-left corner of `rect` (design 5.7: HDR HEIF badge).
pub(crate) fn paint_warning(painter: &egui::Painter, rect: egui::Rect, text: &str) {
    let galley = painter.layout(
        format!("\u{26a0} {text}"),
        egui::FontId::proportional(13.0 * crate::appearance::text_scale(painter.ctx())),
        egui::Color32::BLACK,
        (rect.width() - 24.0).max(40.0),
    );
    let at = egui::pos2(rect.left() + 12.0, rect.bottom() - 12.0 - galley.size().y);
    painter.rect_filled(
        egui::Rect::from_min_size(at, galley.size()).expand(5.0),
        4.0,
        egui::Color32::from_rgb(250, 204, 21),
    );
    painter.galley(at, galley, egui::Color32::BLACK);
}

/// A clickable rating or Keep swatch for menus, highlighted when `selected`.
pub(crate) fn swatch(
    ui: &mut egui::Ui,
    selected: bool,
    hover: &str,
    paint: impl FnOnce(&egui::Painter, egui::Rect),
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 24.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, hover)
    });
    if selected {
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    paint(ui.painter(), rect.shrink(3.0));
    response.on_hover_text(hover)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_badges_include_later_members_and_mark_each_all_state() {
        let context = egui::Context::default();
        for (first, expected) in [
            ((0, false), vec!["5"]),
            ((0, true), vec!["5", "All"]),
            ((3, false), vec!["5", "All"]),
            ((3, true), vec!["5", "All", "All"]),
        ] {
            let mut members = turbocull_core::review::SelectionSummary::default();
            members.add(first.0, first.1);
            members.add(5, true);
            let mut output = context.run_ui(Default::default(), |ui| {
                paint_group_marks(
                    ui.painter(),
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(120.0)),
                    10.0,
                    members,
                );
            });
            output.textures_delta.clear();
            assert!(output.shapes.iter().any(
                |item| matches!(&item.shape, egui::Shape::Path(path) if path.fill == KEEP_GREEN)
            ));
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            assert_eq!(labels, expected);
        }
    }

    #[test]
    fn touch_rows_sit_below_the_corner_with_keep_under_the_five_star() {
        let viewer = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(1200.0, 800.0));
        let rows = TouchRows::new(viewer, TOUCH_PANE_MARGIN, 1.0);
        for slot in rows.stars.iter().chain([&rows.keep]) {
            assert_eq!(slot.width(), TOUCH_SLOT);
            assert!(viewer.contains_rect(*slot));
        }
        assert!(
            rows.stars[0].top() > viewer.top() + 10.0,
            "inset below the corner"
        );
        assert!(rows.stars[4].right() < viewer.right());
        for pair in rows.stars.windows(2) {
            assert!(
                pair[0].right() < pair[1].left(),
                "left to right, no overlap"
            );
            assert_eq!(pair[0].top(), pair[1].top());
        }
        assert_eq!(rows.keep.center().x, rows.stars[4].center().x);
        assert!(rows.keep.top() > rows.stars[4].bottom());
    }

    #[test]
    fn touch_rows_shrink_to_fit_a_narrow_pane() {
        let narrow = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(160.0, 300.0));
        let rows = TouchRows::new(narrow, TOUCH_PANE_MARGIN, 1.0);
        assert!(rows.stars[0].width() < TOUCH_SLOT);
        assert!(rows.stars[0].left() >= narrow.left());
        let tiny = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(20.0, 300.0));
        assert_eq!(
            TouchRows::new(tiny, TOUCH_PANE_MARGIN, 1.0).stars[0].width(),
            TOUCH_MIN_SLOT
        );
    }

    #[test]
    fn touch_rows_follow_the_control_size_and_still_fit_the_pane() {
        let viewer = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
        let large = TouchRows::new(viewer, TOUCH_PANE_MARGIN, 2.5);
        assert_eq!(large.stars[0].width(), TOUCH_SLOT * 2.5);
        assert!(viewer.contains_rect(large.stars[0]) && viewer.contains_rect(large.keep));
        let small = TouchRows::new(viewer, TOUCH_PANE_MARGIN, 0.5);
        assert_eq!(small.stars[0].width(), TOUCH_SLOT * 0.5);
        // A large size still shrinks to a narrow preview pane.
        let narrow = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 600.0));
        let fitted = TouchRows::new(narrow, TOUCH_PANE_MARGIN, 3.0);
        assert!(fitted.stars[0].left() >= narrow.left());
        assert!(fitted.stars[0].width() < TOUCH_SLOT * 3.0);
    }
}
