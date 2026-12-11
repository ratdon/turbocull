//! Batch FB, FB5 (design 13.4): at each text size, every labelled widget of a dialog lies
//! inside its window, or inside a scroll area of that window.

use super::paths::{debug_context, frame_with};
use super::*;
use eframe::egui::{Context, Id, LayerId, Order, Rect, WidgetType};

pub(super) const TEXT_SIZES: [u16; 4] = [75, 100, 150, 200];

/// Space for rounding and the window stroke.
const SLACK: f32 = 1.0;

pub(super) fn settle(app: &mut DesktopApp, context: &Context) {
    for _ in 0..6 {
        frame_with(app, context, Vec::new());
    }
}

/// Checks the embedded dialog `title` and returns how many labelled widgets it holds.
///
/// A widget must not run past the left or right edge of its window: no dialog scrolls
/// sideways in an embedded window. It may run past the top or bottom edge only when it is
/// clipped and the window shows a scroll bar.
pub(super) fn assert_dialog_fits(context: &Context, title: &str, case: &str) -> usize {
    // egui 0.36 keys a window's area on `Some(title)`.
    let layer = LayerId::new(Order::Middle, Id::new(Some(title)));
    let drawn = context
        .memory(|memory| memory.area_rect(layer.id))
        .unwrap_or_else(|| panic!("{case}: window {title} was not drawn"));
    // Only the part of the window on the screen can be read.
    let window = drawn.intersect(context.content_rect());
    context.viewport(|viewport| {
        let widgets = [&viewport.this_pass.widgets, &viewport.prev_pass.widgets]
            .into_iter()
            .find(|widgets| widgets.get_layer(layer).next().is_some())
            .unwrap_or_else(|| panic!("{case}: {title} has no widgets"));
        let scrolls = widgets.get_layer(layer).any(|widget| {
            widgets
                .info(widget.id)
                .is_some_and(|info| info.typ == WidgetType::ScrollBar)
        });
        let inside = |a: f32, b: f32, low: f32, high: f32| a >= low - SLACK && b <= high + SLACK;
        let mut checked = 0;
        for widget in widgets.get_layer(layer) {
            let Some(label) = widgets
                .info(widget.id)
                .and_then(|info| info.label.clone())
                .filter(|label| !label.trim().is_empty() && label != title)
            else {
                continue;
            };
            let rect: Rect = widget.rect;
            assert!(
                inside(rect.left(), rect.right(), window.left(), window.right()),
                "{case}: {title}: {label:?} {rect:?} runs past the side of {window:?}"
            );
            let clipped = widget.interact_rect.height() < rect.height() - SLACK
                || !widget.interact_rect.is_positive();
            assert!(
                inside(rect.top(), rect.bottom(), window.top(), window.bottom())
                    || (clipped && scrolls),
                "{case}: {title}: {label:?} {rect:?} is cut by {window:?} with no scroll bar"
            );
            checked += 1;
        }
        checked
    })
}

fn app_at(percent: u16) -> DesktopApp {
    let mut app = DesktopApp::new(Default::default());
    app.settings.appearance.text_size_percent = percent;
    app
}

#[test]
fn every_help_page_fits_its_window_at_each_text_size() {
    use commands::HelpPage;
    for percent in TEXT_SIZES {
        for (page, title) in [
            (HelpPage::GettingStarted, "Getting Started"),
            (HelpPage::Shortcuts, "Keyboard Shortcuts"),
            (HelpPage::SavedData, "What TurboCull Saves Where"),
            (HelpPage::Diagnostics, "Diagnostic Info"),
            (HelpPage::About, "About TurboCull"),
            (HelpPage::ThirdPartyNotices, "Third-Party Notices"),
        ] {
            let context = debug_context();
            #[cfg(target_os = "macos")]
            crate::appearance::install_shortcut_symbols(&context).unwrap();
            let mut app = app_at(percent);
            app.diagnostic_text = "TurboCull 0.0.0\nFolder: none open".into();
            app.help_page = Some(page);
            settle(&mut app, &context);
            let case = format!("{percent} %");
            assert!(
                assert_dialog_fits(&context, title, &case) > 0,
                "{case}: {title}"
            );
        }
    }
}

