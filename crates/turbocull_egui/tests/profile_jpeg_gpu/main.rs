#![cfg(feature = "profiling")]

mod burst;
mod cross_adapter;
#[path = "../../src/profile/jpeg_gpu.rs"]
mod gpu;
mod inputs;
#[path = "../../src/profile/jpeg_window.rs"]
mod jpeg_window;
mod roi;
mod window;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use eframe::wgpu;
use gpu::{Reconstruct, Refusal};
use turbocull_core::inspection::DEFAULT_INSPECTION_BYTES;
use turbocull_core::preview::EmbeddedPreview;
use turbocull_core::preview_window::DEFAULT_PREVIEW_WINDOW_BYTES;
use turbocull_core::profiling::{LATENCY_TABLE_HEADER, LatencySummary};
use turbocull_egui::preview_decode::decode_preview_exact;
use turbojpeg::{Image, PixelFormat, Subsamp};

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

fn adapter(
    preference: wgpu::PowerPreference,
) -> Result<(wgpu::AdapterInfo, wgpu::Device, wgpu::Queue), String> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: preference,
        ..Default::default()
    }))
    .map_err(|err| err.to_string())?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err(format!("{} is a software adapter", info.name));
    }
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .map_err(|err| err.to_string())?;
    Ok((info, device, queue))
}

fn fixture(width: u16, height: u16, subsamp: Subsamp, seed: usize) -> EmbeddedPreview {
    let (w, h) = (usize::from(width), usize::from(height));
    let pixels: Vec<u8> = (0..h)
        .flat_map(|y| {
            (0..w).flat_map(move |x| {
                [
                    ((7 * x + y + seed) % 256) as u8,
                    ((x + 5 * y + seed) % 256) as u8,
                    ((3 * x + 3 * y + seed) % 256) as u8,
                ]
            })
        })
        .collect();
    let jpeg = turbojpeg::compress(
        Image {
            pixels: pixels.as_slice(),
            width: w,
            height: h,
            pitch: w * 3,
            format: PixelFormat::RGB,
        },
        90,
        subsamp,
    )
    .unwrap()
    .to_vec();
    EmbeddedPreview {
        jpeg,
        width,
        height,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    }
}

fn cpu(preview: &EmbeddedPreview) -> std::sync::Arc<Vec<u8>> {
    let (w, h) = (u32::from(preview.width), u32::from(preview.height));
    let size = if preview.orientation >= 5 {
        [h, w]
    } else {
        [w, h]
    };
    decode_preview_exact(preview, size, DEFAULT_INSPECTION_BYTES)
        .unwrap()
        .pixels
}

