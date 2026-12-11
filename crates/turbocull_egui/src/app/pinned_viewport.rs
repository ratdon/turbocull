//! Bounded textures sampled from the displayed pin's full-resolution pixels.

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect};
use turbocull_core::rotation::QuarterTurns;

use super::pinned_upload::{PinnedUpload, UploadError, ViewerTexture};
use crate::DesktopApp;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Region {
    min: [usize; 2],
    max: [usize; 2],
    output: [usize; 2],
    upload_cap: Option<usize>,
}

impl Region {
    pub(crate) fn overview(source: [usize; 2], limit: usize, upload_cap: Option<usize>) -> Self {
        let mut region = Self {
            min: [0, 0],
            max: source,
            output: source,
            upload_cap,
        };
        region.bound_output(limit.min(1024), None);
        region
    }

    fn visible(
        source: [usize; 2],
        image: Rect,
        clip: Rect,
        turns: QuarterTurns,
        pixels_per_point: f32,
        limit: usize,
        spare: Option<u64>,
    ) -> Option<Self> {
        let visible = image.intersect(clip);
        if !visible.is_positive() || limit == 0 {
            return None;
        }
        let uv = |p: Pos2| (p - image.min) / image.size();
        let inverse = (0..(4 - turns.count()) % 4).fold(QuarterTurns::NONE, |t, _| t.clockwise());
        let bounds = turned_rect(
            Rect::from_min_max(uv(visible.min).to_pos2(), uv(visible.max).to_pos2()),
            inverse,
        );
        let lower = [bounds.min.x, bounds.min.y];
        let upper = [bounds.max.x, bounds.max.y];
        let source_edge = source.map(|side| side as f32);
        // Include one source texel outside the clip for linear filtering at the edge.
        let min = std::array::from_fn(|axis| {
            ((lower[axis] * source_edge[axis]).floor() as usize)
                .saturating_sub(1)
                .min(source[axis] - 1)
        });
        let max = std::array::from_fn(|axis| {
            ((upper[axis] * source_edge[axis]).ceil() as usize + 1)
                .clamp(min[axis] + 1, source[axis])
        });
        let draw_size = turns.turned([image.width(), image.height()]);
        let output = std::array::from_fn(|axis| {
            let edge = max[axis] - min[axis];
            (edge as f32 * draw_size[axis] * pixels_per_point / source_edge[axis])
                .ceil()
                .clamp(1.0, edge as f32) as usize
        });
        let mut region = Self {
            min,
            max,
            output,
            upload_cap: None,
        };
        region.bound_output(limit, spare);
        Some(region)
    }

    fn bound_output(&mut self, limit: usize, spare: Option<u64>) {
        const MAX_PIXELS: u64 = 8 * 1024 * 1024;
        let budget = spare.map_or(MAX_PIXELS, |bytes| (bytes / 16).clamp(1 << 20, MAX_PIXELS));
        let [w, h] = self.output.map(|edge| edge as f64);
        let limit = limit.min(self.upload_cap.unwrap_or(limit));
        let scale = (limit as f64 / w.max(h))
            .min((budget as f64 / (w * h)).sqrt())
            .min(1.0);
        self.output = [w, h].map(|edge| ((edge * scale).floor() as usize).max(1));
    }

    pub(crate) fn upload(
        mut self,
        gpu: &PinnedUpload,
        context: &egui::Context,
        pixels: &[u8],
        width: usize,
    ) -> Result<(ViewerTexture, Self, Option<String>), String> {
        let mut failure = None;
        loop {
            let color = self.color(pixels, width)?;
            match gpu.upload(context, "pinned-viewport", color) {
                Ok(texture) => return Ok((texture, self, failure)),
                Err(UploadError::Other(error)) => return Err(error),
                Err(UploadError::OutOfMemory(error)) => {
                    let side = self.output[0].max(self.output[1]);
                    if side == 1 {
                        return Err(format!(
                            "Cannot allocate a pinned viewport texture on the viewer GPU: {error}"
                        ));
                    }
                    failure = Some(error);
                    self.upload_cap = Some(side / 2);
                    self.bound_output(side, None);
                }
            }
        }
    }

