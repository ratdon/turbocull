//! One builder for every dialog and prompt: a native OS window (egui immediate viewport)
//! that moves outside the main window, to other monitors, and resizes in width and height.
//! Headless tests and single-window backends get an embedded egui window with the same
//! title, so tests find it by its title as before.

use std::sync::{Arc, OnceLock};

use eframe::egui;

pub(crate) fn application_viewport(builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
    #[cfg(target_os = "linux")]
    let builder = builder.with_app_id("turbocull");
    builder
}

pub(crate) fn main_viewport() -> egui::ViewportBuilder {
    let size = 128;
    let icon = egui::IconData {
        rgba: turbocull_egui::icon_art::icon_rgba(size),
        width: size,
        height: size,
    };
    application_viewport(
        egui::ViewportBuilder::default()
            .with_title("TurboCull")
            .with_icon(icon),
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn export_icon() -> Result<(), image::ImageError> {
    use image::ImageEncoder;
    use std::io::Write;
    let size = 256;
    let mut output = std::io::stdout().lock();
    image::codecs::png::PngEncoder::new(&mut output).write_image(
        &turbocull_egui::icon_art::icon_rgba(size),
        size,
        size,
        image::ExtendedColorType::Rgba8,
    )?;
    output.flush().map_err(image::ImageError::IoError)
}

/// Smallest native dialog in text units (design 13.4); the contents scroll below this.
const MIN_SIZE: [f32; 2] = [24.5, 12.5];

/// A dialog or prompt; build it each pass while it should stay open.
pub(crate) struct Dialog<'a> {
    title: &'a str,
    size: egui::Vec2,
    closable: bool,
    on_top: bool,
    key: Option<u64>,
}

/// What one pass of a dialog returned.
pub(crate) struct Shown {
    /// The title bar's close button was used (only for [`Dialog::closable`]).
    pub(crate) close: bool,
}

impl<'a> Dialog<'a> {
    /// `size` is the first native size; the user can resize it.
    pub(crate) fn new(title: &'a str, size: [f32; 2]) -> Self {
        Self {
            title,
            size: size.into(),
            closable: false,
            on_top: false,
            key: None,
        }
    }

    /// One window per `key`, so two dialogs with the same title (two jobs) stay apart.
    pub(crate) fn keyed(mut self, key: u64) -> Self {
        self.key = Some(key);
        self
    }

    /// Shows a close button; the caller treats [`Shown::close`] like its Close or Cancel.
    pub(crate) fn closable(mut self) -> Self {
        self.closable = true;
        self
    }

    /// A prompt that needs an answer: it opens above the main window, then becomes a normal
    /// window when the user selects another window (see [`Raise`]).
    pub(crate) fn prompt(mut self) -> Self {
        self.on_top = true;
        self
    }

    pub(crate) fn show(
        self,
        context: &egui::Context,
        contents: impl FnOnce(&mut egui::Ui),
    ) -> Shown {
        if context.embed_viewports() {
            return self.embedded(context, contents);
        }
        // The first size grows with the text size, so the same rows still fit, but it never
        // passes the monitor: the contents scroll instead.
        let min_size =
            egui::Vec2::from(MIN_SIZE.map(|units| crate::appearance::text_units(context, units)));
        let size = first_size(
            self.size * crate::appearance::text_scale(context),
            min_size,
            context.input(|input| input.viewport().monitor_size),
        );
        let id = egui::ViewportId::from_hash_of(("turbocull-dialog", self.title, self.key));
        let mut builder = application_viewport(
            egui::ViewportBuilder::default()
                .with_title(self.title)
                .with_inner_size(size)
                .with_min_inner_size(min_size)
                .with_resizable(true)
                .with_close_button(self.closable)
                .with_icon(icon()),
        );
        if let Some(position) = placement(context, id, size) {
            builder = builder.with_position(position);
        }
        let raise_key = egui::Id::new(("turbocull-dialog-raise", id));
        let pass = context.cumulative_pass_nr();
        let raise = kept::<Raise>(context, raise_key, pass).unwrap_or_default();
        if self.on_top {
            builder = builder.with_window_level(if raise.lowered {
                egui::WindowLevel::Normal
            } else {
                egui::WindowLevel::AlwaysOnTop
            });
        }
        let on_top = self.on_top;
        let closable = self.closable;
        let mut contents = Some(contents);
        context.show_viewport_immediate(id, builder, |ui, class| {
            let close = closable && ui.ctx().input(|input| input.viewport().close_requested());
            if on_top && class != egui::ViewportClass::EmbeddedWindow {
                let next = raise.next(ui.ctx().input(|input| input.viewport().focused));
                if next.lowered && !raise.lowered {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                            egui::WindowLevel::Normal,
                        ));
                }
                ui.ctx()
                    .data_mut(|data| data.insert_temp(raise_key, (next, pass)));
            }
            if let Some(contents) = contents.take() {
                if class == egui::ViewportClass::EmbeddedWindow {
                    contents(ui);
                } else {
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("dialog-scroll")
                            .auto_shrink(false)
                            .show(ui, contents);
                    });
                }
            }
            Shown { close }
        })
    }

    fn embedded(self, context: &egui::Context, contents: impl FnOnce(&mut egui::Ui)) -> Shown {
        let mut open = true;
        // Same first size and vertical scroll as the native window, so a tall dialog stays
        // on the screen. There is no sideways scroll: the window widens for a wide row (up
        // to the screen), so a row too wide for the screen stays visible as a defect in tests.
        let min =
            egui::Vec2::from(MIN_SIZE.map(|units| crate::appearance::text_units(context, units)));
        let size = first_size(
            self.size * crate::appearance::text_scale(context),
            min,
            Some(context.content_rect().size() / MONITOR_SHARE),
        );
        let mut window = egui::Window::new(self.title)
            .collapsible(false)
            .resizable(true)
            .default_size(size)
            .vscroll(true);
        if let Some(key) = self.key {
            window = window.id(egui::Id::new(("turbocull-dialog", self.title, key)));
        }
        if self.closable {
            window = window.open(&mut open);
        }
        window.show(context, contents);
        Shown { close: !open }
    }
}

