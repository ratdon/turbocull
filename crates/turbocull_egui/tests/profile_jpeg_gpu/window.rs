use std::thread;
use std::time::{Duration, Instant};

use turbocull_core::preview::EmbeddedPreview;
use turbocull_core::profiling::LatencySummary;

use crate::gpu::Reconstruct;
use crate::jpeg_window::{Entry, Mode, Window};
use crate::{WORKING_BUDGET, adapter, fixture, inputs, wgpu};

const SLOTS: [usize; 4] = [5, 7, 8, 10];
const INPUTS: usize = 31;
const INTERVAL: Duration = Duration::from_millis(100);

#[test]
#[ignore = "requires a native GPU"]
fn ram_cache_modes_preserve_full_detail_pixels() {
    let (_, device, queue) = adapter(wgpu::PowerPreference::LowPower).unwrap();
    let gpu = Reconstruct::new(&device, &queue);
    let inputs: Vec<_> = (0..3)
        .map(|seed| fixture(47, 35, turbojpeg::Subsamp::Sub2x2, seed))
        .collect();
    for mode in [Mode::CpuRam, Mode::PlanarRam, Mode::GpuRam] {
        thread::scope(|scope| {
            let mut window = Window::start_mode(scope, &gpu, &inputs, 3, mode);
            window.update(0, true);
            window.warm();
            assert_eq!(window.cached.len(), 3);
            for (index, input) in inputs.iter().enumerate() {
                let expected = crate::cpu(input);
                let actual = match window.cached.get(&index).unwrap() {
                    Entry::Rgba { pixels, size } => {
                        assert_eq!(*size, [47, 35]);
                        pixels.as_ref().clone()
                    }
                    Entry::Planar(planes) => {
                        let output = gpu.upload_cached(planes).unwrap();
                        gpu.readback(&output.texture).unwrap()
                    }
                    Entry::Gpu(_) => panic!("RAM mode retained a GPU texture"),
                };
                assert_eq!(actual.len(), expected.len());
                assert!(
                    actual
                        .iter()
                        .zip(expected.iter())
                        .all(|(a, b)| a.abs_diff(*b) <= 3),
                    "{mode:?} differs from CPU output"
                );
            }
            assert!(window.peak_cache_bytes > 0);
        });
    }
}

fn run_trial(gpu: &Reconstruct<'_>, inputs: &[EmbeddedPreview], slots: usize, warm: bool) {
    thread::scope(|scope| {
        let mut trial = Window::start_mode(scope, gpu, inputs, slots, Mode::Gpu);
        let warm_start = Instant::now();
        trial.update(0, true);
        if warm {
            trial.warm();
        }
        let warm_time = warm_start.elapsed();
        let mut ready_in_interval = 0;
        let mut latencies = Vec::new();
        let mut forward_hits = 0;
        let mut reverse_hits = 0;
        let mut max_input_lag = Duration::ZERO;
        let sequence: Vec<_> = (0..21).chain((14..20).rev()).collect();
        let start = Instant::now();
        for (step, &current) in sequence.iter().enumerate() {
            let scheduled = start + INTERVAL * step as u32;
            thread::sleep(scheduled.saturating_duration_since(Instant::now()));
            let input_time = Instant::now();
            max_input_lag = max_input_lag.max(input_time.saturating_duration_since(scheduled));
            let forward = step < 21;
            trial.update(current, forward);
            let mut ready = trial.cached.contains_key(&current);
            if ready {
                if forward {
                    forward_hits += 1;
                } else {
                    reverse_hits += 1;
                }
                latencies.push(Duration::ZERO);
            }
            let deadline = scheduled + INTERVAL;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let Some(finished) = trial.wait(remaining) else {
                    break;
                };
                if let Some(finished) = finished
                    && !ready
                    && finished <= deadline
                {
                    ready = true;
                    ready_in_interval += 1;
                    latencies.push(finished.saturating_duration_since(input_time));
                }
            }
        }
        let hits = forward_hits + reverse_hits;
        let p95 = LatencySummary::of(&latencies).map(|summary| summary.p95.as_secs_f64() * 1_000.0);
        println!(
            "{slots} slots, {}: warm-up {:.1} ms; hits {hits}/{} (forward {forward_hits}/21, reverse {reverse_hits}/6); ready after input {ready_in_interval}; no sharp texture before next input {}; observed ready p95 {p95:?} ms; max input lag {:.1} ms; peak retained RGBA {} bytes.",
            if warm { "warm" } else { "cold" },
            warm_time.as_secs_f64() * 1_000.0,
            sequence.len(),
            sequence.len() - hits - ready_in_interval,
            max_input_lag.as_secs_f64() * 1_000.0,
            trial.peak_cache_bytes
        );
    });
}

