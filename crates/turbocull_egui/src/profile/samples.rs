//! Sample cloning, write settling, free space and report rows.

use super::*;

pub(super) fn clone_samples(samples: &Path, folder: &Path, copies: usize) -> (usize, CopyMethod) {
    let mut names: Vec<String> = fs::read_dir(samples)
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| matches!(PhotoFormat::of(name), Some((PhotoFormat::Raw, _))))
        .collect();
    names.sort();
    let mut method = CopyMethod::Copy;
    for copy in 0..copies {
        for name in &names {
            method = clone_sample(
                &samples.join(name),
                &folder.join(format!("c{copy:04}_{name}")),
            );
        }
    }
    (names.len() * copies, method)
}

/// How one sample copy was made, so the report never claims sharing it did not get.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CopyMethod {
    /// A full byte copy: the scratch folder occupies as much space as the samples.
    Copy,
    /// A copy that shares the original's data blocks: no extra space and no sustained
    /// write load while the profile reads the files back. Only the Windows block clone makes
    /// one; elsewhere `fs::copy` decides by itself and is reported as a byte copy.
    #[cfg_attr(not(windows), expect(dead_code))]
    Shared,
}

impl CopyMethod {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Copy => "byte copies",
            Self::Shared => "copy-on-write copies",
        }
    }
}

/// Copies one sample into the scratch folder.
///
/// `fs::copy` shares blocks with the original on APFS. On Windows it is a full byte copy, so
/// a 2,004-photo folder would write about 100 GB and leave the drive busy (and slow to read
/// from) for the rest of the run; the same-volume block-clone control code does the same job
/// there. The clone is a separate file with its own identity, which the folder scan needs.
pub(super) fn clone_sample(source: &Path, target: &Path) -> CopyMethod {
    #[cfg(windows)]
    if block_clone(source, target) {
        return CopyMethod::Shared;
    }
    fs::copy(source, target).unwrap();
    CopyMethod::Copy
}

/// Windows `FSCTL_DUPLICATE_EXTENTS_TO_FILE`: creates `target` as a new file sharing
/// `source`'s data blocks on the same volume. Reports whether the clone is present with the
/// source's length; anything else is removed so the caller falls back to a byte copy.
#[cfg(windows)]
pub(super) fn block_clone(source: &Path, target: &Path) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt as _;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FlushFileBuffers, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_DUPLICATE_EXTENTS_TO_FILE;

    /// `DUPLICATE_EXTENTS_INPUT`; `windows-sys` declares the constant but not the structure.
    #[repr(C)]
    struct DuplicateExtentsInput {
        source: windows_sys::Win32::Foundation::HANDLE,
        file_offset: i64,
        starting_sector: i64,
        sector_count: u32,
    }

    pub(super) fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    let Ok(length) = fs::metadata(source).map(|meta| meta.len()) else {
        return false;
    };
    // The control code counts 512-byte sectors whatever the volume's real sector size is.
    let sector_count = length.div_ceil(512) as u32;
    let mut from = wide(source);
    let mut to = wide(target);
    // SAFETY: both paths are NUL-terminated buffers that outlive the calls; the handles are
    // closed before returning.
    let read = unsafe {
        CreateFileW(
            from.as_mut_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if read == INVALID_HANDLE_VALUE {
        return false;
    }
    let write = unsafe {
        CreateFileW(
            to.as_mut_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            std::ptr::null(),
            CREATE_NEW,
            0,
            std::ptr::null_mut(),
        )
    };
    if write == INVALID_HANDLE_VALUE {
        unsafe { CloseHandle(read) };
        return false;
    }
    let input = DuplicateExtentsInput {
        source: read,
        file_offset: 0,
        starting_sector: 0,
        sector_count,
    };
    let mut returned = 0u32;
    let cloned = unsafe {
        DeviceIoControl(
            write,
            FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            &raw const input as *const c_void,
            size_of::<DuplicateExtentsInput>() as u32,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    } != 0;
    if cloned {
        unsafe { FlushFileBuffers(write) };
    }
    unsafe {
        CloseHandle(write);
        CloseHandle(read);
    }
    // Never hand a truncated or missing file to the profile: the length is the only cheap
    // check available without reading the whole sample back.
    if cloned && fs::metadata(target).map(|meta| meta.len()).ok() == Some(length) {
        return true;
    }
    let _ = fs::remove_file(target);
    false
}

/// Waits for the volume's free space to stop moving after writing the scratch folder, so the
/// scan and decode figures are not read through a drive that is still writing back tens of
/// gigabytes. Returns how long that took, or `None` where free space cannot be read.
pub(super) fn settle_writes(path: &Path, limit: Duration) -> Option<Duration> {
    #[cfg(windows)]
    {
        let started = Instant::now();
        let mut previous = free_bytes(path)?;
        while started.elapsed() < limit {
            std::thread::sleep(Duration::from_secs(2));
            let free = free_bytes(path)?;
            // A megabyte of slack keeps a busy background writer from looking unsettled.
            if previous.abs_diff(free) < 1024 * 1024 {
                return Some(started.elapsed());
            }
            previous = free;
        }
        Some(started.elapsed())
    }
    #[cfg(not(windows))]
    {
        let _ = (path, limit);
        None
    }
}

/// Free bytes on the volume holding `path`.
#[cfg(windows)]
pub(super) fn free_bytes(path: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut root = path
        .ancestors()
        .last()?
        .as_os_str()
        .to_os_string()
        .into_string()
        .ok()?;
    if !root.ends_with('\\') {
        root.push('\\');
    }
    let mut wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let mut available = 0u64;
    // SAFETY: the buffer is NUL-terminated and `available` is a live local.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_mut_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

pub(super) fn summary_rows(report: &mut String, label: &str, run: &Run) {
    if let Some(summary) = LatencySummary::of(&run.shown) {
        let _ = writeln!(
            report,
            "{}",
            summary.markdown_row(&format!("{label}: input to image"))
        );
    }
    if let Some(summary) = LatencySummary::of(&run.frames) {
        let _ = writeln!(
            report,
            "{}",
            summary.markdown_row(&format!("{label}: UI frame"))
        );
    }
    if let Some(summary) = LatencySummary::of(&run.jump_calls) {
        let _ = writeln!(
            report,
            "{}",
            summary.markdown_row(&format!("{label}: jump call on UI thread"))
        );
    }
}

pub(super) fn peak_rss_mib() -> String {
    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: getrusage fills the provided struct and has no other effect.
        let usage = unsafe {
            (libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) == 0)
                .then(|| usage.assume_init())
        };
        if let Some(usage) = usage {
            let bytes = if cfg!(target_os = "macos") {
                usage.ru_maxrss as u64
            } else {
                usage.ru_maxrss as u64 * 1024
            };
            return (bytes / (1024 * 1024)).to_string();
        }
    }
    "unknown".into()
}
