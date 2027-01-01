//! A window on an X server without a screen, for tests.

use std::{ffi::OsStr, process::Command};

use bareapk_desk::Desk;
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass},
    rust_connection::RustConnection,
};

pub struct Xvfb {
    _desk: Box<dyn Desk>,
    name: String,
    pub connection: RustConnection,
    pub screen: usize,
    pub window: u32,
}

impl Xvfb {
    /// None on a computer without the server. The test says so.
    pub fn open((width, height): (u16, u16)) -> Option<Self> {
        // The first desk is a server without a window manager. Its name goes to programs, and a test takes it from there.
        let desk = match bareapk_desk::desks().swap_remove(0) {
            Ok(desk) => desk,
            Err(error) => {
                eprintln!("skipped: {error}");
                return None;
            }
        };
        let mut command = Command::new("program");
        desk.aim(&mut command);
        let name = command.get_envs().find(|(name, _)| *name == "DISPLAY").and_then(|(_, value)| value);
        let name = name.and_then(OsStr::to_str).expect("the server has a name").to_owned();
        let (connection, screen) = x11rb::connect(Some(&name)).unwrap();
        let (window, root) = (connection.generate_id().unwrap(), connection.setup().roots[screen].root);
        let (look, class) = (CreateWindowAux::new(), WindowClass::INPUT_OUTPUT);
        let made = connection.create_window(0, window, root, 0, 0, width, height, 0, class, 0, &look);
        made.unwrap().check().unwrap();
        connection.map_window(window).unwrap().check().unwrap();
        Some(Self { _desk: desk, name, connection, screen, window })
    }

    /// Another program on the same server.
    pub fn connect(&self) -> RustConnection {
        x11rb::connect(Some(&self.name)).unwrap().0
    }
}
