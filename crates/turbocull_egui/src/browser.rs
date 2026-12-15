//! Left folder-browser pane (design Section 13.1), laid out like the Windows Explorer
//! navigation pane: OS library folders, then drives, each a tree with +/- expanders. A click
//! on a folder opens it for culling through the normal close (final sync, retained local copy)
//! and open flow. Listings run on background threads; an unreadable folder shows its error,
//! never an empty list.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use eframe::egui;
use turbocull_egui::platform::locations::{
    BrowserRoots, FolderListing, Location, LocationKind, browser_roots, display_name,
    has_subfolders, list_subfolders, plain_path, same_folder,
};

use super::{CloseTarget, DesktopApp};

type ListingResult = Result<FolderListing, String>;
type ProbeResult = Result<bool, String>;
const MAX_PROBES: usize = 4;

/// Tree indent per level and expander box side, in text units (design 13.4).
const INDENT: f32 = 1.1;
const EXPANDER: f32 = 0.85;

#[derive(Default)]
struct Node {
    expanded: bool,
    loading: bool,
    listing: Option<ListingResult>,
}

pub(super) struct BrowserState {
    roots: Option<BrowserRoots>,
    roots_pending: Option<Receiver<BrowserRoots>>,
    nodes: HashMap<PathBuf, Node>,
    probes: Vec<(PathBuf, Receiver<ProbeResult>)>,
    hints: HashMap<PathBuf, ProbeResult>,
    sender: Sender<(PathBuf, ListingResult)>,
    receiver: Receiver<(PathBuf, ListingResult)>,
    /// Open folder the tree was last expanded to.
    revealed: Option<PathBuf>,
    pub(super) status: Option<String>,
}

impl Default for BrowserState {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            roots: None,
            roots_pending: None,
            nodes: HashMap::new(),
            probes: Vec::new(),
            hints: HashMap::new(),
            sender,
            receiver,
            revealed: None,
            status: None,
        }
    }
}

#[derive(Default)]
pub(super) struct BrowserActions {
    pub(super) open: Option<PathBuf>,
}

/// What the tree asked for while it was drawn; applied after drawing.
#[derive(Default)]
struct TreeActions {
    probe: Vec<PathBuf>,
    open: Option<PathBuf>,
    toggle: Option<PathBuf>,
    refresh: bool,
}

impl BrowserState {
    fn probe(&mut self, path: PathBuf) {
        let (sender, receiver) = mpsc::sync_channel(1);
        let folder = path.clone();
        match std::thread::Builder::new()
            .name("turbocull-folder-probe".into())
            .spawn(move || {
                let result = has_subfolders(&folder).map_err(|error| error.to_string());
                let _ = sender.send(result);
            }) {
            Ok(_) => self.probes.push((path, receiver)),
            Err(error) => {
                self.hints.insert(path, Err(error.to_string()));
            }
        }
    }

    fn expandable(&self, path: &Path) -> Option<bool> {
        if let Some(node) = self.nodes.get(path) {
            return match &node.listing {
                Some(Ok(listing)) => Some(!listing.folders.is_empty()),
                _ if node.expanded => Some(true),
                _ => None,
            };
        }
        self.hints.get(path)?.as_ref().ok().copied()
    }

    #[cfg(test)]
    pub(super) fn is_listing(&self) -> bool {
        self.roots_pending.is_some() || self.nodes.values().any(|node| node.loading)
    }

    #[cfg(test)]
    pub(super) fn listing(&self, path: &Path) -> Option<&ListingResult> {
        self.nodes.get(path)?.listing.as_ref()
    }

    /// Expands `path` and lists it when no listing is kept yet.
    pub(super) fn expand(&mut self, path: &Path) {
        let node = self.nodes.entry(path.to_path_buf()).or_default();
        node.expanded = true;
        if node.listing.is_none() && !node.loading {
            node.loading = true;
            spawn_listing(path.to_path_buf(), self.sender.clone());
        }
    }

    fn toggle(&mut self, path: &Path) {
        if self.nodes.get(path).is_some_and(|node| node.expanded) {
            if let Some(node) = self.nodes.get_mut(path) {
                node.expanded = false;
            }
        } else {
            self.expand(path);
        }
    }

