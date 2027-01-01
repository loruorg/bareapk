//! What a program asks an X11 window manager for, and what it hears from it.

use std::thread;

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask,
    InputFocus, StackMode,
};
use x11rb::rust_connection::RustConnection;

/// The user has asked for it in another program. Managers refuse the wish of a program itself when the user works elsewhere.
const FROM_THE_USER: u32 = 2;

pub fn text(error: impl std::fmt::Display) -> String {
    format!("the X server does not answer as expected: {error}")
}

/// The number of the window. None on Wayland.
pub fn id(window: &Window) -> Option<u32> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

fn atom(connection: &RustConnection, name: &str) -> Result<u32, String> {
    Ok(connection.intern_atom(false, name.as_bytes()).map_err(text)?.reply().map_err(text)?.atom)
}

/// Whether a list of atoms has this one.
fn has(connection: &RustConnection, window: u32, list: u32, atom: u32) -> Result<bool, String> {
    let list = connection.get_property(false, window, list, AtomEnum::ATOM, 0, 4096).map_err(text)?;
    Ok(list.reply().map_err(text)?.value32().is_some_and(|mut atoms| atoms.any(|a| a == atom)))
}

/// Restores the window and brings it to the front.
pub fn raise(window: u32) -> Result<(), String> {
    let (connection, _) = x11rb::connect(None).map_err(text)?;
    let root = connection.get_geometry(window).map_err(text)?.reply().map_err(text)?.root;
    let active = atom(&connection, "_NET_ACTIVE_WINDOW")?;
    if has(&connection, root, atom(&connection, "_NET_SUPPORTED")?, active)? {
        let data = [FROM_THE_USER, x11rb::CURRENT_TIME, 0, 0, 0];
        let event = ClientMessageEvent::new(32, window, active, data);
        let to_manager = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        connection.send_event(false, root, to_manager, event).map_err(text)?;
    } else {
        // Nobody manages the windows, so each program does it.
        connection.map_window(window).map_err(text)?;
        let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        connection.configure_window(window, &above).map_err(text)?;
        connection.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME).map_err(text)?;
    }
    // The answer comes after the server has seen everything before it.
    connection.get_input_focus().map_err(text)?.reply().map_err(text)?;
    Ok(())
}

/// Tells each time when the window is minimized or restored, until it is gone.
pub fn watch(window: u32, tell: impl Fn(bool) + Send + 'static) -> Result<(), String> {
    let (connection, _) = x11rb::connect(None).map_err(text)?;
    let state = atom(&connection, "_NET_WM_STATE")?;
    let hidden = atom(&connection, "_NET_WM_STATE_HIDDEN")?;
    // Each connection has a mask of its own, so winit still gets what it wants.
    let mask =
        ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY);
    connection.change_window_attributes(window, &mask).map_err(text)?.check().map_err(text)?;
    let listen = move || {
        let mut was_hidden = false;
        // A server that is gone also ends the window.
        while let Ok(event) = connection.wait_for_event() {
            match event {
                Event::PropertyNotify(event) if event.atom == state => {
                    let Ok(is_hidden) = has(&connection, window, state, hidden) else { break };
                    if std::mem::replace(&mut was_hidden, is_hidden) != is_hidden {
                        tell(is_hidden);
                    }
                }
                Event::DestroyNotify(event) if event.window == window => break,
                _ => {}
            }
        }
    };
    thread::Builder::new().name("window state".into()).spawn(listen).map(drop).map_err(|e| e.to_string())
}
