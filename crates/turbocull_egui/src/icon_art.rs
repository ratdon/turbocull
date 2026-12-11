//! The TurboCull application icon, drawn in code so every size is sharp and no image asset
//! or decoder is needed. `build.rs` includes this file to write the `.ico` embedded in the
//! Windows executable; the app uses it for the window icon. Uses only `core`/`std`.
//! Design: the owner's `icons/rated-stack.svg` card stack and speed trails, with the
//! shutter disc of `icons/turbo-shutter.svg` on the front card and a gold rating star.
//! Coordinates follow the SVGs: a 100 x 100 canvas; cards, disc and star are in a group
//! drawn with `skewX(-15) translate(20, 0)`.

use std::f32::consts::TAU;

/// Icon sizes written to the `.ico` file, smallest first.
pub const ICON_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const BLACK: [f32; 3] = [0.0, 0.0, 0.0];
const GOLD: [f32; 3] = hex(0xFFD700);
const TRAIL: [f32; 3] = hex(0xFF9933);
const BACK_CARD: [[f32; 3]; 2] = [hex(0x009FFD), hex(0x2A2A72)];
const FRONT_CARD: [[f32; 3]; 2] = [hex(0xFF3366), hex(0xFF9933)];
/// tan(15 degrees): the group's forward lean.
const SKEW: f32 = 0.267_949_2;
const SHIFT: f32 = 20.0;
/// Speed trails as `[left, top, width]`, 4 units high, outside the skewed group.
const TRAILS: [[f32; 3]; 3] = [[5.0, 35.0, 35.0], [15.0, 55.0, 25.0], [5.0, 75.0, 40.0]];
/// Cards as `[left, top, width, height]` in group coordinates.
const BACK_RECT: [f32; 4] = [25.0, 15.0, 50.0, 65.0];
const FRONT_RECT: [f32; 4] = [35.0, 25.0, 50.0, 65.0];
const DISC_CENTRE: [f32; 2] = [60.0, 48.0];
const DISC_RIM: f32 = 17.0;
const DISC_RADIUS: f32 = 15.5;
/// turbo-shutter.svg disc radius; its blade and aperture coordinates scale from it.
const SVG_DISC: f32 = 38.0;
const BLADE_POINTS: [[f32; 2]; 6] = [
    [30.0, 35.0],
    [60.0, 35.0],
    [75.0, 60.0],
    [60.0, 75.0],
    [30.0, 75.0],
    [15.0, 60.0],
];
const STAR_CENTRE: [f32; 2] = [60.0, 77.0];

const fn hex(rgb: u32) -> [f32; 3] {
    [
        ((rgb >> 16) & 0xFF) as f32 / 255.0,
        ((rgb >> 8) & 0xFF) as f32 / 255.0,
        (rgb & 0xFF) as f32 / 255.0,
    ]
}

