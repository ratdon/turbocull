//! Runs the WGSL peaking pass on a real adapter and compares it with a CPU reference of the
//! same Gaussian + Laplacian. Skips (and says so) when this machine has no usable adapter.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use eframe::wgpu;
use turbocull_core::settings::peaking::PeakingStyle;
use turbocull_egui::peaking::{PeakingError, PeakingParams, PeakingPass};

/// Native wgpu futures complete during polling; yield until they do.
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

fn gpu() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let (device, queue) =
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
    Some((adapter, device, queue))
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> wgpu::Texture {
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
    texture
}

fn read_back(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let (width, height) = (texture.width(), texture.height());
    let row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for line in mapped.chunks(row as usize) {
        pixels.extend_from_slice(&line[..(width * 4) as usize]);
    }
    pixels
}

/// CPU twin of the shader: clamped 3x3 Gaussian, then the 4-neighbour Laplacian.
fn reference_edges(
    width: usize,
    height: usize,
    pixels: &[u8],
    threshold: f32,
) -> Vec<Option<bool>> {
    let luma = |x: isize, y: isize| {
        let x = x.clamp(0, width as isize - 1) as usize;
        let y = y.clamp(0, height as isize - 1) as usize;
        let pixel = &pixels[(y * width + x) * 4..];
        0.2126 * f32::from(pixel[0]) / 255.0
            + 0.7152 * f32::from(pixel[1]) / 255.0
            + 0.0722 * f32::from(pixel[2]) / 255.0
    };
    let smoothed = |x: isize, y: isize| {
        let mut sum = 0.0;
        for dy in -1..=1isize {
            for dx in -1..=1isize {
                sum += ((2 - dx.abs()) * (2 - dy.abs())) as f32 * luma(x + dx, y + dy);
            }
        }
        sum / 16.0
    };
    let mut edges = Vec::with_capacity(width * height);
    for y in 0..height as isize {
        for x in 0..width as isize {
            let laplacian =
                smoothed(x + 1, y) + smoothed(x - 1, y) + smoothed(x, y + 1) + smoothed(x, y - 1)
                    - 4.0 * smoothed(x, y);
            // Values within float noise of the threshold are not compared.
            edges.push(
                ((laplacian.abs() - threshold).abs() > 1e-3)
                    .then_some(laplacian.abs() >= threshold),
            );
        }
    }
    edges
}

#[test]
fn gpu_peaking_marks_the_same_edges_as_the_cpu_reference() {
    let Some((adapter, device, queue)) = gpu() else {
        eprintln!("SKIPPED: no wgpu adapter on this machine; GPU peaking not exercised");
        return;
    };
    let pass = match PeakingPass::new(&adapter, &device) {
        Ok(pass) => pass,
        Err(PeakingError::NoComputeShaders) => {
            eprintln!("SKIPPED: adapter without compute shaders");
            return;
        }
        Err(error) => panic!("{error}"),
    };
    // A dark square on a mid-grey field plus a faint gradient that must stay unmarked.
    let (width, height) = (37usize, 29usize);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let value = if (10..22).contains(&x) && (8..20).contains(&y) {
                20
            } else {
                120 + (x / 6) as u8
            };
            pixels.extend([value, value, value, 255]);
        }
    }
    let style = PeakingStyle {
        rgb: [255, 0, 0],
        opacity_percent: 100,
        threshold: 20,
    };
    let params = PeakingParams::from_style(style);
    let source = upload(&device, &queue, width as u32, height as u32, &pixels);
    let overlay = pass.run(&device, &queue, &source, params).unwrap();
    assert_eq!(
        (overlay.width(), overlay.height()),
        (width as u32, height as u32)
    );
    let result = read_back(&device, &queue, &overlay);
    let expected = reference_edges(width, height, &pixels, params.threshold);
    let mut marked = 0;
    for (index, expected) in expected.into_iter().enumerate() {
        let pixel = &result[index * 4..index * 4 + 4];
        let on = pixel[3] > 0;
        if on {
            marked += 1;
            assert_eq!(pixel, [255, 0, 0, 255], "pixel {index}");
        } else {
            assert_eq!(pixel, [0, 0, 0, 0], "pixel {index}");
        }
        if let Some(expected) = expected {
            assert_eq!(
                on,
                expected,
                "pixel {} ({}, {})",
                index,
                index % width,
                index / width
            );
        }
    }
    assert!(marked > 0, "the square's outline must be marked");
    // The gradient area far from the square carries no edge.
    assert_eq!(result[(2 * width + 2) * 4 + 3], 0);
}

#[test]
fn gpu_peaking_refuses_textures_it_cannot_read() {
    let Some((adapter, device, queue)) = gpu() else {
        eprintln!("SKIPPED: no wgpu adapter on this machine; GPU peaking not exercised");
        return;
    };
    let Ok(pass) = PeakingPass::new(&adapter, &device) else {
        eprintln!("SKIPPED: adapter without compute shaders");
        return;
    };
    let float = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let params = PeakingParams::from_style(PeakingStyle::DEFAULT);
    assert_eq!(
        pass.run(&device, &queue, &float, params).unwrap_err(),
        PeakingError::UnsupportedTexture
    );
}
