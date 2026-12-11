//! Headless pane and fullscreen-panel policy (design Section 13.1): side-pane width limits
//! that keep the grid usable, keyboard resize steps, edge proximity and auto-hide timing,
//! and the filmstrip's slice of the navigation sequence.
//!
//! Side-pane sizes are in text units (design 13.4): `unit` is one text unit in points, the
//! applied Body text size (13 at 100 %). The grid minimum holds tiles, not text, and stays
//! in points.

use std::ops::Range;
use std::time::{Duration, Instant};

use crate::db::ReviewablePhoto;
use crate::settings::layout::{InfoField, InfoFields, PanelMode};

/// Narrowest side pane, in text units.
pub const MIN_SIDE_PANE: f32 = 12.5;
/// Narrowest grid left between the side panes, in points.
pub const MIN_GRID: f32 = 200.0;
/// One keyboard resize step, in text units.
pub const PANE_STEP: f32 = 3.0;
/// First folder-browser width, in text units.
pub const DEFAULT_BROWSER_WIDTH: f32 = 18.5;
/// First preview-pane width, in text units.
pub const DEFAULT_PREVIEW_WIDTH: f32 = 40.0;
/// A fullscreen panel is revealed when the pointer comes this close to its edge.
pub const REVEAL_DISTANCE: f32 = 48.0;
/// At most this many filmstrip photos on each side of the displayed one.
pub const MAX_FILMSTRIP_EXTENT: usize = 10;

/// Allowed width of one side pane in points (`total` and `other_side` also in points): at
/// least `MIN_SIDE_PANE` text units, and at most what leaves the grid `MIN_GRID` beside the
/// other side pane. A window too small for both keeps the minimum.
pub fn side_pane_range(total: f32, other_side: f32, unit: f32) -> (f32, f32) {
    let min = MIN_SIDE_PANE * unit;
    let max = (total - other_side - MIN_GRID).max(min);
    (min, max)
}

/// Width in points after `steps` keyboard resize steps of `PANE_STEP` text units (negative
/// narrows), kept inside `range`.
pub fn step_width(width: f32, steps: i32, (min, max): (f32, f32), unit: f32) -> f32 {
    (width + steps as f32 * PANE_STEP * unit).clamp(min, max.max(min))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}

/// Whether `pointer` is inside the area and within `distance` of `edge`.
pub fn near_edge(
    pointer: [f32; 2],
    min: [f32; 2],
    max: [f32; 2],
    edge: Edge,
    distance: f32,
) -> bool {
    let inside = (min[0]..=max[0]).contains(&pointer[0]) && (min[1]..=max[1]).contains(&pointer[1]);
    inside
        && match edge {
            Edge::Top => pointer[1] - min[1] <= distance,
            Edge::Bottom => max[1] - pointer[1] <= distance,
            Edge::Left => pointer[0] - min[0] <= distance,
            Edge::Right => max[0] - pointer[0] <= distance,
        }
}

/// Visibility of one fullscreen panel. An auto-hiding panel shows while it is wanted
/// (pointer near or over it, or keyboard focus inside) and for `delay` afterwards.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Reveal {
    until: Option<Instant>,
}

impl Reveal {
    pub fn update(&mut self, mode: PanelMode, wanted: bool, now: Instant, delay: Duration) -> bool {
        match mode {
            PanelMode::Hidden => {
                self.until = None;
                false
            }
            PanelMode::Pinned => true,
            PanelMode::AutoHide if wanted => {
                self.until = Some(now + delay);
                true
            }
            PanelMode::AutoHide => self.until.is_some_and(|until| now < until),
        }
    }

    /// Time until an auto-hiding panel hides, so the caller can repaint then.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.until
            .filter(|until| now < *until)
            .map(|until| until - now)
    }
}

/// Positions shown in the filmstrip: up to `extent` (capped) each side of `current`, clipped
/// to the sequence.
pub fn filmstrip_range(len: usize, current: usize, extent: usize) -> Range<usize> {
    if current >= len {
        return 0..0;
    }
    let extent = extent.min(MAX_FILMSTRIP_EXTENT);
    current.saturating_sub(extent)..(current + extent + 1).min(len)
}

