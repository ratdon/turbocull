//! Opens folders, files and web links with their system handlers.
//! TurboCull starts the system handler and does not wait for it.

use std::io;
use std::path::Path;
use std::process::Command;

/// Starts the system handler for `path`. An absent path is refused before anything starts.
pub fn open_with_system(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist", path.display()),
        ));
    }
    let path = std::path::absolute(path)?;
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    start_handler(command.arg(path))
}

/// Hands a web link to the default browser.
#[cfg(target_os = "windows")]
pub fn open_in_browser(url: &str) -> io::Result<()> {
    use std::ptr::null;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let url = url.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: The URL is NUL-terminated and lives through the call. The other pointers are optional.
    let status = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            null(),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        return Err(io::Error::other(format!("ShellExecuteW returned {status}")));
    }
    Ok(())
}

/// Hands a web link to the default browser.
#[cfg(not(target_os = "windows"))]
pub fn open_in_browser(url: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(not(target_os = "macos"))]
    let mut command = Command::new("xdg-open");
    start_handler(command.arg(url))
}

fn start_handler(command: &mut Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    // Explorer reports a non-zero exit code even when it opened the path, so the status is
    // not a result; the thread only reaps the child.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_path_is_refused_without_starting_anything() {
        let absent = std::env::temp_dir().join(format!(
            "turbocull-open-absent-{}-{}",
            std::process::id(),
            line!()
        ));
        let error = open_with_system(&absent).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
