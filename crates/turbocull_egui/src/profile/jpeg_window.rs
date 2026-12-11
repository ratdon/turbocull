use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::Scope;
use std::time::{Duration, Instant};

use eframe::wgpu;
use turbocull_core::preview::EmbeddedPreview;

use super::gpu::{Planes, Reconstruct, Refusal};

const WORKERS: usize = 4;
const WORKING_BUDGET: u64 = 512 * 1024 * 1024;
const TEXTURE_BUDGET: u64 = 2_500_000_000;

fn wanted(current: usize, count: usize, slots: usize, forward: bool) -> Vec<usize> {
    assert!(current < count && slots <= count);
    let position = if forward {
        current
    } else {
        count - 1 - current
    };
    let start = position.saturating_sub(1).min(count - slots);
    let end = start + slots;
    std::iter::once(position)
        .chain(position + 1..end)
        .chain((start..position).rev())
        .map(|index| if forward { index } else { count - 1 - index })
        .collect()
}

#[test]
fn window_prioritizes_current_then_forward_and_stays_bounded() {
    assert_eq!(wanted(0, 12, 5, true), [0, 1, 2, 3, 4]);
    assert_eq!(wanted(4, 12, 5, true), [4, 5, 6, 7, 3]);
    assert_eq!(wanted(11, 12, 5, true), [11, 10, 9, 8, 7]);
    assert_eq!(wanted(7, 12, 5, false), [7, 6, 5, 4, 8]);
    assert_eq!(wanted(0, 12, 5, false), [0, 1, 2, 3, 4]);
}

