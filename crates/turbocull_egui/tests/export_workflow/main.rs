use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::export::{ExportError, ExportSettings, OutputSize};
use turbocull_core::filesystem::ProviderError;
use turbocull_core::jobs::{CancellationToken, SlotPool};
use turbocull_core::naming::{NameTemplate, TimeShift};
use turbocull_core::review::PhotoOrder;
use turbocull_core::settings::SqliteDurability;
use turbocull_core::transfer::CollisionPolicy;
use turbocull_egui::platform::export::{
    ConversionSnapshot, ExportOptions, ExportReport, convert_to_jpeg,
};
use turbocull_egui::platform::folder_lock::FolderLockError;
use turbocull_egui::platform::{FolderSession, FolderSessionError, LocalStateAccess};

mod conversion;
mod sources;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-export-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(path.join("photos")).unwrap();
        fs::create_dir_all(path.join("out")).unwrap();
        Self(path)
    }

    fn photos(&self) -> PathBuf {
        self.0.join("photos")
    }

    fn out(&self) -> PathBuf {
        self.0.join("out")
    }

    fn locks(&self) -> PathBuf {
        self.0.join("locks")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn jpeg(width: usize, height: usize) -> Vec<u8> {
    let pixels = vec![120_u8; width * height * 3];
    turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: turbojpeg::PixelFormat::RGB,
        })
        .unwrap()
}

/// Minimal Sony ILCE-1 ARW header with an sRGB-tagged embedded JPEG at offset 148.
fn sony_arw(capture_time: &str, orientation: u32, preview: &[u8]) -> Vec<u8> {
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(6u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x010fu16, 2u16, 5u32, 86u32.to_le_bytes()),
        (0x0110, 2, 7, 91u32.to_le_bytes()),
        (0x8769, 4, 1, 98u32.to_le_bytes()),
        (0x0201, 4, 1, 148u32.to_le_bytes()),
        (0x0202, 4, 1, (preview.len() as u32).to_le_bytes()),
        (0x0112, 3, 1, orientation.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(b"SONY\0ILCE-1\0");
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(0x9003u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(128u32.to_le_bytes());
    bytes.extend(0xa001u16.to_le_bytes());
    bytes.extend(3u16.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(capture_time.as_bytes());
    bytes.push(0);
    assert_eq!(bytes.len(), 148);
    bytes.extend(preview);
    bytes
}

fn open_scanned(scratch: &Scratch) -> FolderSession {
    let mut session = FolderSession::open_in(&scratch.photos(), &scratch.locks()).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    session
}

fn options(scratch: &Scratch, leaf: &str, naming: &str, policy: CollisionPolicy) -> ExportOptions {
    ExportOptions {
        root: scratch.out(),
        create_root: false,
        leaf: Some(NameTemplate::parse(leaf).unwrap()),
        naming: NameTemplate::parse(naming).unwrap(),
        sequence_start: 1,
        policy,
        settings: ExportSettings {
            size: OutputSize::LongestEdge(64),
            quality: 85,
        },
        lock_directory: scratch.locks(),
        workers: 3,
        slots: Arc::new(SlotPool::new(3)),
    }
}

fn convert(
    session: &FolderSession,
    options: &ExportOptions,
    cancellation: &CancellationToken,
) -> Result<ExportReport, FolderSessionError> {
    let photos = session.export_snapshot(PhotoOrder::default()).unwrap();
    let snapshot =
        ConversionSnapshot::scanned(&session.preview_reader().unwrap(), photos, cancellation)?;
    convert_to_jpeg(&snapshot, options, cancellation, |_| {})
}

/// A JPEG with an EXIF segment carrying orientation, capture time and optional colour space.
fn exif_jpeg(
    width: usize,
    height: usize,
    orientation: u16,
    capture_time: &str,
    colour_space: Option<u16>,
) -> Vec<u8> {
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend(2u16.to_le_bytes());
    tiff.extend(0x0112u16.to_le_bytes());
    tiff.extend(3u16.to_le_bytes());
    tiff.extend(1u32.to_le_bytes());
    tiff.extend(u32::from(orientation).to_le_bytes());
    tiff.extend(0x8769u16.to_le_bytes());
    tiff.extend(4u16.to_le_bytes());
    tiff.extend(1u32.to_le_bytes());
    tiff.extend(38u32.to_le_bytes());
    tiff.extend(0u32.to_le_bytes());
    assert_eq!(tiff.len(), 38);
    let entries: u16 = if colour_space.is_some() { 2 } else { 1 };
    let data_offset = 38 + 2 + 12 * u32::from(entries) + 4;
    tiff.extend(entries.to_le_bytes());
    tiff.extend(0x9003u16.to_le_bytes());
    tiff.extend(2u16.to_le_bytes());
    tiff.extend(20u32.to_le_bytes());
    tiff.extend(data_offset.to_le_bytes());
    if let Some(space) = colour_space {
        tiff.extend(0xa001u16.to_le_bytes());
        tiff.extend(3u16.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(u32::from(space).to_le_bytes());
    }
    tiff.extend(0u32.to_le_bytes());
    tiff.extend(capture_time.as_bytes());
    tiff.push(0);
    let mut segment = vec![0xff, 0xe1];
    segment.extend(((tiff.len() + 8) as u16).to_be_bytes());
    segment.extend(b"Exif\0\0");
    segment.extend(tiff);
    let mut bytes = jpeg(width, height);
    bytes.splice(2..2, segment);
    bytes
}

/// Relative path -> bytes for every file under `root`.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_string_lossy().into();
                files.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn dimensions(path: &Path) -> (usize, usize) {
    let header = turbojpeg::read_header(&fs::read(path).unwrap()).unwrap();
    (header.width, header.height)
}

fn write_photos(scratch: &Scratch) {
    let landscape = jpeg(160, 80);
    let small = jpeg(40, 30);
    for (name, time, orientation, preview) in [
        ("A.ARW", "2026:09:28 23:59:59", 1, landscape.as_slice()),
        ("B.ARW", "2026:09:29 00:00:01", 6, landscape.as_slice()),
        ("C.ARW", "2026:09:29 08:00:00", 1, small.as_slice()),
        ("D.ARW", "2026:09:29 09:00:00", 1, &[][..]),
    ] {
        fs::write(
            scratch.photos().join(name),
            sony_arw(time, orientation, preview),
        )
        .unwrap();
    }
    fs::write(scratch.photos().join("E.ARW"), b"not a raw file").unwrap();
    fs::write(scratch.photos().join("E.jpg"), b"companion").unwrap();
}