#[test]
fn the_problems_convert_and_tool_windows_fit_at_each_text_size() {
    use super::paths::{copy_dialog_app, scratch, stop_app};
    use crate::commands::Tool;
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for percent in TEXT_SIZES {
        let root = scratch("text-fit-dialogs");
        let context = debug_context();
        let mut app = copy_dialog_app(&root, &root.join("copies"), &context);
        app.settings.appearance.text_size_percent = percent;
        app.tool_dialog = None;
        for (kind, detail, path) in [
            (
                ProblemKind::PreviewUnavailable,
                "no usable embedded image",
                "2026-02-26/a-long-folder-name/2026-02-26_14-59-40_DSC08971.ARW",
            ),
            (
                ProblemKind::DecodeRefused,
                "colour profile not usable",
                "DSC0002.ARW",
            ),
        ] {
            app.record_problem(kind, detail, Some(path.into()));
        }
        let case = |title: &str| format!("{percent} %, {title}");
        app.problems_open = true;
        settle(&mut app, &context);
        assert!(assert_dialog_fits(&context, "Problems", &case("Problems")) > 0);
        app.problems_open = false;
        app.convert_dialog = true;
        let title = "Convert Folder to JPEG";
        for mode in SizeMode::ALL {
            app.convert.full_resolution = false;
            app.convert.size_mode = mode;
            settle(&mut app, &context);
            assert!(assert_dialog_fits(&context, title, &case(title)) > 0);
        }
        app.convert.full_resolution = true;
        settle(&mut app, &context);
        assert!(assert_dialog_fits(&context, title, &case(title)) > 0);
        app.convert_dialog = false;
        for tool in [Tool::Copy, Tool::Move, Tool::Rename, Tool::Timezone] {
            app.open_tool(tool);
            settle(&mut app, &context);
            assert!(assert_dialog_fits(&context, tool.title(), &case(tool.title())) > 0);
            app.tool_dialog = None;
        }
        stop_app(app);
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn the_file_job_prompts_fit_at_each_text_size() {
    use crate::app::create_folder::{CreateFolderPrompt, CreateFor};
    use turbocull_core::transfer::BundleCollision;
    use turbocull_egui::platform::transfer::FolderCollision;
    let deep = std::path::PathBuf::from("D:/Photos/2026/2026-02-26 a long trip name/selected");
    let long_name = "2026-02-26_14-59-40_DSC08971_a-long-photo-name.ARW";
    let names: Vec<String> = (0..12)
        .map(|index| format!("{long_name} -> {index:03}-{long_name}"))
        .collect();
    for percent in TEXT_SIZES {
        let context = debug_context();
        let case = |title: &str| format!("{percent} %, {title}");
        let check = |app: &mut DesktopApp, title: &str| {
            settle(app, &context);
            assert!(assert_dialog_fits(&context, title, &case(title)) > 0);
        };
        let mut app = app_at(percent);
        for declined in [false, true] {
            app.create_folder_prompt = Some(CreateFolderPrompt {
                job: CreateFor::Transfer,
                target: deep.clone(),
                missing: deep.ancestors().take(3).map(Into::into).collect(),
                declined,
            });
            check(&mut app, "Create target folder?");
        }
        app.create_folder_prompt = None;

        app.collision_prompt = Some(CollisionPrompt {
            job: FileJob::Xmp {
                action: XmpAction::Export,
                writes_allowed: false,
            },
            label: "Copying",
            marks_busy: false,
            targets: Vec::new(),
            questions: (0..12)
                .map(|index| FolderCollision {
                    folder: deep.clone(),
                    collision: BundleCollision {
                        source: format!("{index:03}-{long_name}"),
                        names: vec![long_name.into(), long_name.replace("ARW", "jpg")],
                        replaceable: index % 2 == 0,
                    },
                    different_file: index % 3 == 0,
                })
                .collect(),
            answers: vec![None; 12],
        });
        check(&mut app, "Names already taken");
        app.collision_prompt = None;

        app.convert_collisions = Some(names.clone());
        check(&mut app, "JPEG names already taken");
        app.convert_collisions = None;

        app.destination_unavailable_path = Some(deep.clone());
        check(&mut app, "Destination unavailable");
        app.destination_unavailable_path = None;

        for target in [CloseTarget::Folder, CloseTarget::App] {
            app.close_request = Some(target);
            check(&mut app, "Background job running");
        }
        app.close_request = None;

        app.report_blocking(
            "Copy failed",
            format!(
                "Could not copy {long_name} to {}: access denied",
                deep.display()
            ),
        );
        check(&mut app, "Copy failed");
    }
}

#[test]
fn the_decision_state_and_session_prompts_fit_at_each_text_size() {
    use super::paths::scratch;
    use crate::app::decision_prompt::DecisionPrompt;
    use crate::app::saved_state::EarlierPrompt;
    use crate::app::unpublished::UnpublishedPrompt;
    use turbocull_core::db::DecisionTie;
    use turbocull_egui::platform::transfer::FolderDecisionTie;
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // One local decision copy, not published, so the Local decision copies list has a row.
    let root = scratch("text-fit-prompts");
    let folder = root.join("2026-02-26 a long trip name with several words");
    let locks = root.join("locks");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("photo.ARW"),
        synthetic_arw_header_at(b"2026:09:28 12:00:00\0"),
    )
    .unwrap();
    let mut owner = FolderSession::open_in(&folder, &locks).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let photo = owner.reviewable_root_photos(None).unwrap().remove(0);
    let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
    owner
        .edit_photo(&photo.metadata_hash, &locator, PhotoDecision::Rating(2))
        .unwrap();
    drop(owner);

    let long_name = "2026-02-26_14-59-40_DSC08971_a-long-photo-name.ARW";
    let saved_text = format!(
        "{} has saved decisions on this computer from an earlier folder at this path: 1,234 photo(s), 456 decided, last used 3 day(s) ago.",
        folder.display()
    );
    for percent in TEXT_SIZES {
        let context = debug_context();
        let case = |title: &str| format!("{percent} %, {title}");
        let check = |app: &mut DesktopApp, title: &str| {
            settle(app, &context);
            assert!(assert_dialog_fits(&context, title, &case(title)) > 0);
        };
        let mut app = app_at(percent);
        app.retained_checked = true;

        app.decision_prompt = Some(DecisionPrompt {
            job: FileJob::Xmp {
                action: XmpAction::Export,
                writes_allowed: false,
            },
            label: "Copying",
            marks_busy: false,
            targets: Vec::new(),
            ties: (0..12)
                .map(|index| FolderDecisionTie {
                    folder: folder.clone(),
                    source: format!("{index:03}-{long_name}"),
                    tie: DecisionTie {
                        relative_path: long_name.into(),
                        source_rating: 5,
                        source_tagged: true,
                        destination_rating: 1,
                        destination_tagged: false,
                        updated_at: 0,
                    },
                })
                .collect(),
        });
        check(&mut app, "Different decisions found");
        app.decision_prompt = None;

        for confirm_delete in [false, true] {
            app.earlier_prompt = Some(EarlierPrompt {
                open: Some(folder.clone()),
                text: saved_text.clone(),
                confirm_delete,
            });
            check(&mut app, "Earlier saved decisions found");
        }
        app.earlier_prompt = None;

        app.discard_prompt = true;
        check(&mut app, "Discard saved decisions");
        app.discard_prompt = false;

        app.unpublished_prompt = Some(UnpublishedPrompt {
            path: folder.clone(),
            text: saved_text.clone(),
        });
        check(&mut app, "Decisions not in the folder yet");
        app.unpublished_prompt = None;

        for action in [
            XmpAction::Export,
            XmpAction::Purge,
            XmpAction::Import,
            XmpAction::Rebuild,
        ] {
            app.xmp_confirm = Some((action, Vec::new()));
            check(&mut app, "Confirm XMP Action");
        }
        app.xmp_confirm = None;

        app.close_after_sync = Some((CloseTarget::Folder, false, Instant::now()));
        check(&mut app, "Publishing folder database");
        app.close_after_sync = None;

        app.medium_preview_size = Some([400, 200]);
        app.viewer_viewport = Some(([1000.0, 500.0], 1.0));
        check(&mut app, "Large preview decoding");
        app.large_preview_prompted = true;

        app.local_directory = Some(locks.clone());
        app.settings.unsynced_prompt_bytes = 1;
        app.check_retained_sessions();
        assert_eq!(app.retained_sessions.len(), 1, "{}", case("copies"));
        app.retained_status = Some(format!("Deleted 0 copies; {saved_text}"));
        check(&mut app, "Local decision copies");
        app.retained_prompt = false;
        app.local_directory = None;
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn every_settings_section_fits_its_window_at_each_text_size() {
    for percent in TEXT_SIZES {
        let context = debug_context();
        #[cfg(target_os = "macos")]
        crate::appearance::install_shortcut_symbols(&context).unwrap();
        let mut app = app_at(percent);
        app.open_settings();
        app.settings_dialog.as_mut().unwrap().advanced = true;
        for section in crate::settings_window::Section::ALL {
            app.settings_dialog.as_mut().unwrap().section = section;
            settle(&mut app, &context);
            let case = format!("{percent} %, {section:?}");
            assert!(
                assert_dialog_fits(&context, "Settings", &case) > 0,
                "{case}"
            );
        }
    }
}
