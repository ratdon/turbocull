//! Very large photo dialog (design PRV-127): once per folder, also in full screen.

use std::path::Path;

use super::folder_switch::{session, wait_until};
use super::paths::{click, debug_context, frame_with, scratch, stop_app, widgets};
use super::*;
use crate::app::very_large::VERY_LARGE_MESSAGE;

fn open(app: &mut DesktopApp, context: &eframe::egui::Context, folder: &Path, locks: &Path) {
    let mut owner = session(folder, locks);
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    app.folder = Some(owner);
    app.refresh_photos(context);
    wait_until(app, context, "presented", |app| {
        app.presented_photo.is_some()
    });
    frame_with(app, context, Vec::new());
}

#[test]
fn a_photo_over_75_mp_shows_the_dialog_once_per_folder_in_full_screen() {
    let _preview_guard = PREVIEW_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = scratch("very-large");
    let (folder, locks) = (root.join("photos"), root.join("locks"));
    fs::create_dir_all(&folder).unwrap();
    // 10,000 x 7,501 px: just over 75 MP. A flat grey image keeps the file small.
    let (width, height) = (10_000, 7_501);
    let pixels = vec![128_u8; width * height];
    let mut compressor = turbojpeg::Compressor::new().unwrap();
    compressor.set_subsamp(turbojpeg::Subsamp::Gray).unwrap();
    let jpeg = compressor
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width,
            height,
            format: turbojpeg::PixelFormat::GRAY,
        })
        .unwrap();
    drop(pixels);
    let jpeg = jpeg_with_exif(jpeg, &synthetic_arw_header_at(b"2026:09:30 09:00:00\0"));
    fs::write(folder.join("big.jpg"), &jpeg).unwrap();

    let context = debug_context();
    let mut app = DesktopApp::new(Default::default());
    app.lock_directory = Some(locks.clone());
    app.layout.fullscreen = true;
    open(&mut app, &context, &folder, &locks);
    assert!(app.image_error.is_none(), "{:?}", app.image_error);
    assert_eq!(widgets(&context, VERY_LARGE_MESSAGE).len(), 1);

    click(&mut app, &context, "OK");
    assert!(!app.very_large_prompt);
    assert!(widgets(&context, VERY_LARGE_MESSAGE).is_empty());
    // Still the same folder: another very large photo does not open it again.
    app.note_very_large(Some((12_000, 8_000)), None);
    frame_with(&mut app, &context, Vec::new());
    assert!(widgets(&context, VERY_LARGE_MESSAGE).is_empty());

    // The folder opened again shows it once more.
    app.close_folder(false);
    wait_until(&mut app, &context, "close", |app| !app.closing());
    open(&mut app, &context, &folder, &locks);
    assert_eq!(widgets(&context, VERY_LARGE_MESSAGE).len(), 1);
    assert_eq!(fs::read(folder.join("big.jpg")).unwrap(), jpeg);

    stop_app(app);
    fs::remove_dir_all(&root).unwrap();
}
