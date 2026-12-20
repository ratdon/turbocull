//! The settings pages (owner decision 2026-10-19 (c)): sections named after what they
//! change, each row Basic or Advanced. Basic shows what most users set; Advanced shows every
//! row of every section.

use super::*;

mod status_bar;
mod work;

pub(super) use work::{folders_page, jobs_page, peaking_page, performance_page, shortcuts_page};

/// Settings sections, in window order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Section {
    Culling,
    Viewer,
    Thumbnails,
    Panes,
    Appearance,
    Touch,
    Shortcuts,
    Jobs,
    Folders,
    FocusPeaking,
    Performance,
}

impl Section {
    pub(crate) const ALL: [Self; 11] = [
        Self::Culling,
        Self::Viewer,
        Self::Thumbnails,
        Self::Panes,
        Self::Appearance,
        Self::Touch,
        Self::Shortcuts,
        Self::Jobs,
        Self::Folders,
        Self::FocusPeaking,
        Self::Performance,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Culling => "Rating and culling",
            Self::Viewer => "Photo viewer",
            Self::Thumbnails => "Thumbnails",
            Self::Panes => "Panes and fullscreen",
            Self::Appearance => "Text and icons",
            Self::Touch => "Touchscreen",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::Jobs => "Copy, move and JPEG",
            Self::Folders => "Folders and files",
            Self::FocusPeaking => "Focus peaking",
            Self::Performance => "Performance",
        }
    }

    pub(super) fn summary(self) -> &'static str {
        match self {
            Self::Culling => "What happens after you rate a photo, and how bursts are grouped.",
            Self::Viewer => {
                "How each photo opens, zooms, pans and sharpens, and how holding a key skims."
            }
            Self::Thumbnails => "Thumbnail size and how many are kept and loaded ahead.",
            Self::Panes => {
                "Which panes show at start, fullscreen panels, the info bar and the status bar."
            }
            Self::Appearance => {
                "Size of the interface text and of the toolbar icons. Thumbnail size is under Thumbnails."
            }
            Self::Touch => {
                "Tap targets for rating, Keep and the next or previous photo, and pinch zoom."
            }
            Self::Shortcuts if cfg!(target_os = "macos") => {
                "Keys for every command. Leave a key empty to unbind it."
            }
            Self::Shortcuts => {
                "Keys for every command. Leave a key empty to unbind it. Cmd is Ctrl outside macOS."
            }
            Self::Jobs => "Name collisions, JPEG size and copy speed.",
            Self::Folders => {
                "Writing to folders, the folder database file .turbocull.db and this computer's saved decisions."
            }
            Self::FocusPeaking => "Colour and strength of the focus peaking overlay.",
            Self::Performance => "Background workers and what was decoded this session.",
        }
    }

    /// Sections with no Basic row are listed in Advanced only.
    pub(super) fn has_basic(self) -> bool {
        !matches!(self, Self::Folders | Self::FocusPeaking | Self::Performance)
    }
}

fn setting_label(ui: &mut egui::Ui, label: &str) {
    let width = crate::appearance::text_units(ui.ctx(), 15.0).min(ui.max_rect().width() * 0.35);
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.add(egui::Label::new(label.replace(" (", "\n(")).wrap());
    });
}

/// One labelled grid row, drawn only when `shown`.
pub(super) fn row<R>(
    ui: &mut egui::Ui,
    shown: bool,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    if shown {
        setting_label(ui, label);
        wrapped(ui, add);
        ui.end_row();
    }
}

/// A grid cell whose [`part`]s wrap onto the next line at the page's right edge (design
/// 13.4: a large text size wraps a row instead of cutting it). A grid cell alone has no
/// width limit, and the grid's own limit grows with its earlier rows, so the visible edge
/// less the scroll-bar gutter is also a limit.
fn wrapped<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    let scroll = ui.spacing().scroll;
    let gutter = scroll.bar_inner_margin + scroll.bar_width + scroll.bar_outer_margin;
    let right = ui.max_rect().right().min(ui.clip_rect().right() - gutter);
    let room = (right - ui.cursor().left()).max(0.0);
    let layout = egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true);
    // Start with one finite line at the cell's top-left; extra lines grow the child.
    // An unbounded height can propagate through nested horizontal layouts to the grid.
    let max_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(room, ui.spacing().interact_size.y),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(max_rect).layout(layout),
        add,
    )
}

