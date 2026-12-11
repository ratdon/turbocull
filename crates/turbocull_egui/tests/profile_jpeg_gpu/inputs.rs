use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use turbocull_core::discovery::PhotoFormat;
use turbocull_core::filesystem::{FileSystemProvider, RelativeLocator};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::preview::{DecodeLimits, EmbeddedPreview, extract_embedded_jpeg};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::{FolderSession, LocalStateAccess};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove profile scratch directory: {error}");
        }
    }
}

pub fn load(count: usize, compressed_budget: u64) -> Vec<EmbeddedPreview> {
    load_selected(count, compressed_budget, false)
}

pub fn load_contiguous(count: usize, compressed_budget: u64) -> Vec<EmbeddedPreview> {
    load_selected(count, compressed_budget, true)
}

fn load_selected(count: usize, compressed_budget: u64, contiguous: bool) -> Vec<EmbeddedPreview> {
    let folder = PathBuf::from(
        std::env::var_os("TURBOCULL_PROFILE_FOLDER")
            .expect("set TURBOCULL_PROFILE_FOLDER to a folder of RAW files"),
    );
    let mut names: Vec<_> = fs::read_dir(&folder)
        .expect("cannot list profile folder")
        .map(|entry| entry.expect("cannot read folder entry").file_name())
        .filter_map(|name| name.into_string().ok())
        .filter(|name| matches!(PhotoFormat::of(name), Some((PhotoFormat::Raw, _))))
        .collect();
    names.sort();
    assert!(
        names.len() >= count,
        "profile folder has fewer than {count} RAW files"
    );
    let scratch = std::env::temp_dir().join(format!(
        "turbocull-jpeg-profile-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&scratch).expect("cannot create profile scratch directory");
    let scratch = Scratch(scratch);
    let mut session = FolderSession::open_in(&folder, &scratch.0).expect("cannot open folder");
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .expect("cannot open profile database");
    let provider = session
        .read_only_provider()
        .expect("cannot open read-only provider");
    let cancellation = CancellationToken::default();
    let mut inputs = Vec::with_capacity(count);
    let mut compressed = 0u64;
    for index in 0..count {
        let name = &names[if contiguous {
            index
        } else {
            index * names.len() / count
        }];
        let locator = RelativeLocator::new(vec![name.clone()]).expect("invalid RAW name");
        let file = provider
            .resolve_file(&provider.root(), &locator, &cancellation)
            .expect("cannot resolve RAW");
        let preview = extract_embedded_jpeg(&provider, &file, DecodeLimits::FIXED, &cancellation)
            .expect("cannot extract largest embedded JPEG");
        compressed += preview.jpeg.len() as u64;
        assert!(
            compressed <= compressed_budget,
            "compressed inputs exceed profile budget"
        );
        inputs.push(preview);
    }
    drop(provider);
    drop(session);
    inputs
}
