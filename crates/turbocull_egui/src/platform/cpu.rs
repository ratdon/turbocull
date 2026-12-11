//! Cumulative idle and total CPU time, in platform-specific units.

#[cfg(windows)]
pub fn times() -> Option<(u64, u64)> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetSystemTimes};

    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: Each argument is a distinct, writable FILETIME.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // Windows includes idle time in kernel time.
    Some((ticks(idle), ticks(kernel).checked_add(ticks(user))?))
}

#[cfg(target_os = "linux")]
pub fn times() -> Option<(u64, u64)> {
    use std::io::{BufRead, BufReader};

    let mut line = String::new();
    BufReader::new(std::fs::File::open("/proc/stat").ok()?)
        .read_line(&mut line)
        .ok()?;
    let mut fields = line.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    // Guest time is already counted in user time. Do not treat I/O wait as idle.
    let mut values = [0_u64; 8];
    for value in &mut values {
        *value = fields.next()?.parse().ok()?;
    }
    Some((
        values[3],
        values.into_iter().try_fold(0_u64, u64::checked_add)?,
    ))
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
pub fn times() -> Option<(u64, u64)> {
    unsafe extern "C" {
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    let mut ticks = [0 as libc::natural_t; libc::CPU_STATE_MAX as usize];
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: The host port is a send right. The array holds four aligned Mach integers.
    let status = unsafe {
        let host = libc::mach_host_self();
        if host == libc::MACH_PORT_NULL as libc::mach_port_t {
            return None;
        }
        let status = libc::host_statistics(
            host,
            libc::HOST_CPU_LOAD_INFO,
            ticks.as_mut_ptr().cast(),
            &mut count,
        );
        mach_port_deallocate(libc::mach_task_self(), host);
        status
    };
    (status == libc::KERN_SUCCESS && count == libc::HOST_CPU_LOAD_INFO_COUNT).then(|| {
        (
            u64::from(ticks[libc::CPU_STATE_IDLE as usize]),
            ticks.into_iter().map(u64::from).sum(),
        )
    })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn times() -> Option<(u64, u64)> {
    None
}