/// One part of a [`wrapped`] row, kept on one line. egui does not wrap a nested row, so a
/// part remembers its width at the current text unit and starts a new line when that width
/// does not fit (the first pass at a new text size measures it).
fn part<R>(
    ui: &mut egui::Ui,
    key: impl std::hash::Hash + std::fmt::Debug,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let id = egui::Id::new(("settings-row-part", key));
    let unit = crate::appearance::em(ui.ctx());
    let width = ui
        .data(|data| data.get_temp::<(f32, f32)>(id))
        .filter(|(at, _)| *at == unit)
        .map(|(_, width)| width);
    let line_start = ui.cursor().left() <= ui.max_rect().left() + 0.5;
    let room = ui.max_rect().right() - ui.cursor().left();
    if !line_start && width.is_some_and(|width| width > room) {
        ui.end_row();
    }
    let shown = ui.horizontal(add);
    let width = shown.response.rect.width();
    ui.data_mut(|data| data.insert_temp(id, (unit, width)));
    shown.inner
}

pub(super) fn section_ui(
    ui: &mut egui::Ui,
    dialog: &mut SettingsDialog,
    folder_photos: Option<usize>,
    sources: &SourceStatistics,
    tile_long_edge: u32,
    no_dedicated_gpu: bool,
) {
    ui.weak(dialog.section.summary());
    ui.add_space(4.0);
    ui.spacing_mut().item_spacing.x = crate::appearance::em(ui.ctx()) * 0.8;
    match dialog.section {
        Section::Culling => culling_page(ui, dialog),
        Section::Viewer => viewer_page(ui, dialog),
        Section::Thumbnails => thumbnails_page(ui, dialog, folder_photos),
        Section::Panes => panes_page(ui, dialog),
        Section::Appearance => appearance_page(ui, dialog),
        Section::Touch => touch_page(ui, dialog),
        Section::Shortcuts => shortcuts_page(ui, dialog),
        Section::Jobs => jobs_page(ui, dialog),
        Section::Folders => folders_page(ui, dialog),
        Section::FocusPeaking => peaking_page(ui, dialog),
        Section::Performance => {
            performance_page(ui, dialog, sources, tile_long_edge, no_dedicated_gpu)
        }
    }
}

fn culling_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-culling")
        .num_columns(2)
        .show(ui, |ui| {
            row(ui, true, "Auto-advance", |ui| {
                ui.checkbox(
                    &mut draft.auto_advance,
                    "Show the next photo after rating or Keep on the displayed photo",
                )
                .on_hover_text("Off by default. Edits of selected photos never advance.");
            });
            row(ui, advanced, "Group Bursts gap", |ui| {
                optional(
                    ui,
                    scope,
                    "Group Bursts gap",
                    &mut draft.profiled.stack_gap_ms,
                    1_000,
                    0..=120_000,
                    " ms",
                )
                .on_hover_text(
                    "Photos taken closer together than this are one burst for Group Bursts.",
                );
            });
        });
}

