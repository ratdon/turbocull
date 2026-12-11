//! Current-photo zoom and inspection sizing (design Section 5.3). Geometry is expressed in
//! oriented embedded-preview pixels, never in texture pixels, so replacing the displayed
//! texture with a sharper one cannot move, crop or rescale the view.

use crate::export::fit_within;
use crate::settings::sizing::SizingPolicy;
use crate::settings::viewer::InitialView;

/// Provisional bound for the one retained inspection image (RGBA bytes) until Phase 3
/// profiling; a 7680 x 5120 preview needs 150 MiB.
pub const DEFAULT_INSPECTION_BYTES: u64 = 192 * 1024 * 1024;
/// Deepest zoom: this many physical screen pixels per preview pixel.
pub const MAX_PIXEL_ZOOM: f32 = 8.0;

/// Magnification multiplier for `fraction` of one zoom step of `step_percent` (design
/// Section 5.3 item 5): buttons use 1, keys 1/2, one wheel notch 1/4, and a negative fraction
/// zooms out. Fractions compose, so two half steps make one full step on any preview size.
pub fn zoom_multiplier(step_percent: u16, fraction: f32) -> f32 {
    let step = 1.0 + f32::from(step_percent) / 100.0;
    if fraction.is_finite() {
        step.powf(fraction)
    } else {
        1.0
    }
}

/// A viewer area in points showing an oriented preview of `source` pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    viewport: [f32; 2],
    source: [f32; 2],
    pixels_per_point: f32,
}

impl View {
    /// `None` unless every dimension and the display scale are finite and positive.
    pub fn new(viewport: [f32; 2], source: [u32; 2], pixels_per_point: f32) -> Option<Self> {
        let source = [source[0] as f32, source[1] as f32];
        let positive = |value: f32| value.is_finite() && value > 0.0;
        (viewport.into_iter().all(positive)
            && source.into_iter().all(positive)
            && positive(pixels_per_point))
        .then_some(Self {
            viewport,
            source,
            pixels_per_point,
        })
    }

    /// Points per preview pixel when the whole photo fits; a small preview is not enlarged
    /// beyond one point per pixel.
    pub fn fit_scale(&self) -> f32 {
        (self.viewport[0] / self.source[0])
            .min(self.viewport[1] / self.source[1])
            .min(1.0)
    }

    /// Zoom factor (relative to fit) at which one preview pixel covers one physical pixel;
    /// below 1 when a small preview fits at more than 100 % on a high-density display.
    pub fn actual_pixels_factor(&self) -> f32 {
        1.0 / (self.pixels_per_point * self.fit_scale())
    }

    /// Zoom factor showing `percent` of preview pixels.
    pub fn percent_factor(&self, percent: f32) -> f32 {
        self.actual_pixels_factor() * percent / 100.0
    }

    /// Smallest zoom: the fitted photo, or 100 % where that is smaller.
    pub fn min_factor(&self) -> f32 {
        self.actual_pixels_factor().min(1.0)
    }

    pub fn max_factor(&self) -> f32 {
        (MAX_PIXEL_ZOOM / (self.pixels_per_point * self.fit_scale())).max(1.0)
    }

    fn image_size(&self, factor: f32) -> [f32; 2] {
        let scale = self.fit_scale() * factor;
        [self.source[0] * scale, self.source[1] * scale]
    }
}

/// Zoom level (1 = fit) and the preview point, as a 0-1 fraction of each side, at the
/// centre of the viewer. The default is the fitted, centred photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    factor: f32,
    center: [f32; 2],
}

impl Default for Zoom {
    fn default() -> Self {
        Self::FIT
    }
}

impl Zoom {
    pub const FIT: Self = Self {
        factor: 1.0,
        center: [0.5, 0.5],
    };

    pub fn factor(&self) -> f32 {
        self.factor
    }

    pub fn center(&self) -> [f32; 2] {
        self.center
    }

    pub fn is_fit(&self) -> bool {
        self.factor <= 1.0
    }