struct ResultItem {
    index: usize,
    finished: Instant,
    entry: Result<Option<Entry>, Refusal>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Mode {
    Gpu,
    CpuRam,
    PlanarRam,
    GpuRam,
}

#[derive(Clone)]
pub(super) enum Entry {
    Gpu(wgpu::Texture),
    Planar(Arc<Planes>),
    Rgba {
        pixels: Arc<Vec<u8>>,
        size: [u32; 2],
    },
}

impl Entry {
    fn bytes(&self) -> u64 {
        match self {
            Self::Gpu(texture) => u64::from(texture.width()) * u64::from(texture.height()) * 4,
            Self::Planar(planes) => planes.len() as u64,
            Self::Rgba { pixels, .. } => pixels.len() as u64,
        }
    }
}

pub(super) struct Window {
    count: usize,
    slots: usize,
    current: usize,
    forward: bool,
    desired: Arc<Mutex<HashSet<usize>>>,
    pub(super) cached: HashMap<usize, Entry>,
    pending: HashSet<usize>,
    jobs: mpsc::Sender<usize>,
    results: mpsc::Receiver<ResultItem>,
    pub(super) peak_cache_bytes: u64,
}

impl Window {
    pub(super) fn start_mode<'scope>(
        scope: &'scope Scope<'scope, '_>,
        gpu: &'scope Reconstruct<'_>,
        inputs: &'scope [EmbeddedPreview],
        slots: usize,
        mode: Mode,
    ) -> Self {
        let max_texture = inputs
            .iter()
            .map(|p| u64::from(p.width) * u64::from(p.height) * 4)
            .max()
            .unwrap();
        assert!(slots <= inputs.len() && max_texture * slots as u64 <= TEXTURE_BUDGET);
        let (jobs, receiver) = mpsc::channel::<usize>();
        let receiver = Arc::new(Mutex::new(receiver));
        let (sender, results) = mpsc::channel();
        let desired = Arc::new(Mutex::new(HashSet::new()));
        let upload_lock = Arc::new(Mutex::new(()));
        for _ in 0..WORKERS {
            let receiver = Arc::clone(&receiver);
            let desired = Arc::clone(&desired);
            let sender = sender.clone();
            let upload_lock = Arc::clone(&upload_lock);
            scope.spawn(move || {
                loop {
                    let job = { receiver.lock().unwrap().recv() };
                    let Ok(index) = job else { break };
                    let is_wanted = || desired.lock().unwrap().contains(&index);
                    let entry = if is_wanted() {
                        let preview = &inputs[index];
                        let size = if preview.orientation >= 5 {
                            [u32::from(preview.height), u32::from(preview.width)]
                        } else {
                            [u32::from(preview.width), u32::from(preview.height)]
                        };
                        if matches!(mode, Mode::CpuRam) {
                            turbocull_egui::preview_decode::decode_preview_exact(
                                preview,
                                size,
                                WORKING_BUDGET,
                            )
                            .map(|decoded| {
                                Some(Entry::Rgba {
                                    pixels: decoded.pixels,
                                    size,
                                })
                            })
                            .map_err(|error| Refusal::Jpeg(format!("{error:?}")))
                        } else {
                            gpu.prepare(preview, WORKING_BUDGET).and_then(|planes| {
                                if matches!(mode, Mode::PlanarRam) {
                                    return Ok(Some(Entry::Planar(Arc::new(planes))));
                                }
                                let _guard = upload_lock.lock().unwrap();
                                if !is_wanted() {
                                    return Ok(None);
                                }
                                let output = gpu.upload(planes)?;
                                if matches!(mode, Mode::GpuRam) {
                                    gpu.readback(&output.texture).map(|pixels| {
                                        Some(Entry::Rgba {
                                            pixels: Arc::new(pixels),
                                            size,
                                        })
                                    })
                                } else {
                                    Ok(Some(Entry::Gpu(output.texture)))
                                }
                            })
                        }
                    } else {
                        Ok(None)
                    };
                    if sender
                        .send(ResultItem {
                            index,
                            finished: Instant::now(),
                            entry,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        Self {
            count: inputs.len(),
            slots,
            current: 0,
            forward: true,
            desired,
            cached: HashMap::new(),
            pending: HashSet::new(),
            jobs,
            results,
            peak_cache_bytes: 0,
        }
    }

    pub(super) fn update(&mut self, current: usize, forward: bool) {
        self.current = current;
        self.forward = forward;
        let order = wanted(current, self.count, self.slots, forward);
        let desired: HashSet<_> = order.iter().copied().collect();
        *self.desired.lock().unwrap() = desired.clone();
        self.cached.retain(|index, _| desired.contains(index));
        for index in order {
            if self.cached.len() + self.pending.len() >= self.slots {
                break;
            }
            if !self.cached.contains_key(&index) && self.pending.insert(index) {
                self.jobs.send(index).unwrap();
            }
        }
        assert!(self.cached.len() + self.pending.len() <= self.slots);
    }

    pub(super) fn wait(&mut self, timeout: Duration) -> Option<Option<Instant>> {
        match self.results.recv_timeout(timeout) {
            Ok(result) => Some(self.receive(result)),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("JPEG workers stopped"),
        }
    }

    pub(super) fn warm(&mut self) {
        while self.cached.len() < self.slots {
            self.wait(Duration::from_secs(30))
                .expect("no JPEG worker result during warm-up");
        }
    }

    fn receive(&mut self, result: ResultItem) -> Option<Instant> {
        assert!(self.pending.remove(&result.index));
        let entry = result.entry.expect("JPEG preparation or GPU work failed");
        let mut current_ready = None;
        if let Some(entry) = entry
            && self.desired.lock().unwrap().contains(&result.index)
        {
            if result.index == self.current {
                current_ready = Some(result.finished);
            }
            self.cached.insert(result.index, entry);
            let bytes = self.cached.values().map(Entry::bytes).sum::<u64>();
            assert!(bytes <= TEXTURE_BUDGET);
            self.peak_cache_bytes = self.peak_cache_bytes.max(bytes);
        }
        self.update(self.current, self.forward);
        current_ready
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.desired.lock().unwrap().clear();
    }
}