fn viewer_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-viewer").num_columns(2).show(ui, |ui| {
        row(ui, true, "Each photo opens at", |ui| {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("initial-view")
                    .selected_text(draft.viewer.initial_view.label())
                    .show_ui(ui, |ui| {
                        for view in InitialView::ALL {
                            ui.selectable_value(&mut draft.viewer.initial_view, view, view.label());
                        }
                    });
                if draft.viewer.initial_view == InitialView::Fixed {
                    number(ui, scope, "Fixed zoom", &mut draft.viewer.fixed_zoom_percent, MIN_FIXED_ZOOM_PERCENT..=MAX_FIXED_ZOOM_PERCENT, " %", Some(defaults.viewer.fixed_zoom_percent));
                } else {
                    numeric::forget(ui.ctx(), scope, "Fixed zoom");
                }
            })
            .response
            .on_hover_text("Applies to the next photo unless Zoom and Pan are pinned. Best fit (default) shows the whole photo without enlarging it beyond 100 %; Fill window crops edges from view only.");
        });
        row(ui, advanced, "Zoom step", |ui| {
            number(ui, scope, "Zoom step", &mut draft.viewer.zoom_step_percent, MIN_ZOOM_STEP_PERCENT..=MAX_ZOOM_STEP_PERCENT, " %", Some(defaults.viewer.zoom_step_percent))
                .on_hover_text("Multiplies the current magnification: zoom buttons a full step, zoom keys half, one mouse-wheel notch a quarter.");
        });
        row(ui, advanced, "Keyboard pan step", |ui| {
            number(ui, scope, "Keyboard pan step", &mut draft.viewer.pan_step_percent, MIN_PAN_STEP_PERCENT..=MAX_PAN_STEP_PERCENT, " % of the visible area", Some(defaults.viewer.pan_step_percent))
                .on_hover_text(if cfg!(target_os = "macos") {
                    "Shift (⇧) + arrow keys pan a zoomed photo; they do nothing at fit."
                } else {
                    "Shift + arrow keys pan a zoomed photo; they do nothing at fit."
                });
        });
        row(ui, advanced, "Hide pointer in fullscreen after", |ui| {
            number(ui, scope, "Hide pointer in fullscreen after", &mut draft.viewer.hide_pointer_secs, 0..=MAX_HIDE_POINTER_SECS, " s", Some(defaults.viewer.hide_pointer_secs))
                .on_hover_text("Seconds without mouse or touch input before fullscreen hides the pointer; any pointer input shows it again. 0 never hides it.");
        });
        row(ui, advanced, "Sharper image after", |ui| {
            number(ui, scope, "Sharper image after", &mut draft.inspection_dwell_ms, 0..=u32::MAX, " ms", Some(defaults.inspection_dwell_ms))
                .on_hover_text("Counted after navigation stops; never while skimming. 0 requests the sharper image immediately.");
            let warning = if draft.inspection_dwell_ms < 1_000 {
                "A shorter delay may slow culling. The sharper image may take longer than this delay, depending on your hardware and system load."
            } else {
                " "
            };
            crate::appearance::status_line(ui, egui::RichText::new(warning).color(ui.visuals().warn_fg_color));
        });
        row(ui, advanced, "Sharper image size", |ui| {
            sizing_editor(ui, scope, "inspection-sizing", "Sharper image", &mut draft.inspection_sizing, true);
        });
        row(ui, advanced, "Pinned zoom cache slots", |ui| {
            number(ui, scope, "Pinned zoom cache slots", &mut draft.viewer.pinned_cache_slots, MIN_PINNED_CACHE_SLOTS..=MAX_PINNED_CACHE_SLOTS, " photos", Some(defaults.viewer.pinned_cache_slots))
                .on_hover_text("Full-detail photos kept while Zoom and Pan are pinned, including the displayed photo. Low memory can reduce the number kept.");
        });
        row(ui, true, "Skimming starts after", |ui| {
            number(ui, scope, "Skimming starts after", &mut draft.navigation.skim_start_delay_ms, MIN_SKIM_START_DELAY_MS..=MAX_SKIM_START_DELAY_MS, " ms", Some(defaults.navigation.skim_start_delay_ms))
                .on_hover_text("Holding the previous/next key skims after this delay, so a slow tap is still one photo.");
        });
        row(ui, true, "Skim interval", |ui| {
            number(ui, scope, "Skim interval", &mut draft.navigation.skim_interval_ms, MIN_SKIM_INTERVAL_MS..=u32::MAX, " ms", Some(defaults.navigation.skim_interval_ms))
                .on_hover_text("While the key is held, wait this long after each photo is drawn. Default: 200 ms. Minimum: 50 ms. Skim faster/slower shortcuts change it for this session.");
        });
        row(ui, advanced, "Skimming preview size", |ui| {
            ui.add_enabled_ui(false, |ui| {
                sizing_editor(ui, scope, "preview-sizing", "Skimming preview", &mut draft.preview_sizing, false);
            })
            .response
            .on_disabled_hover_text("Not available yet: skimming previews fit about 2048 px (up to 25% larger when that avoids a resize).");
        });
        row(ui, advanced, "Previews kept each side", |ui| {
            number(ui, scope, "Previews kept each side", &mut draft.neighbor_previews, 0..=100, "", Some(defaults.neighbor_previews))
                .on_hover_text("Photos before and after the displayed one decoded ahead, so moving to them is instant.");
        });
        row(ui, advanced, "Preview window memory", |ui| {
            optional_mebibytes(ui, scope, "Preview window memory", &mut draft.profiled.preview_cache_bytes, DEFAULT_PREVIEW_WINDOW_BYTES, 1024);
        });
        row(ui, advanced, "Pause after navigation", |ui| {
            optional(ui, scope, "Pause after navigation", &mut draft.profiled.analysis_quiet_ms, DEFAULT_NAVIGATION_QUIET_MS, 1..=60_000, " ms")
                .on_hover_text("Focus peaking waits this long after a photo appears; background previews and thumbnails wait this long after rapid navigation.");
        });
        row(ui, advanced, "Rapid navigation above", |ui| {
            optional(ui, scope, "Rapid navigation above", &mut draft.profiled.analysis_rate_hz, DEFAULT_RAPID_NAVIGATION_HZ, 1..=240, " photos/s")
                .on_hover_text("Faster navigation (taps or skimming) pauses background previews and thumbnails. Slower navigation keeps loading the photos ahead.");
        });
    });
}

