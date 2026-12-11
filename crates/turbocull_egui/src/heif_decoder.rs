//! Optional run-time HEIF/HEIC/HIF decoder (design 5.7). The LGPL libheif shared library is
//! loaded with `libloading` the first time a HEIF photo needs pixels; nothing is linked. Every
//! declaration below is written from the public libheif C API documentation. A missing
//! library or symbol means "decoder not available": HEIF photos stay listed and rateable.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;

use libloading::Library;
use turbocull_core::filesystem::{FileRef, FileSystemProvider, ProviderError};
use turbocull_core::jobs::CancellationToken;
use turbocull_core::preview::{
    DecodeLimits, DecodedPixels, EmbeddedPreview, PixelColour, PreviewError, read_source_heif,
};

/// Full path of the library to load instead of the default search (development and tests),
/// for example vcpkg's `installed\x64-windows\bin\heif.dll`.
pub const LIBRARY_ENV: &str = "TURBOCULL_LIBHEIF";
const MAX_ICC_BYTES: usize = 1024 * 1024;

#[cfg(windows)]
const NAMES: &[&str] = &["heif.dll", "libheif.dll"];
#[cfg(target_os = "macos")]
const NAMES: &[&str] = &["libheif.1.dylib", "libheif.dylib"];
#[cfg(all(unix, not(target_os = "macos")))]
const NAMES: &[&str] = &["libheif.so.1", "libheif.so"];

// C ABI values from the libheif documentation: heif_colorspace_RGB, heif_chroma_interleaved_RGB,
// heif_channel_interleaved, and the colour-profile four-character codes.
const COLORSPACE_RGB: c_int = 1;
const CHROMA_INTERLEAVED_RGB: c_int = 10;
const CHANNEL_INTERLEAVED: c_int = 10;
const PROFILE_NCLX: u32 = u32::from_be_bytes(*b"nclx");
const PROFILE_RICC: u32 = u32::from_be_bytes(*b"rICC");
const PROFILE_PROF: u32 = u32::from_be_bytes(*b"prof");

#[repr(C)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

/// The leading version-1 fields of `heif_color_profile_nclx`; libheif allocates the struct.
#[repr(C)]
struct Nclx {
    _version: u8,
    primaries: c_int,
    transfer: c_int,
}

enum Context {}
enum Handle {}
enum Image {}

type GetVersion = unsafe extern "C" fn() -> *const c_char;
type Init = unsafe extern "C" fn(*mut c_void) -> HeifError;
type ContextAlloc = unsafe extern "C" fn() -> *mut Context;
type ContextFree = unsafe extern "C" fn(*mut Context);
type ReadFromMemory =
    unsafe extern "C" fn(*mut Context, *const c_void, usize, *const c_void) -> HeifError;
type PrimaryHandle = unsafe extern "C" fn(*mut Context, *mut *mut Handle) -> HeifError;
type HandleRelease = unsafe extern "C" fn(*const Handle);
type HandleSize = unsafe extern "C" fn(*const Handle) -> c_int;
type ProfileType = unsafe extern "C" fn(*const Handle) -> c_int;
type RawProfileSize = unsafe extern "C" fn(*const Handle) -> usize;
type RawProfile = unsafe extern "C" fn(*const Handle, *mut c_void) -> HeifError;
type HandleNclx = unsafe extern "C" fn(*const Handle, *mut *mut Nclx) -> HeifError;
type ImageNclx = unsafe extern "C" fn(*const Image, *mut *mut Nclx) -> HeifError;
type NclxFree = unsafe extern "C" fn(*mut Nclx);
type DecodeImage =
    unsafe extern "C" fn(*const Handle, *mut *mut Image, c_int, c_int, *const c_void) -> HeifError;
type ImageSize = unsafe extern "C" fn(*const Image, c_int) -> c_int;
type PlaneReadonly = unsafe extern "C" fn(*const Image, c_int, *mut c_int) -> *const u8;
type ImageRelease = unsafe extern "C" fn(*const Image);

/// The loaded library and the functions TurboCull uses. The library stays loaded for the
/// life of the process, so the function pointers stay valid.
pub struct Libheif {
    _library: Library,
    get_version: GetVersion,
    context_alloc: ContextAlloc,
    context_free: ContextFree,
    read_from_memory: ReadFromMemory,
    primary_handle: PrimaryHandle,
    handle_release: HandleRelease,
    handle_width: HandleSize,
    handle_height: HandleSize,
    profile_type: ProfileType,
    raw_profile_size: RawProfileSize,
    raw_profile: RawProfile,
    handle_nclx: HandleNclx,
    image_nclx: ImageNclx,
    nclx_free: NclxFree,
    decode_image: DecodeImage,
    image_width: ImageSize,
    image_height: ImageSize,
    plane_readonly: PlaneReadonly,
    image_release: ImageRelease,
}