    /// Lists every expanded folder and the roots again.
    fn refresh(&mut self) {
        self.probes.clear();
        self.hints.clear();
        (self.sender, self.receiver) = mpsc::channel();
        self.roots_pending = None;
        self.roots = None;
        let expanded: Vec<PathBuf> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.expanded)
            .map(|(path, _)| path.clone())
            .collect();
        self.nodes.clear();
        for path in expanded {
            self.expand(&path);
        }
    }

    /// Receives finished listings; true while any is still running.
    fn poll(&mut self) -> bool {
        self.probes.retain(|(path, receiver)| {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => Err("Folder check stopped".into()),
            };
            self.hints.insert(path.clone(), result);
            false
        });
        while let Ok((path, result)) = self.receiver.try_recv() {
            let node = self.nodes.entry(path).or_default();
            node.loading = false;
            node.listing = Some(result);
        }
        if let Some(receiver) = &self.roots_pending {
            match receiver.try_recv() {
                Ok(roots) => {
                    self.roots = Some(roots);
                    self.roots_pending = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.roots = Some(BrowserRoots::default());
                    self.roots_pending = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.roots.is_none() && self.roots_pending.is_none() {
            let (sender, receiver) = mpsc::sync_channel(1);
            let spawned = std::thread::Builder::new()
                .name("turbocull-browser-roots".into())
                .spawn(move || {
                    let _ = sender.send(browser_roots());
                });
            if spawned.is_ok() {
                self.roots_pending = Some(receiver);
            } else {
                self.roots = Some(BrowserRoots::default());
            }
        }
        !self.probes.is_empty()
            || self.roots_pending.is_some()
            || self.nodes.values().any(|node| node.loading)
    }

    /// Expands the tree down to `open` under the deepest root that contains it.
    fn reveal(&mut self, open: &Path) {
        let Some(roots) = &self.roots else {
            return;
        };
        let open = plain_path(open);
        let ancestors: Vec<&Path> = open.ancestors().skip(1).collect();
        let root = roots
            .libraries
            .iter()
            .chain(&roots.drives)
            .filter(|root| ancestors.iter().any(|path| same_folder(path, &root.path)))
            .max_by_key(|root| root.path.components().count())
            .map(|root| root.path.clone());
        let Some(root) = root else {
            return;
        };
        let depth = root.components().count();
        let mut path = root.clone();
        self.expand(&path);
        for component in open.components().skip(depth) {
            if path.join(component) == open {
                break;
            }
            path.push(component);
            self.expand(&path);
        }
    }
}

fn spawn_listing(path: PathBuf, sender: Sender<(PathBuf, ListingResult)>) {
    let worker_path = path.clone();
    let worker_sender = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("turbocull-folder-list".into())
        .spawn(move || {
            let result = list_subfolders(&worker_path)
                .map_err(|error| format!("Cannot list {}: {error}", worker_path.display()));
            let _ = worker_sender.send((worker_path, result));
        });
    if let Err(error) = spawned {
        let _ = sender.send((path, Err(format!("Cannot list folders: {error}"))));
    }
}

/// Folder colour of the tree, matching the toolbar's Open Folder icon.
const FOLDER: egui::Color32 = egui::Color32::from_rgb(232, 170, 40);

/// Glyph and colour of a root location.
fn location_icon(kind: LocationKind) -> (&'static str, egui::Color32) {
    use egui::Color32 as C;
    match kind {
        LocationKind::Home => ("🗄", C::from_rgb(130, 140, 160)),
        LocationKind::Desktop => ("🖥", C::from_rgb(40, 184, 200)),
        LocationKind::Documents => ("🖹", C::from_rgb(66, 133, 244)),
        LocationKind::Downloads => ("⏷", C::from_rgb(52, 168, 83)),
        LocationKind::Pictures => ("🖼", C::from_rgb(238, 132, 32)),
        LocationKind::Videos => ("🎞", C::from_rgb(156, 98, 230)),
        LocationKind::Music => ("♫", C::from_rgb(230, 90, 130)),
        LocationKind::FixedDrive | LocationKind::Root => ("🖴", C::from_rgb(120, 150, 180)),
        LocationKind::RemovableDrive => ("🖴", C::from_rgb(30, 170, 170)),
        LocationKind::NetworkDrive => ("🖧", C::from_rgb(90, 170, 240)),
    }
}

/// A row text with a coloured icon; the label keeps the button's own text colour.
fn icon_label(ui: &egui::Ui, glyph: &str, colour: egui::Color32, label: &str) -> egui::WidgetText {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let format = |color| egui::TextFormat {
        font_id: font.clone(),
        color,
        valign: egui::Align::Center,
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::default();
    let colour = crate::commands::tint(colour, ui.visuals().dark_mode);
    job.append(glyph, 0.0, format(colour));
    job.append(label, 4.0, format(egui::Color32::PLACEHOLDER));
    job.into()
}

/// A small boxed +/- expander, as in the Explorer navigation pane.
fn expander(ui: &mut egui::Ui, expanded: bool) -> egui::Response {
    let side = crate::appearance::text_units(ui.ctx(), EXPANDER);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
    let visuals = ui.style().interact(&response);
    let stroke = egui::Stroke::new(1.0, visuals.fg_stroke.color);
    let painter = ui.painter();
    painter.rect_stroke(rect.shrink(0.5), 1.0, stroke, egui::StrokeKind::Inside);
    let centre = rect.center();
    let arm = rect.width() * 0.25;
    painter.line_segment(
        [centre - egui::vec2(arm, 0.0), centre + egui::vec2(arm, 0.0)],
        stroke,
    );
    if !expanded {
        painter.line_segment(
            [centre - egui::vec2(0.0, arm), centre + egui::vec2(0.0, arm)],
            stroke,
        );
    }
    response.on_hover_text(if expanded { "Collapse" } else { "Expand" })
}

/// One drawing pass over the tree.
struct Tree<'a> {
    state: &'a BrowserState,
    open: Option<&'a Path>,
    actions: TreeActions,
}

impl Tree<'_> {
    fn roots(&mut self, ui: &mut egui::Ui, roots: &[Location]) {
        for root in roots {
            let icon = location_icon(root.kind);
            self.row(ui, &root.path, Some(&root.label), Some(icon), 0);
        }
    }

    /// Draws one folder row and, when expanded, its subfolders. A row outside the visible
    /// area only reserves its height, so a folder with thousands of subfolders stays cheap.
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        label: Option<&str>,
        icon: Option<(&str, egui::Color32)>,
        depth: usize,
    ) {
        let (state, open) = (self.state, self.open);
        let actions = &mut self.actions;
        let node = state.nodes.get(path);
        let expandable = state.expandable(path);
        let expanded = expandable == Some(true) && node.is_some_and(|node| node.expanded);
        let is_open = open.is_some_and(|open| same_folder(open, path));
        let indent = crate::appearance::text_units(ui.ctx(), INDENT);
        let expander_side = crate::appearance::text_units(ui.ctx(), EXPANDER);
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        let slot = egui::Rect::from_min_size(ui.cursor().min, size);
        if !ui.is_rect_visible(slot) {
            ui.allocate_exact_size(size, egui::Sense::hover());
        } else {
            if node.is_none()
                && !state.hints.contains_key(path)
                && state.probes.len() + actions.probe.len() < MAX_PROBES
                && !state.probes.iter().any(|(pending, _)| pending == path)
                && !actions.probe.iter().any(|pending| pending == path)
            {
                actions.probe.push(path.to_path_buf());
            }
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * indent);
                if expandable != Some(true) {
                    let error = match node {
                        Some(node) => node
                            .listing
                            .as_ref()
                            .and_then(|listing| listing.as_ref().err()),
                        None => state.hints.get(path).and_then(|hint| hint.as_ref().err()),
                    };
                    if let Some(error) = error {
                        ui.colored_label(ui.visuals().error_fg_color, "!")
                            .on_hover_text(error);
                    } else {
                        ui.allocate_exact_size(
                            egui::Vec2::splat(expander_side),
                            egui::Sense::hover(),
                        );
                    }
                } else if expander(ui, expanded).clicked() {
                    actions.toggle = Some(path.to_path_buf());
                }
                let (glyph, colour) = icon.unwrap_or((if expanded { "🗁" } else { "🗀" }, FOLDER));
                let label = label.map_or_else(|| display_name(path), str::to_owned);
                let text = icon_label(ui, glyph, colour, &label);
                let response = ui
                    .add(egui::Button::selectable(is_open, text).truncate())
                    .on_hover_text(format!("{}\nClick to open for culling", path.display()));
                if response.clicked() {
                    actions.open = Some(path.to_path_buf());
                }
                if expandable != Some(false) && response.double_clicked() {
                    actions.toggle = Some(path.to_path_buf());
                }
                response.context_menu(|ui| {
                    ui.weak(path.display().to_string());
                    if ui.button("Open for Culling").clicked() {
                        actions.open = Some(path.to_path_buf());
                        ui.close();
                    }
                    if expandable != Some(false)
                        && ui
                            .button(if expanded { "Collapse" } else { "Expand" })
                            .clicked()
                    {
                        actions.toggle = Some(path.to_path_buf());
                        ui.close();
                    }
                    if ui.button("Refresh").clicked() {
                        actions.refresh = true;
                        ui.close();
                    }
                });
            });
        }
        if !expanded {
            return;
        }
        let child_indent = (depth + 1) as f32 * indent + expander_side + 4.0;
        match node.and_then(|node| node.listing.as_ref()) {
            None => {
                ui.horizontal(|ui| {
                    ui.add_space(child_indent);
                    ui.spinner();
                    ui.weak("Listing...");
                });
            }
            Some(Err(error)) => {
                ui.horizontal(|ui| {
                    ui.add_space(child_indent);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(error).color(ui.visuals().error_fg_color),
                        )
                        .wrap(),
                    );
                });
            }
            Some(Ok(listing)) => {
                for child in &listing.folders {
                    self.row(ui, child, None, None, depth + 1);
                }
            }
        }
    }
}

