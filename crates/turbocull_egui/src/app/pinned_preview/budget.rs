use std::time::Instant;
use turbocull_core::jobs::BackgroundPlan;

const INITIAL_SLOT_BYTES: u64 = 256 << 20;

#[derive(Default)]
pub(super) struct CpuCapacity {
    sample: Option<(u64, u64)>,
    probed_at: Option<Instant>,
    pub(super) workers: usize,
}

impl CpuCapacity {
    pub(super) fn poll(&mut self, now: Instant) -> bool {
        if self
            .probed_at
            .is_some_and(|then| now.duration_since(then) < crate::grid::MEMORY_PROBE_INTERVAL)
        {
            return false;
        }
        self.probed_at = Some(now);
        #[cfg(not(test))]
        self.update(crate::platform::cpu::times(), BackgroundPlan::here());
        #[cfg(test)]
        if self.sample.is_none() {
            self.workers = BackgroundPlan::here().budget().max(1);
        }
        true
    }

    pub(super) fn update(&mut self, sample: Option<(u64, u64)>, plan: &BackgroundPlan) {
        let previous = std::mem::replace(&mut self.sample, sample);
        self.workers = previous
            .zip(sample)
            .and_then(|((old_idle, old_total), (idle, total))| {
                let idle = idle.checked_sub(old_idle)?;
                let total = total.checked_sub(old_total)?;
                (total > 0 && idle <= total).then(|| {
                    let idle_cores =
                        u128::from(idle) * plan.logical_cores() as u128 / u128::from(total);
                    (idle_cores as usize).saturating_sub(plan.reserved())
                })
            })
            .unwrap_or(0);
    }
}

pub(super) fn effective_slots(requested: u8, budget: u64, selected_bytes: Option<u64>) -> u8 {
    let bytes = estimated_bytes(selected_bytes);
    (1 + (budget / bytes).min(u64::from(requested.saturating_sub(1)))) as u8
}

pub(super) fn worker_limit(
    pool: usize,
    cpu: usize,
    slots: u8,
    remaining: u64,
    slot_bytes: Option<u64>,
) -> usize {
    let bytes = estimated_bytes(slot_bytes);
    pool.min(cpu)
        .min(usize::from(slots.saturating_sub(1)))
        .min((remaining / bytes).min(pool as u64) as usize)
}

pub(super) fn estimated_bytes(selected_bytes: Option<u64>) -> u64 {
    selected_bytes
        .filter(|&bytes| bytes > 0)
        .unwrap_or(INITIAL_SLOT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn competing_cpu_load_pauses_workers_and_idle_capacity_recovers() {
        let plan = BackgroundPlan::for_cores(8);
        let mut cpu = CpuCapacity::default();
        cpu.update(Some((100, 100)), &plan);
        assert_eq!(cpu.workers, 0);
        for (sample, expected) in [
            (Some((200, 200)), 5),
            (Some((250, 300)), 2),
            (Some((260, 400)), 0),
            (Some((360, 500)), 5),
            (None, 0),
        ] {
            cpu.update(sample, &plan);
            assert_eq!(worker_limit(5, cpu.workers, 10, 4 << 30, None), expected);
        }
    }

    #[test]
    fn worker_admission_uses_decoded_bytes_not_a_megapixel_cutoff() {
        for (bytes, cap) in [(400_000_000, 2), (800_000_000, 1)] {
            assert_eq!(effective_slots(10, 1_000_000_000, Some(bytes)), cap + 1);
            assert_eq!(
                worker_limit(5, 5, 10, 1_000_000_000, Some(bytes)),
                usize::from(cap)
            );
            assert_eq!(worker_limit(5, 5, 10, bytes - 1, Some(bytes)), 0);
        }
    }
}
