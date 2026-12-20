//! Menu bar, toolbar and context menus (design Section 13.1 "Command surfaces"). Every
//! surface offers the same commands with the same availability, and a disabled command says
//! why. Commands act on the displayed photo or the explicit selection, never on a photo that
//! is still loading; there is no delete or undo command.

use eframe::egui;
use turbocull_core::db::{BulkEdit, PhotoDecision};
use turbocull_core::inspection::{View, Zoom, zoom_multiplier};
use turbocull_core::settings::layout::PanelMode;
use turbocull_core::settings::shortcuts::ShortcutAction;
use turbocull_core::settings::viewer::InitialView;
use turbocull_core::transfer::{CollisionPolicy, TransferKind};

use super::panes::{FullscreenPanel, Pane, mode_label};
use super::{CloseTarget, DesktopApp, GroupAction, XmpAction, same_record, settings_window};

pub(super) mod help;
mod menus;
mod toolbar;
mod windows;

pub(crate) use toolbar::{Icon, tint, tool_button};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Command {
    /// Choose a folder in the native dialog and open it for culling.
    OpenFolder,
    ScanPhotos,
    SyncNow,
    ConvertFolder,
    /// **Tools > File operations...**: a whole-folder job on any folder (design 10.5).
    FileOperations,
    CloseFolder,
    Settings,
    Quit,
    /// Like the rating keys: the selection when there is one, otherwise the displayed photo.
    Rate(u8),
    ToggleKeep,
    /// Always the displayed photo (viewer context menu).
    RateDisplayed(u8),
    ToggleKeepDisplayed,
    SelectAll,
    ClearSelection,
    GroupSelected,
    UngroupSelected,
    Previous,
    Next,
    ToggleGroups,
    ToggleAutoAdvance,
    ZoomFit,
    ZoomActual,
    ZoomIn,
    ZoomOut,
    /// Shows the displayed photo in this view (design Section 5.3 item 6); not saved.
    InitialView(InitialView),
    FullDetail,
    /// Turns the displayed photo a quarter clockwise (design Section 13.5).
    RotateClockwise,
    TogglePeaking,
    ToggleHistogram,
    /// Starts the copy or move set up in its Tools dialog.
    TransferSelected,
    /// Starts the rename set up in its Tools dialog.
    RenameSelected,
    /// Opens a Tools dialog for the selection (or the displayed photo).
    OpenTool(Tool),
    ExportXmp,
    ImportXmp,
    PurgeXmp,
    RebuildXmp,
    Shortcuts,
    About,
    /// Help pages and the bug-report helpers (owner decision 2026-10-31 (c)).
    GettingStarted,
    SavedData,
    CopyDiagnostics,
    OpenDataFolder,
    ReportBug,
    ThirdPartyNotices,
    /// Open the failure list.
    Problems,
    ToggleBrowser,
    TogglePreview,
    DetachPreview,
    ToggleFullscreen,
    /// Widen (positive) or narrow a side pane by keyboard steps.
    ResizePane(Pane, i32),
    SetPanel(FullscreenPanel, PanelMode),
    ResetPanelPositions,
}

/// Tools dialogs that act on the selection (owner decision 2026-10-14 (c)). Convert to JPEG
/// is [`Command::ConvertFolder`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tool {
    Rename,
    Copy,
    Move,
    /// The Rename dialog with Convert timezone switched on.
    Timezone,
}