/// Height for a scrolling list inside a dialog, from text units (design 13.4): `fixed` in
/// an embedded window; in a native window the space left after `reserve`, so the list grows
/// with the window. An embedded list also stops `reserve` above the screen bottom, so the
/// rows below it stay on the screen at a large text size. A list is never lower than
/// [`PANE_MIN`] (or `fixed`, when that is lower).
pub(crate) fn pane_height(ui: &egui::Ui, fixed: f32, reserve: f32) -> f32 {
    let units = |n| crate::appearance::text_units(ui.ctx(), n);
    if ui.ctx().embed_viewports() {
        let room = ui.ctx().content_rect().bottom() - ui.cursor().top() - units(reserve);
        units(fixed).min(room.max(units(PANE_MIN)))
    } else {
        (ui.available_height() - units(reserve)).max(units(PANE_MIN))
    }
}

/// Lowest scrolling list in a native dialog, in text units.
const PANE_MIN: f32 = 6.0;

/// Share of the monitor that a dialog's first size may take.
const MONITOR_SHARE: f32 = 0.9;

/// The first native size: `wanted`, but at most [`MONITOR_SHARE`] of a known monitor and
/// never below the minimum size.
fn first_size(wanted: egui::Vec2, min: egui::Vec2, monitor: Option<egui::Vec2>) -> egui::Vec2 {
    match monitor {
        Some(monitor) => wanted.min(monitor * MONITOR_SHARE).max(min),
        None => wanted.max(min),
    }
}

/// Window level of an open prompt. It opens always-on-top, so it shows above the main
/// window. After it has had focus and then loses it (the user selected the main window or
/// another application), it becomes a normal window for the rest of the time it is open.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Raise {
    had_focus: bool,
    lowered: bool,
}

