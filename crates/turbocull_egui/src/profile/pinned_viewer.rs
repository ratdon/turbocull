//! Profiling comparison of direct full-preview mode and the pinned JPEG window.

use std::future::Future;
use std::task::{Context, Poll, Waker};

use eframe::{egui_wgpu, wgpu};
use turbocull_core::db::ReviewablePhoto;
use turbocull_core::inspection::{View, Zoom};
use turbocull_core::preview::{DecodeLimits, EmbeddedPreview, extract_embedded_jpeg};

use super::*;
use super::{
    gpu::Reconstruct,
    jpeg_window::{Entry, Mode, Window},
};
#[path = "pinned_cases.rs"]
mod cases;
#[path = "pinned_measure.rs"]
mod measure;

const SIZE: [u32; 2] = [1600, 1000];
const TICK: Duration = Duration::from_micros(16_667);
const FORWARD: usize = 21;
const REVERSE: usize = 6;
const SLOTS: usize = 5;
const BURST: usize = 31;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot remove pinned viewer profile scratch directory: {error}");
        }
    }
}

struct FrameRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::TextureView,
    #[cfg(windows)]
    surface: Option<super::native_window::NativeSurface>,
    #[cfg(windows)]
    present_bounds: Option<(i64, i64)>,
    renderer: egui_wgpu::Renderer,
    allocator_peak: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrameDetail {
    None,
    Viewer,
    Native,
    Crop,
}

impl FrameDetail {
    fn primary(self, prototype: bool) -> bool {
        if prototype {
            matches!(self, Self::Native | Self::Crop)
        } else {
            self == Self::Viewer
        }
    }
}

fn classify_frame(
    jobs: &mut [egui::ClippedPrimitive],
    photo_texture: Option<egui::TextureId>,
    native_id: Option<egui::TextureId>,
    cross: bool,
    viewer_full: bool,
) -> FrameDetail {
    let mut detail = FrameDetail::None;
    for job in jobs {
        if let egui::epaint::Primitive::Mesh(mesh) = &mut job.primitive
            && Some(mesh.texture_id) == photo_texture
            && !mesh.indices.is_empty()
        {
            detail = if let Some(id) = native_id {
                mesh.texture_id = id;
                if cross {
                    FrameDetail::Crop
                } else {
                    FrameDetail::Native
                }
            } else if viewer_full {
                FrameDetail::Viewer
            } else {
                FrameDetail::None
            };
        }
    }
    detail
}

pub(super) fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::yield_now();
    }
}