fn matches_open_folder(folder: &Path, path: &Path) -> bool {
    same_folder(folder, path)
        || path
            .canonicalize()
            .is_ok_and(|resolved| same_folder(folder, &resolved))
}

impl DesktopApp {
    /// Receives finished listings and keeps the tree expanded to the open folder.
    pub(super) fn check_browser(&mut self, context: &egui::Context) {
        if self.browser.poll() {
            context.request_repaint_after(std::time::Duration::from_millis(50));
        }
        let open = self
            .folder
            .as_ref()
            .map(|folder| folder.folder().to_path_buf());
        if let Some(open) = open
            && self.browser.roots.is_some()
            && self.browser.revealed.as_deref() != Some(open.as_path())
        {
            self.browser.reveal(&open);
            self.browser.revealed = Some(open);
        }
    }

    /// Opens `path` for culling: the open folder is closed first through the usual flow
    /// (final sync, retained local copy), and the new folder opens once that is done.
    pub(super) fn open_from_browser(&mut self, path: PathBuf, context: &egui::Context) {
        self.browser.status = None;
        if self.pending_folder.is_some() {
            self.browser.status = Some("Another folder is still opening.".into());
            return;
        }
        if self.conversion_reads(&path) {
            self.browser.status = Some(crate::app::switch::CONVERSION_READS_FOLDER.into());
            return;
        }
        if self.job_uses_folder(&path) {
            self.browser.status = Some(crate::app::detached_job::JOB_USES_FOLDER.into());
            return;
        }
        if let Some(scanning) = &self.scanning_path {
            if matches_open_folder(scanning, &path) {
                self.browser.status = Some("This folder is already open.".into());
            } else {
                self.switch.scan_prompt = Some(path);
            }
            return;
        }
        if self
            .folder
            .as_ref()
            .is_some_and(|folder| matches_open_folder(folder.folder(), &path))
        {
            self.browser.status = Some("This folder is already open.".into());
            return;
        }
        self.open_after_close = Some(path);
        if self.folder.is_some() && self.request_close(CloseTarget::Folder) {
            self.close_with_final_sync(CloseTarget::Folder, false, context);
        }
        self.open_after_close_when_ready();
    }

