//! Linux and other systems with X11 or Wayland.

mod wayland;
mod x11;

use std::sync::Arc;

use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

use super::Surface;

pub(super) fn open(window: &Arc<Window>) -> Result<Box<dyn Surface>, String> {
    let handle = window.window_handle().map_err(|error| error.to_string())?;
    match handle.as_raw() {
        RawWindowHandle::Xlib(handle) => {
            let id = u32::try_from(handle.window).map_err(|_| "the window has a wrong number")?;
            Ok(Box::new(x11::Connected::new(id)?))
        }
        RawWindowHandle::Xcb(handle) => Ok(Box::new(x11::Connected::new(handle.window.get())?)),
        _ => Ok(Box::new(wayland::Buffer::new(window)?)),
    }
}
