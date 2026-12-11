use std::time::{Duration, Instant};

use super::{Reconstruct, Refusal, WORKING_BUDGET, adapter, fixture, inputs, upload_rgba, wgpu};
use turbocull_core::profiling::LatencySummary;
use turbojpeg::Subsamp;

fn expected_crop(full: &[u8], width: u32, origin: [u32; 2], size: [u32; 2]) -> Vec<u8> {
    let mut result = Vec::new();
    for y in origin[1]..origin[1] + size[1] {
        let start = ((y * width + origin[0]) * 4) as usize;
        result.extend_from_slice(&full[start..start + size[0] as usize * 4]);
    }
    result
}

#[test]
#[ignore = "requires a native GPU"]
fn crop_readback_preserves_pixels_and_rejects_invalid_regions() {
    let (_, device, queue) = adapter(wgpu::PowerPreference::HighPerformance).unwrap();
    let gpu = Reconstruct::new(&device, &queue);
    let mut preview = fixture(47, 35, Subsamp::Sub2x2, 1);
    for orientation in [1, 6] {
        preview.orientation = orientation;
        let image = gpu.decode(&preview, WORKING_BUDGET).unwrap().texture;
        let full = gpu.readback(&image).unwrap();
        for origin in [[0, 0], [3, 5], [image.width() - 13, image.height() - 9]] {
            let size = [13, 9];
            assert_eq!(
                gpu.readback_region(&image, origin, size).unwrap(),
                expected_crop(&full, image.width(), origin, size)
            );
        }
        for (origin, size) in [
            ([0, 0], [0, 1]),
            ([image.width(), 0], [1, 1]),
            ([0, image.height()], [1, 1]),
            ([u32::MAX, 0], [2, 1]),
        ] {
            assert!(matches!(
                gpu.readback_region(&image, origin, size),
                Err(Refusal::Limits)
            ));
        }
    }
}

fn report(label: &str, values: &[Duration]) {
    let result = LatencySummary::of(values).unwrap();
    println!(
        "{label}: n={}, p50 {:.2} ms, p95 {:.2} ms",
        values.len(),
        result.p50.as_secs_f64() * 1_000.0,
        result.p95.as_secs_f64() * 1_000.0
    );
}