    /// Opens the folder chosen in the browser once the previous one is fully released.
    pub(super) fn open_after_close_when_ready(&mut self) {
        if self.open_after_close.is_none()
            || self.folder.is_some()
            || self.scanning_path.is_some()
            || self.pending_folder.is_some()
            || self.close_request.is_some()
            || self.close_after_jobs.is_some()
            || self.close_after_sync.is_some()
            || self.closing()
            || !self.stopping_workers.is_empty()
        {
            return;
        }
        let Some(path) = self.open_after_close.take() else {
            return;
        };
        self.drop_open_earlier_prompt();
        self.unpublished_prompt = None;
        self.folder_path = path.display().to_string();
        self.open_folder();
    }

    /// Draws the tree and returns the folder to open, if one was clicked.
    pub(super) fn folder_browser(&mut self, ui: &mut egui::Ui) -> BrowserActions {
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.strong("Folders");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                refresh = ui
                    .small_button("⟳")
                    .on_hover_text("List the drives and every expanded folder again")
                    .clicked();
            });
        });
        let status = self.browser.status.as_deref().unwrap_or(" ");
        ui.add(egui::Label::new(egui::RichText::new(status).weak()).truncate());
        ui.separator();
        let open = self
            .folder
            .as_ref()
            .map(|folder| folder.folder().to_path_buf())
            .or_else(|| self.open_after_close.clone());
        let mut tree = Tree {
            state: &self.browser,
            open: open.as_deref(),
            actions: TreeActions::default(),
        };
        let state = tree.state;
        egui::ScrollArea::both()
            .id_salt("browser-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let Some(roots) = &state.roots else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Finding drives...");
                    });
                    return;
                };
                tree.roots(ui, &roots.libraries);
                if !roots.libraries.is_empty() {
                    ui.separator();
                }
                ui.weak(if cfg!(windows) { "This PC" } else { "Volumes" });
                tree.roots(ui, &roots.drives);
            });
        let actions = tree.actions;
        if let Some(path) = actions.toggle {
            self.browser.toggle(&path);
        }
        if refresh || actions.refresh {
            self.browser.refresh();
            self.browser.revealed = None;
        } else if !actions.probe.is_empty() {
            for path in actions.probe {
                self.browser.probe(path);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        BrowserActions { open: actions.open }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expander_waits_for_a_visible_child_and_prefers_the_full_listing() {
        let mut state = BrowserState {
            roots: Some(BrowserRoots::default()),
            ..Default::default()
        };
        let path = Path::new("album");
        assert_eq!(state.expandable(path), None);
        for found in [false, true] {
            let (sender, receiver) = mpsc::sync_channel(1);
            state.probes.push((path.to_owned(), receiver));
            sender.send(Ok(found)).unwrap();
            state.poll();
            assert_eq!(state.expandable(path), Some(found));
        }
        state
            .sender
            .send((path.to_owned(), Ok(FolderListing::default())))
            .unwrap();
        state.poll();
        assert_eq!(state.expandable(path), Some(false));
        state.refresh();
        assert_eq!(state.expandable(path), None);
    }

    #[test]
    fn open_folder_comparison_resolves_aliases_but_not_other_folders() {
        let folder = std::env::current_dir().unwrap().canonicalize().unwrap();
        let alias = plain_path(&folder)
            .join("..")
            .join(folder.file_name().unwrap());
        assert!(matches_open_folder(&folder, &alias));
        assert!(!matches_open_folder(&folder, folder.parent().unwrap()));
    }

    #[test]
    fn the_expander_box_is_in_text_units_at_each_text_size() {
        let context = egui::Context::default();
        for (percent, body) in [(75, 9.75), (100, 13.0), (200, 26.0)] {
            crate::appearance::apply_text_scale(&context, percent as f32 / 100.0);
            let mut side = 0.0;
            let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                side = expander(ui, false).rect.width();
            });
            output.textures_delta.clear();
            // egui rounds widget rects to whole pixels (1 point per pixel here).
            assert!((side - EXPANDER * body).abs() <= 0.5, "{percent} %: {side}");
        }
    }

    #[test]
    fn every_browser_icon_has_a_glyph_in_the_default_fonts() {
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let kinds = [
            LocationKind::Home,
            LocationKind::Desktop,
            LocationKind::Documents,
            LocationKind::Downloads,
            LocationKind::Pictures,
            LocationKind::Videos,
            LocationKind::Music,
            LocationKind::FixedDrive,
            LocationKind::RemovableDrive,
            LocationKind::NetworkDrive,
        ];
        // Glyphs drawn by the browser, the folder bar and the Browse buttons.
        let icons: String = kinds.map(|kind| location_icon(kind).0).concat() + "🗀🗁⟳⏷•";
        let font = egui::FontId::proportional(14.0);
        for icon in icons.chars() {
            assert!(
                context.fonts_mut(|fonts| fonts.has_glyphs(&font, &icon.to_string())),
                "{icon}"
            );
        }
    }
}