    pub(crate) fn color(self, pixels: &[u8], width: usize) -> Result<ColorImage, String> {
        let [w, h] = self.output;
        let mut colors = Vec::new();
        colors
            .try_reserve_exact(w * h)
            .map_err(|_| "Cannot allocate pinned viewport texture pixels.")?;
        let rgba = pixels.as_chunks::<4>().0;
        if [self.max[0] - self.min[0], self.max[1] - self.min[1]] == self.output {
            for y in self.min[1]..self.max[1] {
                let start = y * width + self.min[0];
                colors.extend(
                    rgba[start..start + w]
                        .iter()
                        .map(|&[r, g, b, a]| Color32::from_rgba_unmultiplied(r, g, b, a)),
                );
            }
        } else {
            let mut columns = Vec::new();
            columns
                .try_reserve_exact(w)
                .map_err(|_| "Cannot allocate viewport filter weights.")?;
            columns.extend((0..w).map(|x| self.filter_taps(0, x)));
            for y in 0..h {
                let rows = self.filter_taps(1, y);
                for column in &columns {
                    let mut color = [0.0; 4];
                    for (row, wy) in rows {
                        let start = row * width;
                        for &(x, wx) in column {
                            let weight = wy * wx;
                            for (sum, byte) in color.iter_mut().zip(rgba[start + x]) {
                                *sum += f32::from(byte) * weight;
                            }
                        }
                    }
                    let [r, g, b, a] = color.map(|value| (value + 0.5) as u8);
                    colors.push(Color32::from_rgba_unmultiplied(r, g, b, a));
                }
            }
        }
        Ok(ColorImage::new(self.output, colors))
    }

    fn filter_taps(self, axis: usize, offset: usize) -> [(usize, f32); 4] {
        let edge = self.max[axis] - self.min[axis];
        let scale = edge as f32 / self.output[axis] as f32;
        let center = (offset as f32 + 0.5) * scale - 0.5;
        // Two linear samples approximate the pixel footprint with fixed work per output.
        let shift = ((scale - 1.0) * 0.5).min(scale * 0.25);
        let pair = |position: f32| {
            let position = position.clamp(0.0, (edge - 1) as f32);
            let first = position.floor() as usize;
            let after = (first + 1).min(edge - 1);
            let fraction = position - first as f32;
            [
                (self.min[axis] + first, (1.0 - fraction) * 0.5),
                (self.min[axis] + after, fraction * 0.5),
            ]
        };
        let [a, b] = pair(center - shift);
        let [c, d] = pair(center + shift);
        [a, b, c, d]
    }

    fn screen_rect(self, image: Rect, source: [usize; 2], turns: QuarterTurns) -> Rect {
        let uv = |p: [usize; 2]| {
            egui::pos2(
                p[0] as f32 / source[0] as f32,
                p[1] as f32 / source[1] as f32,
            )
        };
        let rect = turned_rect(Rect::from_min_max(uv(self.min), uv(self.max)), turns);
        let point = |p: Pos2| image.min + p.to_vec2() * image.size();
        Rect::from_min_max(point(rect.min), point(rect.max))
    }
}

fn turned_rect(rect: Rect, turns: QuarterTurns) -> Rect {
    let turn = |p: Pos2| match turns.count() {
        1 => egui::pos2(1.0 - p.y, p.x),
        2 => egui::pos2(1.0 - p.x, 1.0 - p.y),
        3 => egui::pos2(p.y, 1.0 - p.x),
        _ => p,
    };
    Rect::from_two_pos(turn(rect.min), turn(rect.max))
}

