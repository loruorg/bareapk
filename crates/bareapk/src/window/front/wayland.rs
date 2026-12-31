//! Shows a Wayland compositor that the user wants this window: another window has given its activation token for it.

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_registry::{self, WlRegistry},
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use winit::{
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

/// The compositor says nothing about an activation. The focus of the window is the answer.
struct Deaf;

impl Dispatch<WlRegistry, GlobalListContents> for Deaf {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Deaf: ignore XdgActivationV1);

fn text(error: impl std::fmt::Display) -> String {
    format!("the Wayland compositor does not answer as expected: {error}")
}

/// Asks for the focus with a token. This runs on the thread of the window.
pub fn raise(window: &Window, token: String) -> Result<(), String> {
    let display = window.display_handle().map_err(text)?;
    let handle = window.window_handle().map_err(text)?;
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return Err("the window belongs to no known display server".into());
    };
    // SAFETY: the display lives as long as the window, which the caller keeps during the call.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<Deaf>(&connection).map_err(text)?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ()).map_err(text)?;
    // SAFETY: the pointer is a surface of this display and lives as long as the window.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) };
    let surface = WlSurface::from_id(&connection, id.map_err(text)?).map_err(text)?;
    activation.activate(token, &surface);
    activation.destroy();
    connection.flush().map_err(text)
}
