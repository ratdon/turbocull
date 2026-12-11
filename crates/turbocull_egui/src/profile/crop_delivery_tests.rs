use super::*;
use crate::app::rotation::paint_turned;
use turbocull_core::rotation::QuarterTurns;

#[test]
fn maps_clipped_viewer_mesh_for_all_turns() {
    let ctx = egui::Context::default();
    let bounds = egui::Rect::from_min_max(egui::pos2(-100.0, -50.0), egui::pos2(300.0, 150.0));
    let clip = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 100.0));
    let mut turns = QuarterTurns::NONE;
    for _ in 0..4 {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui
                .ctx()
                .layer_painter(egui::LayerId::background())
                .with_clip_rect(clip);
            paint_turned(&painter, egui::TextureId::User(1), bounds, turns);
        });
        output.textures_delta.clear();
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let job = jobs.iter().find(|job| matches!(&job.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == egui::TextureId::User(1))).unwrap();
        let egui::epaint::Primitive::Mesh(mesh) = &job.primitive else {
            unreachable!()
        };
        let crop = visible_crop(mesh, job.clip_rect, [800, 400]).unwrap();
        assert_eq!(
            crop,
            Crop {
                origin: [199, 99],
                size: [402, 202]
            }
        );
        let mut mapped = mesh.clone();
        remap(&mut mapped, [800, 400], crop);
        for (original, changed) in mesh.vertices.iter().zip(&mapped.vertices) {
            assert!(
                (changed.uv.x * crop.size[0] as f32 + crop.origin[0] as f32
                    - original.uv.x * 800.0)
                    .abs()
                    < 0.001
            );
            assert!(
                (changed.uv.y * crop.size[1] as f32 + crop.origin[1] as f32
                    - original.uv.y * 400.0)
                    .abs()
                    < 0.001
            );
        }
        turns = turns.clockwise();
    }
}

#[test]
fn rejects_empty_nonfinite_and_over_budget_crops() {
    let mut mesh = egui::Mesh::with_texture(egui::TextureId::User(1));
    mesh.add_rect_with_uv(
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    assert!(visible_crop(&mesh, egui::Rect::NOTHING, [100, 100]).is_none());
    assert!(visible_crop(&mesh, egui::Rect::EVERYTHING, [10000, 10000]).is_none());
    mesh.vertices[0].uv.x = f32::NAN;
    assert!(
        visible_crop(
            &mesh,
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
            [100, 100]
        )
        .is_none()
    );
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::yield_now();
    }
}

fn adapter(preference: wgpu::PowerPreference) -> (wgpu::AdapterInfo, wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: preference,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .unwrap();
    (info, device, queue)
}

fn render_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut eframe::egui_wgpu::Renderer,
    mut job: egui::ClippedPrimitive,
    image: &wgpu::Texture,
) -> Vec<u8> {
    let id = renderer.register_native_texture(
        device,
        &image.create_view(&Default::default()),
        wgpu::FilterMode::Linear,
    );
    let egui::epaint::Primitive::Mesh(mesh) = &mut job.primitive else {
        unreachable!()
    };
    mesh.texture_id = id;
    let target = texture(
        device,
        96,
        72,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let view = target.create_view(&Default::default());
    let screen = eframe::egui_wgpu::ScreenDescriptor {
        size_in_pixels: [96, 72],
        pixels_per_point: 1.0,
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    let callbacks = renderer.update_buffers(device, queue, &mut encoder, &[job.clone()], &screen);
    renderer.render(
        &mut encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            })
            .forget_lifetime(),
        &[job],
        &screen,
    );
    queue.submit(callbacks.into_iter().chain([encoder.finish()]));
    let pixels = Reconstruct::new(device, queue).readback(&target).unwrap();
    renderer.free_texture(&id);
    pixels
}

fn write_image(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    pixels: &[u8],
) -> wgpu::Texture {
    let image = texture(
        device,
        size[0],
        size[1],
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
    );
    queue.write_texture(
        image.as_image_copy(),
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 4),
            rows_per_image: None,
        },
        image.size(),
    );
    image
}