    /// How a newly displayed photo first appears (design Section 5.3 item 6), centred and
    /// within the zoom limits; `fixed_percent` is used by [`InitialView::Fixed`].
    pub fn initial(view: &View, initial: InitialView, fixed_percent: u16) -> Self {
        let width = view.viewport[0] / view.source[0];
        let height = view.viewport[1] / view.source[1];
        let fit = view.fit_scale();
        let factor = match initial {
            InitialView::BestFit => view.min_factor(),
            InitialView::FitWindow => width.min(height) / fit,
            InitialView::FitWidth => width / fit,
            InitialView::FitHeight => height / fit,
            InitialView::Fill => width.max(height) / fit,
            InitialView::Actual => view.actual_pixels_factor(),
            InitialView::Fixed => view.percent_factor(f32::from(fixed_percent)),
        };
        let mut zoom = Self::FIT;
        zoom.zoom_to(view, factor, None);
        zoom
    }

    /// True when the magnification is `factor` (within rounding).
    pub fn is_at(&self, view: &View, factor: f32) -> bool {
        let target = factor.clamp(view.min_factor(), view.max_factor());
        (self.factor - target).abs() <= target * 1e-4
    }

    /// Magnification in percent of preview pixels (100 = one preview pixel per physical pixel).
    pub fn percent(&self, view: &View) -> f32 {
        self.factor * view.fit_scale() * view.pixels_per_point * 100.0
    }

    /// Sets the zoom factor, keeping the preview point under `anchor` (viewer points from its
    /// top-left; `None` is the viewer centre) in place.
    pub fn zoom_to(&mut self, view: &View, factor: f32, anchor: Option<[f32; 2]>) {
        if !factor.is_finite() {
            return;
        }
        let anchor = anchor.unwrap_or([view.viewport[0] / 2.0, view.viewport[1] / 2.0]);
        let before = view.image_size(self.factor);
        let factor = factor.clamp(view.min_factor(), view.max_factor());
        let after = view.image_size(factor);
        for axis in 0..2 {
            let offset = anchor[axis] - view.viewport[axis] / 2.0;
            let point = self.center[axis] + offset / before[axis];
            self.center[axis] = point - offset / after[axis];
        }
        self.factor = factor;
        self.clamp(view);
    }

    /// Multiplies the zoom by `step` around `anchor`.
    pub fn zoom_by(&mut self, view: &View, step: f32, anchor: Option<[f32; 2]>) {
        self.zoom_to(view, self.factor * step, anchor);
    }

    /// Moves the photo with the pointer by `delta` points.
    pub fn pan(&mut self, view: &View, delta: [f32; 2]) {
        let size = view.image_size(self.factor);
        for axis in 0..2 {
            if delta[axis].is_finite() {
                self.center[axis] -= delta[axis] / size[axis];
            }
        }
        self.clamp(view);
    }

    /// Moves the visible area by `percent` of its size towards `direction` (-1, 0 or 1 per
    /// axis; left/up negative). A photo that fits on an axis does not move on it.
    pub fn pan_step(&mut self, view: &View, direction: [f32; 2], percent: u8) {
        let share = f32::from(percent) / 100.0;
        self.pan(
            view,
            [
                -direction[0] * view.viewport[0] * share,
                -direction[1] * view.viewport[1] * share,
            ],
        );
    }

    /// Keeps the zoom within limits and the photo covering the viewer where it is larger,
    /// centred where it is smaller.
    pub fn clamp(&mut self, view: &View) {
        let min = view.min_factor();
        // Rounding from step products (1.25 x 0.8) must land back on the smallest size.
        if self.factor < min * (1.0 + 1e-5) {
            self.factor = min;
        }
        self.factor = self.factor.clamp(min, view.max_factor());
        let size = view.image_size(self.factor);
        for ((center, size), viewport) in self.center.iter_mut().zip(size).zip(view.viewport) {
            if size <= viewport {
                *center = 0.5;
            } else {
                let half = viewport / (2.0 * size);
                *center = center.clamp(half, 1.0 - half);
            }
        }
    }

