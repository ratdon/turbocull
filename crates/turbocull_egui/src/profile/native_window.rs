//! Windows window and swapchain for the pinned-viewer profiling probe.

use std::num::NonZeroIsize;
use std::ptr;

use eframe::wgpu;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CW_USEDEFAULT, CreateWindowExW, DestroyWindow, DispatchMessageW,
    GetClientRect, IsIconic, IsWindow, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
    TranslateMessage, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

pub(super) fn counter() -> i64 {
    let mut value = 0;
    // SAFETY: value points to a writable performance counter.
    assert_ne!(unsafe { QueryPerformanceCounter(&mut value) }, 0);
    value
}

pub(super) fn counter_frequency() -> i64 {
    let mut value = 0;
    // SAFETY: value points to a writable performance counter frequency.
    assert_ne!(unsafe { QueryPerformanceFrequency(&mut value) }, 0);
    assert!(value > 0);
    value
}

struct Window(HWND);

impl Window {
    fn new(size: [u32; 2]) -> Self {
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let extended = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: size[0] as i32,
            bottom: size[1] as i32,
        };
        // SAFETY: rect is writable and the window uses the same styles without a menu.
        assert_ne!(
            unsafe { AdjustWindowRectEx(&mut rect, style, 0, extended) },
            0
        );
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let title: Vec<u16> = "TurboCull pinned profile\0".encode_utf16().collect();
        // SAFETY: the predefined STATIC class and title are terminated UTF-16 strings.
        let hwnd = unsafe {
            CreateWindowExW(
                extended,
                class.as_ptr(),
                title.as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rect.right - rect.left,
                rect.bottom - rect.top,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(
            !hwnd.is_null(),
            "create profiling window failed: {}",
            std::io::Error::last_os_error()
        );
        let window = Self(hwnd);
        window.pump(size);
        window
    }

    fn pump(&self, size: [u32; 2]) {
        // SAFETY: messages are dispatched on the thread that owns the window.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, self.0, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            assert_ne!(IsWindow(self.0), 0, "profiling window closed");
            assert_ne!(IsWindowVisible(self.0), 0, "profiling window hidden");
            assert_eq!(IsIconic(self.0), 0, "profiling window minimized");
            let mut rect: RECT = std::mem::zeroed();
            assert_ne!(
                GetClientRect(self.0, &mut rect),
                0,
                "get client size failed"
            );
            assert_eq!(
                [rect.right - rect.left, rect.bottom - rect.top],
                size.map(|side| side as i32),
                "profiling window client size changed"
            );
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: this window is owned by the current thread; it may already be closed.
        unsafe {
            if IsWindow(self.0) != 0 && DestroyWindow(self.0) == 0 {
                eprintln!(
                    "destroy profiling window failed: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}

pub(super) struct NativeSurface {
    surface: wgpu::Surface<'static>,
    window: Window,
    size: [u32; 2],
}

impl NativeSurface {
    pub fn new(instance: &wgpu::Instance, size: [u32; 2]) -> Self {
        let window = Window::new(size);
        let hwnd = NonZeroIsize::new(window.0 as isize).expect("non-null window");
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Windows(
                wgpu::rwh::WindowsDisplayHandle::new(),
            )),
            raw_window_handle: wgpu::rwh::RawWindowHandle::Win32(
                wgpu::rwh::Win32WindowHandle::new(hwnd),
            ),
        };
        // SAFETY: window remains alive until after surface is dropped, on this thread.
        let surface = unsafe { instance.create_surface_unsafe(target) }
            .expect("create native profiling surface");
        Self {
            surface,
            window,
            size,
        }
    }

    pub fn acquire(&self) -> wgpu::SurfaceTexture {
        self.window.pump(self.size);
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            result => panic!("native profiling surface unavailable: {result:?}"),
        }
    }

    pub fn surface(&self) -> &wgpu::Surface<'_> {
        &self.surface
    }
}
