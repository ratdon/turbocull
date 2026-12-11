//! Lowers the calling thread's OS scheduling and I/O priority for background work (design
//! Section 2.1): macOS utility QoS (which also throttles its I/O), Windows below-normal thread
//! priority plus a very-low thread I/O priority, and Linux nice +10 for this thread only plus
//! a low best-effort I/O priority. Failure is not fatal: the job still runs.

/// Returns whether the OS accepted the lower CPU scheduling priority.
pub fn lower_current_thread_priority() -> bool {
    imp::lower_cpu()
}

/// Returns whether the OS accepted the lower I/O priority, which is what keeps a background
/// read or write from competing with the visible photo's read on the same device.
pub fn lower_current_io_priority() -> bool {
    imp::lower_io()
}

/// Both priorities, for the start of one background thread.
pub fn lower_current_thread() -> (bool, bool) {
    (lower_current_thread_priority(), lower_current_io_priority())
}

#[cfg(target_vendor = "apple")]
mod imp {
    pub fn lower_cpu() -> bool {
        // SAFETY: plain FFI call that changes only the calling thread's QoS class. Utility QoS
        // also lowers the thread's I/O priority, so there is nothing further to ask for.
        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) == 0 }
    }

    pub fn lower_io() -> bool {
        lower_cpu()
    }
}

#[cfg(target_os = "linux")]
mod imp {
    const BACKGROUND_NICE: libc::c_int = 10;
    /// Best-effort I/O class (2) at its lowest priority (7), the class and level `nice +10`
    /// implies for a thread that may only lower its own priority.
    pub(super) const LOWEST_BEST_EFFORT: libc::c_int = (2 << 13) | 7;
    pub(super) const IOPRIO_WHO_PROCESS: libc::c_int = 1;

    pub fn lower_cpu() -> bool {
        // SAFETY: on Linux, PRIO_PROCESS with a thread ID changes only that thread.
        unsafe {
            let thread = libc::gettid();
            libc::setpriority(
                libc::PRIO_PROCESS as _,
                thread as libc::id_t,
                BACKGROUND_NICE,
            ) == 0
        }
    }