    /// Top-left position and size of the whole photo in viewer points; the caller clips it.
    pub fn image_rect(&self, view: &View) -> ([f32; 2], [f32; 2]) {
        let size = view.image_size(self.factor);
        let min = [
            view.viewport[0] / 2.0 - self.center[0] * size[0],
            view.viewport[1] / 2.0 - self.center[1] * size[1],
        ];
        (min, size)
    }

    /// Physical pixels the whole photo covers at this zoom, at most the preview itself.
    pub fn needed_pixels(&self, view: &View) -> [u32; 2] {
        let size = view.image_size(self.factor);
        let mut needed = [0; 2];
        for axis in 0..2 {
            let pixels = (size[axis] * view.pixels_per_point).ceil();
            needed[axis] = (pixels as u32).clamp(1, view.source[axis] as u32);
        }
        needed
    }
}

/// What asks for more detail than the skim preview.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Triggers {
    /// The photo stayed displayed for the inspection dwell time.
    pub dwelled: bool,
    /// The user zoomed in beyond fit.
    pub zoomed: bool,
    /// The user asked for full preview detail.
    pub full_preview: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InspectionLimits {
    /// Largest texture side the display adapter accepts.
    pub max_side: u32,
    /// Largest RGBA image, see [`DEFAULT_INSPECTION_BYTES`].
    pub max_bytes: u64,
}

/// Size of the one inspection image for an oriented `source` preview, or `None` when nothing
/// asks for one. `needed` is [`Zoom::needed_pixels`]. The result never exceeds the preview or
/// the limits; callers request it only when it is larger than the image already shown.
pub fn inspection_size(
    policy: SizingPolicy,
    source: [u32; 2],
    needed: [u32; 2],
    triggers: Triggers,
    limits: InspectionLimits,
) -> Option<[u32; 2]> {
    if source.contains(&0) {
        return None;
    }
    let mut candidates = Vec::with_capacity(3);
    if triggers.zoomed || (triggers.dwelled && policy == SizingPolicy::Adaptive) {
        candidates.push(decode_step(source, needed));
    }
    if triggers.dwelled {
        match policy {
            SizingPolicy::Adaptive => {}
            SizingPolicy::FixedPixels { width, height } => {
                candidates.push(fit_box(source, [u32::from(width), u32::from(height)]));
            }
            SizingPolicy::Fraction(percent) => {
                candidates.push(source.map(|side| {
                    ((u64::from(side) * u64::from(percent.min(100)) + 50) / 100).max(1) as u32
                }));
            }
            SizingPolicy::FullPreview => candidates.push(source),
        }
    }
    if triggers.full_preview {
        candidates.push(source);
    }
    candidates
        .into_iter()
        .max_by_key(|size| u64::from(size[0]) * u64::from(size[1]))
        .map(|size| within_limits(size, limits))
}

/// True when `target` has more pixels than `shown` along either side.
pub fn is_upgrade(target: [u32; 2], shown: [u32; 2]) -> bool {
    target[0] > shown[0] || target[1] > shown[1]
}

/// The smallest JPEG DCT scale (1/8, 1/4, 1/2, 1) of `source` covering `needed`, so zoom
/// requests decode without a resize and change size only a few times.
fn decode_step(source: [u32; 2], needed: [u32; 2]) -> [u32; 2] {
    for denominator in [8, 4, 2] {
        let scaled = source.map(|side| side.div_ceil(denominator));
        if scaled[0] >= needed[0] && scaled[1] >= needed[1] {
            return scaled;
        }
    }
    source
}

fn fit_box(source: [u32; 2], limit: [u32; 2]) -> [u32; 2] {
    if source[0] <= limit[0] && source[1] <= limit[1] {
        return source;
    }
    let (width, height) = (u64::from(source[0]), u64::from(source[1]));
    let (box_width, box_height) = (u64::from(limit[0]), u64::from(limit[1]));
    if width * box_height >= height * box_width {
        let scaled = (height * box_width + width / 2) / width;
        [limit[0], scaled.clamp(1, height) as u32]
    } else {
        let scaled = (width * box_height + height / 2) / height;
        [scaled.clamp(1, width) as u32, limit[1]]
    }
}