#[test]
#[ignore = "requires a native GPU"]
fn reconstructs_full_size_jpeg_pixels_and_refuses_ineligible_inputs() {
    let (info, device, queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("native GPU required");
    println!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
    let gpu = Reconstruct::new(&device, &queue);
    for subsamp in [
        Subsamp::Gray,
        Subsamp::None,
        Subsamp::Sub2x1,
        Subsamp::Sub2x2,
    ] {
        let mut preview = fixture(47, 35, subsamp, 0);
        for orientation in 1..=8 {
            preview.orientation = orientation;
            let expected = cpu(&preview);
            let result = gpu.decode(&preview, DEFAULT_INSPECTION_BYTES).unwrap();
            let rgba = gpu.readback(&result.texture).unwrap();
            assert_eq!(rgba.len(), expected.len());
            let max_difference = rgba
                .iter()
                .zip(expected.iter())
                .map(|(gpu, cpu)| gpu.abs_diff(*cpu))
                .max()
                .unwrap();
            let tolerance = match subsamp {
                Subsamp::Gray => 0,
                Subsamp::None => 1,
                _ => 3,
            };
            assert!(
                max_difference <= tolerance,
                "{subsamp:?}, EXIF {orientation}: {max_difference}"
            );
        }
    }
    let preview = fixture(47, 35, Subsamp::Sub2x2, 0);
    let uploaded = cpu_upload(&preview, &device, &queue);
    assert_eq!(gpu.readback(&uploaded).unwrap(), *cpu(&preview));
    let images: Vec<_> = (0..3)
        .map(|seed| fixture(47, 35, Subsamp::Sub2x2, seed))
        .collect();
    let mut current = Vec::new();
    let mut total = Vec::new();
    assert_eq!(
        time_batch(
            &images,
            |p| cpu_upload(p, &device, &queue),
            47 * 35 * 4,
            &mut current,
            &mut total,
        ),
        1
    );
    assert_eq!((current.len(), total.len()), (3, 1));
    let mut preview = fixture(47, 35, Subsamp::Sub2x2, 0);
    assert!(matches!(gpu.decode(&preview, 1), Err(Refusal::Limits)));
    assert_eq!(cpu(&preview).len(), 47 * 35 * 4);
    preview.icc_profile = Some(Vec::new());
    assert!(matches!(
        gpu.decode(&preview, DEFAULT_INSPECTION_BYTES),
        Err(Refusal::Color)
    ));
    preview.icc_profile = None;
    preview.orientation_ignored = true;
    assert!(matches!(
        gpu.decode(&preview, DEFAULT_INSPECTION_BYTES),
        Err(Refusal::Orientation)
    ));
    preview.orientation_ignored = false;
    preview.jpeg.truncate(4);
    assert!(matches!(
        gpu.decode(&preview, DEFAULT_INSPECTION_BYTES),
        Err(Refusal::Jpeg(_))
    ));
}

const ROUNDS: usize = 5;
const PHOTOS: usize = 21;
const WORKING_BUDGET: u64 = 512 * 1024 * 1024;

fn time_batch(
    inputs: &[EmbeddedPreview],
    mut decode: impl FnMut(&EmbeddedPreview) -> wgpu::Texture,
    budget: u64,
    current: &mut Vec<Duration>,
    fills: &mut Vec<Duration>,
) -> usize {
    let started = Instant::now();
    let mut cache = VecDeque::new();
    let mut retained = 0u64;
    for preview in inputs {
        let bytes = u64::from(preview.width) * u64::from(preview.height) * 4;
        assert!(bytes <= budget, "photo exceeds preview cache budget");
        while retained + bytes > budget {
            let (_, removed) = cache.pop_front().unwrap();
            retained -= removed;
        }
        let start = Instant::now();
        let texture = decode(preview);
        current.push(start.elapsed());
        cache.push_back((texture, bytes));
        retained += bytes;
    }
    fills.push(started.elapsed());
    let count = cache.len();
    std::hint::black_box(cache);
    count
}

fn cpu_upload(
    preview: &EmbeddedPreview,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> wgpu::Texture {
    cpu_upload_timed(preview, device, queue).0
}

fn cpu_upload_timed(
    preview: &EmbeddedPreview,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> (wgpu::Texture, Duration, Duration) {
    let start = Instant::now();
    let pixels = cpu(preview);
    let decode = start.elapsed();
    let upload = Instant::now();
    let (width, height) = if preview.orientation >= 5 {
        (preview.height as u32, preview.width as u32)
    } else {
        (preview.width as u32, preview.height as u32)
    };
    let texture = upload_rgba(device, queue, width, height, &pixels);
    (texture, decode, upload.elapsed())
}

fn upload_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> wgpu::Texture {
    let texture = gpu::texture(
        device,
        width,
        height,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
    );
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
    let submission = queue.submit([]);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(30)),
        })
        .unwrap();
    texture
}

#[test]
#[ignore = "requires integrated and discrete GPUs and TURBOCULL_PROFILE_FOLDER"]
fn benchmark_pinned_cross_adapter_transfer() {
    let (viewer_info, viewer_device, viewer_queue) =
        adapter(wgpu::PowerPreference::LowPower).expect("integrated GPU required");
    let (worker_info, worker_device, worker_queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("discrete GPU required");
    assert_eq!(viewer_info.device_type, wgpu::DeviceType::IntegratedGpu);
    assert_eq!(worker_info.device_type, wgpu::DeviceType::DiscreteGpu);
    println!(
        "Viewer: {} ({:?}); worker: {} ({:?}).",
        viewer_info.name, viewer_info.backend, worker_info.name, worker_info.backend
    );
    let viewer = Reconstruct::new(&viewer_device, &viewer_queue);
    let worker = Reconstruct::new(&worker_device, &worker_queue);
    let inputs = inputs::load(3, 128 * 1024 * 1024);
    let local = |preview| viewer.decode(preview, WORKING_BUDGET).unwrap().texture;
    let cross = |preview| {
        let decoded = worker.decode(preview, WORKING_BUDGET).unwrap();
        let pixels = worker.readback(&decoded.texture).unwrap();
        upload_rgba(
            &viewer_device,
            &viewer_queue,
            decoded.texture.width(),
            decoded.texture.height(),
            &pixels,
        )
    };
    for preview in &inputs {
        let expected = viewer.readback(&local(preview)).unwrap();
        let actual = viewer.readback(&cross(preview)).unwrap();
        assert_eq!(actual.len(), expected.len());
        assert!(
            actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
            "cross-adapter output differs from viewer GPU output"
        );
        println!(
            "{} x {}: {} RGBA bytes",
            preview.width,
            preview.height,
            actual.len()
        );
    }
    let (mut local_times, mut cross_times) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        for preview in &inputs {
            let mut run_local = || {
                let start = Instant::now();
                drop(local(preview));
                local_times.push(start.elapsed());
            };
            let mut run_cross = || {
                let start = Instant::now();
                drop(cross(preview));
                cross_times.push(start.elapsed());
            };
            if round % 2 == 0 {
                run_local();
                run_cross();
            } else {
                run_cross();
                run_local();
            }
        }
    }
    println!("Pre-extracted inputs to texture ready on the integrated GPU; no viewer frames.");
    for (label, times) in [
        ("Same adapter", local_times),
        ("Host transfer", cross_times),
    ] {
        let result = LatencySummary::of(&times).unwrap();
        println!(
            "{label}: n={}, p50 {:.2} ms, p95 {:.2} ms",
            times.len(),
            result.p50.as_secs_f64() * 1_000.0,
            result.p95.as_secs_f64() * 1_000.0
        );
    }
}