#[test]
#[ignore = "requires a native GPU"]
fn cropped_viewer_mesh_matches_full_texture_rendering() {
    let (_, device, queue) = adapter(wgpu::PowerPreference::HighPerformance);
    let mut renderer = eframe::egui_wgpu::Renderer::new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        Default::default(),
    );
    let pixels: Vec<u8> = (0..48)
        .flat_map(|y| {
            (0..64).flat_map(move |x| [(x * 3) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255])
        })
        .collect();
    let full = write_image(&device, &queue, [64, 48], &pixels);
    let ctx = egui::Context::default();
    let clip = egui::Rect::from_min_max(egui::pos2(5.0, 7.0), egui::pos2(86.0, 64.0));
    let mut turns = QuarterTurns::NONE;
    for _ in 0..4 {
        for bounds in [
            egui::Rect::from_min_max(egui::pos2(-35.25, -24.5), egui::pos2(125.75, 96.5)),
            egui::Rect::from_min_max(egui::pos2(20.0, 18.0), egui::pos2(72.0, 58.0)),
        ] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let painter = ui
                    .ctx()
                    .layer_painter(egui::LayerId::background())
                    .with_clip_rect(clip);
                paint_turned(&painter, egui::TextureId::User(1), bounds, turns);
            });
            output.textures_delta.clear();
            let job = ctx.tessellate(output.shapes, output.pixels_per_point)
                .into_iter()
                .find(|job| matches!(&job.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == egui::TextureId::User(1)))
                .unwrap();
            let mut cropped_job = job.clone();
            let egui::epaint::Primitive::Mesh(mesh) = &mut cropped_job.primitive else {
                unreachable!()
            };
            let crop = visible_crop(mesh, cropped_job.clip_rect, [64, 48]).unwrap();
            remap(mesh, [64, 48], crop);
            let mut cropped = Vec::new();
            for y in crop.origin[1]..crop.origin[1] + crop.size[1] {
                let start = ((y * 64 + crop.origin[0]) * 4) as usize;
                cropped.extend_from_slice(&pixels[start..start + crop.size[0] as usize * 4]);
            }
            let image = write_image(&device, &queue, crop.size, &cropped);
            let expected = render_pixels(&device, &queue, &mut renderer, job, &full);
            let actual = render_pixels(&device, &queue, &mut renderer, cropped_job, &image);
            let maximum = expected
                .iter()
                .zip(actual)
                .map(|(&a, b)| a.abs_diff(b))
                .max()
                .unwrap();
            assert!(maximum <= 1, "rendered channel difference {maximum}");
        }
        turns = turns.clockwise();
    }
}

#[test]
#[ignore = "requires a native GPU"]
fn session_falls_back_and_replaces_crops_when_geometry_changes() {
    fn assert_unchanged(jobs: &[egui::ClippedPrimitive], original: &egui::ClippedPrimitive) {
        let egui::epaint::Primitive::Mesh(expected) = &original.primitive else {
            unreachable!()
        };
        for job in jobs {
            assert_eq!(job.clip_rect, original.clip_rect);
            let egui::epaint::Primitive::Mesh(actual) = &job.primitive else {
                unreachable!()
            };
            assert_eq!(actual.texture_id, expected.texture_id);
            assert_eq!(actual.indices, expected.indices);
            assert_eq!(actual.vertices, expected.vertices);
        }
    }

    let (_, device, queue) = adapter(wgpu::PowerPreference::HighPerformance);
    let mut renderer = eframe::egui_wgpu::Renderer::new(
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        Default::default(),
    );
    let pixels: Vec<u8> = (0..48)
        .flat_map(|y| {
            (0..64).flat_map(move |x| [(x * 3) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255])
        })
        .collect();
    let full = write_image(&device, &queue, [64, 48], &pixels);
    let photo_id = egui::TextureId::User(1);
    let ctx = egui::Context::default();
    let clip = egui::Rect::from_min_max(egui::pos2(5.0, 7.0), egui::pos2(86.0, 64.0));
    let make_job = |bounds, turns| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui
                .ctx()
                .layer_painter(egui::LayerId::background())
                .with_clip_rect(clip);
            paint_turned(&painter, photo_id, bounds, turns);
        });
        output.textures_delta.clear();
        ctx.tessellate(output.shapes, output.pixels_per_point)
            .into_iter()
            .find(|job| matches!(&job.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == photo_id))
            .unwrap()
    };
    let bounds = egui::Rect::from_min_max(egui::pos2(-35.25, -24.5), egui::pos2(125.75, 96.5));
    let first = make_job(bounds, QuarterTurns::NONE);
    let changed = make_job(
        egui::Rect::from_min_max(egui::pos2(-12.0, -30.0), egui::pos2(110.0, 110.0)),
        QuarterTurns::NONE.clockwise(),
    );
    std::thread::scope(|scope| {
        let mut session = Session::start(
            scope,
            device.clone(),
            queue.clone(),
            device.clone(),
            queue.clone(),
        );
        let mut jobs = vec![first.clone()];
        if let Some(id) = session.texture(
            &mut jobs,
            Some(photo_id),
            Some(&full),
            0,
            &device,
            &mut renderer,
        ) {
            renderer.free_texture(&id);
        } else {
            assert_unchanged(&jobs, &first);
        }

        // Change both photo and geometry before the first result is consumed.
        let start = std::time::Instant::now();
        loop {
            let mut jobs = vec![changed.clone()];
            if let Some(id) = session.texture(
                &mut jobs,
                Some(photo_id),
                Some(&full),
                1,
                &device,
                &mut renderer,
            ) {
                renderer.free_texture(&id);
                assert_eq!(session.current.as_ref().unwrap().0.photo, 1);
                let expected =
                    render_pixels(&device, &queue, &mut renderer, changed.clone(), &full);
                let actual = render_pixels(
                    &device,
                    &queue,
                    &mut renderer,
                    jobs.remove(0),
                    &session.current.as_ref().unwrap().1,
                );
                let maximum = expected
                    .iter()
                    .zip(actual)
                    .map(|(&a, b)| a.abs_diff(b))
                    .max()
                    .unwrap();
                assert!(maximum <= 1, "rendered channel difference {maximum}");
                break;
            }
            assert_unchanged(&jobs, &changed);
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        }

        let mut jobs = vec![changed.clone(), changed.clone()];
        assert!(
            session
                .texture(
                    &mut jobs,
                    Some(photo_id),
                    Some(&full),
                    1,
                    &device,
                    &mut renderer
                )
                .is_none()
        );
        assert_unchanged(&jobs, &changed);
        assert!(session.current.is_none());
        assert!(!session.disabled);

        let start = std::time::Instant::now();
        loop {
            let mut jobs = vec![changed.clone()];
            if let Some(id) = session.texture(
                &mut jobs,
                Some(photo_id),
                Some(&full),
                1,
                &device,
                &mut renderer,
            ) {
                renderer.free_texture(&id);
                break;
            }
            assert_unchanged(&jobs, &changed);
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        }

        let (sender, receiver) = mpsc::sync_channel(1);
        drop(receiver);
        session.delivery.jobs = sender;
        let mut jobs = vec![changed.clone()];
        assert!(
            session
                .texture(
                    &mut jobs,
                    Some(photo_id),
                    Some(&full),
                    2,
                    &device,
                    &mut renderer
                )
                .is_none()
        );
        assert_unchanged(&jobs, &changed);
        assert!(session.disabled);
    });
}

