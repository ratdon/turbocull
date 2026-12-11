//! Grid tile sizes, row moves and view planning.

use super::*;

impl DesktopApp {
    pub(super) fn tile_size(&self) -> [f32; 2] {
        [
            f32::from(self.settings.thumbnail_width),
            f32::from(self.settings.thumbnail_height),
        ]
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn grid_replans_for_monitor_scale_and_tile_changes_and_works_without_a_monitor() {
        let context = egui::Context::default();
        let mut app = DesktopApp::new(turbocull_core::settings::Settings {
            thumbnail_width: 120,
            thumbnail_height: 120,
            ..Default::default()
        });
        let mut render = |monitor, scale, width, drawn| {
            let viewport = egui::vec2(400.0, 300.0);
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, viewport)),
                ..Default::default()
            };
            let root = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            root.monitor_size = monitor;
            root.native_pixels_per_point = Some(scale);
            app.settings.thumbnail_width = width;
            app.grid.views = std::iter::once(0..1).collect();
            let mut result = None;
            let mut output = context.run_ui(input, |ui| {
                let tiles = app.grid_view_size(ui, 150.0, 0.0, drawn);
                result = Some((tiles, app.grid.views.is_empty()));
            });
            output.textures_delta.clear();
            result.unwrap()
        };
        let large = Some(egui::vec2(1000.0, 1000.0));
        let small = Some(egui::vec2(500.0, 500.0));
        let (large_tiles, true) = render(large, 1.0, 120, 0) else {
            panic!("initial view must be planned");
        };
        let (small_tiles, true) = render(small, 1.0, 120, 0) else {
            panic!("monitor change must replan");
        };
        assert!(small_tiles < large_tiles);
        assert_eq!(render(small, 2.0, 120, 0), (small_tiles, true));
        let (wide_tiles, true) = render(small, 2.0, 240, 0) else {
            panic!("tile width change must replan");
        };
        assert!(wide_tiles < small_tiles);
        assert_eq!(
            render(None, 2.0, 240, 0),
            (view_tiles(400.0, 300.0, 240.0, 150.0, GRID_GAP), true)
        );
        assert_eq!(render(None, 2.0, 240, 9), (9, false));
    }
}

impl DesktopApp {
    pub(super) fn tile_pixels(&self) -> [u32; 2] {
        [
            u32::from(self.settings.thumbnail_width),
            u32::from(self.settings.thumbnail_height),
        ]
    }

    /// View index of the followed record, from the listed view or the database.
    pub(super) fn grid_follow_index(&mut self) -> Option<usize> {
        let key = self.grid.follow.take()?;
        if let Some(index) = self.grid.index.as_ref()
            && let Some(position) = index.iter().position(|listed| *listed == key)
        {
            return Some(position);
        }
        let cursor = self.read_cursor(&key).ok().flatten()?;
        self.read_position(&cursor).ok()
    }

    /// Moves the displayed photo one grid row (owner decision 2026-10-26): the photo one
    /// row of tiles before or after it in the view; past the first or last row, the first
    /// or last photo. A displayed photo the view does not list moves from where it would
    /// be. Every lookup goes through the database worker (plan B5f-2), so a stalled drive
    /// refuses the move.
    pub(crate) fn move_row(&mut self, forward: bool) {
        let (Some(columns), Some(selected), true) = (
            self.grid.columns(),
            self.selected_photo.clone(),
            self.folder.is_some(),
        ) else {
            return;
        };
        let listed = self
            .grid
            .index_position(&selected.relative_path)
            .zip(self.grid.count());
        let (position, count, in_view) = match listed {
            Some((position, count)) => (position, count, true),
            None => {
                let looked_up = self.read_cursor(&record_key(&selected)).and_then(|cursor| {
                    let Some(cursor) = cursor else {
                        return Ok(None);
                    };
                    let position = self.read_position(&cursor)?;
                    let at = self.read_range(position, 1)?;
                    let count = self.read_count()?;
                    let in_view = at
                        .first()
                        .is_some_and(|photo| crate::same_record(photo, &selected));
                    Ok(Some((position, count, in_view)))
                });
                match looked_up {
                    Ok(Some(found)) => found,
                    Ok(None) => return,
                    Err(error) => {
                        self.image_error =
                            Some(format!("Cannot navigate: {}", Self::folder_error(error)));
                        return;
                    }
                }
            }
        };
        let Some(last) = count.checked_sub(1) else {
            return;
        };
        let target = row_target(position, last, columns, forward, in_view);
        if in_view && target == position {
            return;
        }
        let photo = match self.read_range(target, 1) {
            Ok(photos) => photos.into_iter().next(),
            Err(error) => {
                self.image_error = Some(format!("Cannot navigate: {}", Self::folder_error(error)));
                return;
            }
        };
        if let Some(photo) = photo {
            self.collapse_selection();
            self.navigation_direction = if forward {
                crate::Direction::Forward
            } else {
                crate::Direction::Backward
            };
            self.show_from_grid(photo);
        }
    }

