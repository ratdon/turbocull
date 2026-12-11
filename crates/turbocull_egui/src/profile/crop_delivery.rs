//! Profiling-only viewport crop mapping and cross-adapter delivery.

use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::Scope;
use std::time::Duration;

use eframe::{egui, wgpu};

use super::gpu::{Reconstruct, Refusal, texture};

const CROP_BUDGET: u64 = 64 * 1024 * 1024;

pub(super) fn worker_device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter =
        super::pinned_viewer::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("request worker adapter");
    let info = adapter.get_info();
    assert_eq!(info.device_type, wgpu::DeviceType::DiscreteGpu);
    println!("Cross-adapter worker: {info:?}");
    super::pinned_viewer::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .expect("request worker device")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Crop {
    origin: [u32; 2],
    size: [u32; 2],
}

fn visible_crop(mesh: &egui::Mesh, clip: egui::Rect, source: [u32; 2]) -> Option<Crop> {
    if mesh.vertices.len() != 4 || source.contains(&0) || !clip.is_finite() {
        return None;
    }
    let bounds = egui::Rect::from_min_max(
        egui::pos2(
            mesh.vertices.iter().map(|v| v.pos.x).reduce(f32::min)?,
            mesh.vertices.iter().map(|v| v.pos.y).reduce(f32::min)?,
        ),
        egui::pos2(
            mesh.vertices.iter().map(|v| v.pos.x).reduce(f32::max)?,
            mesh.vertices.iter().map(|v| v.pos.y).reduce(f32::max)?,
        ),
    );
    if !bounds.is_finite() || !bounds.is_positive() {
        return None;
    }
    let visible = bounds.intersect(clip);
    if !visible.is_positive() {
        return None;
    }
    let corner = |pos: egui::Pos2| {
        mesh.vertices
            .iter()
            .find(|vertex| vertex.pos == pos)
            .map(|vertex| vertex.uv)
    };
    let uv00 = corner(bounds.left_top())?;
    let uv10 = corner(bounds.right_top())?;
    let uv01 = corner(bounds.left_bottom())?;
    let uv11 = corner(bounds.right_bottom())?;
    if [uv00, uv10, uv01, uv11]
        .iter()
        .any(|uv| !uv.is_finite() || !(0.0..=1.0).contains(&uv.x) || !(0.0..=1.0).contains(&uv.y))
        || (uv11 - (uv10 + uv01.to_vec2() - uv00.to_vec2())).length() > 0.00001
    {
        return None;
    }
    let uv_at = |pos: egui::Pos2| {
        uv00 + (uv10 - uv00) * ((pos.x - bounds.min.x) / bounds.width())
            + (uv01 - uv00) * ((pos.y - bounds.min.y) / bounds.height())
    };
    let corners = [
        uv_at(visible.left_top()),
        uv_at(visible.right_top()),
        uv_at(visible.left_bottom()),
        uv_at(visible.right_bottom()),
    ];
    let mut origin = [0; 2];
    let mut size = [0; 2];
    for axis in 0..2 {
        let value = |uv: egui::Pos2| if axis == 0 { uv.x } else { uv.y };
        let min = corners.iter().copied().map(value).reduce(f32::min)?;
        let max = corners.iter().copied().map(value).reduce(f32::max)?;
        let start = ((min * source[axis] as f32).floor() as i64 - 1).max(0) as u32;
        let end =
            ((max * source[axis] as f32).ceil() as u64 + 1).min(u64::from(source[axis])) as u32;
        origin[axis] = start;
        size[axis] = end.checked_sub(start)?;
    }
    if size.contains(&0) || u64::from(size[0]) * u64::from(size[1]) * 4 > CROP_BUDGET {
        return None;
    }
    Some(Crop { origin, size })
}