    pub fn lower_io() -> bool {
        // SAFETY: ioprio_set with IOPRIO_WHO_PROCESS and this thread's own ID changes only the
        // calling thread's I/O priority; a rejected request leaves it unchanged.
        unsafe {
            libc::syscall(
                libc::SYS_ioprio_set,
                IOPRIO_WHO_PROCESS,
                libc::gettid() as libc::c_int,
                LOWEST_BEST_EFFORT,
            ) == 0
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::NTSTATUS;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };

    /// `NT_INFORMATION_CLASS::ThreadIoPriority` as `NtSetInformationThread` numbers it. The
    /// WDK declares the class but Microsoft documents neither it nor `IO_PRIORITY`, and the
    /// matching query is refused, so a test can only prove the kernel accepted or rejected a
    /// value; there is no documented per-thread I/O priority on Windows.
    const THREAD_IO_PRIORITY: i32 = 22;
    /// `IO_PRIORITY::Priority` as `IOPRIO_VERY_LOW` (0), which Windows accepts. Values 1 and 2
    /// are the class values for critical and high; 7 is not a valid priority and is rejected,
    /// which is what the test uses to show the request really reached the kernel.
    pub(super) const IOPRIO_VERY_LOW: i32 = 0;

    #[repr(C)]
    struct IoPriority {
        priority: i32,
        flags: i32,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetInformationThread(
            thread: *mut c_void,
            information_class: i32,
            information: *const c_void,
            length: u32,
        ) -> NTSTATUS;
    }

    pub fn lower_cpu() -> bool {
        // SAFETY: GetCurrentThread returns a pseudo-handle valid for the calling thread.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) != 0 }
    }

    pub fn lower_io() -> bool {
        set_io_priority(IOPRIO_VERY_LOW) >= 0
    }

    pub(super) fn set_io_priority(priority: i32) -> NTSTATUS {
        let priority = IoPriority { priority, flags: 0 };
        // SAFETY: a plain call with a correctly sized, initialized structure; a rejected
        // request only means the thread keeps its default I/O priority.
        unsafe {
            NtSetInformationThread(
                GetCurrentThread(),
                THREAD_IO_PRIORITY,
                (&raw const priority).cast::<c_void>(),
                std::mem::size_of::<IoPriority>() as u32,
            )
        }
    }
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", windows)))]
mod imp {
    pub fn lower_cpu() -> bool {
        false
    }

    pub fn lower_io() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_thread_can_lower_only_its_own_priority() {
        let lowered = std::thread::spawn(|| {
            let accepted = lower_current_thread_priority();
            (accepted, current_class())
        })
        .join()
        .unwrap();
        assert!(lowered.0);
        #[cfg(target_vendor = "apple")]
        {
            assert_eq!(lowered.1, libc::qos_class_t::QOS_CLASS_UTILITY as u32);
            assert_ne!(current_class(), libc::qos_class_t::QOS_CLASS_UTILITY as u32);
        }
    }

    #[test]
    fn a_background_thread_can_lower_only_its_own_io_priority() {
        let (accepted, current) = std::thread::spawn(|| {
            let (_cpu, io) = lower_current_thread();
            (io, current_io_priority())
        })
        .join()
        .unwrap();
        assert!(accepted, "the OS accepted a lower I/O priority");
        #[cfg(windows)]
        {
            // Windows cannot be asked a thread's I/O priority back, so the evidence is that
            // the kernel still accepts the lowest priority it offers and refuses a value that
            // is not one: a request that never reached it could not do that.
            assert_eq!(current, imp::set_io_priority(imp::IOPRIO_VERY_LOW));
            assert!(imp::set_io_priority(imp::IOPRIO_VERY_LOW) >= 0);
            assert!(
                imp::set_io_priority(7) < 0,
                "an invalid I/O priority is refused, so the request is real"
            );
        }
        #[cfg(target_os = "linux")]
        {
            // The background thread read its own lowered priority back; this one never lowered
            // its, so it still reads as unset.
            assert_eq!(current, imp::LOWEST_BEST_EFFORT);
            assert_ne!(current_io_priority(), imp::LOWEST_BEST_EFFORT);
        }
        // macOS has no separate I/O priority to read back: utility QoS covers it, and the CPU
        // test checks that class.
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = current;
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn io_priority_can_be_lowered_without_lowering_cpu_priority() {
        let (accepted, current, cpu_before, cpu_after) = std::thread::spawn(|| {
            // SAFETY: PRIO_PROCESS with ID 0 queries the calling thread.
            let cpu_before = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
            let accepted = lower_current_io_priority();
            // SAFETY: PRIO_PROCESS with ID 0 queries the calling thread.
            let cpu_after = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
            (accepted, current_io_priority(), cpu_before, cpu_after)
        })
        .join()
        .unwrap();
        assert!(accepted, "the OS accepted a lower I/O priority");
        assert_eq!(current, imp::LOWEST_BEST_EFFORT);
        assert_ne!(current_io_priority(), imp::LOWEST_BEST_EFFORT);
        assert_eq!(cpu_before, cpu_after);
    }

    #[cfg(target_vendor = "apple")]
    fn current_class() -> u32 {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: both out-pointers are valid locals.
        let result = unsafe {
            libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative)
        };
        assert_eq!(result, 0);
        class as u32
    }

    #[cfg(not(target_vendor = "apple"))]
    fn current_class() -> u32 {
        0
    }

    #[cfg(windows)]
    fn current_io_priority() -> i32 {
        // Windows offers no way to read a thread's I/O priority back, so the test uses the
        // status the kernel returns for the same request instead.
        imp::set_io_priority(imp::IOPRIO_VERY_LOW)
    }

    #[cfg(target_os = "linux")]
    fn current_io_priority() -> i32 {
        // SAFETY: querying this thread's own I/O priority; -1 only means this kernel or
        // filesystem does not support one, in which case nothing was lowered either.
        unsafe {
            libc::syscall(
                libc::SYS_ioprio_get,
                imp::IOPRIO_WHO_PROCESS,
                libc::gettid() as libc::c_int,
            ) as libc::c_int
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn current_io_priority() -> i32 {
        0
    }
}
