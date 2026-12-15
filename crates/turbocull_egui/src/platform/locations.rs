//! Folder-browser roots and listings (design Section 13.1). Roots are the OS library folders
//! (home, desktop, documents, downloads, pictures, videos, music) as the OS reports them, then
//! the mounted drives or volumes. Listing only reads directory entries; it never opens a folder
//! session. An unreadable or vanished folder is an error, never an empty folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocationKind {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Videos,
    Music,
    FixedDrive,
    RemovableDrive,
    NetworkDrive,
    /// The file-system root on macOS and Linux.
    Root,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub label: String,
    pub path: PathBuf,
    pub kind: LocationKind,
}

/// The two top-level groups of the folder tree.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrowserRoots {
    pub libraries: Vec<Location>,
    pub drives: Vec<Location>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FolderListing {
    /// Subfolder paths sorted by case-folded name, then exact name.
    pub folders: Vec<PathBuf>,
}

/// Library folders and drives that exist now. May block on slow drives: call it off the UI
/// thread.
pub fn browser_roots() -> BrowserRoots {
    let mut libraries: Vec<Location> = library_folders()
        .into_iter()
        .filter(|(_, path)| path.is_absolute() && path.is_dir())
        .map(|(kind, path)| Location {
            label: library_label(kind, &path),
            path,
            kind,
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    libraries.retain(|location| seen.insert(location.path.clone()));
    BrowserRoots {
        libraries,
        drives: drives(),
    }
}

fn library_label(kind: LocationKind, path: &Path) -> String {
    match kind {
        LocationKind::Desktop => "Desktop".into(),
        LocationKind::Documents => "Documents".into(),
        LocationKind::Downloads => "Downloads".into(),
        LocationKind::Pictures => "Pictures".into(),
        LocationKind::Videos => "Videos".into(),
        LocationKind::Music => "Music".into(),
        _ => display_name(path),
    }
}

#[cfg(windows)]
fn library_folders() -> Vec<(LocationKind, PathBuf)> {
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
        FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos,
    };
    [
        (LocationKind::Home, FOLDERID_Profile),
        (LocationKind::Desktop, FOLDERID_Desktop),
        (LocationKind::Documents, FOLDERID_Documents),
        (LocationKind::Downloads, FOLDERID_Downloads),
        (LocationKind::Pictures, FOLDERID_Pictures),
        (LocationKind::Videos, FOLDERID_Videos),
        (LocationKind::Music, FOLDERID_Music),
    ]
    .into_iter()
    .filter_map(|(kind, id)| known_folder(&id).map(|path| (kind, path)))
    .collect()
}

/// The current location of a Windows known folder (follows redirection, e.g. to OneDrive).
#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: `id` is a valid GUID; `raw` receives null or a buffer freed below.
    let result = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) };
    let path = (result >= 0 && !raw.is_null()).then(|| {
        // SAFETY: `raw` is NUL-terminated UTF-16 and stays valid until it is freed below.
        let wide = unsafe {
            let length = (0..).take_while(|&index| *raw.add(index) != 0).count();
            std::slice::from_raw_parts(raw, length)
        };
        PathBuf::from(std::ffi::OsString::from_wide(wide))
    });
    // SAFETY: `raw` is null or came from SHGetKnownFolderPath.
    unsafe { CoTaskMemFree(raw.cast()) };
    path
}

#[cfg(target_os = "macos")]
fn library_folders() -> Vec<(LocationKind, PathBuf)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let mut folders = vec![(LocationKind::Home, home.clone())];
    for (kind, name) in [
        (LocationKind::Desktop, "Desktop"),
        (LocationKind::Documents, "Documents"),
        (LocationKind::Downloads, "Downloads"),
        (LocationKind::Pictures, "Pictures"),
        (LocationKind::Videos, "Movies"),
        (LocationKind::Music, "Music"),
    ] {
        folders.push((kind, home.join(name)));
    }
    folders
}