impl FrameRenderer {
    fn new(native: bool, integrated: bool) -> Self {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
        #[cfg(windows)]
        let surface = native.then(|| super::native_window::NativeSurface::new(&instance, SIZE));
        #[cfg(not(windows))]
        assert!(
            !native,
            "native profiling surface only implemented on Windows"
        );
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: if integrated {
                wgpu::PowerPreference::LowPower
            } else {
                wgpu::PowerPreference::HighPerformance
            },
            #[cfg(windows)]
            compatible_surface: surface.as_ref().map(|native| native.surface()),
            ..Default::default()
        }))
        .expect("request a native wgpu adapter");
        let info = adapter.get_info();
        assert_ne!(info.device_type, wgpu::DeviceType::Cpu, "software adapter");
        if integrated {
            assert_eq!(info.device_type, wgpu::DeviceType::IntegratedGpu);
        }
        println!("Pinned viewer adapter: {info:?}");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("request a wgpu device");
        #[cfg(windows)]
        let format = if let Some(native) = &surface {
            let mut config = native
                .surface()
                .get_default_config(&adapter, SIZE[0], SIZE[1])
                .expect("adapter supports the profiling surface");
            config.present_mode = wgpu::PresentMode::Fifo;
            println!("Native surface configuration: {config:?}");
            native.surface().configure(&device, &config);
            config.format
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        #[cfg(not(windows))]
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Pinned viewer profiling target"),
                size: wgpu::Extent3d {
                    width: SIZE[0],
                    height: SIZE[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let renderer = egui_wgpu::Renderer::new(&device, format, Default::default());
        Self {
            device,
            queue,
            target,
            #[cfg(windows)]
            surface,
            #[cfg(windows)]
            present_bounds: None,
            renderer,
            allocator_peak: None,
        }
    }

    fn paint(
        &mut self,
        harness: &mut Harness,
        expected: Option<&crate::PreviewKey>,
        native: Option<&wgpu::Texture>,
        cross: Option<(&mut super::crop_delivery::Session, usize)>,
    ) -> FrameDetail {
        let mut output = harness.frame_output();
        let photo = harness
            .app
            .presented_photo
            .as_ref()
            .filter(|shown| expected.is_some_and(|key| *key == crate::preview_key(&shown.photo)))
            .and_then(|shown| {
                harness.app.displayed_texture().map(|(id, size)| {
                    if let Some(native) = native {
                        assert_eq!(
                            [native.width() as usize, native.height() as usize],
                            shown.source_size,
                            "native texture does not match fullscreen source geometry"
                        );
                    }
                    (id, size == shown.source_size)
                })
            });
        let photo_texture = photo.map(|(id, _)| id);
        let viewer_full = photo.is_some_and(|(_, full)| full);
        let mut jobs = harness
            .context
            .tessellate(output.shapes, output.pixels_per_point);
        let is_cross = cross.is_some();
        let native_id = if let Some((cross, photo)) = cross {
            cross.texture(
                &mut jobs,
                photo_texture,
                native,
                photo,
                &self.device,
                &mut self.renderer,
            )
        } else {
            native.zip(photo_texture).map(|(texture, _)| {
                self.renderer.register_native_texture(
                    &self.device,
                    &texture.create_view(&Default::default()),
                    wgpu::FilterMode::Linear,
                )
            })
        };
        let detail = classify_frame(&mut jobs, photo_texture, native_id, is_cross, viewer_full);
        for (id, updates) in output.textures_delta.set.drain() {
            for update in updates {
                self.renderer
                    .update_texture(&self.device, &self.queue, id, &update);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: SIZE,
            pixels_per_point: output.pixels_per_point,
        };
        #[cfg(windows)]
        let surface_frame = self.surface.as_ref().map(|surface| surface.acquire());
        #[cfg(windows)]
        let surface_view = surface_frame
            .as_ref()
            .map(|frame| frame.texture.create_view(&Default::default()));
        #[cfg(windows)]
        let target = surface_view.as_ref().unwrap_or(&self.target);
        #[cfg(not(windows))]
        let target = &self.target;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let callbacks =
            self.renderer
                .update_buffers(&self.device, &self.queue, &mut encoder, &jobs, &screen);
        self.renderer.render(
            &mut encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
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
            &jobs,
            &screen,
        );
        let submitted = self
            .queue
            .submit(callbacks.into_iter().chain([encoder.finish()]));
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: Some(SETTLE_LIMIT),
            })
            .expect("viewer GPU frame completed");
        #[cfg(windows)]
        if let Some(frame) = surface_frame {
            let before = super::native_window::counter();
            self.queue.present(frame);
            self.present_bounds = Some((before, super::native_window::counter()));
        }
        for id in output.textures_delta.free.drain() {
            self.renderer.free_texture(&id);
        }
        if let Some(id) = native_id {
            self.renderer.free_texture(&id);
        }
        detail
    }

    fn sample_allocator(&mut self) {
        if let Some(report) = self.device.generate_allocator_report() {
            let (allocated, reserved) = self.allocator_peak.get_or_insert((0, 0));
            *allocated = (*allocated).max(report.total_allocated_bytes);
            *reserved = (*reserved).max(report.total_reserved_bytes);
        }
    }
}