#[test]
#[ignore = "requires integrated and discrete GPUs and an approved 50 MP RAW burst"]
fn benchmark_50mp_reconstruction_adapters() {
    let (intel_info, intel_device, intel_queue) =
        adapter(wgpu::PowerPreference::LowPower).expect("integrated GPU required");
    let (nvidia_info, nvidia_device, nvidia_queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("discrete GPU required");
    assert_eq!(intel_info.device_type, wgpu::DeviceType::IntegratedGpu);
    assert_eq!(nvidia_info.device_type, wgpu::DeviceType::DiscreteGpu);
    let intel = Reconstruct::new(&intel_device, &intel_queue);
    let nvidia = Reconstruct::new(&nvidia_device, &nvidia_queue);
    let inputs = inputs::load_contiguous(31, 512 * 1024 * 1024);
    for preview in &inputs {
        let pixels = u64::from(preview.width) * u64::from(preview.height);
        assert!((48_000_000..=52_000_000).contains(&pixels));
    }
    println!(
        "31 contiguous 48–52 MP previews; Intel: {}; discrete: {}. Pre-extracted JPEGs.",
        intel_info.name, nvidia_info.name
    );
    let (mut cpu_times, mut intel_times, mut nvidia_times) = (Vec::new(), Vec::new(), Vec::new());
    for index in [0, 15, 30] {
        let preview = &inputs[index];
        let planes = intel.prepare(preview, WORKING_BUDGET).unwrap();
        let expected = crate::cpu(preview);
        for (name, gpu) in [("Intel", &intel), ("discrete", &nvidia)] {
            let output = gpu.upload_cached(&planes).unwrap();
            let actual = gpu.readback(&output.texture).unwrap();
            assert_eq!(actual.len(), expected.len());
            let max = actual
                .iter()
                .zip(expected.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(max <= 3, "{name} photo {index}: difference {max}");
            println!("{name} photo {index}: maximum channel difference {max}.");
        }
        for round in 0..5 {
            let start = Instant::now();
            drop(crate::cpu(preview));
            cpu_times.push(start.elapsed());
            let measure = |gpu: &Reconstruct<'_>, times: &mut Vec<Duration>| {
                let output = gpu.upload_cached(&planes).unwrap();
                times.push(output.upload_and_compute);
            };
            if round % 2 == 0 {
                measure(&intel, &mut intel_times);
                measure(&nvidia, &mut nvidia_times);
            } else {
                measure(&nvidia, &mut nvidia_times);
                measure(&intel, &mut intel_times);
            }
        }
    }
    println!("Serial stage timings; checks and input extraction excluded. No viewer or display.");
    report("CPU RGBA decode", &cpu_times);
    report("Intel planar upload and reconstruction", &intel_times);
    report("Discrete planar upload and reconstruction", &nvidia_times);
}

#[test]
#[ignore = "requires integrated and discrete GPUs and TURBOCULL_PROFILE_FOLDER"]
fn benchmark_viewport_crop_cross_adapter() {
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
    let inputs = inputs::load_contiguous(3, 128 * 1024 * 1024);
    let size = [1600, 1000];
    let (mut local_times, mut cross_times, mut crop_times) = (Vec::new(), Vec::new(), Vec::new());
    for preview in &inputs {
        let cached = worker.decode(preview, WORKING_BUDGET).unwrap().texture;
        assert!(cached.width() > size[0] && cached.height() > size[1]);
        let origins = [
            [0, 0],
            [
                (cached.width() - size[0]) / 2,
                (cached.height() - size[1]) / 2,
            ],
            [cached.width() - size[0], cached.height() - size[1]],
        ];
        let full = worker.readback(&cached).unwrap();
        for origin in origins {
            let pixels = worker.readback_region(&cached, origin, size).unwrap();
            assert_eq!(pixels, expected_crop(&full, cached.width(), origin, size));
            let delivered = upload_rgba(&viewer_device, &viewer_queue, size[0], size[1], &pixels);
            assert_eq!(viewer.readback(&delivered).unwrap(), pixels);
        }
        drop(full);
        println!(
            "{} x {} oriented, {} x {} crop, {} transferred bytes",
            cached.width(),
            cached.height(),
            size[0],
            size[1],
            size[0] * size[1] * 4
        );
        for round in 0..5 {
            let origin = origins[round % origins.len()];
            let mut local = || {
                let start = Instant::now();
                drop(viewer.decode(preview, WORKING_BUDGET).unwrap());
                local_times.push(start.elapsed());
            };
            let mut cross = || {
                let start = Instant::now();
                let decoded = worker.decode(preview, WORKING_BUDGET).unwrap();
                let pixels = worker
                    .readback_region(&decoded.texture, origin, size)
                    .unwrap();
                drop(upload_rgba(
                    &viewer_device,
                    &viewer_queue,
                    size[0],
                    size[1],
                    &pixels,
                ));
                cross_times.push(start.elapsed());
            };
            if round % 2 == 0 {
                local();
                cross();
            } else {
                cross();
                local();
            }
            let start = Instant::now();
            let pixels = worker.readback_region(&cached, origin, size).unwrap();
            drop(upload_rgba(
                &viewer_device,
                &viewer_queue,
                size[0],
                size[1],
                &pixels,
            ));
            crop_times.push(start.elapsed());
        }
    }
    println!("Pre-extracted inputs; serialized work; no viewer frames or display.");
    report("Integrated full reconstruction", &local_times);
    report("Discrete reconstruction and crop delivery", &cross_times);
    report("Cached discrete crop delivery only", &crop_times);
}

#[test]
#[ignore = "requires integrated and discrete GPUs; use a release build"]
fn benchmark_viewport_crop_scales_50mp() {
    let (viewer_info, viewer_device, viewer_queue) =
        adapter(wgpu::PowerPreference::LowPower).expect("integrated GPU required");
    let (worker_info, worker_device, worker_queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("discrete GPU required");
    assert_eq!(viewer_info.device_type, wgpu::DeviceType::IntegratedGpu);
    assert_eq!(worker_info.device_type, wgpu::DeviceType::DiscreteGpu);
    println!("Viewer: {viewer_info:?}; worker: {worker_info:?}");
    let viewer = Reconstruct::new(&viewer_device, &viewer_queue);
    let worker = Reconstruct::new(&worker_device, &worker_queue);
    let preview = fixture(8640, 5760, Subsamp::Sub2x1, 4);
    let cached = worker.decode(&preview, WORKING_BUDGET).unwrap().texture;
    let full = worker.readback(&cached).unwrap();
    println!(
        "Synthetic {} x {} JPEG, {} compressed bytes; cached crop transfer only.",
        cached.width(),
        cached.height(),
        preview.jpeg.len()
    );
    for (label, size) in [
        ("2x", [802, 502]),
        ("1x", [1602, 1002]),
        ("0.5x", [3202, 2002]),
    ] {
        let origins = [
            [0, 0],
            [
                (cached.width() - size[0]) / 2,
                (cached.height() - size[1]) / 2,
            ],
            [cached.width() - size[0], cached.height() - size[1]],
        ];
        for origin in origins {
            let pixels = worker.readback_region(&cached, origin, size).unwrap();
            assert_eq!(pixels, expected_crop(&full, cached.width(), origin, size));
            let delivered = upload_rgba(&viewer_device, &viewer_queue, size[0], size[1], &pixels);
            assert_eq!(viewer.readback(&delivered).unwrap(), pixels);
        }
        let mut times = Vec::new();
        for round in 0..15 {
            let start = Instant::now();
            let pixels = worker
                .readback_region(&cached, origins[round % origins.len()], size)
                .unwrap();
            drop(upload_rgba(
                &viewer_device,
                &viewer_queue,
                size[0],
                size[1],
                &pixels,
            ));
            times.push(start.elapsed());
        }
        println!(
            "{label}: {} x {}, {} bytes",
            size[0],
            size[1],
            size[0] * size[1] * 4
        );
        report("Cached crop delivery", &times);
    }
    println!("No viewer geometry, navigation, painting or display was timed.");
}