impl Raise {
    fn next(self, focused: Option<bool>) -> Self {
        match focused {
            Some(true) => Self {
                had_focus: true,
                ..self
            },
            Some(false) if self.had_focus => Self {
                had_focus: true,
                lowered: true,
            },
            _ => self,
        }
    }
}

/// A value kept while the dialog is shown in consecutive passes; reset after it closes.
fn kept<T: Clone + Send + Sync + 'static>(
    context: &egui::Context,
    key: egui::Id,
    pass: u64,
) -> Option<T> {
    context
        .data(|data| data.get_temp::<(T, u64)>(key))
        .filter(|(_, last)| last + 1 >= pass)
        .map(|(value, _)| value)
}

/// Centred over the main window when it opens, then left where the user puts it: the
/// position stays the same while the dialog is shown in consecutive passes, so moving or
/// resizing the main window does not move the dialog.
fn placement(
    context: &egui::Context,
    id: egui::ViewportId,
    size: egui::Vec2,
) -> Option<egui::Pos2> {
    let key = egui::Id::new(("turbocull-dialog-position", id));
    let pass = context.cumulative_pass_nr();
    let position = match kept::<egui::Pos2>(context, key, pass) {
        Some(position) => position,
        None => {
            let main = context.input(|input| input.viewport().outer_rect)?;
            (main.center() - size / 2.0).max(main.min)
        }
    };
    context.data_mut(|data| data.insert_temp(key, (position, pass)));
    Some(position)
}

