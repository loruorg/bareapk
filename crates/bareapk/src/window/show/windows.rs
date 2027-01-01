//! Windows: rows of the picture go to the window through GDI, and the desktop puts it on the screen.

use std::sync::Arc;

use bareapk_control::FrameView;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, DIB_RGB_COLORS, FillRect, GetDC, GetStockObject,
        HDC, ReleaseDC, SetDIBitsToDevice,
    },
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

use super::{
    super::view::Place,
    Surface,
    strips::{Paint, Strips},
};

pub(super) struct Device {
    window: isize,
    strips: Strips,
}

/// The right to draw into a window.
struct Context(HWND, HDC);

impl Context {
    fn new(window: HWND) -> Result<Self, String> {
        // SAFETY: a handle of a window that is gone gives a null value.
        let context = unsafe { GetDC(window) };
        if context.is_null() { Err("the window is gone".into()) } else { Ok(Self(window, context)) }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context came from `GetDC` for this window.
        unsafe { ReleaseDC(self.0, self.1) };
    }
}

impl Paint for Context {
    const AT_ONCE: bool = true;

    fn copy(&mut self, at: (u32, u32), (width, rows): (u32, u32), pixels: &[u32]) -> Result<(), String> {
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // A negative height puts the first row at the top.
            biHeight: -(rows as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let (x, y) = (at.0 as i32, at.1 as i32);
        debug_assert_eq!(pixels.len(), width as usize * rows as usize);
        // SAFETY: there are `rows` rows of `width` pixels, as the header says.
        let copied = unsafe {
            let bits = pixels.as_ptr().cast();
            SetDIBitsToDevice(self.1, x, y, width, rows, 0, 0, 0, rows, bits, &info, DIB_RGB_COLORS)
        };
        if copied == 0 { Err("Windows does not take the picture".into()) } else { Ok(()) }
    }

    fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
        let (left, top) = (at.0 as i32, at.1 as i32);
        let area = RECT { left, top, right: left + size.0 as i32, bottom: top + size.1 as i32 };
        // SAFETY: the context is valid, and the brush belongs to the system.
        unsafe { FillRect(self.1, &area, GetStockObject(BLACK_BRUSH)) };
        Ok(())
    }
}

impl Device {
    pub fn new(window: &Arc<Window>) -> Result<Self, String> {
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err("the window is not one of Windows".into());
        };
        Ok(Self { window: handle.hwnd.get(), strips: Strips::new() })
    }
}

impl Surface for Device {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        let mut context = Context::new(self.window as HWND)?;
        self.strips.show(frame, place, window, &mut context).map(|_| ())
    }

    fn rest(&mut self) {
        self.strips.rest();
    }
}