impl Tool {
    pub(super) fn title(self) -> &'static str {
        match self {
            Tool::Rename => "Rename",
            Tool::Copy => "Copy",
            Tool::Move => "Move",
            Tool::Timezone => "Convert Timezone",
        }
    }

    pub(super) fn renames_in_place(self) -> bool {
        matches!(self, Tool::Rename | Tool::Timezone)
    }

    fn shortcut(self) -> ShortcutAction {
        match self {
            Tool::Rename => ShortcutAction::RenameDialog,
            Tool::Copy => ShortcutAction::CopyDialog,
            Tool::Move => ShortcutAction::MoveDialog,
            Tool::Timezone => ShortcutAction::TimezoneDialog,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HelpPage {
    Shortcuts,
    About,
    GettingStarted,
    SavedData,
    /// The text that **Copy Diagnostic Info** put on the clipboard.
    Diagnostics,
    ThirdPartyNotices,
}

const NO_FOLDER: &str = "Open a folder first";
const IN_REVIEW: &str = "Finish or leave the photo identity review first";
const NO_TARGETS: &str = "Select photos or a group first";
const NO_JOB_TARGETS: &str = "Select or display a photo first";
const JOB_RUNNING: &str = "Another file job is running";
const SCAN_RUNNING: &str = "The folder scan is still running";
const NO_FOLDER_WRITES: &str = turbocull_egui::constants::READ_ONLY_FOLDER;
const CONVERTING: &str = "JPEG conversion is reading this folder";
const NOT_SHOWN: &str = "No photo is displayed yet";

impl DesktopApp {
    /// The displayed image belongs to the record the viewer will edit.
    pub(super) fn displayed_editable(&self) -> bool {
        self.selected_review.is_none()
            && self.presented_photo.as_ref().is_some_and(|shown| {
                self.selected_photo.as_ref().is_some_and(|selected| {
                    same_record(selected, &shown.photo)
                        && selected.file_version == shown.photo.file_version
                })
            })
    }

    pub(super) fn viewer_view(&self) -> Option<View> {
        let (area, pixels_per_point) = self.viewer_viewport?;
        let source = self
            .turned_source_size()?
            .map(|side| u32::try_from(side).unwrap_or(u32::MAX));
        View::new(area, source, pixels_per_point)
    }

    /// `Ok` when `command` can run now, otherwise why not.
    pub(super) fn command_state(&self, command: Command) -> Result<(), &'static str> {
        let folder = self.folder.is_some();
        let require = |condition: bool, reason: &'static str| {
            if condition { Ok(()) } else { Err(reason) }
        };
        let targets = || {
            require(folder, NO_FOLDER)?;
            require(self.selected_review.is_none(), IN_REVIEW)?;
            require(self.has_targets(), NO_TARGETS)
        };
        let job_targets = || {
            require(folder, NO_FOLDER)?;
            require(self.selected_review.is_none(), IN_REVIEW)?;
            require(self.has_job_targets(), NO_JOB_TARGETS)
        };
        let job_free = || {
            require(
                self.pending_job.is_none()
                    && self.job_queued.is_none()
                    && self.detached_job.is_none(),
                JOB_RUNNING,
            )
        };
        let scan_free = || require(self.pending_scan.is_none(), SCAN_RUNNING);
        let zoomable = || {
            require(self.selected_review.is_none(), IN_REVIEW)?;
            require(self.viewer_view().is_some(), NOT_SHOWN)
        };
        match command {
            Command::Settings
            | Command::Quit
            | Command::Shortcuts
            | Command::About
            | Command::GettingStarted
            | Command::SavedData
            | Command::CopyDiagnostics
            | Command::ReportBug
            | Command::ThirdPartyNotices
            | Command::FileOperations
            | Command::Problems => Ok(()),
            Command::OpenDataFolder => {
                require(self.data_folder().is_some(), "This run has no data folder")
            }
            Command::OpenFolder => require(
                self.pending_folder.is_none(),
                "Another folder is still opening",
            ),
            Command::ToggleAutoAdvance | Command::TogglePeaking | Command::ToggleHistogram => {
                Ok(())
            }
            Command::ToggleBrowser
            | Command::TogglePreview
            | Command::DetachPreview
            | Command::ToggleFullscreen
            | Command::SetPanel(..)
            | Command::ResetPanelPositions => Ok(()),
            Command::ResizePane(pane, _) => {
                require(!self.layout.fullscreen, "Leave fullscreen first")?;
                match pane {
                    Pane::Browser => {
                        require(self.layout.browser_open, "Show the folder browser first")
                    }
                    Pane::Preview => {
                        require(self.layout.preview_open, "Show the preview pane first")?;
                        require(
                            !self.layout.preview_detached,
                            "The preview is in its own window",
                        )
                    }
                }
            }
            Command::ScanPhotos => {
                require(self.scanning_path.is_none(), "A scan is already running")?;
                require(folder, NO_FOLDER)?;
                require(
                    self.pending_sync.is_none(),
                    "The folder database is being synced",
                )?;
                job_free()
            }
            Command::SyncNow => {
                require(folder, NO_FOLDER)?;
                require(
                    !self.direct_mode(),
                    "Decisions are saved in the folder's .turbocull.db; nothing to sync",
                )?;
                require(self.pending_sync.is_none(), "A sync is already running")?;
                require(self.folder_write_enabled, NO_FOLDER_WRITES)?;
                scan_free()?;
                job_free()
            }
            Command::ConvertFolder => require(folder, NO_FOLDER),
            Command::CloseFolder => require(folder, NO_FOLDER),
            Command::Rate(_) | Command::ToggleKeep => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)?;
                require(
                    self.has_targets() || self.displayed_editable(),
                    "No photo is displayed or selected",
                )
            }
            Command::RateDisplayed(_) | Command::ToggleKeepDisplayed => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)?;
                require(self.displayed_editable(), NOT_SHOWN)
            }
            Command::SelectAll | Command::ToggleGroups => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)
            }
            Command::ClearSelection | Command::GroupSelected | Command::UngroupSelected => {
                targets()
            }
            Command::Previous | Command::Next => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)?;
                require(self.selected_photo.is_some(), "No photo in this view")?;
                require(self.can_step_photo(), "Wait for the photo to load")
            }
            Command::ZoomFit
            | Command::ZoomActual
            | Command::ZoomIn
            | Command::ZoomOut
            | Command::InitialView(_) => zoomable(),
            Command::FullDetail => {
                zoomable()?;
                require(
                    self.pinned_zoom.is_none(),
                    "Pinned zoom already uses full detail",
                )?;
                require(
                    !self.inspection_full
                        && !self
                            .presented_photo
                            .as_ref()
                            .is_some_and(|shown| shown.viewport.is_some()),
                    "Full preview detail is already on",
                )
            }
            Command::RotateClockwise => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)?;
                require(self.displayed_editable(), NOT_SHOWN)?;
                if self.rotation_may_save() {
                    job_free()?;
                    require(!self.converting_open_folder(), CONVERTING)?;
                }
                Ok(())
            }
            Command::OpenTool(_) => job_targets(),
            Command::TransferSelected => {
                job_targets()?;
                scan_free()?;
                job_free()?;
                let moving = self.transfer_kind == TransferKind::Move;
                require(
                    !self.destination_path.trim().is_empty(),
                    "Enter a target folder first",
                )?;
                require(
                    !self.settings.read_only_targets,
                    turbocull_egui::constants::READ_ONLY_TARGETS,
                )?;
                require(!moving || self.folder_write_enabled, NO_FOLDER_WRITES)
            }
            Command::RenameSelected => {
                job_targets()?;
                scan_free()?;
                job_free()?;
                require(self.folder_write_enabled, NO_FOLDER_WRITES)?;
                require(
                    self.collision_policy != CollisionPolicy::Replace,
                    "Replace is not offered for renames; choose another collision option",
                )
            }
            Command::ExportXmp | Command::ImportXmp | Command::PurgeXmp | Command::RebuildXmp => {
                require(folder, NO_FOLDER)?;
                require(self.selected_review.is_none(), IN_REVIEW)?;
                scan_free()?;
                job_free()?;
                require(
                    self.xmp_confirm.is_none(),
                    "An XMP action is waiting for Continue",
                )?;
                require(
                    self.xmp_whole_folder || self.has_job_targets(),
                    "Select photos, or choose Whole folder in the XMP section",
                )?;
                require(
                    matches!(command, Command::ImportXmp | Command::RebuildXmp)
                        || self.folder_write_enabled,
                    NO_FOLDER_WRITES,
                )
            }
        }
    }

    /// Keyboard hint shown beside a command.
    fn command_shortcut(&self, command: Command) -> Option<String> {
        let action = match command {
            Command::Rate(value) | Command::RateDisplayed(value) => ShortcutAction::Rate(value),
            Command::ToggleKeep | Command::ToggleKeepDisplayed => ShortcutAction::ToggleKeep,
            Command::Previous => ShortcutAction::Previous,
            Command::Next => ShortcutAction::Next,
            Command::ToggleGroups => ShortcutAction::StackToggle,
            Command::ToggleAutoAdvance => ShortcutAction::AutoAdvanceToggle,
            Command::TogglePeaking => ShortcutAction::PeakingToggle,
            Command::ToggleHistogram => ShortcutAction::HistogramToggle,
            Command::ZoomFit | Command::ZoomActual => ShortcutAction::ZoomToggle,
            Command::ZoomIn => ShortcutAction::ZoomIn,
            Command::ZoomOut => ShortcutAction::ZoomOut,
            Command::RotateClockwise => ShortcutAction::RotateClockwise,
            Command::OpenTool(tool) => tool.shortcut(),
            Command::ConvertFolder => ShortcutAction::ConvertDialog,
            Command::ToggleFullscreen => ShortcutAction::ToggleFullscreen,
            Command::ResizePane(Pane::Preview, steps) if steps > 0 => ShortcutAction::PreviewWider,
            Command::ResizePane(Pane::Preview, _) => ShortcutAction::PreviewNarrower,
            Command::ResizePane(Pane::Browser, steps) if steps > 0 => ShortcutAction::BrowserWider,
            Command::ResizePane(Pane::Browser, _) => ShortcutAction::BrowserNarrower,
            Command::ToggleBrowser => ShortcutAction::ToggleBrowser,
            Command::TogglePreview => ShortcutAction::TogglePreview,
            Command::OpenFolder => ShortcutAction::OpenFolder,
            Command::ScanPhotos => ShortcutAction::ScanPhotos,
            Command::SyncNow => ShortcutAction::SyncNow,
            Command::Settings => ShortcutAction::OpenSettings,
            Command::CloseFolder => ShortcutAction::CloseFolder,
            Command::Quit => ShortcutAction::Quit,
            Command::GroupSelected => ShortcutAction::GroupSelected,
            Command::UngroupSelected => ShortcutAction::UngroupSelected,
            Command::Shortcuts => ShortcutAction::ShortcutHelp,
            Command::SelectAll => {
                return Some(
                    if cfg!(target_os = "macos") {
                        settings_window::SELECT_ALL_HINT
                    } else {
                        "Ctrl+A"
                    }
                    .into(),
                );
            }
            Command::ClearSelection => return Some("Esc".into()),
            _ => return None,
        };
        settings_window::shortcut_text(&self.settings.shortcuts, action)
    }

    /// What the rating commands and keys change right now.
    pub(super) fn edit_target_text(&self) -> String {
        if self.has_targets() && self.selected_groups.is_empty() {
            format!("Applies to the {} selected photo(s)", self.selection.len())
        } else if self.has_targets() {
            "Applies to the selected photos and every member of the selected groups".into()
        } else if self.displayed_editable() {
            "Applies to the displayed photo".into()
        } else {
            "No photo is displayed or selected".into()
        }
    }

    fn display_decision(&mut self, decision: PhotoDecision) {
        if self.edit_presented(decision) && self.settings.auto_advance && self.can_step_photo() {
            self.move_photo(true);
        }
    }

    /// One full zoom step (menu, toolbar) around the view centre.
    fn zoom_step(&mut self, fraction: f32) {
        if let Some(view) = self.viewer_view() {
            let factor = zoom_multiplier(self.settings.viewer.zoom_step_percent, fraction);
            self.change_zoom(&view, |zoom: &mut Zoom| zoom.zoom_by(&view, factor, None));
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection.clear();
        self.selected_groups.clear();
        self.selection_status = None;
        self.refresh_selection_summary();
    }

    /// Runs `command` when it is available; an unavailable one changes nothing.
    pub(super) fn run_command(&mut self, command: Command, context: &egui::Context) {
        if self.command_state(command).is_err() {
            return;
        }
        let tagged = self
            .presented_photo
            .as_ref()
            .is_some_and(|shown| shown.photo.tagged);
        match command {
            Command::OpenFolder => {
                let start = match &self.folder {
                    Some(folder) => folder.folder().display().to_string(),
                    None => self.folder_path.clone(),
                };
                if let Some(path) = super::pickers::OPEN_FOLDER.browse(&start) {
                    self.open_from_browser(path, context);
                }
            }
            Command::ScanPhotos => self.begin_scan(context),
            Command::SyncNow => self.begin_sync(),
            Command::ConvertFolder => {
                if !self.convert_dialog {
                    self.convert_selection_only = false;
                }
                self.convert_dialog = true;
            }
            Command::FileOperations => self.plain.dialog = true,
            Command::CloseFolder => {
                if self.request_close(CloseTarget::Folder) {
                    self.close_with_final_sync(CloseTarget::Folder, false, context);
                }
            }
            Command::Settings => self.open_settings(),
            Command::Quit => context.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::Rate(value) if self.has_targets() => {
                self.edit_selection(BulkEdit::Rating(value));
            }
            Command::ToggleKeep if self.has_targets() => self.edit_selection(BulkEdit::ToggleKeep),
            Command::Rate(value) | Command::RateDisplayed(value) => {
                self.display_decision(PhotoDecision::Rating(value));
            }
            Command::ToggleKeep | Command::ToggleKeepDisplayed => {
                self.display_decision(PhotoDecision::Tagged(!tagged));
            }
            Command::SelectAll => self.select_all_in_view(),
            Command::ClearSelection => self.clear_selection(),
            Command::GroupSelected => self.change_groups(GroupAction::Group),
            Command::UngroupSelected => self.change_groups(GroupAction::Ungroup),
            Command::Previous => self.step_photo(false),
            Command::Next => self.step_photo(true),
            Command::ToggleGroups => {
                let mut view = self.photo_view;
                view.stacks = !view.stacks;
                self.apply_view(view);
            }
            Command::ToggleAutoAdvance => self.settings.auto_advance = !self.settings.auto_advance,
            Command::ZoomFit => self.follow(InitialView::BestFit),
            Command::ZoomActual => self.follow(InitialView::Actual),
            Command::ZoomIn => self.zoom_step(1.0),
            Command::ZoomOut => self.zoom_step(-1.0),
            Command::InitialView(initial) => self.follow(initial),
            Command::FullDetail => self.inspection_full = true,
            Command::RotateClockwise => self.rotate_displayed(),
            Command::TogglePeaking => self.analysis.peaking_on = !self.analysis.peaking_on,
            Command::ToggleHistogram => {
                self.analysis.histogram_on = !self.analysis.histogram_on;
            }
            Command::TransferSelected => {
                self.begin_transfer();
                self.close_tool_after_start();
            }
            Command::RenameSelected => {
                self.begin_rename();
                self.close_tool_after_start();
            }
            Command::OpenTool(tool) => self.open_tool(tool),
            Command::ExportXmp => self.begin_xmp(XmpAction::Export),
            Command::ImportXmp => self.begin_xmp(XmpAction::Import),
            Command::PurgeXmp => self.begin_xmp(XmpAction::Purge),
            Command::RebuildXmp => self.begin_xmp(XmpAction::Rebuild),
            Command::Shortcuts => self.help_page = Some(HelpPage::Shortcuts),
            Command::About => self.help_page = Some(HelpPage::About),
            Command::GettingStarted => self.help_page = Some(HelpPage::GettingStarted),
            Command::SavedData => self.help_page = Some(HelpPage::SavedData),
            Command::ThirdPartyNotices => self.help_page = Some(HelpPage::ThirdPartyNotices),
            Command::CopyDiagnostics => {
                self.diagnostic_text =
                    self.diagnostic_report(context.input(|input| input.max_texture_side));
                context.copy_text(self.diagnostic_text.clone());
                self.help_page = Some(HelpPage::Diagnostics);
            }
            Command::OpenDataFolder => {
                if let Some(folder) = self.data_folder() {
                    self.open_external(&folder);
                }
            }
            Command::ReportBug => self.open_bug_report(),
            Command::Problems => self.problems_open = true,
            Command::ToggleBrowser => self.layout.browser_open = !self.layout.browser_open,
            Command::TogglePreview => {
                self.layout.preview_open = !self.layout.preview_open;
                self.layout.preview_detached = false;
            }
            Command::DetachPreview => {
                self.layout.preview_detached = !self.layout.preview_detached;
                self.layout.preview_open = true;
            }
            Command::ToggleFullscreen => {
                let on = !self.layout.fullscreen;
                self.set_fullscreen(on, context);
            }
            Command::ResizePane(pane, steps) => self.layout.step(pane, steps),
            Command::SetPanel(panel, mode) => self.layout.set_panel(panel, mode),
            Command::ResetPanelPositions => self.layout.reset_panel_positions(),
        }
        context.request_repaint();
    }
}