    /// Tiles in one view: the grid at its largest layout on this monitor (window maximized,
    /// side panes and controls hidden), never fewer than the tiles drawn now. Recomputed only
    /// when the monitor size, display scale, text size or tile size changes, so pane toggles
    /// and window resizes never shrink the loaded range.
    pub(super) fn grid_view_size(
        &mut self,
        ui: &egui::Ui,
        row_step: f32,
        bar: f32,
        drawn: usize,
    ) -> usize {
        let context = ui.ctx();
        let monitor = context
            .input(|input| input.viewport().monitor_size)
            .unwrap_or_else(|| context.viewport_rect().size());
        let basis = (
            [
                monitor.x.to_bits(),
                monitor.y.to_bits(),
                context.pixels_per_point().to_bits(),
                line_height(ui).to_bits(),
            ],
            [
                self.settings.thumbnail_width,
                self.settings.thumbnail_height,
            ],
        );
        let tiles = match self.grid.view_size {
            Some((known, tiles)) if known == basis => tiles,
            _ => {
                let tile = self.tile_size();
                let tiles = view_tiles(monitor.x - bar, monitor.y, tile[0], row_step, GRID_GAP);
                self.grid.view_size = Some((basis, tiles));
                // A new view size re-plans the loaded views.
                self.grid.views.clear();
                tiles
            }
        };
        tiles.max(drawn)
    }

    /// Re-plans the loaded views when the visible tiles leave the current view, following
    /// the latest scroll direction (design Section 5.2).
    pub(super) fn plan_grid_views(&mut self, count: usize, shown: &Range<usize>, view: usize) {
        if shown.start != self.grid.first_visible {
            self.grid.forward = shown.start > self.grid.first_visible;
            self.grid.first_visible = shown.start;
        }
        let inside = self
            .grid
            .views
            .first()
            .is_some_and(|current| current.start <= shown.start && shown.end <= current.end);
        if inside {
            return;
        }
        let navigation = &self.settings.navigation;
        let mut views = loading_views(
            count,
            shown.start,
            view,
            usize::from(navigation.thumbnail_views_ahead),
            usize::from(navigation.thumbnail_views_behind),
            self.grid.forward,
        );
        // Every prefix of the list is contiguous; keep the listing bounded.
        let mut span = 0;
        views.retain(|range| {
            span += range.len();
            span <= MAX_THUMBNAIL_REQUESTS || span == range.len()
        });
        self.grid.views = views;
        self.grid.warm.clear();
        self.grid.warm_planned = false;
    }
}

/// View index one grid row from `position`, clamped to `0..=last`. A photo the view does
/// not list sits just before `position`, so a forward row is one tile shorter.
fn row_target(position: usize, last: usize, columns: usize, forward: bool, in_view: bool) -> usize {
    let columns = columns.max(1);
    if forward {
        let step = if in_view { columns } else { columns - 1 };
        position.saturating_add(step).min(last)
    } else {
        position.saturating_sub(columns).min(last)
    }
}

#[cfg(test)]
mod tests {
    use super::row_target;

    #[test]
    fn a_row_move_steps_one_row_and_stops_at_the_first_or_last_photo() {
        // 10 photos in rows of 4: 0-3, 4-7, 8-9.
        assert_eq!(row_target(5, 9, 4, true, true), 9);
        assert_eq!(row_target(2, 9, 4, true, true), 6);
        assert_eq!(row_target(6, 9, 4, false, true), 2);
        // Past the last or first row: the last or first photo.
        assert_eq!(row_target(7, 9, 4, true, true), 9);
        assert_eq!(row_target(9, 9, 4, true, true), 9);
        assert_eq!(row_target(2, 9, 4, false, true), 0);
        assert_eq!(row_target(0, 9, 4, false, true), 0);
        // One column: a row is one photo.
        assert_eq!(row_target(3, 9, 1, true, true), 4);
        assert_eq!(row_target(3, 9, 0, false, true), 2);
        // A photo the view does not list, sorted just before view index 5.
        assert_eq!(row_target(5, 9, 4, true, false), 8);
        assert_eq!(row_target(5, 9, 4, false, false), 1);
        assert_eq!(row_target(10, 9, 4, false, false), 6);
        assert_eq!(row_target(10, 9, 4, true, false), 9);
    }
}