fn thumbnails_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog, folder_photos: Option<usize>) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-thumbnails").num_columns(2).show(ui, |ui| {
        row(ui, true, "Thumbnail box", |ui| {
            // The height field wraps below the width field when the text is too large.
            part(ui, "thumbnail-width", |ui| {
                number(ui, scope, "Thumbnail width", &mut draft.thumbnail_width, 1..=4096, "", Some(defaults.thumbnail_width));
                ui.label("x");
            });
            part(ui, "thumbnail-height", |ui| {
                number(ui, scope, "Thumbnail height", &mut draft.thumbnail_height, 1..=4096, " px", Some(defaults.thumbnail_height));
            });
        });
        row(ui, true, "Whole folder", |ui| {
            ui.checkbox(&mut draft.navigation.load_all_thumbnails, "Load all thumbnails of this folder in the background")
                .on_hover_text("Off by default. Afterwards, nearest first and at the lowest priority, up to the thumbnail count and memory limits; never subfolders.");
        });
        row(ui, advanced, "", |ui| {
            if draft.navigation.load_all_thumbnails {
                let response = ui
                    .checkbox(&mut draft.navigation.ignore_thumbnail_limits, "Ignore the thumbnail limits while loading this folder")
                    .on_hover_text("Off by default. Loading then keeps going past the thumbnail count and memory limits below, nearest first, until every thumbnail of this folder is loaded or available memory runs low. The saved limits are unchanged, and the extra thumbnails go when the folder closes.");
                if let Some(photos) = folder_photos {
                    let mib = photos as u64
                        * thumbnail_tile_bytes(draft.thumbnail_width, draft.thumbnail_height)
                        / MIB;
                    response.on_hover_text(format!(
                        "About {mib} MB of thumbnails for the {photos} photos this folder lists, on top of the memory already used."
                    ));
                }
            } else {
                ui.add_enabled(false, egui::Checkbox::new(&mut false, "Ignore the thumbnail limits while loading this folder"))
                    .on_disabled_hover_text("Needs Load all thumbnails of this folder in the background first.");
            }
        });
        row(ui, advanced, "Thumbnails kept", |ui| {
            number(ui, scope, "Thumbnails kept", &mut draft.thumbnail_limit, 1..=5_000, "", Some(defaults.thumbnail_limit));
        });
        row(ui, advanced, "Thumbnail memory", |ui| {
            mebibytes(ui, scope, "Thumbnail memory", &mut draft.thumbnail_memory_bytes, 1..=1024, Some(defaults.thumbnail_memory_bytes));
        });
        row(ui, advanced, "Grid rows drawn beyond view", |ui| {
            number(ui, scope, "Grid rows drawn beyond view", &mut draft.overscan_rows, 0..=64, "", Some(defaults.overscan_rows));
        });
        row(ui, advanced, "Thumbnail views loaded", |ui| {
            wrapped(ui, |ui| {
                part(ui, "views-ahead", |ui| {
                    number(ui, scope, "Thumbnail views ahead", &mut draft.navigation.thumbnail_views_ahead, 0..=MAX_THUMBNAIL_VIEWS, " ahead,", Some(defaults.navigation.thumbnail_views_ahead));
                });
                part(ui, "views-behind", |ui| {
                    number(ui, scope, "Thumbnail views behind", &mut draft.navigation.thumbnail_views_behind, 0..=MAX_THUMBNAIL_VIEWS, " behind", Some(defaults.navigation.thumbnail_views_behind));
                });
            })
            .response
            .on_hover_text("Besides the current view: a view is as many thumbnails as fit the grid at its largest on this monitor.");
        });
    });
}