/// Runs the closure when dropped, so every libheif object is released on every path.
struct Release<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Release<F> {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// Where the library is looked for: the override, or the executable's folder (the package
/// ships the DLLs there) and then the system search path.
pub fn candidates() -> Vec<PathBuf> {
    if let Some(path) = std::env::var_os(LIBRARY_ENV) {
        return vec![PathBuf::from(path)];
    }
    let folder = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from));
    let mut paths: Vec<PathBuf> = folder
        .iter()
        .flat_map(|folder| NAMES.iter().map(|name| folder.join(name)))
        .collect();
    paths.extend(NAMES.iter().map(PathBuf::from));
    paths
}

/// The process-wide decoder, loaded once on first use.
pub fn libheif() -> Result<&'static Libheif, PreviewError> {
    static LOADED: OnceLock<Result<Libheif, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| Libheif::load(&candidates()))
        .as_ref()
        .map_err(|_| PreviewError::DecoderUnavailable)
}

/// Reads and decodes a HEIF photo's primary image within `limits` into an [`EmbeddedPreview`]
/// that carries upright pixels. Without the library the file is not read.
pub fn load_preview(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    mut limits: DecodeLimits,
    cancellation: &CancellationToken,
    prefetch_bytes: Option<u64>,
) -> Result<EmbeddedPreview, PreviewError> {
    let decoder = libheif()?;
    if let Some(budget) = prefetch_bytes {
        limits.heif_bytes = limits.heif_bytes.min(budget);
    }
    let bytes = read_source_heif(provider, file, limits, cancellation)?;
    if let Some(budget) = prefetch_bytes {
        // Account for the file and two RGB buffers, not opaque codec scratch.
        let pixel_budget = budget.saturating_sub(bytes.len() as u64) / 6;
        limits.heif_pixels = limits.heif_pixels.min(pixel_budget);
    }
    let pixels = decoder.decode(&bytes, limits.heif_pixels, &|| cancellation.is_cancelled())?;
    drop(bytes);
    check_cancelled(&|| cancellation.is_cancelled())?;
    Ok(EmbeddedPreview {
        jpeg: Vec::new(),
        width: u16::try_from(pixels.width).map_err(|_| PreviewError::TooLarge)?,
        height: u16::try_from(pixels.height).map_err(|_| PreviewError::TooLarge)?,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: false,
        skipped: None,
        medium: None,
        largest: None,
        pixels: Some(pixels),
    })
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), PreviewError> {
    if cancelled() {
        return Err(PreviewError::Provider(ProviderError::Cancelled));
    }
    Ok(())
}

/// The colour of an nclx box (ITU-T H.273 code points). HLG (18) and PQ (16) are HDR; SDR
/// transfers with BT.709, Display P3 or BT.2020 primaries are converted; the rest is refused.
pub fn nclx_colour(primaries: c_int, transfer: c_int) -> PixelColour {
    match transfer {
        16 | 18 => return PixelColour::HdrUnmapped,
        1 | 2 | 6 | 13 | 14 | 15 => {}
        _ => return PixelColour::Unsupported,
    }
    match (primaries, transfer) {
        (2, 2) => PixelColour::AssumedSrgb,
        (1 | 2, _) => PixelColour::Srgb,
        (12, _) => PixelColour::DisplayP3,
        (9, _) => PixelColour::Bt2020,
        _ => PixelColour::Unsupported,
    }
}

fn bounded(width: c_int, height: c_int, max_pixels: u64) -> Result<(usize, usize), PreviewError> {
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(PreviewError::Undecodable("invalid image size".into()));
    };
    if width == 0 || height == 0 {
        return Err(PreviewError::Undecodable("invalid image size".into()));
    }
    if u64::from(width) * u64::from(height) > max_pixels
        || width > u32::from(u16::MAX)
        || height > u32::from(u16::MAX)
    {
        return Err(PreviewError::TooLarge);
    }
    Ok((width as usize, height as usize))
}