#[test]
#[ignore = "requires a native GPU; use a release build"]
fn benchmark_full_size_jpeg_reconstruction() {
    let (gpu_info, device, queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("high-performance GPU required");
    let gpu = Reconstruct::new(&device, &queue);
    let inputs = inputs::load(PHOTOS, DEFAULT_PREVIEW_WINDOW_BYTES);
    let accelerated = |preview: &_| gpu.decode(preview, WORKING_BUDGET).unwrap();
    let mut max_difference = 0;
    let mut gpu_buffer_bytes = 0;
    for preview in &inputs {
        let output = accelerated(preview);
        gpu_buffer_bytes = gpu_buffer_bytes.max(output.gpu_buffer_bytes);
        let expected = cpu(preview);
        let actual = gpu.readback(&output.texture).unwrap();
        assert_eq!(actual.len(), expected.len());
        max_difference = max_difference.max(
            actual
                .iter()
                .zip(expected.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap(),
        );
        assert!(
            max_difference <= 3,
            "real JPEG maximum pixel difference: {max_difference}"
        );
    }
    drop(cpu_upload(&inputs[0], &device, &queue));
    let (mut cpu_first, mut cpu_fill, mut gpu_first, mut gpu_fill) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut rgba_decode, mut rgba_upload, mut yuv_decode, mut yuv_upload) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut cpu_retained, mut gpu_retained) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        let mut cpu_run = || {
            cpu_retained.push(time_batch(
                &inputs,
                |p| {
                    let (texture, decode, upload) = cpu_upload_timed(p, &device, &queue);
                    rgba_decode.push(decode);
                    rgba_upload.push(upload);
                    texture
                },
                DEFAULT_PREVIEW_WINDOW_BYTES,
                &mut cpu_first,
                &mut cpu_fill,
            ))
        };
        let mut gpu_run = || {
            gpu_retained.push(time_batch(
                &inputs,
                |p| {
                    let start = Instant::now();
                    let planes = gpu.prepare(p, WORKING_BUDGET).unwrap();
                    yuv_decode.push(start.elapsed());
                    let output = gpu.upload(planes).unwrap();
                    yuv_upload.push(output.upload_and_compute);
                    output.texture
                },
                DEFAULT_PREVIEW_WINDOW_BYTES,
                &mut gpu_first,
                &mut gpu_fill,
            ))
        };
        if round % 2 == 0 {
            cpu_run();
            gpu_run();
        } else {
            gpu_run();
            cpu_run();
        }
    }
    println!(
        "Both paths use {} ({:?}, {:?}).",
        gpu_info.name, gpu_info.backend, gpu_info.device_type
    );
    println!(
        "21 pre-extracted real embedded JPEGs, full resolution, serial, GPU completion included; no readback in timings."
    );
    println!(
        "Prototype transient cap {WORKING_BUDGET} bytes; largest GPU input plus texture {gpu_buffer_bytes} bytes (not peak GPU memory)."
    );
    println!(
        "Retained texture budget: {DEFAULT_PREVIEW_WINDOW_BYTES} bytes; earlier textures are evicted before decoding."
    );
    println!(
        "Retained texture counts after each batch: CPU {cpu_retained:?}, GPU-assisted {gpu_retained:?}."
    );
    println!("Real JPEG GPU vs CPU maximum channel difference: {max_difference}.");
    println!(
        "Preview dimensions: {:?}",
        inputs
            .iter()
            .map(|p| (p.width, p.height))
            .collect::<Vec<_>>()
    );
    println!(
        "Compressed inputs: {} bytes.",
        inputs.iter().map(|p| p.jpeg.len()).sum::<usize>()
    );
    println!("{LATENCY_TABLE_HEADER}");
    for (label, samples) in [
        ("CPU current", cpu_first),
        ("GPU-assisted current", gpu_first),
        ("CPU 21-photo serial", cpu_fill),
        ("GPU-assisted 21-photo serial", gpu_fill),
        ("CPU RGBA decode", rgba_decode),
        ("RGBA upload and completion", rgba_upload),
        ("CPU planar YUV decode", yuv_decode),
        ("YUV upload, compute and completion", yuv_upload),
    ] {
        println!(
            "{}",
            LatencySummary::of(&samples).unwrap().markdown_row(label)
        );
    }
}