fn icon() -> Arc<egui::IconData> {
    static ICON: OnceLock<Arc<egui::IconData>> = OnceLock::new();
    ICON.get_or_init(|| {
        let size = 32;
        Arc::new(egui::IconData {
            rgba: turbocull_egui::icon_art::icon_rgba(size),
            width: size,
            height: size,
        })
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_viewports_keep_their_title_and_desktop_identity() {
        let main = main_viewport();
        let dialog = application_viewport(egui::ViewportBuilder::default().with_title("Dialog"));
        assert_eq!(main.title.as_deref(), Some("TurboCull"));
        assert_eq!(dialog.title.as_deref(), Some("Dialog"));
        assert!(main.icon.is_some());
        #[cfg(target_os = "linux")]
        {
            assert_eq!(main.app_id.as_deref(), Some("turbocull"));
            assert_eq!(dialog.app_id.as_deref(), Some("turbocull"));
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(main.app_id.is_none());
            assert!(dialog.app_id.is_none());
        }
    }

    fn pass(context: &egui::Context, main: egui::Rect, body: impl FnMut(&mut egui::Ui)) {
        let mut input = egui::RawInput::default();
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                outer_rect: Some(main),
                ..Default::default()
            },
        );
        let mut output = context.run_ui(input, body);
        output.textures_delta.clear();
    }

    #[test]
    fn a_dialog_opens_centred_on_the_main_window_and_then_stays_where_it_is() {
        let context = egui::Context::default();
        let id = egui::ViewportId::from_hash_of("placement-test");
        let size = egui::vec2(400.0, 200.0);
        let first = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0));
        let moved = first.translate(egui::vec2(500.0, 0.0));
        let mut placed = Vec::new();
        pass(&context, first, |ui| {
            placed.push(placement(ui.ctx(), id, size))
        });
        pass(&context, moved, |ui| {
            placed.push(placement(ui.ctx(), id, size))
        });
        // Closed for one pass: the next opening centres on the main window again.
        pass(&context, moved, |_| {});
        pass(&context, moved, |ui| {
            placed.push(placement(ui.ctx(), id, size))
        });
        assert_eq!(
            placed,
            [
                Some(egui::pos2(300.0, 300.0)),
                Some(egui::pos2(300.0, 300.0)),
                Some(egui::pos2(800.0, 300.0)),
            ]
        );
    }

    #[test]
    fn a_prompt_becomes_a_normal_window_only_after_it_had_focus_and_lost_it() {
        let opened = Raise::default();
        // Not focused yet (window still being created): stays on top.
        assert!(!opened.next(None).lowered);
        assert!(!opened.next(Some(false)).lowered);
        let focused = opened.next(Some(true));
        assert!(!focused.lowered);
        let lowered = focused.next(Some(false));
        assert!(lowered.lowered);
        // Focusing the prompt again does not raise it above other windows again.
        assert!(lowered.next(Some(true)).lowered);
    }

    #[test]
    fn a_first_size_never_passes_the_monitor_or_the_minimum() {
        let min = egui::vec2(318.5, 162.5);
        let wanted = egui::vec2(1720.0, 1280.0);
        assert_eq!(first_size(wanted, min, None), wanted, "monitor not known");
        assert_eq!(first_size(egui::vec2(200.0, 100.0), min, None), min);
        assert_eq!(
            first_size(wanted, min, Some(egui::vec2(1920.0, 1080.0))),
            egui::vec2(1720.0, 972.0)
        );
        assert_eq!(
            first_size(wanted, min, Some(egui::vec2(300.0, 100.0))),
            min,
            "the minimum wins over a tiny monitor"
        );
    }

    #[test]
    fn an_embedded_list_stops_above_the_screen_bottom() {
        let context = egui::Context::default();
        crate::appearance::apply_text_scale(&context, 2.0);
        let em = crate::appearance::em(&context);
        let main = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut found = None;
        let mut input = egui::RawInput {
            screen_rect: Some(main),
            ..Default::default()
        };
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                outer_rect: Some(main),
                ..Default::default()
            },
        );
        let mut output = context.run_ui(input, |ui| {
            found = Some((ui.cursor().top(), pane_height(ui, 40.0, 4.0)));
        });
        output.textures_delta.clear();
        let (top, height) = found.unwrap();
        // 40 units (1040 points) would pass a 600-point screen.
        assert!((height - (600.0 - top - 4.0 * em)).abs() < 1e-3, "{height}");
    }

    #[test]
    fn list_heights_are_in_text_units_at_each_text_size() {
        for percent in [75, 100, 200] {
            let context = egui::Context::default();
            crate::appearance::apply_text_scale(&context, percent as f32 / 100.0);
            let em = crate::appearance::em(&context);
            let main = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            for embed in [true, false] {
                context.set_embed_viewports(embed);
                let mut heights = None;
                pass(&context, main, |ui| {
                    let available = ui.available_height();
                    heights = Some((
                        available,
                        pane_height(ui, 10.0, 4.0),
                        pane_height(ui, 1.0, 1e6),
                    ));
                });
                let (available, normal, squeezed) = heights.unwrap();
                let wanted = if embed {
                    10.0 * em
                } else {
                    available - 4.0 * em
                };
                assert!((normal - wanted).abs() < 1e-3, "{percent} %, embed {embed}");
                let low = if embed { em } else { PANE_MIN * em };
                assert!((squeezed - low).abs() < 1e-3, "{percent} %, embed {embed}");
            }
        }
    }

    #[test]
    fn dialogs_draw_embedded_and_through_the_viewport_fallback() {
        for embed in [true, false] {
            let context = egui::Context::default();
            context.set_embed_viewports(embed);
            let mut drawn = false;
            let mut close = true;
            let main = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            pass(&context, main, |ui| {
                close = Dialog::new("Dialog test", [300.0, 200.0])
                    .closable()
                    .prompt()
                    .show(ui.ctx(), |_| drawn = true)
                    .close;
            });
            assert!(drawn, "embed_viewports = {embed}");
            assert!(!close, "embed_viewports = {embed}");
        }
    }

    /// Every dialog goes through [`Dialog`], so all of them are native windows.
    #[test]
    fn no_dialog_builds_its_own_egui_window() {
        fn visit(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && !path.ends_with("native_window.rs")
                    && std::fs::read_to_string(&path)
                        .unwrap()
                        .contains("egui::Window::new(")
                {
                    found.push(path.display().to_string());
                }
            }
        }
        let mut found = Vec::new();
        visit(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "use native_window::Dialog in {found:?}");
    }
}