impl DesktopApp {
    pub(crate) fn update_pinned_viewport(
        &mut self,
        context: &egui::Context,
        image: Rect,
        clip: Rect,
        turns: QuarterTurns,
    ) -> Result<Option<Rect>, String> {
        let Some(shown) = &mut self.presented_photo else {
            return Ok(None);
        };
        let Some(previous) = shown.viewport else {
            return Ok(None);
        };
        let pixels = shown
            .pixels
            .as_ref()
            .ok_or("Missing pinned viewport pixels.")?;
        let limit = context.input(|input| input.max_texture_side);
        if limit == 0 {
            return Err("Cannot create a pinned viewport with a zero texture limit.".into());
        }
        let source = shown.source_size;
        let Some(mut region) = Region::visible(
            source,
            image,
            clip,
            turns,
            context.pixels_per_point(),
            limit.min(previous.upload_cap.unwrap_or(limit)),
            self.grid.spare_memory(),
        ) else {
            return Ok(None);
        };
        region.upload_cap = previous.upload_cap;
        let mut failure = None;
        if region != previous {
            let (texture, uploaded, error) =
                region.upload(&self.pinned_upload, context, pixels, source[0])?;
            shown.texture = texture;
            region = uploaded;
            shown.viewport = Some(region);
            failure = error.map(|error| (shown.photo.relative_path.clone(), error));
        }
        if let Some((path, error)) = failure {
            self.record_problem(
                turbocull_core::problems::ProblemKind::PinnedGpuMemory,
                format!(
                    "Pinned GPU upload ran out of memory; using a smaller viewport texture: {error}"
                ),
                Some(path),
            );
        }
        Ok(Some(region.screen_rect(image, source, turns)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_viewport_pan_and_rotation_sample_the_correct_source_pixels() {
        let source = [12, 8];
        let make_rect = |x, y, w, h| Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
        let image = make_rect(10.0, 20.0, 8.0, 12.0);
        let rotation = QuarterTurns::NONE.clockwise();
        let region = Region::visible(
            source,
            image,
            make_rect(12.0, 25.0, 3.0, 3.0),
            rotation,
            1.0,
            32,
            None,
        )
        .unwrap();
        assert_eq!(region.min, [4, 2]);
        assert_eq!(region.max, [9, 7]);
        assert_eq!(region.output, [5, 5]);
        assert_eq!(
            region.screen_rect(image, source, rotation),
            make_rect(11.0, 24.0, 5.0, 5.0)
        );
        let pixels: Vec<u8> = (0..96).flat_map(|red| [red, 0, 0, 255]).collect();
        let tile = region.color(&pixels, 12).unwrap();
        assert_eq!(tile.pixels.first().unwrap().r(), 28);
        assert_eq!(tile.pixels.last().unwrap().r(), 80);
    }

    #[test]
    fn viewport_overview_averages_large_downscales() {
        let pixels: Vec<u8> = (0..4096)
            .flat_map(|x| [if x % 2 == 0 { 0 } else { 255 }, 80, 120, 255])
            .collect();
        let tile = Region::overview([4096, 1], 8192, None)
            .color(&pixels, 4096)
            .unwrap();
        assert_eq!(tile.size, [1024, 1]);
        assert!(
            tile.pixels
                .iter()
                .all(|&pixel| pixel == Color32::from_rgb(128, 80, 120))
        );
    }

    #[test]
    fn zoomed_out_viewport_filters_both_axes_without_sampling_outside_its_crop() {
        let pixels: Vec<u8> = (0..8)
            .flat_map(|y| {
                (0..8).flat_map(move |x| {
                    if (1..7).contains(&x) && (1..7).contains(&y) {
                        [255 * (x % 2), 255 * (y % 2), 100, 255]
                    } else {
                        [0, 0, 255, 255]
                    }
                })
            })
            .collect();
        let region = Region {
            min: [1, 1],
            max: [7, 7],
            output: [4, 4],
            upload_cap: None,
        };
        let tile = region.color(&pixels, 8).unwrap();
        assert_eq!(tile.size, [4, 4]);
        for pixel in tile.pixels {
            assert!((64..=191).contains(&pixel.r()));
            assert!((64..=191).contains(&pixel.g()));
            assert_eq!(pixel.b(), 100);
        }
    }

    #[test]
    fn pinned_viewport_respects_physical_size_texture_limit_and_low_memory() {
        let source = [8000, 4000];
        let fit = Rect::from_min_size(Pos2::ZERO, egui::vec2(1800.0, 900.0));
        let visible = |limit, spare| {
            Region::visible(source, fit, fit, QuarterTurns::NONE, 2.0, limit, spare).unwrap()
        };
        assert_eq!(visible(4096, None).output, [3600, 1800]);
        assert_eq!(visible(2048, None).output, [2048, 1024]);
        let [w, h] = visible(4096, Some(0)).output;
        assert!(w > 0 && h > 0 && w * h <= 1024 * 1024);
    }
}
