//! Stage-by-stage preview timings on the owner's private samples (design Section 17.1):
//! metadata read, embedded-preview extraction, the viewer decode split into its steps,
//! thumbnail decode, histogram and a GPU texture upload. Run in release mode:
//!
//! `cargo test --release -p turbocull_egui --features profiling --test profile_stages -- --ignored --nocapture`
//!
//! The report goes to stdout and `target/profile/stages.md`. Source files are only read.

use std::fmt::Write as _;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::wgpu;
use turbocull_core::analysis::LumaHistogram;
use turbocull_core::discovery::{PhotoFormat, read_photo_metadata};
use turbocull_core::filesystem::{FileSystemProvider, RelativeLocator};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::preview::{
    DecodeLimits, PreviewPurpose, extract_embedded_jpeg, extract_embedded_jpeg_for,
    read_source_jpeg,
};
use turbocull_core::profiling::{LATENCY_TABLE_HEADER, LatencySummary};
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::{FolderSession, LocalStateAccess};
use turbocull_egui::preview_decode::{decode_preview, decode_skim_timed, decode_thumbnail};

const VIEWER_EDGE: usize = 2048;
const PASSES: usize = 5;
/// The owner's samples are within the fixed bounds, so the timings do not depend on memory.
const LIMITS: DecodeLimits = DecodeLimits::FIXED;
static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::yield_now();
    }
}

fn gpu() -> Option<(String, wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let info = adapter.get_info();
    let (device, queue) =
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((format!("{} ({:?})", info.name, info.backend), device, queue))
}

/// Creates an RGBA8 texture, writes the pixels and waits until the GPU has them.
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, width: u32, height: u32, pixels: &[u8]) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: None,
        },
        texture.size(),
    );
    queue.submit([]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}

fn peak_rss_bytes() -> Option<u64> {
    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: getrusage fills the provided struct and has no other effect.
        let usage = unsafe {
            (libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) == 0)
                .then(|| usage.assume_init())
        }?;
        let value = u64::try_from(usage.ru_maxrss).ok()?;
        // macOS reports bytes, Linux kibibytes.
        Some(if cfg!(target_os = "macos") {
            value
        } else {
            value * 1024
        })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[derive(Default)]
struct Samples {
    metadata: Vec<Duration>,
    extract: Vec<Duration>,
    setup: Vec<Duration>,
    decompress: Vec<Duration>,
    color: Vec<Duration>,
    orient_resize: Vec<Duration>,
    viewer_decode: Vec<Duration>,
    exact_decode: Vec<Duration>,
    histogram: Vec<Duration>,
    upload: Vec<Duration>,
    thumbnail: Vec<Duration>,
    total: Vec<Duration>,
    tile_tier: Vec<Duration>,
    display_tier: Vec<Duration>,
    display_tier_1600: Vec<Duration>,
}