#[test]
#[ignore = "requires a native GPU and a real RAW burst; use a release build"]
fn benchmark_pinned_ready_texture_window() {
    let (info, device, queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("native GPU required");
    let gpu = Reconstruct::new(&device, &queue);
    let inputs = inputs::load_contiguous(INPUTS, 512 * 1024 * 1024);
    println!(
        "{} ({:?}, {:?}); {INPUTS} contiguous RAWs, {} compressed bytes, dimensions {:?}.",
        info.name,
        info.backend,
        info.device_type,
        inputs.iter().map(|p| p.jpeg.len()).sum::<usize>(),
        inputs
            .iter()
            .map(|p| (p.width, p.height))
            .collect::<Vec<_>>()
    );
    println!(
        "Four CPU workers, serial GPU uploads, {INTERVAL:?} input interval; pre-extracted JPEGs, no file I/O or viewer presentation."
    );
    for index in [0, INPUTS / 2, INPUTS - 1] {
        let output = gpu.decode(&inputs[index], WORKING_BUDGET).unwrap();
        let actual = gpu.readback(&output.texture).unwrap();
        let expected = crate::cpu(&inputs[index]);
        assert_eq!(actual.len(), expected.len());
        let maximum = actual
            .iter()
            .zip(expected.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(maximum <= 3, "real burst pixel difference: {maximum}");
        println!("Burst input {index}: maximum channel difference {maximum}.");
    }
    for slots in SLOTS {
        run_trial(&gpu, &inputs, slots, false);
        run_trial(&gpu, &inputs, slots, true);
    }
}

fn cache_memory(inputs: &[EmbeddedPreview], slots: usize) {
    let (info, device, queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("native GPU required");
    let gpu = Reconstruct::new(&device, &queue);
    println!(
        "{} ({:?}, {:?}); {} JPEGs, {} compressed bytes; {slots} slots; dimensions {:?}.",
        info.name,
        info.backend,
        info.device_type,
        inputs.len(),
        inputs.iter().map(|p| p.jpeg.len()).sum::<usize>(),
        inputs
            .iter()
            .map(|p| (p.width, p.height))
            .collect::<Vec<_>>()
    );
    thread::scope(|scope| {
        let mut window = Window::start_mode(scope, &gpu, inputs, slots, Mode::Gpu);
        let mut peak = (0, 0);
        let started = Instant::now();
        for current in 0..=5 {
            window.update(current, true);
            while window.cached.len() != slots || !window.cached.contains_key(&current) {
                window.wait(Duration::from_millis(25));
                if let Some(report) = device.generate_allocator_report() {
                    peak.0 = peak.0.max(report.total_allocated_bytes);
                    peak.1 = peak.1.max(report.total_reserved_bytes);
                }
                assert!(
                    started.elapsed() < Duration::from_secs(120),
                    "synthetic cache did not settle"
                );
            }
        }
        println!(
            "Six settled positions; peak retained RGBA {} bytes; sampled wgpu allocator live {} and reserved {} bytes; elapsed {:?}.",
            window.peak_cache_bytes,
            peak.0,
            peak.1,
            started.elapsed()
        );
    });
}

fn synthetic_50mp_memory(slots: usize) {
    let preview = fixture(8640, 5760, turbojpeg::Subsamp::Sub2x1, 4);
    let inputs: Vec<_> = (0..slots + 5)
        .map(|_| EmbeddedPreview {
            jpeg: preview.jpeg.clone(),
            width: preview.width,
            height: preview.height,
            orientation: 1,
            orientation_ignored: false,
            icc_profile: None,
            source_srgb: true,
            skipped: None,
            medium: None,
            largest: None,
            pixels: None,
        })
        .collect();
    drop(preview);
    println!("Identical synthetic JPEGs, not a real burst.");
    cache_memory(&inputs, slots);
}

fn is_approximately_50mp(preview: &EmbeddedPreview) -> bool {
    (48_000_000..=52_000_000).contains(&(u64::from(preview.width) * u64::from(preview.height)))
}

fn real_50mp_memory(slots: usize) {
    let inputs = inputs::load_contiguous(slots + 5, 512 * 1024 * 1024);
    for (index, preview) in inputs.iter().enumerate() {
        assert!(
            is_approximately_50mp(preview),
            "preview {index} is {} x {}; every embedded preview must be between 48 and 52 megapixels",
            preview.width,
            preview.height
        );
    }
    println!("Contiguous real RAW previews; no viewer or timed navigation.");
    cache_memory(&inputs, slots);
}

#[test]
fn real_50mp_size_check() {
    let mut preview = fixture(16, 16, turbojpeg::Subsamp::Sub2x1, 1);
    assert!(!is_approximately_50mp(&preview));
    preview.width = 8640;
    preview.height = 5760;
    assert!(is_approximately_50mp(&preview));
    preview.width = 6000;
    preview.height = 7999;
    assert!(!is_approximately_50mp(&preview));
    preview.height = 8000;
    assert!(is_approximately_50mp(&preview));
    preview.width = 6500;
    assert!(is_approximately_50mp(&preview));
    preview.height = 8001;
    assert!(!is_approximately_50mp(&preview));
}

#[test]
#[ignore = "requires a native GPU"]
fn cache_memory_small_fixture() {
    let inputs: Vec<_> = (0..8)
        .map(|_| fixture(64, 48, turbojpeg::Subsamp::Sub2x1, 1))
        .collect();
    cache_memory(&inputs, 3);
}

#[test]
#[ignore = "allocates a synthetic 50 MP five-slot cache on a native GPU; use a release build"]
fn benchmark_synthetic_50mp_memory_five() {
    synthetic_50mp_memory(5);
}

#[test]
#[ignore = "allocates a synthetic 50 MP ten-slot cache on a native GPU; use a release build"]
fn benchmark_synthetic_50mp_memory_ten() {
    synthetic_50mp_memory(10);
}

#[test]
#[ignore = "requires ten contiguous approximately 50 MP RAW previews and a native GPU"]
fn benchmark_real_50mp_memory_five() {
    real_50mp_memory(5);
}

#[test]
#[ignore = "requires fifteen contiguous approximately 50 MP RAW previews and a native GPU"]
fn benchmark_real_50mp_memory_ten() {
    real_50mp_memory(10);
}