/// Fits an oriented preview to the texture and RGBA byte limits.
pub fn within_limits(size: [u32; 2], limits: InspectionLimits) -> [u32; 2] {
    let (width, height) = fit_within(size[0], size[1], limits.max_side.max(1));
    let bytes = u64::from(width) * u64::from(height) * 4;
    if bytes <= limits.max_bytes {
        return [width, height];
    }
    let scale = (limits.max_bytes as f64 / bytes as f64).sqrt();
    let shrink = |side: u32| ((f64::from(side) * scale).floor() as u32).max(1);
    [shrink(width), shrink(height)]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: InspectionLimits = InspectionLimits {
        max_side: 8192,
        max_bytes: DEFAULT_INSPECTION_BYTES,
    };

    fn view() -> View {
        // A 3000 x 2000 preview in an 800 x 400 point viewer on a 2x display.
        View::new([800.0, 400.0], [3000, 2000], 2.0).unwrap()
    }

    fn close(left: [f32; 2], right: [f32; 2]) -> bool {
        (left[0] - right[0]).abs() < 1e-3 && (left[1] - right[1]).abs() < 1e-3
    }

    #[test]
    fn views_need_positive_finite_sizes() {
        assert!(View::new([0.0, 400.0], [3000, 2000], 1.0).is_none());
        assert!(View::new([800.0, 400.0], [3000, 0], 1.0).is_none());
        assert!(View::new([800.0, f32::NAN], [3000, 2000], 1.0).is_none());
        assert!(View::new([800.0, 400.0], [3000, 2000], 0.0).is_none());
        let small = View::new([800.0, 400.0], [40, 20], 1.0).unwrap();
        assert_eq!(small.fit_scale(), 1.0, "a small preview is not enlarged");
        assert_eq!(small.actual_pixels_factor(), 1.0);
    }

    #[test]
    fn fit_and_actual_pixels_follow_the_display_scale() {
        let view = view();
        assert!((view.fit_scale() - 0.2).abs() < 1e-6);
        let mut zoom = Zoom::FIT;
        assert!((zoom.percent(&view) - 40.0).abs() < 1e-3);
        assert_eq!(zoom.needed_pixels(&view), [1200, 800]);
        zoom.zoom_to(&view, view.actual_pixels_factor(), None);
        assert!((zoom.percent(&view) - 100.0).abs() < 1e-3);
        assert_eq!(zoom.needed_pixels(&view), [3000, 2000]);
        zoom.zoom_to(&view, 1_000.0, None);
        assert!((zoom.percent(&view) - MAX_PIXEL_ZOOM * 100.0).abs() < 1e-2);
        assert_eq!(
            zoom.needed_pixels(&view),
            [3000, 2000],
            "never above the preview"
        );
        zoom.zoom_to(&view, 0.1, None);
        assert_eq!(zoom, Zoom::FIT);
        zoom.zoom_to(&view, f32::NAN, None);
        assert_eq!(zoom, Zoom::FIT);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer_and_panning_stays_inside() {
        let view = view();
        let mut zoom = Zoom::FIT;
        // Fitted image: 600 x 400 points centred, from x = 100.
        let (min, size) = zoom.image_rect(&view);
        assert!(close(min, [100.0, 0.0]) && close(size, [600.0, 400.0]));
        let anchor = [250.0, 100.0];
        let point = |zoom: &Zoom| {
            let (min, size) = zoom.image_rect(&view);
            [
                (anchor[0] - min[0]) / size[0],
                (anchor[1] - min[1]) / size[1],
            ]
        };
        let before = point(&zoom);
        zoom.zoom_to(&view, 4.0, Some(anchor));
        assert!(close(point(&zoom), before), "{:?}", zoom);
        zoom.pan(&view, [100_000.0, 100_000.0]);
        let (min, size) = zoom.image_rect(&view);
        assert!(
            close(min, [0.0, 0.0]),
            "clamped to the top-left edge: {min:?}"
        );
        zoom.pan(&view, [-100_000.0, -100_000.0]);
        let (min, _) = zoom.image_rect(&view);
        assert!(close([min[0] + size[0], min[1] + size[1]], [800.0, 400.0]));
        // Width 2400 points fills the 800-point viewer; at factor 1.2 the width (720) is
        // smaller, so that axis re-centres.
        zoom.zoom_to(&view, 1.2, None);
        assert!((zoom.center()[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn zoom_steps_multiply_the_magnification_in_button_key_and_wheel_ratios() {
        let button = zoom_multiplier(25, 1.0);
        assert!((button - 1.25).abs() < 1e-6);
        let key = zoom_multiplier(25, 0.5);
        let notch = zoom_multiplier(25, 0.25);
        assert!(
            (key * key - button).abs() < 1e-5,
            "two key steps make one button step"
        );
        assert!((notch.powi(4) - button).abs() < 1e-5);
        assert!((zoom_multiplier(25, -1.0) * button - 1.0).abs() < 1e-6);
        assert_eq!(zoom_multiplier(25, f32::NAN), 1.0);
        // The same step changes a small and a very large preview by the same ratio.
        for source in [[4000, 3000], [12_000, 9_000]] {
            let view = View::new([800.0, 600.0], source, 1.0).unwrap();
            let mut zoom = Zoom::FIT;
            zoom.zoom_by(&view, button, None);
            let before = zoom.percent(&view);
            zoom.zoom_by(&view, button, Some([10.0, 10.0]));
            assert!((zoom.percent(&view) / before - 1.25).abs() < 1e-4);
        }
    }

    #[test]
    fn initial_views_frame_landscape_and_portrait_photos() {
        // 800 x 400 point viewer at 1x.
        let landscape = View::new([800.0, 400.0], [3000, 2000], 1.0).unwrap();
        let portrait = View::new([800.0, 400.0], [2000, 3000], 1.0).unwrap();
        let size = |view: &View, initial| {
            let zoom = Zoom::initial(view, initial, 50);
            let (min, size) = zoom.image_rect(view);
            assert!(
                (min[0] + size[0] / 2.0 - 400.0).abs() < 1e-2
                    && (min[1] + size[1] / 2.0 - 200.0).abs() < 1e-2,
                "{initial:?} is centred"
            );
            size
        };
        assert!(close(
            size(&landscape, InitialView::BestFit),
            [600.0, 400.0]
        ));
        assert!(close(
            size(&landscape, InitialView::FitWindow),
            [600.0, 400.0]
        ));
        assert!(close(
            size(&landscape, InitialView::FitHeight),
            [600.0, 400.0]
        ));
        assert!(close(
            size(&landscape, InitialView::FitWidth),
            [800.0, 533.333]
        ));
        assert!(close(size(&landscape, InitialView::Fill), [800.0, 533.333]));
        assert!(close(
            size(&landscape, InitialView::Actual),
            [3000.0, 2000.0]
        ));
        assert!(close(
            size(&landscape, InitialView::Fixed),
            [1500.0, 1000.0]
        ));
        assert!(close(
            size(&portrait, InitialView::BestFit),
            [266.667, 400.0]
        ));
        assert!(close(
            size(&portrait, InitialView::FitWidth),
            [800.0, 1200.0]
        ));
        assert!(close(
            size(&portrait, InitialView::FitHeight),
            [266.667, 400.0]
        ));
        assert!(close(size(&portrait, InitialView::Fill), [800.0, 1200.0]));

        // A small preview: Best fit never enlarges, Fit to window does (within 800 %), and
        // on a 2x display Best fit is 100 %, not 200 %.
        let small = View::new([800.0, 400.0], [100, 50], 1.0).unwrap();
        assert!(close(size(&small, InitialView::BestFit), [100.0, 50.0]));
        assert!(close(size(&small, InitialView::FitWindow), [800.0, 400.0]));
        let dense = View::new([800.0, 400.0], [100, 50], 2.0).unwrap();
        let best = Zoom::initial(&dense, InitialView::BestFit, 100);
        assert!((best.percent(&dense) - 100.0).abs() < 1e-3);
        assert!(best.is_at(&dense, dense.actual_pixels_factor()));
        let fitted = Zoom::initial(&dense, InitialView::FitWindow, 100);
        assert!(
            (fitted.percent(&dense) - 800.0).abs() < 1e-2,
            "limited to 800 %"
        );
        let mut out = best;
        out.zoom_by(&dense, 0.5, None);
        assert_eq!(out, best, "nothing smaller than 100 % or fit");
    }

    #[test]
    fn keyboard_pans_move_the_visible_area_and_nothing_at_fit() {
        let view = view();
        let mut zoom = Zoom::FIT;
        zoom.pan_step(&view, [1.0, 0.0], 10);
        assert_eq!(zoom, Zoom::FIT, "nothing to pan at fit");
        zoom.zoom_to(&view, 4.0, None);
        let (before, size) = zoom.image_rect(&view);
        zoom.pan_step(&view, [1.0, 0.0], 10);
        let (after, _) = zoom.image_rect(&view);
        assert!(close(after, [before[0] - 80.0, before[1]]), "{after:?}");
        zoom.pan_step(&view, [0.0, -1.0], 10);
        let (up, _) = zoom.image_rect(&view);
        assert!(close(up, [after[0], after[1] + 40.0]));
        for _ in 0..100 {
            zoom.pan_step(&view, [-1.0, -1.0], 100);
        }
        let (corner, _) = zoom.image_rect(&view);
        assert!(close(corner, [0.0, 0.0]), "stays inside: {corner:?}");
        assert!(size[0] > 800.0);
    }

    #[test]
    fn dwell_and_zoom_request_only_useful_bounded_detail() {
        let source = [3000, 2000];
        let at_fit = Zoom::FIT.needed_pixels(&view());
        let size = |policy, triggers| inspection_size(policy, source, at_fit, triggers, LIMITS);
        assert_eq!(size(SizingPolicy::Adaptive, Triggers::default()), None);
        let dwell = Triggers {
            dwelled: true,
            ..Triggers::default()
        };
        // Adaptive at fit needs 1200 x 800: the half-scale decode step covers it.
        assert_eq!(size(SizingPolicy::Adaptive, dwell), Some([1500, 1000]));
        assert!(!is_upgrade([1500, 1000], [2048, 1365]));
        assert_eq!(
            size(
                SizingPolicy::FixedPixels {
                    width: 2400,
                    height: 2400
                },
                dwell
            ),
            Some([2400, 1600])
        );
        assert_eq!(size(SizingPolicy::Fraction(30), dwell), Some([900, 600]));
        assert_eq!(size(SizingPolicy::FullPreview, dwell), Some(source));
        let full = Triggers {
            full_preview: true,
            ..Triggers::default()
        };
        assert_eq!(size(SizingPolicy::Fraction(30), full), Some(source));

        let mut zoom = Zoom::FIT;
        zoom.zoom_to(&view(), 2.0, None);
        let needed = zoom.needed_pixels(&view());
        assert_eq!(needed, [2400, 1600]);
        let zoomed = Triggers {
            zoomed: true,
            ..Triggers::default()
        };
        assert_eq!(
            inspection_size(SizingPolicy::Fraction(30), source, needed, zoomed, LIMITS),
            Some(source),
            "zoom needs more than half scale, so the full preview"
        );
        assert!(is_upgrade(source, [2048, 1365]));

        let small = InspectionLimits {
            max_side: 2048,
            max_bytes: DEFAULT_INSPECTION_BYTES,
        };
        assert_eq!(
            inspection_size(SizingPolicy::Adaptive, source, needed, zoomed, small),
            Some([2048, 1365])
        );
        let tight = InspectionLimits {
            max_side: 8192,
            max_bytes: 4 * 1000 * 1000,
        };
        let bounded =
            inspection_size(SizingPolicy::FullPreview, source, needed, dwell, tight).unwrap();
        assert!(u64::from(bounded[0]) * u64::from(bounded[1]) * 4 <= tight.max_bytes);
        assert!((f64::from(bounded[0]) / f64::from(bounded[1]) - 1.5).abs() < 0.01);
        assert_eq!(
            inspection_size(SizingPolicy::FullPreview, [0, 10], needed, dwell, LIMITS),
            None
        );
    }
}
