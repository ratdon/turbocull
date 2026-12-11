//! Profiling-only delivery of RAM-cached full-detail images to the viewer GPU.

use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::Scope;
use std::time::Duration;

use eframe::wgpu;

use super::gpu::{Reconstruct, Refusal, texture};
use super::jpeg_window::Entry;

pub(super) struct Delivery {
    jobs: SyncSender<(usize, Entry)>,
    results: Receiver<(usize, Result<wgpu::Texture, Refusal>)>,
    active: Option<usize>,
    ready: Option<(usize, wgpu::Texture)>,
}

impl Delivery {
    pub fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Self {
        let (jobs, receiver) = mpsc::sync_channel::<(usize, Entry)>(1);
        let (sender, results) = mpsc::sync_channel(1);
        scope.spawn(move || {
            let gpu = Reconstruct::new(&device, &queue);
            while let Ok((index, entry)) = receiver.recv() {
                let result = match entry {
                    Entry::Planar(planes) => gpu.upload_cached(&planes).map(|out| out.texture),
                    Entry::Rgba { pixels, size } => {
                        let output = texture(
                            &device,
                            size[0],
                            size[1],
                            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                        );
                        queue.write_texture(
                            output.as_image_copy(),
                            &pixels,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(size[0] * 4),
                                rows_per_image: None,
                            },
                            output.size(),
                        );
                        let submission = queue.submit([]);
                        device
                            .poll(wgpu::PollType::Wait {
                                submission_index: Some(submission),
                                timeout: Some(Duration::from_secs(30)),
                            })
                            .map_err(|error| Refusal::Gpu(error.to_string()))
                            .map(|_| output)
                    }

                    Entry::Gpu(_) => Err(Refusal::Gpu("unexpected GPU cache entry".into())),
                };
                if sender.send((index, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            jobs,
            results,
            active: None,
            ready: None,
        }
    }

    pub fn texture(&mut self, target: usize, entry: Option<&Entry>) -> Option<&wgpu::Texture> {
        if self
            .ready
            .as_ref()
            .is_some_and(|(index, _)| *index != target)
        {
            self.ready = None;
        }
        match self.results.try_recv() {
            Ok((index, result)) => {
                assert_eq!(self.active.take(), Some(index));
                let texture = result.expect("RAM cache delivery failed");
                if index == target {
                    self.ready = Some((index, texture));
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => panic!("RAM delivery worker stopped"),
        }
        if self.ready.is_none()
            && self.active.is_none()
            && let Some(entry) = entry
        {
            self.jobs
                .try_send((target, entry.clone()))
                .expect("queue RAM cache delivery");
            self.active = Some(target);
        }
        self.ready.as_ref().map(|(_, texture)| texture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    #[ignore = "requires a native GPU"]
    fn stale_delivery_is_not_used_for_the_next_photo() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
        let adapter = super::super::pinned_viewer::block_on(instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            },
        ))
        .unwrap();
        let (device, queue) = super::super::pinned_viewer::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..Default::default()
            },
        ))
        .unwrap();
        let entry = |value| Entry::Rgba {
            pixels: Arc::new(vec![value; 4 * 8 * 8]),
            size: [8, 8],
        };
        std::thread::scope(|scope| {
            let mut delivery = Delivery::start(scope, device.clone(), queue.clone());
            assert!(delivery.texture(0, Some(&entry(1))).is_none());
            let start = Instant::now();
            loop {
                if let Some(texture) = delivery.texture(1, Some(&entry(2))) {
                    let pixels = Reconstruct::new(&device, &queue).readback(texture).unwrap();
                    assert_eq!(pixels, vec![2; 4 * 8 * 8]);
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(1));
            }
        });
    }
}