/// Home plus the XDG user directories from `user-dirs.dirs`; unset ones are left out.
#[cfg(all(unix, not(target_os = "macos")))]
fn library_folders() -> Vec<(LocationKind, PathBuf)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let text = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    let mut folders = vec![(LocationKind::Home, home.clone())];
    for (kind, key) in [
        (LocationKind::Desktop, "XDG_DESKTOP_DIR"),
        (LocationKind::Documents, "XDG_DOCUMENTS_DIR"),
        (LocationKind::Downloads, "XDG_DOWNLOAD_DIR"),
        (LocationKind::Pictures, "XDG_PICTURES_DIR"),
        (LocationKind::Videos, "XDG_VIDEOS_DIR"),
        (LocationKind::Music, "XDG_MUSIC_DIR"),
    ] {
        if let Some(path) = xdg_user_dir(&text, key, &home) {
            folders.push((kind, path));
        }
    }
    folders
}

/// One `KEY="$HOME/Name"` or `KEY="/abs/path"` line of `user-dirs.dirs`. A value equal to
/// `$HOME` means the directory is disabled.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let value = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('='))?
        .trim()
        .trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (path != home && path.is_absolute()).then_some(path)
}

/// Drives with media, labelled like Explorer: "Volume name (C:)".
#[cfg(windows)]
fn drives() -> Vec<Location> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;
    // SAFETY: no arguments; returns a bit mask of drive letters.
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for bit in 0..26u8 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let letter = char::from(b'A' + bit);
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
        let mut name = [0u16; 261];
        // SAFETY: `wide` is NUL-terminated; `name` is writable for its stated length; the
        // optional out-pointers are null.
        let ready = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        if !ready {
            continue;
        }
        // SAFETY: `wide` is a NUL-terminated root path.
        let kind = match unsafe { GetDriveTypeW(wide.as_ptr()) } {
            DRIVE_REMOVABLE | DRIVE_CDROM => LocationKind::RemovableDrive,
            DRIVE_REMOTE => LocationKind::NetworkDrive,
            _ => LocationKind::FixedDrive,
        };
        let length = name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(name.len());
        let volume = String::from_utf16_lossy(&name[..length]);
        let volume = match kind {
            _ if !volume.trim().is_empty() => volume,
            LocationKind::RemovableDrive => "Removable Disk".to_owned(),
            LocationKind::NetworkDrive => "Network Drive".to_owned(),
            _ => "Local Disk".to_owned(),
        };
        drives.push(Location {
            label: format!("{volume} ({letter}:)"),
            path: PathBuf::from(root),
            kind,
        });
    }
    drives
}

#[cfg(not(windows))]
fn drives() -> Vec<Location> {
    #[cfg(target_os = "macos")]
    let volume_roots = [PathBuf::from("/Volumes")];
    #[cfg(not(target_os = "macos"))]
    let volume_roots = {
        let mut roots = vec![PathBuf::from("/media"), PathBuf::from("/mnt")];
        if let Some(user) = std::env::var_os("USER") {
            roots.insert(0, Path::new("/run/media").join(user));
        }
        roots
    };
    let mut drives = vec![Location {
        label: "Computer".into(),
        path: PathBuf::from("/"),
        kind: LocationKind::Root,
    }];
    for root in volume_roots {
        if let Ok(listing) = list_subfolders(&root) {
            for path in listing.folders {
                drives.push(Location {
                    label: display_name(&path),
                    path,
                    kind: LocationKind::RemovableDrive,
                });
            }
        }
    }
    drives
}

/// The last path component for display, or the whole path for a root.
pub fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// `path` without a Windows verbatim prefix (`\\?\C:\x` -> `C:\x`), so a canonical path
/// compares with a listed one.
pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Whether two paths name the same folder, ignoring a verbatim prefix, a trailing separator
/// and, on Windows, ASCII case.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| {
        plain_path(path)
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_owned()
    };
    let (a, b) = (text(a), text(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// Whether two folders are the same or one is inside the other, compared as
/// [`same_folder`] does.
pub fn folders_overlap(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| {
        let text = plain_path(path)
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_owned();
        if cfg!(windows) {
            text.to_ascii_lowercase()
        } else {
            text
        }
    };
    let (a, b) = (text(a), text(b));
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short.as_str()).is_some_and(|rest| {
        rest.is_empty() || rest.starts_with('/') || (cfg!(windows) && rest.starts_with('\\'))
    })
}

fn visible_subfolders(directory: &Path) -> io::Result<impl Iterator<Item = io::Result<PathBuf>>> {
    Ok(fs::read_dir(directory)?.filter_map(|entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name.starts_with('$') || name == "System Volume Information" {
            return None;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && !is_hidden(&entry) => Some(Ok(entry.path())),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        }
    }))
}

