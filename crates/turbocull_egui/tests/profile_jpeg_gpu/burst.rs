use std::thread;
use std::time::{Duration, Instant};

use turbocull_core::preview::EmbeddedPreview;
use turbocull_core::profiling::{LATENCY_TABLE_HEADER, LatencySummary};

use crate::gpu::Reconstruct;
use crate::{DEFAULT_PREVIEW_WINDOW_BYTES, PHOTOS, ROUNDS, WORKING_BUDGET, adapter, inputs, wgpu};

const WINDOW: usize = 5;
const TEXTURE_BUDGET: u64 = 1024 * 1024 * 1024;

fn fill(
    gpu: &Reconstruct<'_>,
    inputs: &[EmbeddedPreview],
    workers: usize,
) -> (Duration, Duration, u64) {
    assert_eq!(inputs.len(), WINDOW);
    let bytes: u64 = inputs
        .iter()
        .map(|p| u64::from(p.width) * u64::from(p.height) * 4)
        .sum();
    assert!(bytes <= TEXTURE_BUDGET, "burst textures exceed budget");

    let start = Instant::now();
    let first = gpu.decode(&inputs[0], WORKING_BUDGET).unwrap();
    let current_ready = start.elapsed();
    let mut textures = vec![first.texture];
    let mut max_input_bytes = first.gpu_buffer_bytes - texture_bytes(&textures[0]);
    for chunk in inputs[1..].chunks(workers) {
        let mut batch_bytes = 0;
        thread::scope(|scope| {
            let jobs: Vec<_> = chunk
                .iter()
                .map(|p| scope.spawn(move || gpu.prepare(p, WORKING_BUDGET).unwrap()))
                .collect();
            for job in jobs {
                let output = gpu.upload(job.join().unwrap()).unwrap();
                batch_bytes += output.gpu_buffer_bytes - texture_bytes(&output.texture);
                textures.push(output.texture);
            }
        });
        max_input_bytes = max_input_bytes.max(batch_bytes);
    }
    let filled = start.elapsed();
    assert_eq!(textures.len(), WINDOW);
    assert_eq!(textures.iter().map(texture_bytes).sum::<u64>(), bytes);
    (current_ready, filled, max_input_bytes)
}

fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    u64::from(texture.width()) * u64::from(texture.height()) * 4
}

#[test]
#[ignore = "requires a native GPU; use a release build"]
fn benchmark_five_full_size_burst_textures() {
    let (info, device, queue) =
        adapter(wgpu::PowerPreference::HighPerformance).expect("native GPU required");
    let gpu = Reconstruct::new(&device, &queue);
    let mut inputs = inputs::load(PHOTOS, DEFAULT_PREVIEW_WINDOW_BYTES);
    inputs.sort_by_key(|p| std::cmp::Reverse(u32::from(p.width) * u32::from(p.height)));
    let inputs = &inputs[..WINDOW];
    drop(gpu.decode(&inputs[0], WORKING_BUDGET).unwrap());

    println!(
        "{} ({:?}, {:?}); five largest sampled previews: {:?}.",
        info.name,
        info.backend,
        info.device_type,
        inputs
            .iter()
            .map(|p| (p.width, p.height))
            .collect::<Vec<_>>()
    );
    println!(
        "Retained RGBA payload: {} bytes; experiment texture cap: {TEXTURE_BUDGET} bytes.",
        inputs
            .iter()
            .map(|p| u64::from(p.width) * u64::from(p.height) * 4)
            .sum::<u64>()
    );
    let mut results = [
        (1, Vec::new(), Vec::new(), 0),
        (4, Vec::new(), Vec::new(), 0),
    ];
    for round in 0..ROUNDS {
        for step in 0..results.len() {
            let (workers, current, window, max_input) = &mut results[(round + step) % 2];
            let (first, filled, bytes) = fill(&gpu, inputs, *workers);
            current.push(first);
            window.push(filled);
            *max_input = (*max_input).max(bytes);
        }
    }
    println!("{LATENCY_TABLE_HEADER}");
    for (workers, current, window, max_input) in results {
        for (label, samples) in [("current ready", current), ("five textures ready", window)] {
            println!(
                "{}",
                LatencySummary::of(&samples)
                    .unwrap()
                    .markdown_row(&format!("{workers} neighbour CPU worker(s): {label}"))
            );
        }
        println!("Largest group planar payload: {max_input} bytes ({workers} worker(s)).");
    }
}
