//! Rotate the displayed photo a quarter clockwise (owner decision 2026-10-22; design Section
//! 13.6). An untagged plain JPEG in a writable folder is turned losslessly and saved by a
//! file job; every other photo turns on screen only, until another photo is shown.

use turbocull_core::discovery::PhotoFormat;
use turbocull_core::rotation::{DisplayOnlyReason, RotationPlan, plan_for_format};

use crate::*;

impl DesktopApp {
    /// Clockwise turns of the displayed image; none when the stored turn belongs to another
    /// photo or file version.
    pub(crate) fn display_turns(&self) -> QuarterTurns {
        match (&self.display_turn, &self.presented_photo) {
            (Some((key, turns)), Some(shown)) if *key == preview_key(&shown.photo) => *turns,
            _ => QuarterTurns::NONE,
        }
    }

    /// Drops a stored turn once its photo is no longer displayed, so returning to the photo
    /// shows it as the file stores it.
    pub(crate) fn prune_display_turn(&mut self) {
        if self.display_turn.is_some() && self.display_turns() == QuarterTurns::NONE {
            self.display_turn = None;
        }
    }

    /// Adds a clockwise quarter turn to the photo with `key` and reframes it in the initial
    /// view, because its width and height swap.
    pub(crate) fn turn_display(&mut self, key: PreviewKey) {
        let turns = match &self.display_turn {
            Some((stored, turns)) if *stored == key => turns.clockwise(),
            _ => QuarterTurns::NONE.clockwise(),
        };
        self.display_turn = (turns != QuarterTurns::NONE).then_some((key, turns));
        self.follow(self.settings.viewer.initial_view);
    }

    /// The displayed photo's zoom source size after its display-only turn.
    pub(crate) fn turned_source_size(&self) -> Option<[usize; 2]> {
        let shown = self.presented_photo.as_ref()?;
        Some(self.display_turns().turned(shown.source_size))
    }

    /// The displayed photo is a plain JPEG in a writable folder, so Rotate may save it and
    /// runs as a file job.
    pub(crate) fn rotation_may_save(&self) -> bool {
        self.folder_write_enabled
            && self.presented_photo.as_ref().is_some_and(|shown| {
                matches!(
                    PhotoFormat::of(&shown.photo.relative_path),
                    Some((PhotoFormat::Jpeg, _))
                )
            })
    }

    /// After a saved rotation: shows the same record again at its new file version, which
    /// [`Self::restore_displayed`] treats as an outside change.
    pub(crate) fn restore_rotated(&mut self, selected: Option<ReviewablePhoto>) {
        let Some(photo) = selected else {
            return;
        };
        let Some(cursor) = self.read_cursor(&record_key(&photo)).ok().flatten() else {
            return;
        };
        self.load_photo_page(PageRequest::StartingAt(&cursor), PageTarget::Keep);
        if let Some(current) = self
            .photo_page
            .iter()
            .find(|entry| same_record(entry, &photo))
            .cloned()
        {
            self.select_photo(current);
        }
    }

    /// Rotate: a file job for a JPEG that may be saved, otherwise a display-only turn.
    pub(crate) fn rotate_displayed(&mut self) {
        let Some(photo) = self
            .presented_photo
            .as_ref()
            .map(|shown| shown.photo.clone())
        else {
            return;
        };
        let plan = match PhotoFormat::of(&photo.relative_path) {
            Some((format, _)) => plan_for_format(format),
            None => return,
        };
        let plan = match plan {
            RotationPlan::SaveLossless if !self.folder_write_enabled => {
                RotationPlan::DisplayOnly(DisplayOnlyReason::ReadOnlyFolder)
            }
            plan => plan,
        };
        match plan {
            RotationPlan::SaveLossless => {
                let targets = vec![record_key(&photo)];
                let job = FileJob::Rotate {
                    photo: Box::new(photo),
                    writes_allowed: self.folder_write_enabled,
                };
                self.start_job_for(job, "Rotate", true, targets);
            }
            RotationPlan::DisplayOnly(reason) => {
                self.turn_display(preview_key(&photo));
                self.job_error = None;
                self.job_message = Some(display_only_rotation(reason));
            }
        }
    }
}

/// UV corners of a texture, clockwise from the top left.
const CORNERS: [(f32, f32); 4] = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];

/// Paints `texture` into `rect` turned `turns` quarter clockwise; `rect` is the turned
/// image's on-screen rectangle.
pub(crate) fn paint_turned(
    painter: &eframe::egui::Painter,
    texture: eframe::egui::TextureId,
    rect: eframe::egui::Rect,
    turns: QuarterTurns,
) {
    use eframe::egui;
    if turns == QuarterTurns::NONE {
        painter.image(
            texture,
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        return;
    }
    let positions = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    let mut mesh = egui::Mesh::with_texture(texture);
    for (index, position) in positions.into_iter().enumerate() {
        // A clockwise turn shows at each screen corner the texture corner one step
        // counter-clockwise from it.
        let (u, v) = CORNERS[(index + 4 - usize::from(turns.count())) % 4];
        mesh.vertices.push(egui::epaint::Vertex {
            pos: position,
            uv: egui::pos2(u, v),
            color: egui::Color32::WHITE,
        });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}