/// Checks for a tree expander without collecting or sorting the entire listing.
pub fn has_subfolders(directory: &Path) -> io::Result<bool> {
    Ok(visible_subfolders(directory)?.next().transpose()?.is_some())
}

/// Lists every non-hidden subfolder of `directory`; only the file system bounds the count
/// (FR-11). Symbolic links are not followed, so a listed folder is always a real directory
/// at that path.
pub fn list_subfolders(directory: &Path) -> io::Result<FolderListing> {
    let mut folders = visible_subfolders(directory)?.collect::<io::Result<Vec<_>>>()?;
    folders.sort_by_cached_key(|path| {
        let name = display_name(path);
        (name.to_lowercase(), name)
    });
    Ok(FolderListing { folders })
}

#[cfg(windows)]
fn is_hidden(entry: &fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    entry
        .metadata()
        .is_ok_and(|metadata| metadata.file_attributes() & HIDDEN_OR_SYSTEM != 0)
}

#[cfg(not(windows))]
fn is_hidden(_: &fs::DirEntry) -> bool {
    false
}

/// Entries read to find a folder's first photo; a larger folder answers from these.
pub const MAX_EXTENSION_ENTRIES: usize = 20_000;

/// The extension, with its dot and letter case, of the photo whose name sorts first among
/// the folder's supported photos (ARW, JPEG, HEIF). Other files, such as `.turbocull.db` and
/// sidecars, never count. `None` for an unreadable folder or one without photos.
pub fn first_photo_extension(folder: &Path) -> Option<String> {
    root_photos(folder).first_extension
}

/// What a bounded look at a folder's root files found.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RootPhotos {
    /// See [`first_photo_extension`].
    pub first_extension: Option<String>,
    /// A RAW is in the root, or the folder could not be fully looked at (unreadable or more
    /// than [`MAX_EXTENSION_ENTRIES`] entries). False only for a folder seen completely
    /// with no RAW, such as a folder of only JPEG and HEIF files.
    pub may_hold_raw: bool,
}