/// Straight-alpha RGBA pixels of a `size` x `size` icon, rows top to bottom.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let samples = 4u32;
    let star = star_polygon(STAR_CENTRE, 11.0, 4.6);
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let mut sum = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let u = (column as f32 + (sx as f32 + 0.5) / samples as f32) / size as f32;
                    let v = (row as f32 + (sy as f32 + 0.5) / samples as f32) / size as f32;
                    let colour = sample(u * 100.0, v * 100.0, &star);
                    for (total, value) in sum.iter_mut().zip(colour) {
                        *total += value;
                    }
                }
            }
            let count = (samples * samples) as f32;
            let alpha = sum[3] / count;
            for channel in &sum[..3] {
                let straight = if alpha > 0.0 {
                    channel / count / alpha
                } else {
                    0.0
                };
                pixels.push((straight.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
            pixels.push((alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    pixels
}

/// Premultiplied colour at one point of the 100 x 100 canvas.
fn sample(x: f32, y: f32, star: &[[f32; 2]]) -> [f32; 4] {
    let mut out = [0.0f32; 4];
    for [left, top, width] in TRAILS {
        if in_rect(x, y, [left, top, width, 4.0], 2.0) {
            over(&mut out, TRAIL, 0.8 * ((x - left) / width).clamp(0.0, 1.0));
        }
    }
    // Inverse of the group transform skewX(-15) translate(20, 0).
    let gx = x + SKEW * y - SHIFT;
    if in_rect(gx, y, BACK_RECT, 5.0) {
        over(&mut out, diagonal(BACK_CARD, BACK_RECT, gx, y), 0.9);
    }
    if in_rect(gx, y, FRONT_RECT, 5.0) {
        over(&mut out, diagonal(FRONT_CARD, FRONT_RECT, gx, y), 1.0);
    }
    let (dx, dy) = (gx - DISC_CENTRE[0], y - DISC_CENTRE[1]);
    let radius = (dx * dx + dy * dy).sqrt();
    if radius <= DISC_RIM {
        over(&mut out, WHITE, 1.0);
    }
    if radius <= DISC_RADIUS {
        let bounds = [
            DISC_CENTRE[0] - DISC_RADIUS,
            DISC_CENTRE[1] - DISC_RADIUS,
            DISC_RADIUS * 2.0,
            DISC_RADIUS * 2.0,
        ];
        over(&mut out, diagonal(BACK_CARD, bounds, gx, y), 1.0);
        // Blade and aperture coordinates in turbo-shutter.svg space (disc centre 50, 50).
        let scale = DISC_RADIUS / SVG_DISC;
        let (sx, sy) = (50.0 + dx / scale, 50.0 + dy / scale);
        let on_blade = (0..6).any(|index| {
            let (a, b) = (BLADE_POINTS[index], BLADE_POINTS[(index + 1) % 6]);
            segment_distance([sx, sy], a, b) <= 2.0
        });
        if on_blade {
            over(&mut out, WHITE, 0.9);
        }
        if (sx - 45.0).powi(2) + (sy - 55.0).powi(2) <= 10.0 * 10.0 {
            over(&mut out, WHITE, 1.0);
        }
    }
    if inside(star, gx, y - 1.5) {
        over(&mut out, BLACK, 0.25);
    }
    if inside(star, gx, y) {
        over(&mut out, GOLD, 1.0);
    }
    out
}

/// SVG `linearGradient` from the top-left to the bottom-right of `rect` (bounding-box units).
fn diagonal(stops: [[f32; 3]; 2], rect: [f32; 4], x: f32, y: f32) -> [f32; 3] {
    let t = ((x - rect[0]) / rect[2] + (y - rect[1]) / rect[3]) / 2.0;
    mix(stops[0], stops[1], t.clamp(0.0, 1.0))
}

/// Point inside `[left, top, width, height]` with corner radius `radius`.
fn in_rect(x: f32, y: f32, rect: [f32; 4], radius: f32) -> bool {
    let half = [rect[2] / 2.0, rect[3] / 2.0];
    let qx = (x - rect[0] - half[0]).abs() - half[0] + radius;
    let qy = (y - rect[1] - half[1]).abs() - half[1] + radius;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius <= 0.0
}

fn segment_distance(point: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (abx, aby) = (b[0] - a[0], b[1] - a[1]);
    let (apx, apy) = (point[0] - a[0], point[1] - a[1]);
    let t = ((apx * abx + apy * aby) / (abx * abx + aby * aby)).clamp(0.0, 1.0);
    ((apx - abx * t).powi(2) + (apy - aby * t).powi(2)).sqrt()
}

fn over(out: &mut [f32; 4], colour: [f32; 3], alpha: f32) {
    for (value, source) in out.iter_mut().zip(colour) {
        *value = source * alpha + *value * (1.0 - alpha);
    }
    out[3] = alpha + out[3] * (1.0 - alpha);
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|index| a[index] + (b[index] - a[index]) * t)
}

fn star_polygon(centre: [f32; 2], outer: f32, inner: f32) -> Vec<[f32; 2]> {
    (0..10)
        .map(|index| {
            let radius = if index % 2 == 0 { outer } else { inner };
            let angle = -TAU / 4.0 + index as f32 * TAU / 10.0;
            [
                centre[0] + radius * angle.cos(),
                centre[1] + radius * angle.sin(),
            ]
        })
        .collect()
}

/// Even-odd point-in-polygon test.
fn inside(polygon: &[[f32; 2]], x: f32, y: f32) -> bool {
    let mut result = false;
    let mut previous = polygon[polygon.len() - 1];
    for &point in polygon {
        if (point[1] > y) != (previous[1] > y)
            && x < (previous[0] - point[0]) * (y - point[1]) / (previous[1] - point[1]) + point[0]
        {
            result = !result;
        }
        previous = point;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::icon_rgba;

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let start = ((y * size + x) * 4) as usize;
        [0, 1, 2, 3].map(|offset| rgba[start + offset])
    }

    #[test]
    fn the_icon_has_a_clear_background_a_blue_shutter_disc_and_a_gold_star() {
        let rgba = icon_rgba(100);
        assert_eq!(rgba.len(), 100 * 100 * 4);
        assert_eq!(pixel(&rgba, 100, 0, 0)[3], 0, "corner stays transparent");
        assert_eq!(pixel(&rgba, 100, 59, 77), [255, 215, 0, 255], "star centre");
        let [red, _, blue, alpha] = pixel(&rgba, 100, 70, 35);
        assert!(
            alpha == 255 && blue > 150 && red < 80,
            "disc above the blades"
        );
        let [red, _, _, alpha] = pixel(&rgba, 100, 72, 85);
        assert!(alpha == 255 && red == 255, "front card");
    }
}
