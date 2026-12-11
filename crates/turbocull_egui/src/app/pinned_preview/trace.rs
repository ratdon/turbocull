use std::hash::{BuildHasher, RandomState};

use super::{PinnedEntry, PinnedPreviews, PinnedSlot, PreviewKey, PreviewWorker};

pub(super) fn trace_cache(
    trace: &RandomState,
    key: &PreviewKey,
    event: &str,
    details: std::fmt::Arguments<'_>,
) {
    let id = trace.hash_one(key);
    eprintln!("pinned-cache event={event} key={id:016x} {details}");
}

impl PinnedPreviews {
    pub(crate) fn trace_key(&self, key: &PreviewKey) -> Option<u64> {
        self.trace.as_ref().map(|trace| trace.hash_one(key))
    }

    pub(super) fn trace_occupancy(
        &self,
        key: &PreviewKey,
        event: &str,
        budget: u64,
        details: std::fmt::Arguments<'_>,
    ) {
        let Some(trace) = &self.trace else { return };
        let (mut gpu_bytes, mut ram_bytes) = (0_u64, 0_u64);
        for (_, entry, bytes) in &self.entries {
            let total = match entry {
                PinnedEntry::Gpu(_) => &mut gpu_bytes,
                PinnedEntry::Ram { .. } => &mut ram_bytes,
            };
            *total = total.saturating_add(*bytes);
        }
        let slots = self.entries.len() + usize::from(self.active.is_some());
        let slot_limit = self.slot_limit;
        trace_cache(
            trace,
            key,
            event,
            format_args!(
                "{details} slots={slots}/{slot_limit} offscreen_gpu_bytes={gpu_bytes} offscreen_ram_bytes={ram_bytes} tier_budget_bytes={budget}"
            ),
        );
    }

    pub(super) fn trace_prefetch(
        &self,
        worker: &PreviewWorker,
        cap: usize,
        share: u64,
        budget: u64,
    ) {
        if self.trace.is_none() {
            return;
        }
        let (active, queued, peak) = worker.sample_pinned_activity();
        let worker_pool = worker.pinned_worker_count();
        let tracked = self.pending.len();
        let effective_slots = self.effective_slots();
        let requested_slots = self.requested_slots;
        let cpu_cap = self.cpu.workers;
        let reserved_bytes = self.pending.iter().map(|(_, _, bytes)| *bytes).sum::<u64>();
        eprintln!(
            "pinned-cache event=prefetch worker_pool={worker_pool} effective_cap={cap} cpu_cap={cpu_cap} active={active} peak={peak} queued={queued} tracked={tracked} worker_share_bytes={share} tier_budget_bytes={budget} reserved_bytes={reserved_bytes} effective_slots={effective_slots} requested_slots={requested_slots}"
        );
    }

    pub(super) fn selection_state(&self, key: &PreviewKey) -> (&'static str, Option<u64>) {
        match &self.active {
            Some((_, PinnedEntry::Gpu(_), _)) => ("gpu-hit", None),
            Some((_, PinnedEntry::Ram { .. }, _)) => ("ram-hit", None),
            None => self
                .pending
                .iter()
                .find(|(pending, _, _)| pending == key)
                .map_or(("miss", None), |(_, generation, _)| {
                    ("prefetch-pending", Some(*generation))
                }),
        }
    }

    pub(super) fn trace_eviction(&self, slot: Option<PinnedSlot>, reason: &str) {
        if let (Some(trace), Some((key, entry, bytes))) = (&self.trace, slot) {
            let tier = if matches!(entry, PinnedEntry::Gpu(_)) {
                "gpu"
            } else {
                "ram"
            };
            trace_cache(
                trace,
                &key,
                "evict",
                format_args!("tier={tier} reason={reason} bytes={bytes}"),
            );
        }
    }
}