/// One bounded pass over the folder's root entries.
pub fn root_photos(folder: &Path) -> RootPhotos {
    let Ok(entries) = fs::read_dir(folder) else {
        return RootPhotos {
            first_extension: None,
            may_hold_raw: true,
        };
    };
    let mut found = RootPhotos::default();
    let mut first: Option<String> = None;
    let mut seen = 0;
    for entry in entries {
        seen += 1;
        if seen > MAX_EXTENSION_ENTRIES {
            found.may_hold_raw = true;
            break;
        }
        let Ok(entry) = entry else {
            found.may_hold_raw = true;
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((format, length)) = turbocull_core::discovery::PhotoFormat::of(&name) else {
            continue;
        };
        found.may_hold_raw |= !format.is_rendered();
        let folded = name.to_lowercase();
        if first.as_ref().is_none_or(|current| folded < *current) {
            first = Some(folded);
            found.first_extension = Some(name[name.len() - length..].to_owned());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn subfolders_are_sorted_hidden_and_files_skipped_and_errors_kept() {
        let root = std::env::temp_dir().join(format!(
            "turbocull-locations-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for name in ["beta", "Alpha", "alpha2", ".hidden", "$Recycle"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("photo.ARW"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("beta"), root.join("link")).unwrap();
        let listing = list_subfolders(&root).unwrap();
        let names: Vec<String> = listing
            .folders
            .iter()
            .map(|path| display_name(path))
            .collect();
        assert_eq!(names, ["Alpha", "alpha2", "beta"]);
        assert!(has_subfolders(&root).unwrap());
        let leaf = root.join("beta");
        assert!(!has_subfolders(&leaf).unwrap());
        fs::write(leaf.join("photo.ARW"), b"x").unwrap();
        fs::create_dir(leaf.join(".hidden")).unwrap();
        assert!(!has_subfolders(&leaf).unwrap());
        assert!(has_subfolders(&root.join("missing")).is_err());
        assert!(list_subfolders(&root.join("missing")).is_err());
        assert!(list_subfolders(&root.join("photo.ARW")).is_err());
        let roots = browser_roots();
        assert!(!roots.drives.is_empty());
        assert!(
            roots
                .libraries
                .iter()
                .chain(&roots.drives)
                .all(|location| location.path.is_absolute())
        );
        // `same_folder` compares text, not aliases such as a temp path containing a short name.
        let base = root.canonicalize().unwrap();
        let canonical = root.join("beta").canonicalize().unwrap();
        assert!(same_folder(&canonical, &base.join("beta")));
        assert!(!same_folder(&canonical, &base.join("Alpha")));
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn same_folder_ignores_windows_verbatim_prefix() {
        assert!(same_folder(
            Path::new(r"\\?\C:\temp\beta"),
            Path::new(r"C:\temp\beta"),
        ));
    }

    #[test]
    fn folders_overlap_when_equal_or_nested_only() {
        let root = std::env::temp_dir().join("turbocull-overlap");
        let out = root.join("out");
        assert!(folders_overlap(&out, &out));
        assert!(folders_overlap(&out, &out.join("2026")));
        assert!(folders_overlap(&out.join("2026").join("a"), &out));
        assert!(!folders_overlap(&out, &root.join("out2")));
        assert!(!folders_overlap(&out.join("a"), &out.join("b")));
        let trailing = PathBuf::from(format!("{}{}", out.display(), std::path::MAIN_SEPARATOR));
        assert!(folders_overlap(&trailing, &out));
        if cfg!(windows) {
            assert!(folders_overlap(
                &PathBuf::from(r"C:\Photos\OUT"),
                &PathBuf::from(r"\\?\c:\photos\out\day")
            ));
        }
    }

    #[test]
    fn every_subfolder_is_listed_beyond_the_old_2000_cap() {
        let root = std::env::temp_dir().join(format!(
            "turbocull-many-folders-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for index in 0..2_001 {
            fs::create_dir_all(root.join(format!("{index:04}"))).unwrap();
        }
        assert_eq!(list_subfolders(&root).unwrap().folders.len(), 2_001);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn first_photo_extension_keeps_case_and_ignores_the_database_and_sidecars() {
        let root = std::env::temp_dir().join(format!(
            "turbocull-extension-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("a-folder.jpg")).unwrap();
        for name in [".turbocull.db", "a.xmp", "A.txt", "b.ARW.xmp"] {
            fs::write(root.join(name), b"x").unwrap();
        }
        assert_eq!(first_photo_extension(&root), None);
        fs::write(root.join("c.JPG"), b"x").unwrap();
        fs::write(root.join("D.arw"), b"x").unwrap();
        assert_eq!(first_photo_extension(&root).as_deref(), Some(".JPG"));
        fs::write(root.join("B.ARW"), b"x").unwrap();
        assert_eq!(first_photo_extension(&root).as_deref(), Some(".ARW"));
        assert_eq!(first_photo_extension(&root.join("missing")), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn root_photos_say_whether_a_raw_may_be_present() {
        let root = std::env::temp_dir().join(format!(
            "turbocull-root-photos-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("sub.ARW")).unwrap();
        for name in ["b.JPG", "c.HIF", "a.ARW.xmp"] {
            fs::write(root.join(name), b"x").unwrap();
        }
        assert_eq!(
            root_photos(&root),
            RootPhotos {
                first_extension: Some(".JPG".into()),
                may_hold_raw: false
            }
        );
        fs::write(root.join("d.arw"), b"x").unwrap();
        assert!(root_photos(&root).may_hold_raw);
        assert!(root_photos(&root.join("missing")).may_hold_raw);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn xdg_user_dirs_resolve_home_relative_and_skip_disabled_entries() {
        let home = Path::new("/home/someone");
        let text = "# c\nXDG_PICTURES_DIR=\"$HOME/Photos\"\nXDG_MUSIC_DIR=\"$HOME/\"\nXDG_VIDEOS_DIR=\"/data/videos\"\n";
        assert_eq!(
            xdg_user_dir(text, "XDG_PICTURES_DIR", home),
            Some(home.join("Photos"))
        );
        assert_eq!(xdg_user_dir(text, "XDG_MUSIC_DIR", home), None);
        assert_eq!(
            xdg_user_dir(text, "XDG_VIDEOS_DIR", home),
            Some(PathBuf::from("/data/videos"))
        );
        assert_eq!(xdg_user_dir(text, "XDG_DESKTOP_DIR", home), None);
    }
}