fn profile(mode: Option<Mode>, native: bool, cross_adapter: bool, integrated: bool) {
    let prototype = mode.is_some();
    let _preview_guard = crate::window_tests::tests::PREVIEW_TEST_LOCK
        .lock()
        .unwrap();
    #[cfg(windows)]
    if native && std::env::var_os("TURBOCULL_PINNED_TRACE_WAIT").is_some() {
        use std::io::{Read, Write};
        println!("PINTRACE ready {}", std::process::id());
        std::io::stdout().flush().expect("flush trace readiness");
        let mut signal = [0];
        std::io::stdin()
            .read_exact(&mut signal)
            .expect("trace start signal");
        assert_eq!(signal, [b'1'], "invalid trace start signal");
    }
    let folder = PathBuf::from(
        std::env::var_os("TURBOCULL_PROFILE_FOLDER").expect("set TURBOCULL_PROFILE_FOLDER"),
    );
    let root = std::env::var_os("TURBOCULL_PROFILE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let scratch = root.join(format!(
        "turbocull-pinned-profile-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir_all(&root).unwrap();
    fs::create_dir(&scratch).unwrap();
    let scratch = Scratch(scratch);
    let mut session = FolderSession::open_in(&folder, &scratch.0).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();

    let mut gpu = FrameRenderer::new(native, integrated);
    println!(
        "Frame endpoint: {}",
        if native {
            "GPU completion and swapchain present call (not display timing)"
        } else {
            "offscreen GPU completion"
        }
    );
    let mut viewer = Harness {
        context: egui::Context::default(),
        frame: eframe::Frame::_new_kittest(),
        app: DesktopApp::new(Default::default()),
        events: Vec::new(),
        frame_times: Vec::new(),
        last_frame: Instant::now(),
        max_texture_side: gpu.device.limits().max_texture_dimension_2d as usize,
        viewport: SIZE.map(|side| side as f32),
    };
    viewer.app.lock_directory = Some(scratch.0.clone());
    viewer.app.set_fullscreen(true, &viewer.context);
    gpu.paint(&mut viewer, None, None, None);
    viewer.app.folder = Some(session);
    viewer.app.pinned_zoom = Some(Zoom::FIT);
    viewer.app.refresh_photos(&viewer.context);
    let count = if prototype { BURST } else { FORWARD + 1 };
    let photos = viewer
        .app
        .folder
        .as_ref()
        .unwrap()
        .reviewable_root_photo_range(&viewer.app.photo_view, 0, count)
        .unwrap();
    assert_eq!(photos.len(), count, "need at least {count} burst photos");
    let keys: Vec<_> = photos.iter().map(crate::preview_key).collect();
    assert_eq!(
        viewer.app.selected_photo.as_ref().map(crate::preview_key),
        Some(keys[0].clone())
    );
    wait_sharp(&mut viewer, &mut gpu, &keys, 0, None);
    let source = viewer.app.presented_photo.as_ref().unwrap().source_size;
    println!("Pinned viewer first source: {} x {}", source[0], source[1]);
    let view = View::new(viewer.viewport, source.map(|side| side as u32), 1.0).unwrap();
    let mut zoom = Zoom::FIT;
    zoom.zoom_by(&view, view.actual_pixels_factor(), None);
    assert!(
        !zoom.is_fit(),
        "fixture must support native-scale inspection"
    );
    viewer.app.zoom = zoom;
    viewer.app.zoom_follow = None;
    viewer.app.pinned_zoom = Some(zoom);

    if prototype {
        let inputs = burst_inputs(&viewer, &photos);
        let (device, queue) = if cross_adapter {
            super::crop_delivery::worker_device()
        } else {
            (gpu.device.clone(), gpu.queue.clone())
        };
        let reconstruct = Reconstruct::new(&device, &queue);
        for warm in [false, true] {
            viewer.jump(0);
            wait_sharp(&mut viewer, &mut gpu, &keys, 0, None);
            std::thread::scope(|scope| {
                let mode = mode.expect("prototype mode");
                let mut window = Window::start_mode(scope, &reconstruct, &inputs, SLOTS, mode);
                let start = Instant::now();
                window.update(0, true);
                if warm {
                    window.warm();
                }
                println!(
                    "Five-slot pre-navigation warm-up ({warm}): {:?}",
                    start.elapsed()
                );
                let cross = cross_adapter.then(|| {
                    super::crop_delivery::Session::start(
                        scope,
                        device.clone(),
                        queue.clone(),
                        gpu.device.clone(),
                        gpu.queue.clone(),
                    )
                });
                let ram = (!matches!(mode, Mode::Gpu)).then(|| {
                    super::ram_delivery::Delivery::start(
                        scope,
                        gpu.device.clone(),
                        gpu.queue.clone(),
                    )
                });
                println!("Five-slot cache mode: {mode:?}");
                let mut trial = Prototype::new(&viewer.context, window, cross, ram);
                measure::measure(
                    &mut viewer,
                    &mut gpu,
                    &keys,
                    if warm {
                        "five slots warm"
                    } else {
                        "five slots cold"
                    },
                    Some(&mut trial),
                );
                println!(
                    "Five-slot logical cache peak: {} bytes",
                    trial.window.peak_cache_bytes
                );
                viewer.app.nearby.retain(&keys[0], &[]);
            });
        }
    } else {
        measure::measure(&mut viewer, &mut gpu, &keys, "first pass", None);
        viewer.jump(0);
        wait_sharp(&mut viewer, &mut gpu, &keys, 0, None);
        measure::measure(&mut viewer, &mut gpu, &keys, "replay", None);
    }
    println!(
        "wgpu sampled allocator max (live, reserved bytes): {:?}",
        gpu.allocator_peak
    );
}

fn burst_inputs(viewer: &Harness, photos: &[ReviewablePhoto]) -> Vec<EmbeddedPreview> {
    let provider = viewer
        .app
        .folder
        .as_ref()
        .unwrap()
        .read_only_provider()
        .unwrap();
    let cancellation = CancellationToken::default();
    let mut bytes = 0;
    photos
        .iter()
        .map(|photo| {
            let locator = RelativeLocator::new(vec![photo.relative_path.clone()]).unwrap();
            let file = provider
                .resolve_file(&provider.root(), &locator, &cancellation)
                .unwrap();
            let check_version = || {
                let metadata = provider.metadata(&file, &cancellation).unwrap();
                assert_eq!(
                    metadata.version.as_deref(),
                    Some(photo.file_version.as_slice())
                );
            };
            check_version();
            let jpeg = extract_embedded_jpeg(&provider, &file, DecodeLimits::FIXED, &cancellation)
                .unwrap();
            check_version();
            bytes += jpeg.jpeg.len();
            assert!(
                bytes <= 512 * 1024 * 1024,
                "compressed burst exceeds profile budget"
            );
            jpeg
        })
        .collect()
}

struct Prototype {
    window: Window,
    placeholder: egui::TextureHandle,
    cross: Option<super::crop_delivery::Session>,
    ram: Option<super::ram_delivery::Delivery>,
}

impl Prototype {
    fn new(
        context: &egui::Context,
        window: Window,
        cross: Option<super::crop_delivery::Session>,
        ram: Option<super::ram_delivery::Delivery>,
    ) -> Self {
        // Geometry uses the real source size; only the profiling renderer sees the native ID.
        let placeholder = context.load_texture(
            "pinned profile native texture proxy",
            egui::ColorImage::filled([1, 1], egui::Color32::TRANSPARENT),
            egui::TextureOptions::LINEAR,
        );
        Self {
            window,
            placeholder,
            cross,
            ram,
        }
    }

    fn paint(
        &mut self,
        viewer: &mut Harness,
        gpu: &mut FrameRenderer,
        key: &crate::PreviewKey,
        target: usize,
    ) -> FrameDetail {
        while self.window.wait(Duration::ZERO).is_some() {}
        let entry = self.window.cached.get(&target);
        let native = if let Some(ram) = &mut self.ram {
            ram.texture(target, entry)
        } else {
            entry.map(|entry| match entry {
                Entry::Gpu(texture) => texture,
                _ => panic!("unexpected RAM cache entry"),
            })
        };
        viewer.app.nearby.retain(key, &[]);
        if let Some(texture) = native
            && self.cross.is_none()
        {
            let source_size = [texture.width() as usize, texture.height() as usize];
            if viewer.app.nearby.ready(key).is_none() {
                assert!(viewer.app.nearby.insert_ready(
                    key,
                    crate::CachedPreview {
                        texture: self.placeholder.clone(),
                        source_size,
                        histogram: None,
                        caveats: Default::default(),
                    },
                    4,
                ));
            }
            // A late result can arrive after selection, while the usual preview is pending.
            if viewer.app.presented_photo.is_none()
                && let Some(photo) = &viewer.app.selected_photo
                && crate::preview_key(photo) == *key
            {
                viewer.app.presented_photo = Some(crate::PresentedPhoto {
                    photo: photo.clone(),
                    texture: self.placeholder.clone().into(),
                    viewport: None,
                    source_size,
                    histogram: None,
                    pixels: None,
                    caveats: Default::default(),
                });
                if let Some(worker) = &mut viewer.app.photo_worker {
                    worker.cancel_visible();
                }
            }
        }
        gpu.paint(
            viewer,
            Some(key),
            native,
            self.cross.as_mut().map(|cross| (cross, target)),
        )
    }
}

fn wait_sharp(
    viewer: &mut Harness,
    gpu: &mut FrameRenderer,
    keys: &[crate::PreviewKey],
    target: usize,
    mut prototype: Option<&mut Prototype>,
) {
    let start = Instant::now();
    loop {
        let frame = Instant::now();
        let detail = paint(viewer, gpu, keys, target, prototype.as_deref_mut());
        gpu.sample_allocator();
        assert!(
            viewer.app.image_error.is_none(),
            "viewer reports a decode error"
        );
        if detail.primary(prototype.is_some()) {
            return;
        }
        assert!(
            start.elapsed() < SETTLE_LIMIT,
            "no full-detail frame on settle"
        );
        std::thread::sleep(TICK.saturating_sub(frame.elapsed()));
    }
}

fn paint(
    viewer: &mut Harness,
    gpu: &mut FrameRenderer,
    keys: &[crate::PreviewKey],
    target: usize,
    prototype: Option<&mut Prototype>,
) -> FrameDetail {
    match prototype {
        Some(trial) => trial.paint(viewer, gpu, &keys[target], target),
        None => gpu.paint(viewer, Some(&keys[target]), None, None),
    }
}
