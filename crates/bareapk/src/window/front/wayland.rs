//! Shows a Wayland compositor that the user wants this window: another window has given its activation token for it.

use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::GlobalListContents,
    protocol::wl_registry::{self, WlRegistry},
};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use winit::window::Window;

use super::super::wayland::{link, text};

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

/// Asks for the focus with a token. This runs on the thread of the window.
pub fn raise(window: &Window, token: String) -> Result<(), String> {
    let link = link::<Deaf>(window)?;
    let activation: XdgActivationV1 = link.globals.bind(&link.queue.handle(), 1..=1, ()).map_err(text)?;
    activation.activate(token, &link.surface);
    activation.destroy();
    link.connection.flush().map_err(text)
}