impl Samples {
    fn rows(&self, report: &mut String, label: &str) {
        for (name, values) in [
            ("metadata read", &self.metadata),
            ("largest image: extraction", &self.extract),
            ("largest image: decode setup/profile", &self.setup),
            ("largest image: DCT-scaled decompress", &self.decompress),
            ("largest image: ICC to sRGB", &self.color),
            ("largest image: orient + resize", &self.orient_resize),
            ("largest image: 2048 px skim decode", &self.viewer_decode),
            (
                "largest image: exact 2048 px decode (conversion)",
                &self.exact_decode,
            ),
            ("luma histogram", &self.histogram),
            ("GPU upload (wgpu)", &self.upload),
            ("largest image: thumbnail decode 120x120", &self.thumbnail),
            ("read + largest-image skim decode + histogram", &self.total),
            ("tile tier (app): extract + decode 120x120", &self.tile_tier),
            (
                "display tier (app): extract + 2048 px decode",
                &self.display_tier,
            ),
            (
                "display tier (app): extract + 1600 px decode",
                &self.display_tier_1600,
            ),
        ] {
            if let Some(summary) = LatencySummary::of(values) {
                let _ = writeln!(
                    report,
                    "{}",
                    summary.markdown_row(&format!("{label}: {name}"))
                );
            }
        }
    }
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples; run with --release"]
fn profile_preview_stages_on_samples() {
    let folder = std::env::var_os("TURBOCULL_PROFILE_FOLDER")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../samples"));
    let scratch = std::env::temp_dir().join(format!(
        "turbocull-profile-stages-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
    ));
    fs::create_dir_all(&scratch).unwrap();
    let mut session = FolderSession::open_in(&folder, &scratch).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let provider = session.read_only_provider().unwrap();
    let cancellation = CancellationToken::default();
    let mut names: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        // HEIF decode is profiled once the run-time decoder exists (TODO, HEIF H2).
        .filter(|name| matches!(PhotoFormat::of(name), Some((format, _)) if format != PhotoFormat::Heif))
        .collect();
    names.sort();
    let gpu = gpu();
    // egui's default without a renderer is 2048, which would disable the skim overshoot.
    let max_side = gpu.as_ref().map_or(2048, |(_, device, _)| {
        device.limits().max_texture_dimension_2d as usize
    });
    let mut files = String::new();
    // (format label, first pass) -> samples.
    let mut groups: Vec<((&str, bool), Samples)> = Vec::new();
    for name in &names {
        let (format, _) = PhotoFormat::of(name).unwrap();
        let label = match format {
            PhotoFormat::Raw => "ARW",
            PhotoFormat::Jpeg => "JPEG",
            PhotoFormat::Heif => unreachable!("filtered out above"),
        };
        let locator = RelativeLocator::new(vec![name.clone()]).unwrap();
        let file = provider
            .resolve_file(&provider.root(), &locator, &cancellation)
            .unwrap();
        let size = fs::metadata(folder.join(name)).unwrap().len();
        for pass in 0..PASSES {
            let group = (label, pass == 0);
            let index = match groups.iter().position(|(key, _)| *key == group) {
                Some(index) => index,
                None => {
                    groups.push((group, Samples::default()));
                    groups.len() - 1
                }
            };
            let samples = &mut groups[index].1;
            let start = Instant::now();
            let metadata = read_photo_metadata(&provider, &file, format, &cancellation);
            let read = Instant::now();
            let preview = match format {
                PhotoFormat::Raw => extract_embedded_jpeg(&provider, &file, LIMITS, &cancellation),
                PhotoFormat::Jpeg => read_source_jpeg(&provider, &file, LIMITS, &cancellation)
                    .map(|source| source.preview),
                PhotoFormat::Heif => unreachable!("filtered out above"),
            };
            let extracted = Instant::now();
            let preview = match preview {
                Ok(preview) => preview,
                Err(error) => {
                    if pass == 0 {
                        let _ = writeln!(
                            files,
                            "| {name} | {size} | - | preview unavailable: {error:?} |"
                        );
                    }
                    break;
                }
            };
            let (decoded, stages) = decode_skim_timed(&preview, VIEWER_EDGE, max_side);
            let decoded_at = Instant::now();
            let image = match decoded {
                Ok(image) => image,
                Err(error) => {
                    if pass == 0 {
                        let _ = writeln!(
                            files,
                            "| {name} | {size} | {}x{} | decode refused: {error:?} |",
                            preview.width, preview.height
                        );
                    }
                    break;
                }
            };
            let histogram = LumaHistogram::from_rgba(&image.pixels);
            let histogram_at = Instant::now();
            assert!(histogram.is_some());
            if pass == 0 {
                let _ = writeln!(
                    files,
                    "| {name} | {size} | {}x{} (orientation {}, {} JPEG bytes, ICC {}) | {} {}; viewer {}x{} at DCT {}/8 |",
                    preview.width,
                    preview.height,
                    preview.orientation,
                    preview.jpeg.len(),
                    if preview.icc_profile.is_some() {
                        "yes"
                    } else {
                        "no"
                    },
                    metadata
                        .as_ref()
                        .ok()
                        .and_then(|m| m.model.clone())
                        .unwrap_or_else(|| "model unknown".into()),
                    if metadata.is_ok() {
                        ""
                    } else {
                        "(metadata incomplete)"
                    },
                    image.width,
                    image.height,
                    stages.scale_eighths,
                );
            }
            samples.metadata.push(read - start);
            samples.extract.push(extracted - read);
            samples.setup.push(stages.setup);
            samples.decompress.push(stages.decompress);
            samples.color.push(stages.color);
            samples.orient_resize.push(stages.orient_resize);
            samples.viewer_decode.push(decoded_at - extracted);
            samples.histogram.push(histogram_at - decoded_at);
            samples.total.push(histogram_at - start);
            if let Some((_, device, queue)) = &gpu {
                let uploading = Instant::now();
                upload(
                    device,
                    queue,
                    image.width as u32,
                    image.height as u32,
                    &image.pixels,
                );
                samples.upload.push(uploading.elapsed());
            }
            let thumbnail = Instant::now();
            decode_thumbnail(&preview, [120, 120]).unwrap();
            samples.thumbnail.push(thumbnail.elapsed());
            let exact = Instant::now();
            decode_preview(&preview, VIEWER_EDGE).unwrap();
            samples.exact_decode.push(exact.elapsed());
            // The images the app decodes for a tile and for the viewer (design Section 5.2).
            if format == PhotoFormat::Raw {
                let tier = |purpose| {
                    let start = Instant::now();
                    let preview =
                        extract_embedded_jpeg_for(&provider, &file, purpose, LIMITS, &cancellation)
                            .unwrap();
                    (start, preview)
                };
                let (start, tile) = tier(PreviewPurpose::Thumbnail { min_long_edge: 120 });
                decode_thumbnail(&tile, [120, 120]).unwrap();
                samples.tile_tier.push(start.elapsed());
                let (start, display) = tier(PreviewPurpose::Display {
                    min_long_edge: VIEWER_EDGE as u32,
                });
                decode_skim_timed(&display, VIEWER_EDGE, max_side)
                    .0
                    .unwrap();
                samples.display_tier.push(start.elapsed());
                let (start, display_1600) = tier(PreviewPurpose::Display {
                    min_long_edge: 1600,
                });
                decode_skim_timed(&display_1600, 1600, max_side).0.unwrap();
                samples.display_tier_1600.push(start.elapsed());
                if pass == 0 {
                    let _ = writeln!(
                        files,
                        "| {name} | tiers | tile {}x{}, display at 2048 {}x{}, at 1600 {}x{} | |",
                        tile.width,
                        tile.height,
                        display.width,
                        display.height,
                        display_1600.width,
                        display_1600.height
                    );
                }
            }
        }
    }
    drop(provider);
    drop(session);

    let mut report = String::new();
    let _ = writeln!(report, "# TurboCull preview stage profile\n");
    let _ = writeln!(
        report,
        "- Folder: `{}` ({} supported files), {} passes per file; pass 1 is reported separately (page cache state not controlled).",
        folder.display(),
        names.len(),
        PASSES
    );
    let _ = writeln!(
        report,
        "- Build: {}; OS: {} {}; GPU: {}; peak RSS: {} MiB.",
        if cfg!(debug_assertions) {
            "debug (numbers not representative)"
        } else {
            "release"
        },
        std::env::consts::OS,
        std::env::consts::ARCH,
        gpu.as_ref()
            .map_or("none (upload not measured)", |(name, _, _)| name.as_str()),
        peak_rss_bytes().map_or_else(
            || "unknown".into(),
            |bytes| (bytes / (1024 * 1024)).to_string()
        ),
    );
    let _ = writeln!(
        report,
        "\n| File | Bytes | Embedded preview | Notes |\n| :--- | ---: | :--- | :--- |\n{files}"
    );
    let _ = writeln!(report, "{LATENCY_TABLE_HEADER}");
    groups.sort_by_key(|((label, first), _)| (*label, !*first));
    for ((label, first), samples) in &groups {
        let pass = if *first { "pass 1" } else { "passes 2+" };
        samples.rows(&mut report, &format!("{label} {pass}"));
    }
    println!("{report}");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/profile");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("stages.md"), &report).unwrap();
    fs::remove_dir_all(scratch).unwrap();
}