/// One info-bar value of `photo`, or `None` when it is unknown.
pub fn info_value(photo: &ReviewablePhoto, field: InfoField) -> Option<String> {
    let exposure = &photo.exposure;
    match field {
        InfoField::FileName => Some(photo.relative_path.clone()),
        // Without a recorded rename the current name is the original one.
        InfoField::OriginalName => Some(
            photo
                .original_filename
                .clone()
                .unwrap_or_else(|| photo.relative_path.clone()),
        ),
        InfoField::CaptureTime => photo.capture_time.as_deref().map(|time| {
            let time = exif_date_with_dashes(time);
            match &photo.capture_subsec {
                Some(subsec) => format!("{time}.{subsec}"),
                None => time,
            }
        }),
        InfoField::Camera => photo.camera_model.clone(),
        InfoField::Iso => exposure.iso.map(|iso| format!("ISO {iso}")),
        InfoField::Shutter => exposure.shutter_text().map(|value| format!("{value} s")),
        InfoField::Aperture => exposure.aperture_text().map(|value| format!("f/{value}")),
        InfoField::FocalLength => exposure
            .focal_length_text()
            .map(|value| format!("{value} mm")),
    }
}

/// `2026:09:30 09:00:00` -> `2026-09-30 09:00:00`; other text is kept as it is.
fn exif_date_with_dashes(time: &str) -> String {
    let bytes = time.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b':' && bytes[7] == b':' && time.is_char_boundary(10) {
        format!("{}-{}-{}", &time[..4], &time[5..7], &time[8..])
    } else {
        time.to_owned()
    }
}

