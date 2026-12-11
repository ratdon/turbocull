//! Competing background reads and the read-throttle note.

use super::*;

/// Background reads competing with the visible photo for the folder's own device (design
/// Section 2.1). Each thread takes its own job session over the same held folder lock and
/// streams whole files through the same provider and the same read throttle a conversion or a
/// transfer uses, so what the throttle counts is real background work rather than a synthetic
/// reader. Nothing here writes to the folder.
pub(super) struct CompetingReads {
    cancellation: CancellationToken,
    threads: Vec<std::thread::JoinHandle<u64>>,
}

impl CompetingReads {
    pub(super) fn start(
        folder: &FolderSession,
        locators: Vec<RelativeLocator>,
        readers: usize,
    ) -> Self {
        let cancellation = CancellationToken::default();
        let threads = (0..readers.max(1))
            .map(|index| {
                let cancellation = cancellation.clone();
                let locators = locators.clone();
                // A separate session per reader, as each background job has its own.
                let session = folder
                    .job_session(SqliteDurability::Normal)
                    .expect("a job session over the open folder");
                std::thread::Builder::new()
                    .name(format!("turbocull-profile-reader-{index}"))
                    .spawn(move || {
                        lower_current_thread();
                        let mut bytes = 0u64;
                        let mut buffer = vec![0u8; COMPETING_CHUNK];
                        let mut at = index;
                        while !cancellation.is_cancelled() {
                            let locator = &locators[at % locators.len()];
                            at += 1;
                            let Ok(provider) = session.read_only_provider() else {
                                continue;
                            };
                            let root = provider.root();
                            let Ok(file) = provider.resolve_file(&root, locator, &cancellation)
                            else {
                                continue;
                            };
                            let Ok(mut stream) = provider.open_read(&file, &cancellation) else {
                                continue;
                            };
                            loop {
                                match stream.read_chunk(&mut buffer, &cancellation) {
                                    Ok(0) => break,
                                    Ok(read) => bytes += read as u64,
                                    Err(_) => break,
                                }
                            }
                        }
                        bytes
                    })
                    .expect("a background reader thread")
            })
            .collect();
        Self {
            cancellation,
            threads,
        }
    }

    /// Stops the readers and reports the bytes they took, so a report cannot claim a competing
    /// read that never happened.
    pub(super) fn stop(self) -> u64 {
        self.cancellation.cancel();
        self.threads
            .into_iter()
            .map(|thread| thread.join().unwrap_or(0))
            .sum()
    }
}

/// One line (plus the comparison that matters) for the read-throttling scenario: how much the
/// readers actually read, what the throttle did about it, and what the visible photo's latency
/// cost while it was doing so.
pub(super) fn read_throttle_note(
    stats: &ReadStats,
    reader_bytes: u64,
    competing: &Run,
    alone: Option<&Run>,
) -> String {
    let shown = competing.shown.len();
    let inputs = shown + competing.overtaken + usize::from(competing.settle.is_some());
    let compared = match alone.and_then(|run| LatencySummary::of(&run.shown)) {
        Some(alone) => format!(
            " The same navigation with the device to itself reached a p95 of {:.1} ms.",
            alone.p95.as_secs_f64() * 1000.0
        ),
        None => String::new(),
    };
    format!(
        "{shown} of {inputs} inputs shown, {} overtaken, while those readers streamed {} MiB and {}.{compared}",
        competing.overtaken,
        reader_bytes / (1024 * 1024),
        stats.describe(),
    )
}

/// The default adapter's 2D texture limit, as the real window's renderer would report it.
pub(super) fn adapter_texture_limit() -> Option<usize> {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    let instance =
        eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor::new_without_display_handle());
    let mut future =
        std::pin::pin!(instance.request_adapter(&eframe::wgpu::RequestAdapterOptions::default()));
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(adapter) = future.as_mut().poll(&mut context) {
            return adapter
                .ok()
                .map(|adapter| adapter.limits().max_texture_dimension_2d as usize);
        }
        std::thread::yield_now();
    }
}