fn remap(mesh: &mut egui::Mesh, source: [u32; 2], crop: Crop) {
    for vertex in &mut mesh.vertices {
        vertex.uv.x =
            (vertex.uv.x * source[0] as f32 - crop.origin[0] as f32) / crop.size[0] as f32;
        vertex.uv.y =
            (vertex.uv.y * source[1] as f32 - crop.origin[1] as f32) / crop.size[1] as f32;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Key {
    photo: usize,
    crop: Crop,
}

struct Job {
    key: Key,
    source: wgpu::Texture,
}

struct Delivery {
    jobs: SyncSender<Job>,
    results: Receiver<(Key, Result<wgpu::Texture, Refusal>)>,
    active: Option<Key>,
    desired: Option<Key>,
    pending: Option<Job>,
}

impl Delivery {
    fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
        source_device: wgpu::Device,
        source_queue: wgpu::Queue,
        viewer_device: wgpu::Device,
        viewer_queue: wgpu::Queue,
    ) -> Self {
        let (jobs, receiver) = mpsc::sync_channel::<Job>(1);
        let (sender, results) = mpsc::sync_channel(1);
        scope.spawn(move || {
            let gpu = Reconstruct::new(&source_device, &source_queue);
            while let Ok(job) = receiver.recv() {
                let result = gpu
                    .readback_region(&job.source, job.key.crop.origin, job.key.crop.size)
                    .and_then(|pixels| {
                        let [width, height] = job.key.crop.size;
                        let output = texture(
                            &viewer_device,
                            width,
                            height,
                            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                        );
                        viewer_queue.write_texture(
                            output.as_image_copy(),
                            &pixels,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(width * 4),
                                rows_per_image: None,
                            },
                            output.size(),
                        );
                        let submission = viewer_queue.submit([]);
                        viewer_device
                            .poll(wgpu::PollType::Wait {
                                submission_index: Some(submission),
                                timeout: Some(Duration::from_secs(30)),
                            })
                            .map_err(|error| Refusal::Gpu(error.to_string()))?;
                        Ok(output)
                    });
                if sender.send((job.key, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            jobs,
            results,
            active: None,
            desired: None,
            pending: None,
        }
    }

    fn request(&mut self, key: Key, source: &wgpu::Texture) -> Result<(), Refusal> {
        if key.crop.size.contains(&0)
            || u64::from(key.crop.size[0]) * u64::from(key.crop.size[1]) * 4 > CROP_BUDGET
            || key.crop.origin[0]
                .checked_add(key.crop.size[0])
                .is_none_or(|right| right > source.width())
            || key.crop.origin[1]
                .checked_add(key.crop.size[1])
                .is_none_or(|bottom| bottom > source.height())
        {
            return Err(Refusal::Limits);
        }
        if self.desired != Some(key) {
            self.desired = Some(key);
            self.pending = (self.active != Some(key)).then(|| Job {
                key,
                source: source.clone(),
            });
        }
        self.dispatch()
    }

    fn dispatch(&mut self) -> Result<(), Refusal> {
        if self.active.is_none()
            && let Some(job) = self.pending.take()
        {
            self.active = Some(job.key);
            self.jobs
                .try_send(job)
                .map_err(|error| Refusal::Gpu(error.to_string()))?;
        }
        Ok(())
    }

    fn cancel(&mut self) {
        self.desired = None;
        self.pending = None;
    }

    fn poll(&mut self) -> Result<Option<(Key, wgpu::Texture)>, Refusal> {
        match self.results.try_recv() {
            Ok((key, result)) => {
                assert_eq!(self.active.take(), Some(key));
                let texture = result?;
                let current = (self.desired == Some(key)).then_some((key, texture));
                self.dispatch()?;
                Ok(current)
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Refusal::Gpu("crop worker stopped".into())),
        }
    }
}

pub(super) struct Session {
    delivery: Delivery,
    current: Option<(Key, wgpu::Texture)>,
    fallback_reason: Option<&'static str>,
    disabled: bool,
}

impl Session {
    pub(super) fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
        source_device: wgpu::Device,
        source_queue: wgpu::Queue,
        viewer_device: wgpu::Device,
        viewer_queue: wgpu::Queue,
    ) -> Self {
        Self {
            delivery: Delivery::start(
                scope,
                source_device,
                source_queue,
                viewer_device,
                viewer_queue,
            ),
            current: None,
            fallback_reason: None,
            disabled: false,
        }
    }

    pub(super) fn texture(
        &mut self,
        jobs: &mut [egui::ClippedPrimitive],
        photo_texture: Option<egui::TextureId>,
        source: Option<&wgpu::Texture>,
        photo: usize,
        device: &wgpu::Device,
        renderer: &mut eframe::egui_wgpu::Renderer,
    ) -> Option<egui::TextureId> {
        if self.disabled {
            return None;
        }
        match self.try_texture(jobs, photo_texture, source, photo, device, renderer) {
            Ok(texture) => texture,
            Err(error) => {
                eprintln!("Cross-adapter crop disabled; using viewer preview: {error:?}");
                self.delivery.cancel();
                self.current = None;
                self.disabled = true;
                None
            }
        }
    }

    fn try_texture(
        &mut self,
        jobs: &mut [egui::ClippedPrimitive],
        photo_texture: Option<egui::TextureId>,
        source: Option<&wgpu::Texture>,
        photo: usize,
        device: &wgpu::Device,
        renderer: &mut eframe::egui_wgpu::Renderer,
    ) -> Result<Option<egui::TextureId>, Refusal> {
        let Some((photo_texture, source)) = photo_texture.zip(source) else {
            self.delivery.cancel();
            self.current = None;
            self.delivery.poll()?;
            self.fallback_reason = None;
            return Ok(None);
        };
        let indices: Vec<_> = jobs
            .iter()
            .enumerate()
            .filter_map(|(index, job)| match &job.primitive {
                egui::epaint::Primitive::Mesh(mesh)
                    if mesh.texture_id == photo_texture && !mesh.indices.is_empty() =>
                {
                    Some(index)
                }
                _ => None,
            })
            .collect();
        if indices.len() != 1 {
            self.delivery.cancel();
            self.current = None;
            self.delivery.poll()?;
            if !indices.is_empty() {
                self.report_fallback("multiple photo meshes");
            } else {
                self.fallback_reason = None;
            }
            return Ok(None);
        }
        let job = &mut jobs[indices[0]];
        let egui::epaint::Primitive::Mesh(mesh) = &mut job.primitive else {
            unreachable!()
        };
        let dimensions = [source.width(), source.height()];
        let Some(crop) = visible_crop(mesh, job.clip_rect, dimensions) else {
            self.delivery.cancel();
            self.current = None;
            self.delivery.poll()?;
            self.report_fallback("unsupported geometry or crop exceeds profiling budget");
            return Ok(None);
        };
        self.fallback_reason = None;
        let key = Key { photo, crop };
        if self
            .current
            .as_ref()
            .is_some_and(|(ready, _)| *ready != key)
        {
            self.current = None;
        }
        self.delivery.request(key, source)?;
        if let Some(result) = self.delivery.poll()? {
            self.current = Some(result);
        }
        let Some((_, texture)) = self.current.as_ref() else {
            return Ok(None);
        };
        remap(mesh, dimensions, crop);
        let id = renderer.register_native_texture(
            device,
            &texture.create_view(&Default::default()),
            wgpu::FilterMode::Linear,
        );
        Ok(Some(id))
    }

    fn report_fallback(&mut self, reason: &'static str) {
        if self.fallback_reason != Some(reason) {
            eprintln!("Cross-adapter crop unavailable; using viewer preview: {reason}");
            self.fallback_reason = Some(reason);
        }
    }
}

#[cfg(test)]
#[path = "crop_delivery_tests.rs"]
mod tests;
