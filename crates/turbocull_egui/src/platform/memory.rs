//! Reported available memory, used for the thumbnail cache budget (design Section 5.2
//! "Budget"). The figure is a hint, not a promise: TurboCull still subtracts its own
//! reservation and never spends all of it. A platform that cannot report available memory
//! returns `None`, which leaves the configured ceiling unchanged.

use std::sync::atomic::{AtomicBool, Ordering};

static PROBE_FAILED: AtomicBool = AtomicBool::new(false);

/// Bytes the operating system currently reports as available for allocation, or `None` when
/// this platform does not report it.
pub fn available_bytes() -> Option<u64> {
    record_probe(imp::available())
}

fn record_probe(available: Option<u64>) -> Option<u64> {
    record_probe_with(&PROBE_FAILED, available)
}

fn record_probe_with(failed: &AtomicBool, available: Option<u64>) -> Option<u64> {
    if available.is_none() {
        failed.store(true, Ordering::Relaxed);
    }
    available
}

/// Takes any failure since the last check, including failures on worker threads.
pub fn take_probe_failure() -> bool {
    PROBE_FAILED.swap(false, Ordering::Relaxed)
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    pub fn available() -> Option<u64> {
        // SAFETY: `status` is a correctly sized writable structure whose length field the
        // call fills in before reading the rest.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).ok()?;
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return None;
        }
        Some(status.ullAvailPhys)
    }
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
use linux as imp;

#[cfg(target_os = "macos")]
mod imp {
    unsafe extern "C" {
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    // Keep these existing libc bindings rather than adding a Mach crate for two calls.
    #[allow(deprecated)]
    pub fn available() -> Option<u64> {
        // SAFETY: sysconf takes a selector and no pointers.
        let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        if page_size == 0 {
            return None;
        }
        let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: mach_host_self returns a send right in the current task's port namespace.
        let host = unsafe { libc::mach_host_self() };
        if host == libc::MACH_PORT_NULL as libc::mach_port_t {
            return None;
        }
        // SAFETY: the aligned writable buffer holds `count` Mach integers. Release the
        // acquired send right exactly once, including when host_statistics64 fails.
        let status = unsafe {
            let status = libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                stats.as_mut_ptr().cast(),
                &mut count,
            );
            mach_port_deallocate(libc::mach_task_self(), host);
            status
        };
        // Older kernels can return a shorter structure. Only the first three counters
        // are needed; the zeroed buffer makes the rest valid to read as integers.
        if status != libc::KERN_SUCCESS || count < 3 {
            return None;
        }
        // SAFETY: all fields are integers, initialized by the kernel or zeroed above.
        let stats = unsafe { stats.assume_init() };
        // Inactive pages are potential reclaim candidates. The free count already
        // includes speculative pages, so do not add them again.
        (u64::from(stats.free_count) + u64::from(stats.inactive_count)).checked_mul(page_size)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    pub fn available() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_failure_is_retained_and_zero_is_not_a_failure() {
        let failed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| record_probe_with(&failed, None));
        });
        assert!(failed.swap(false, Ordering::Relaxed));
        assert_eq!(record_probe_with(&failed, Some(0)), Some(0));
        assert!(!failed.load(Ordering::Relaxed));
    }
}
