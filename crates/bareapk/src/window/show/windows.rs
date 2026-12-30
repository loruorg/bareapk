//! Windows: rows of the picture go straight to the window through GDI, and the desktop puts it on the screen.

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
    pixels::{Fit, touched},
};

/// Pixels that are turned into the format of the host at a time.
const STRIP: usize = 64 << 10;

pub(super) struct Device {
    window: isize,
    fit: Fit,
    strip: Vec<u32>,
    /// Where the last picture is, and the size of the window then.
    last: Option<(Place, (u32, u32))>,
}

/// The right to draw into a window.
struct Paint(HWND, HDC);

impl Paint {
    fn new(window: HWND) -> Result<Self, String> {
        // SAFETY: a handle of a window that is gone gives a null value.
        let context = unsafe { GetDC(window) };
        if context.is_null() { Err("the window is gone".into()) } else { Ok(Self(window, context)) }
    }

    fn black(&self, left: u32, top: u32, right: u32, bottom: u32) {
        let area = RECT { left: left as i32, top: top as i32, right: right as i32, bottom: bottom as i32 };
        // SAFETY: the context is valid, and the brush belongs to the system.
        unsafe { FillRect(self.1, &area, GetStockObject(BLACK_BRUSH)) };
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        // SAFETY: the context came from `GetDC` for this window.
        unsafe { ReleaseDC(self.0, self.1) };
    }
}

impl Device {
    pub fn new(window: &Arc<Window>) -> Result<Self, String> {
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err("the window is not one of Windows".into());
        };
        Ok(Self { window: handle.hwnd.get(), fit: Fit::new((1, 1), (1, 1)), strip: Vec::new(), last: None })
    }
}

impl Surface for Device {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        let paint = Paint::new(self.window as HWND)?;
        let (from, to) = ((frame.width, frame.height), (place.width, place.height));
        let mut damage = frame.damage;
        if self.last.replace((place, window)) != Some((place, window)) || !self.fit.is_for(from, to) {
            self.fit = Fit::new(from, to);
            damage = FrameView::new(from.0, from.1, 0, &[]).damage;
            let (right, bottom) = (place.left + place.width, place.top + place.height);
            paint.black(0, 0, window.0, place.top);
            paint.black(0, bottom, window.0, window.1);
            paint.black(0, place.top, place.left, bottom);
            paint.black(right, place.top, window.0, bottom);
        }
        let part = touched(damage, from, place);
        if part.is_empty() {
            return Ok(());
        }
        let width = (part.right - part.left) as usize;
        let rows = (STRIP / width).max(1);
        self.strip.resize(width * rows, 0);
        let mut top = part.top;
        while top < part.bottom {
            let count = rows.min((part.bottom - top) as usize);
            for (n, row) in self.strip.chunks_exact_mut(width).take(count).enumerate() {
                self.fit.row(frame, top as u32 + n as u32, part.left as u32..part.right as u32, row);
            }
            let header = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // A negative height puts the first row at the top.
                biHeight: -(count as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            };
            let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            let (x, y) = (place.left as i32 + part.left, place.top as i32 + top);
            // SAFETY: the strip has `count` rows of `width` pixels, as the header says.
            let copied = unsafe {
                let bits = self.strip.as_ptr().cast();
                let (width, count) = (width as u32, count as u32);
                SetDIBitsToDevice(paint.1, x, y, width, count, 0, 0, 0, count, bits, &info, DIB_RGB_COLORS)
            };
            if copied == 0 {
                self.last = None;
                return Err("Windows does not take the picture".into());
            }
            top += count as i32;
        }
        Ok(())
    }
}