impl Libheif {
    /// Loads the first candidate that has every needed function.
    pub fn load(paths: &[PathBuf]) -> Result<Self, String> {
        let mut reasons = Vec::new();
        for path in paths {
            match Self::load_one(path) {
                Ok(loaded) => return Ok(loaded),
                Err(reason) => reasons.push(format!("{}: {reason}", path.display())),
            }
        }
        Err(reasons.join("; "))
    }

    fn load_one(path: &PathBuf) -> Result<Self, String> {
        // SAFETY: loading runs the library's initialisers. Only libheif names or the
        // user's explicit override are loaded.
        let library = unsafe { open(path) }.map_err(|error| error.to_string())?;
        macro_rules! symbol {
            ($name:literal) => {
                // SAFETY: the type is the documented C signature of this function.
                *unsafe { library.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|error| format!("{}: {error}", $name))?
            };
        }
        let init: Option<Init> = unsafe { library.get::<Init>(b"heif_init\0") }
            .ok()
            .map(|symbol| *symbol);
        let loaded = Self {
            get_version: symbol!("heif_get_version"),
            context_alloc: symbol!("heif_context_alloc"),
            context_free: symbol!("heif_context_free"),
            read_from_memory: symbol!("heif_context_read_from_memory_without_copy"),
            primary_handle: symbol!("heif_context_get_primary_image_handle"),
            handle_release: symbol!("heif_image_handle_release"),
            handle_width: symbol!("heif_image_handle_get_width"),
            handle_height: symbol!("heif_image_handle_get_height"),
            profile_type: symbol!("heif_image_handle_get_color_profile_type"),
            raw_profile_size: symbol!("heif_image_handle_get_raw_color_profile_size"),
            raw_profile: symbol!("heif_image_handle_get_raw_color_profile"),
            handle_nclx: symbol!("heif_image_handle_get_nclx_color_profile"),
            image_nclx: symbol!("heif_image_get_nclx_color_profile"),
            nclx_free: symbol!("heif_nclx_color_profile_free"),
            decode_image: symbol!("heif_decode_image"),
            image_width: symbol!("heif_image_get_width"),
            image_height: symbol!("heif_image_get_height"),
            plane_readonly: symbol!("heif_image_get_plane_readonly"),
            image_release: symbol!("heif_image_release"),
            _library: library,
        };
        if let Some(init) = init {
            // SAFETY: a null parameter block is the documented default; heif_init is reference
            // counted and stays initialised for the life of the process.
            let error = unsafe { init(ptr::null_mut()) };
            if error.code != 0 {
                return Err(format!("heif_init failed ({})", message(&error)));
            }
        }
        Ok(loaded)
    }

    /// The library's version string, for example "1.23.5".
    pub fn version(&self) -> String {
        // SAFETY: heif_get_version returns a static, NUL-terminated string.
        let version = unsafe { (self.get_version)() };
        if version.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(version) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, error: HeifError) -> Result<(), PreviewError> {
        if error.code == 0 {
            Ok(())
        } else {
            Err(PreviewError::Undecodable(message(&error)))
        }
    }

