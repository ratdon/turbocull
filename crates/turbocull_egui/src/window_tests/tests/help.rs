//! Help menu items (owner decision 2026-10-31 (c)) and the text and icon size settings.

use super::*;

#[test]
fn about_paints_the_app_icon_and_reuses_its_texture() {
    let context = eframe::egui::Context::default();
    let mut app = DesktopApp::new(Default::default());
    app.run_command(commands::Command::About, &context);
    let mut render_icon = || {
        let mut output = context.run_ui(Default::default(), |ui| app.help_window(ui.ctx()));
        output.textures_delta.clear();
        context
            .tessellate(output.shapes, output.pixels_per_point)
            .into_iter()
            .find_map(|primitive| match primitive.primitive {
                eframe::egui::epaint::Primitive::Mesh(mesh)
                    if mesh.texture_id != eframe::egui::TextureId::default() =>
                {
                    Some(mesh.texture_id)
                }
                _ => None,
            })
    };
    let first = (0..6)
        .find_map(|_| render_icon())
        .expect("About paints an app icon");
    assert_eq!(render_icon(), Some(first));
}

#[test]
fn report_a_bug_opens_the_github_form_without_attaching_diagnostics() {
    use super::paths::{click, frame_with};
    use commands::help::OPENED_URLS;

    let context = eframe::egui::Context::default();
    context.all_styles_mut(|style| style.debug.show_interactive_widgets = true);
    let mut app = DesktopApp::new(Default::default());
    OPENED_URLS.with(|opened| opened.borrow_mut().clear());
    frame_with(&mut app, &context, Vec::new());
    assert!(OPENED_URLS.with(|opened| opened.borrow().is_empty()));

    click(&mut app, &context, "Help");
    click(&mut app, &context, "Report a Bug");

    OPENED_URLS.with(|opened| {
        assert_eq!(
            opened.borrow().as_slice(),
            ["https://github.com/ratdon/TurboCull/issues/new?template=bug_report.yml"]
        );
    });
    assert!(app.diagnostic_text.is_empty());
}

#[test]
fn help_pages_open_diagnostics_are_copied_and_the_data_folder_opens() {
    use commands::{Command, HelpPage};
    let root = std::env::temp_dir().join(format!(
        "turbocull-help-{}-{}",
        std::process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&root).unwrap();
    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    let mut render = |app: &mut DesktopApp| {
        let mut output = context.run_ui(
            eframe::egui::RawInput {
                max_texture_side: Some(8192),
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        );
        output.textures_delta.clear();
    };

    // Without a settings file there is no data folder to open.
    assert_eq!(
        app.command_state(Command::OpenDataFolder),
        Err("This run has no data folder")
    );
    app.settings_path = Some(root.join("settings.json"));
    app.local_directory = Some(root.join("locks"));
    assert_eq!(app.command_state(Command::OpenDataFolder), Ok(()));

    for (command, page) in [
        (Command::GettingStarted, HelpPage::GettingStarted),
        (Command::Shortcuts, HelpPage::Shortcuts),
        (Command::SavedData, HelpPage::SavedData),
        (Command::About, HelpPage::About),
        (Command::ThirdPartyNotices, HelpPage::ThirdPartyNotices),
    ] {
        assert_eq!(app.command_state(command), Ok(()));
        app.run_command(command, &context);
        assert_eq!(app.help_page, Some(page));
        render(&mut app);
    }

    // The report names the version, platform and settings, and the newest problems.
    app.record_problem(
        ProblemKind::PreviewUnavailable,
        "no usable embedded image",
        Some("DSC0001.ARW".into()),
    );
    app.settings.appearance.text_size_percent = 125;
    app.run_command(Command::CopyDiagnostics, &context);
    assert_eq!(app.help_page, Some(HelpPage::Diagnostics));
    let report = app.diagnostic_text.clone();
    assert!(report.starts_with(&format!("TurboCull {}\n", env!("CARGO_PKG_VERSION"))));
    assert!(report.contains(std::env::consts::OS), "{report}");
    assert!(report.contains("Graphics: not recorded"), "{report}");
    assert!(
        report
            .lines()
            .any(|line| line == "Viewer texture limit: 8192 px per side"),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "Settings: version {}, text size 125 %, icon size 100 %",
            turbocull_core::settings::VERSION
        )),
        "{report}"
    );
    assert!(report.contains("Folder: none open"), "{report}");
    assert!(
        report.contains("Preview unavailable [DSC0001.ARW]: no usable embedded image"),
        "{report}"
    );
    render(&mut app);

    // Open Data Folder asks the system to open the settings folder; nothing else.
    commands::help::OPENED.with(|opened| opened.borrow_mut().clear());
    app.run_command(Command::OpenDataFolder, &context);
    let opened = commands::help::OPENED.with(|opened| opened.borrow().clone());
    assert_eq!(opened, vec![root.clone()]);

    // A folder that cannot be opened is a problem entry, not a silent no-op.
    let before = app.problems.entries().count();
    app.open_external(&root.join("absent"));
    assert_eq!(app.problems.entries().count(), before + 1);
    let (_, newest) = app.problems.entries().next().unwrap();
    assert_eq!(newest.kind, ProblemKind::OpenFailed);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn text_size_scales_every_text_style_and_leaves_thumbnails_alone() {
    let context = eframe::egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = DesktopApp::new(Default::default());
    let normal = eframe::egui::Style::default().text_styles;
    let mut render = |app: &mut DesktopApp| {
        let mut output = context.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        });
        output.textures_delta.clear();
    };
    app.settings.appearance.text_size_percent = 150;
    app.settings.appearance.icon_size_percent = 200;
    render(&mut app);
    let applied = context.global_style().text_styles.clone();
    for (style, font) in &normal {
        assert!(
            (applied[style].size - font.size * 1.5).abs() < 1e-4,
            "{style:?}"
        );
    }
    assert_eq!(
        (app.settings.thumbnail_width, app.settings.thumbnail_height),
        (120, 120),
        "thumbnails have their own size"
    );
    app.settings.appearance.text_size_percent = 100;
    render(&mut app);
    assert_eq!(context.global_style().text_styles, normal);
}
