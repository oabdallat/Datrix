//! What iced does not do for us: window icons and monitor checks on Windows, and the mouse position between messages.

use iced::Point;
use std::sync::atomic::{AtomicBool, Ordering};

/// winit gives the window only a small icon (title bar). The taskbar and Alt-Tab ask for the big one,
/// find none and show Windows' generic app icon, so hand them the exe's embedded icon (build.rs, id 1).
/// The taskbar reads the icon once when its button appears and ignores WM_SETICON afterwards; setting
/// the (unchanged) title makes it redraw the button.
pub(crate) fn set_big_icon(_w: &dyn iced::window::Window) {
    #[cfg(windows)]
    {
        use iced::window::raw_window_handle::RawWindowHandle;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn LoadImageW(inst: isize, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> isize;
            fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
            fn GetWindowTextW(hwnd: isize, buf: *mut u16, len: i32) -> i32;
            fn SetWindowTextW(hwnd: isize, text: *const u16) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> isize;
        }
        const IMAGE_ICON: u32 = 1;
        const LR_DEFAULTSIZE: u32 = 0x40;
        const WM_SETICON: u32 = 0x80;
        const ICON_BIG: usize = 1;
        let Ok(h) = _w.window_handle() else { return };
        let RawWindowHandle::Win32(h) = h.as_raw() else { return };
        // SAFETY: plain Win32 calls on our own window; resource id 1 is passed as MAKEINTRESOURCE(1).
        unsafe {
            let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), std::ptr::without_provenance(1), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE);
            if icon != 0 {
                let hwnd = h.hwnd.get();
                SendMessageW(hwnd, WM_SETICON, ICON_BIG, icon);
                let mut title = [0u16; 512];
                if GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) > 0 {
                    SetWindowTextW(hwnd, title.as_ptr());
                }
            }
        }
    }
}

/// Is any part of the window on a monitor? (A saved position can point at one that was unplugged.)
pub(crate) fn on_screen(_w: &dyn iced::window::Window) -> bool {
    #[cfg(windows)]
    {
        use iced::window::raw_window_handle::RawWindowHandle;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        }
        const MONITOR_DEFAULTTONULL: u32 = 0;
        if let Ok(h) = _w.window_handle()
            && let RawWindowHandle::Win32(h) = h.as_raw()
        {
            // SAFETY: a read-only query on our own window.
            return unsafe { MonitorFromWindow(h.hwnd.get(), MONITOR_DEFAULTTONULL) } != 0;
        }
    }
    // ponytail: other platforms trust the saved spot; their window managers mostly pull windows on-screen.
    true
}

/// A drag (splitter, sidebar edge, column, sidebar row) is in progress and needs every mouse move.
pub(crate) static DRAGGING: AtomicBool = AtomicBool::new(false);

static CURSOR_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn set_dragging(on: bool) {
    DRAGGING.store(on, Ordering::Relaxed);
}

pub(crate) fn store_cursor(p: Point) {
    CURSOR_BITS.store(((p.x.to_bits() as u64) << 32) | p.y.to_bits() as u64, Ordering::Relaxed);
}

/// The last position the mouse was seen at, even though idle moves send no message.
pub(crate) fn cursor_now() -> Point {
    let b = CURSOR_BITS.load(Ordering::Relaxed);
    Point::new(f32::from_bits((b >> 32) as u32), f32::from_bits(b as u32))
}