    /// Decodes the primary image of a HEIF file held in memory, refusing an image larger than
    /// `max_pixels` before the decoder allocates its pixels. The decode then waits for the
    /// process's decode gate (design PRV-124). Cancellation skips stages that have not
    /// started; libheif's synchronous calls cannot be interrupted.
    pub fn decode(
        &self,
        bytes: &[u8],
        max_pixels: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<DecodedPixels, PreviewError> {
        check_cancelled(cancelled)?;
        // Keep the reservation until the native image, handle and context are released.
        let _admission;
        // SAFETY: every pointer comes from libheif and is released by a guard below; `bytes`
        // outlives the context that reads it without a copy.
        unsafe {
            let context = (self.context_alloc)();
            if context.is_null() {
                return Err(PreviewError::Undecodable("no decoder context".into()));
            }
            let _context = Release(Some(|| (self.context_free)(context)));
            self.check((self.read_from_memory)(
                context,
                bytes.as_ptr().cast(),
                bytes.len(),
                ptr::null(),
            ))?;
            let mut handle = ptr::null_mut();
            self.check((self.primary_handle)(context, &mut handle))?;
            if handle.is_null() {
                return Err(PreviewError::Undecodable("no primary image".into()));
            }
            let _handle = Release(Some(|| (self.handle_release)(handle)));
            let (width, height) = bounded(
                (self.handle_width)(handle),
                (self.handle_height)(handle),
                max_pixels,
            )?;
            // Foreground estimate: the file, RGB plane and its copy. It excludes native scratch.
            let needed = (width as u64 * height as u64)
                .saturating_mul(6)
                .saturating_add(bytes.len() as u64);
            _admission = crate::decode_memory::admit(needed, cancelled)
                .ok_or(PreviewError::Provider(ProviderError::Cancelled))?;
            let declared = self.handle_colour(handle)?;
            check_cancelled(cancelled)?;
            let mut image = ptr::null_mut();
            self.check((self.decode_image)(
                handle,
                &mut image,
                COLORSPACE_RGB,
                CHROMA_INTERLEAVED_RGB,
                ptr::null(),
            ))?;
            if image.is_null() {
                return Err(PreviewError::Undecodable("no decoded image".into()));
            }
            let _image = Release(Some(|| (self.image_release)(image)));
            check_cancelled(cancelled)?;
            let (width, height) = bounded(
                (self.image_width)(image, CHANNEL_INTERLEAVED),
                (self.image_height)(image, CHANNEL_INTERLEAVED),
                max_pixels,
            )?;
            let mut stride: c_int = 0;
            let plane = (self.plane_readonly)(image, CHANNEL_INTERLEAVED, &mut stride);
            let row = width * 3;
            let stride = usize::try_from(stride).unwrap_or(0);
            if plane.is_null() || stride < row {
                return Err(PreviewError::Undecodable("no RGB plane".into()));
            }
            let mut rgb = Vec::new();
            rgb.try_reserve_exact(row * height)
                .map_err(|_| PreviewError::TooLarge)?;
            for y in 0..height {
                rgb.extend_from_slice(std::slice::from_raw_parts(plane.add(y * stride), row));
            }
            let colour = match declared {
                Some(colour) => colour,
                // The colour may be signalled only in the coded stream; libheif reports it
                // on the decoded image.
                None => self
                    .nclx(|out| (self.image_nclx)(image, out))
                    .unwrap_or(PixelColour::AssumedSrgb),
            };
            Ok(DecodedPixels {
                rgb,
                width: width as u32,
                height: height as u32,
                colour,
            })
        }
    }

    /// The colour box of the image item: an ICC profile, an nclx box, or `None`.
    unsafe fn handle_colour(
        &self,
        handle: *mut Handle,
    ) -> Result<Option<PixelColour>, PreviewError> {
        unsafe {
            let kind = (self.profile_type)(handle) as u32;
            if kind == PROFILE_RICC || kind == PROFILE_PROF {
                let size = (self.raw_profile_size)(handle);
                if size == 0 || size > MAX_ICC_BYTES {
                    return Err(PreviewError::InvalidProfile);
                }
                let mut icc = vec![0_u8; size];
                self.check((self.raw_profile)(handle, icc.as_mut_ptr().cast()))?;
                return Ok(Some(PixelColour::Icc(icc)));
            }
            if kind == PROFILE_NCLX {
                return Ok(self.nclx(|out| (self.handle_nclx)(handle, out)));
            }
            Ok(None)
        }
    }

    unsafe fn nclx(&self, get: impl FnOnce(*mut *mut Nclx) -> HeifError) -> Option<PixelColour> {
        let mut profile = ptr::null_mut();
        let error = get(&mut profile);
        if error.code != 0 || profile.is_null() {
            return None;
        }
        // SAFETY: libheif allocated at least the version-1 fields read here.
        let colour = unsafe {
            let nclx = &*profile;
            let colour = nclx_colour(nclx.primaries, nclx.transfer);
            (self.nclx_free)(profile);
            colour
        };
        Some(colour)
    }
}

fn message(error: &HeifError) -> String {
    if error.message.is_null() {
        return format!("libheif error {}.{}", error.code, error.subcode);
    }
    // SAFETY: libheif error messages are NUL-terminated strings that live at least as long
    // as the call that returned them.
    unsafe { CStr::from_ptr(error.message) }
        .to_string_lossy()
        .into_owned()
}

/// Opens a library. On Windows a full path also finds the libraries beside it (libde265).
unsafe fn open(path: &PathBuf) -> Result<Library, libloading::Error> {
    #[cfg(windows)]
    if path.is_absolute() {
        return unsafe {
            libloading::os::windows::Library::load_with_flags(
                path,
                libloading::os::windows::LOAD_WITH_ALTERED_SEARCH_PATH,
            )
        }
        .map(Library::from);
    }
    unsafe { Library::new(path) }
}

#[cfg(test)]
mod tests;