fn appearance_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let scope = dialog.scope();
    let defaults = Settings::default().appearance;
    let appearance = &mut dialog.draft.appearance;
    let range = MIN_SIZE_PERCENT..=MAX_SIZE_PERCENT;
    egui::Grid::new("settings-appearance").num_columns(2).show(ui, |ui| {
        row(ui, true, "Text size", |ui| {
            number(ui, scope, "Text size", &mut appearance.text_size_percent, range.clone(), " %", Some(defaults.text_size_percent))
                .on_hover_text("Menus, labels, buttons, dialogs and the status bar. Dialogs open larger to match; thumbnails keep their size.");
        });
        row(ui, true, "Icon size", |ui| {
            number(ui, scope, "Icon size", &mut appearance.icon_size_percent, range, " %", Some(defaults.icon_size_percent))
                .on_hover_text("Toolbar icons, the Filter and Sort buttons, and the stars and Keep mark over the displayed photo. Thumbnail badges keep the thumbnail size; touch controls have their own size.");
        });
    });
}

fn panes_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-panes").num_columns(2).show(ui, |ui| {
        row(ui, true, "Panes at start", |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut draft.layout.folder_browser, "Folder browser");
                ui.checkbox(&mut draft.layout.preview_pane, "Preview pane");
            });
        });
        for panel in FullscreenPanel::ALL {
            let layout = &mut draft.layout;
            let (mode, opacity) = match panel {
                FullscreenPanel::Filmstrip => (&mut layout.filmstrip, &mut layout.opacity.filmstrip),
                FullscreenPanel::Exif => (&mut layout.exif_pane, &mut layout.opacity.exif_pane),
                FullscreenPanel::Status => (&mut layout.status_strip, &mut layout.opacity.status_strip),
                FullscreenPanel::InfoBar => (&mut layout.info_bar, &mut layout.opacity.info_bar),
            };
            row(ui, true, &format!("Fullscreen {}", panel.label().to_lowercase()), |ui| {
                ui.horizontal(|ui| {
                    for choice in PanelMode::ALL {
                        ui.radio_value(mode, choice, mode_label(choice));
                    }
                });
            });
            let label = format!("{} background opacity", panel.label());
            row(ui, advanced, &label, |ui| {
                number(ui, scope, &label, opacity, 0..=MAX_OPACITY_PERCENT, " %", Some(defaults.layout.opacity.filmstrip))
                    .on_hover_text("0 % shows only the panel's text and controls over the photo.");
            });
        }
        // A fixed column grid, so the rows below never draw over a wrapped line.
        row(ui, true, "Info bar shows", |ui| {
            let column = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x) / 3.0)
                .max(ui.spacing().interact_size.y);
            egui::Grid::new("settings-info-fields").num_columns(3).max_col_width(column).show(ui, |ui| {
                for (index, field) in InfoField::ALL.into_iter().enumerate() {
                    let mut on = draft.layout.info_fields.contains(field);
                    if ui.checkbox(&mut on, field.label()).changed() {
                        draft.layout.info_fields.set(field, on);
                    }
                    if index % 3 == 2 {
                        ui.end_row();
                    }
                }
            });
        });
        row(ui, true, "Info bar rows", |ui| {
            number(ui, scope, "Info bar rows", &mut draft.layout.info_rows, 1..=MAX_INFO_ROWS, "", Some(defaults.layout.info_rows))
                .on_hover_text("1 shows every value on one row, separated by tabs; more rows split the values evenly. Unknown values are left out.");
        });
        row(ui, advanced, "Hide auto-hiding panels after", |ui| {
            number(ui, scope, "Hide auto-hiding panels after", &mut draft.layout.hide_delay_ms, 0..=MAX_HIDE_DELAY_MS, " ms", Some(defaults.layout.hide_delay_ms))
                .on_hover_text("How long a fullscreen panel stays after the pointer leaves it.");
        });
        status_bar::status_bar_rows(ui, &mut draft.status_bar, advanced);
    });
}

