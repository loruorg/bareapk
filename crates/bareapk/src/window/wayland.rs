//! The connection of the window with its Wayland compositor, for parts of the program that speak with it beside winit.

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy,
    backend::{Backend, ObjectId},
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_surface::WlSurface},
};
use winit::{
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

/// What one part needs. Its events come into a queue of its own, when the thread of the window reads all of them.
pub struct Link<T> {
    pub connection: Connection,
    pub globals: GlobalList,
    pub queue: EventQueue<T>,
    /// The surface of the window. It must not be used after the window is gone.
    pub surface: WlSurface,
}

pub fn text(error: impl std::fmt::Display) -> String {
    format!("the Wayland compositor does not answer as expected: {error}")
}

/// Opens the link. Whoever takes it keeps the window for as long.
pub fn link<T>(window: &Window) -> Result<Link<T>, String>
where
    T: Dispatch<WlRegistry, GlobalListContents> + 'static,
{
    let display = window.display_handle().map_err(text)?;
    let handle = window.window_handle().map_err(text)?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return Err("the window belongs to no known display server".into());
    };
    // SAFETY: the display lives as long as the window, which the caller keeps.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init(&connection).map_err(text)?;
    // SAFETY: the pointer is a surface of this display and lives as long as the window.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) };
    let surface = WlSurface::from_id(&connection, id.map_err(text)?).map_err(text)?;
    Ok(Link { connection, globals, queue, surface })
}