/// Info-bar lines: the chosen known values in field order, split over at most `rows` rows of
/// equal length (the last may be shorter), separated by a tab within a row.
pub fn info_rows(photo: &ReviewablePhoto, fields: InfoFields, rows: u8) -> Vec<String> {
    let values: Vec<String> = fields
        .iter()
        .filter_map(|field| info_value(photo, field))
        .collect();
    if values.is_empty() {
        return Vec::new();
    }
    let per_row = values.len().div_ceil(usize::from(rows.max(1)));
    values.chunks(per_row).map(|row| row.join("\t")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::Exposure;

    #[test]
    fn side_panes_leave_the_grid_its_minimum_and_resize_in_steps() {
        let unit = 13.0;
        let min = MIN_SIDE_PANE * unit;
        assert_eq!(side_pane_range(1200.0, 300.0, unit), (min, 700.0));
        // A small window keeps the minimum instead of an impossible range.
        assert_eq!(side_pane_range(400.0, 300.0, unit), (min, min));
        let range = side_pane_range(1200.0, 300.0, unit);
        assert_eq!(step_width(500.0, 2, range, unit), 578.0);
        assert_eq!(step_width(500.0, 10, range, unit), 700.0);
        assert_eq!(step_width(200.0, -5, range, unit), min);
        assert_eq!(step_width(500.0, 1, (300.0, 200.0), unit), 300.0);
    }

    #[test]
    fn side_pane_minimum_and_step_follow_the_text_unit() {
        // 75, 100 and 200 % text; the grid minimum stays in points.
        for unit in [9.75, 13.0, 26.0] {
            let (min, max) = side_pane_range(2000.0, 300.0, unit);
            assert_eq!(min, MIN_SIDE_PANE * unit);
            assert_eq!(max, 2000.0 - 300.0 - MIN_GRID);
            let stepped = step_width(800.0, 1, (min, max), unit);
            assert!(
                (stepped - (800.0 + PANE_STEP * unit)).abs() < 1e-3,
                "{unit}"
            );
        }
    }

    #[test]
    fn panels_reveal_near_their_edge_and_hide_after_the_delay() {
        let (min, max) = ([0.0, 0.0], [1000.0, 800.0]);
        assert!(near_edge([500.0, 10.0], min, max, Edge::Top, 48.0));
        assert!(!near_edge([500.0, 60.0], min, max, Edge::Top, 48.0));
        assert!(near_edge([990.0, 400.0], min, max, Edge::Right, 48.0));
        assert!(near_edge([500.0, 790.0], min, max, Edge::Bottom, 48.0));
        assert!(near_edge([0.0, 400.0], min, max, Edge::Left, 48.0));
        assert!(!near_edge([1010.0, 400.0], min, max, Edge::Right, 48.0));

        let start = Instant::now();
        let delay = Duration::from_millis(1500);
        let mut reveal = Reveal::default();
        assert!(!reveal.update(PanelMode::AutoHide, false, start, delay));
        assert!(reveal.update(PanelMode::AutoHide, true, start, delay));
        let later = start + Duration::from_millis(1000);
        assert!(reveal.update(PanelMode::AutoHide, false, later, delay));
        assert_eq!(reveal.remaining(later), Some(Duration::from_millis(500)));
        assert!(!reveal.update(PanelMode::AutoHide, false, start + delay, delay));
        assert_eq!(reveal.remaining(start + delay), None);
        assert!(reveal.update(PanelMode::AutoHide, true, start, delay));
        assert!(reveal.update(PanelMode::Pinned, false, start + delay * 2, delay));
        assert!(!reveal.update(PanelMode::Hidden, true, start, delay));
        assert!(!reveal.update(PanelMode::AutoHide, false, start, delay));
        // Without a delay the panel shows only while wanted.
        assert!(reveal.update(PanelMode::AutoHide, true, start, Duration::ZERO));
        assert!(!reveal.update(PanelMode::AutoHide, false, start, Duration::ZERO));
    }

    #[test]
    fn the_filmstrip_is_clipped_around_the_displayed_photo() {
        assert_eq!(filmstrip_range(100, 50, 3), 47..54);
        assert_eq!(filmstrip_range(100, 1, 3), 0..5);
        assert_eq!(filmstrip_range(5, 4, 3), 1..5);
        assert_eq!(filmstrip_range(100, 50, 100), 40..61);
        assert_eq!(filmstrip_range(5, 5, 3), 0..0);
        assert_eq!(filmstrip_range(1, 0, 0), 0..1);
    }

    #[test]
    fn the_info_bar_joins_known_values_with_tabs_over_the_chosen_rows() {
        let mut photo = ReviewablePhoto {
            metadata_hash: "h".into(),
            relative_path: "B.ARW".into(),
            rating: 0,
            tagged: false,
            file_version: Vec::new(),
            capture_time: Some("2026:09:30 09:00:05".into()),
            capture_subsec: Some("12".into()),
            capture_offset: Some("+02:00".into()),
            camera_model: Some("ILCE-1".into()),
            exposure: Exposure::from_stored(Some(400), Some(2.8), Some(0.004), None),
            stack_id: None,
            original_filename: None,
        };
        let mut fields = InfoFields::default();
        fields.set(InfoField::Camera, true);
        // Default fields plus camera; the focal length is unknown and left out.
        assert_eq!(
            info_rows(&photo, fields, 1),
            ["B.ARW\t2026-09-30 09:00:05.12\tILCE-1\tISO 400\t1/250 s\tf/2.8"]
        );
        assert_eq!(
            info_rows(&photo, fields, 2),
            [
                "B.ARW\t2026-09-30 09:00:05.12\tILCE-1",
                "ISO 400\t1/250 s\tf/2.8"
            ]
        );
        assert_eq!(info_rows(&photo, fields, 4).len(), 3);
        photo.original_filename = Some("DSC001.ARW".into());
        photo.capture_time = Some("unknown".into());
        let mut names = InfoFields::default();
        for field in InfoField::ALL {
            names.set(field, false);
        }
        names.set(InfoField::OriginalName, true);
        names.set(InfoField::CaptureTime, true);
        names.set(InfoField::FileName, true);
        assert_eq!(
            info_rows(&photo, names, 1),
            ["B.ARW\tDSC001.ARW\tunknown.12"]
        );
        names.set(InfoField::OriginalName, false);
        names.set(InfoField::CaptureTime, false);
        names.set(InfoField::FileName, false);
        assert!(info_rows(&photo, names, 1).is_empty());
    }
}