/// The checkbox expands the touch rows; unchecked, they collapse and keep their values
/// (owner decision 2026-10-23). Turning it on hides the auto-hiding fullscreen panels
/// (owner decision 2026-10-23 (b)); the user can set them again afterwards.
fn touch_page(ui: &mut egui::Ui, dialog: &mut SettingsDialog) {
    let (scope, advanced) = (dialog.scope(), dialog.advanced);
    let defaults = Settings::default();
    let draft = &mut dialog.draft;
    egui::Grid::new("settings-touch").num_columns(2).show(ui, |ui| {
        row(ui, true, "Touchscreen", |ui| {
            let changed = ui
                .checkbox(&mut draft.touch.enabled, "Touchscreen controls")
                .on_hover_text("Off by default. On: tap stars 1-5 and the Keep flag at the top right of the preview and fullscreen (tap the current star again to clear it), tap the left or right side in fullscreen for the previous or next photo, pinch to zoom. Turning it on sets every Auto-Hide fullscreen panel to Hidden, so a tap near an edge never opens one; pin or show them again in Panes and fullscreen or the View menu.")
                .changed();
            if changed && draft.touch.enabled {
                draft.layout.hide_auto_hiding_panels();
            }
        });
        let touch = &mut draft.touch;
        if touch.enabled {
            row(ui, true, "Touch control size", |ui| {
                number(ui, scope, "Touch control size", &mut touch.control_size_percent, MIN_CONTROL_SIZE_PERCENT..=MAX_CONTROL_SIZE_PERCENT, " %", Some(defaults.touch.control_size_percent))
                    .on_hover_text("Size of the touch stars, the Keep flag and the fullscreen side arrows. 100 % is a 44-point star. They still shrink to fit a narrow preview pane.");
            });
            row(ui, true, "Arrow transparency", |ui| {
                number(ui, scope, "Arrow transparency", &mut touch.arrow_transparency_percent, 0..=MAX_ARROW_TRANSPARENCY_PERCENT, " %", Some(defaults.touch.arrow_transparency_percent))
                    .on_hover_text("Fullscreen side arrows. 0 % is fully visible; 100 % hides them while a tap on the side still works.");
            });
            row(ui, advanced, "Tap zone width", |ui| {
                number(ui, scope, "Tap zone width", &mut touch.tap_zone_percent, MIN_TAP_ZONE_PERCENT..=MAX_TAP_ZONE_PERCENT, " % of the screen width, each side", Some(defaults.touch.tap_zone_percent))
                    .on_hover_text("A tap in this strip on the left or right of fullscreen shows the previous or next photo. A drag there still pans a zoomed photo.");
            });
        } else {
            numeric::forget(ui.ctx(), scope, "Touch control size");
            numeric::forget(ui.ctx(), scope, "Arrow transparency");
            numeric::forget(ui.ctx(), scope, "Tap zone width");
        }
    });
}