#[test]
#[ignore = "requires integrated and discrete GPUs"]
fn cross_adapter_latest_request_wins_and_preserves_pixels() {
    let (source_info, source_device, source_queue) =
        adapter(wgpu::PowerPreference::HighPerformance);
    let (viewer_info, viewer_device, viewer_queue) = adapter(wgpu::PowerPreference::LowPower);
    assert_eq!(source_info.device_type, wgpu::DeviceType::DiscreteGpu);
    assert_eq!(viewer_info.device_type, wgpu::DeviceType::IntegratedGpu);
    println!("Source: {source_info:?}; viewer: {viewer_info:?}");
    let source = texture(
        &source_device,
        47,
        35,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
    );
    let pixels: Vec<u8> = (0..35)
        .flat_map(|y| (0..47).flat_map(move |x| [x as u8, y as u8, (x + y) as u8, 255]))
        .collect();
    source_queue.write_texture(
        source.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(47 * 4),
            rows_per_image: None,
        },
        source.size(),
    );
    let key = |photo, origin| Key {
        photo,
        crop: Crop {
            origin,
            size: [13, 9],
        },
    };
    std::thread::scope(|scope| {
        let mut delivery = Delivery::start(
            scope,
            source_device.clone(),
            source_queue.clone(),
            viewer_device.clone(),
            viewer_queue.clone(),
        );
        delivery.request(key(0, [0, 0]), &source).unwrap();
        delivery.request(key(1, [1, 1]), &source).unwrap();
        delivery.request(key(2, [3, 5]), &source).unwrap();
        assert_eq!(delivery.active, Some(key(0, [0, 0])));
        assert_eq!(
            delivery.pending.as_ref().map(|job| job.key),
            Some(key(2, [3, 5]))
        );
        let start = std::time::Instant::now();
        let delivered = loop {
            if let Some((result_key, texture)) = delivery.poll().unwrap() {
                assert_eq!(result_key, key(2, [3, 5]));
                break texture;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        };
        let readback = Reconstruct::new(&viewer_device, &viewer_queue)
            .readback(&delivered)
            .unwrap();
        let expected: Vec<u8> = (5..14)
            .flat_map(|y| {
                let start = (y * 47 + 3) * 4;
                pixels[start..start + 13 * 4].iter().copied()
            })
            .collect();
        assert_eq!(readback, expected);

        delivery.request(key(3, [0, 0]), &source).unwrap();
        delivery.cancel();
        let start = std::time::Instant::now();
        while delivery.active.is_some() {
            assert!(delivery.poll().unwrap().is_none());
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(matches!(
            delivery.request(key(4, [47, 0]), &source),
            Err(Refusal::Limits)
        ));
    });
}
