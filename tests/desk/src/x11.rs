//! An X server without a screen.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, EventMask, ImageFormat, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT, MapState, Window as Id,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::server::{Running, start};
use crate::{Desk, Picture, Window};

const ESCAPE: u32 = 0xff1b;

pub struct Server {
    x: RustConnection,
    root: Id,
    display: String,
    _process: Running,
}

struct Shown<'a> {
    server: &'a Server,
    id: Id,
}

impl Server {
    pub fn start() -> Result<Box<dyn Desk>, String> {
        let mut command = Command::new("Xvfb");
        command.args(["-displayfd", "1", "-screen", "0", "1280x1024x24", "-nolisten", "tcp", "-noreset"]);
        let mut process = start(command.stdout(Stdio::piped()))?;
        let mut number = String::new();
        if let Some(output) = process.0.stdout.take() {
            BufReader::new(output).read_line(&mut number).map_err(|e| format!("Xvfb: {e}"))?;
        }
        let display = format!(":{}", number.trim());
        let (x, screen) = x11rb::connect(Some(&display)).map_err(|e| format!("Xvfb: {e}"))?;
        let root = x.setup().roots[screen].root;
        Ok(Box::new(Self { x, root, display, _process: process }))
    }

    fn picture(&self, window: Id) -> Option<Picture> {
        let size = self.x.get_geometry(window).ok()?.reply().ok()?;
        let image = self.x.get_image(ImageFormat::Z_PIXMAP, window, 0, 0, size.width, size.height, !0);
        let image = image.ok()?.reply().ok()?;
        Picture::new((size.width.into(), size.height.into()), &image.data, |[b, g, r, _]| [*r, *g, *b])
    }

    fn input(&self, kind: u8, detail: u8, (x, y): (i16, i16)) {
        // A server that is gone shows itself in the next picture.
        let _ = self.x.xtest_fake_input(kind, detail, 0, self.root, x, y, 0);
        let _ = self.x.flush();
    }
}

impl Desk for Server {
    fn name(&self) -> &'static str {
        "X11"
    }

    fn aim(&self, command: &mut Command) {
        command.env("DISPLAY", &self.display).env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
    }

    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>> {
        let all = self.x.query_tree(self.root).ok()?.reply().ok()?.children;
        let id = all.into_iter().find(|id| {
            let look = self.x.get_window_attributes(*id).ok().and_then(|l| l.reply().ok());
            let name = self.x.get_property(false, *id, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 256);
            let name = name.ok().and_then(|n| n.reply().ok());
            look.is_some_and(|l| l.map_state == MapState::VIEWABLE)
                && name.is_some_and(|n| n.value == title.as_bytes())
        })?;
        Some(Box::new(Shown { server: self, id }))
    }

    fn screen(&self) -> Option<Picture> {
        self.picture(self.root)
    }

    fn tolerance(&self) -> u8 {
        0
    }
}

impl Shown<'_> {
    fn key(&self, symbol: u32) {
        let x = &self.server.x;
        // Without a window manager nobody gives the window the focus.
        let _ = x.set_input_focus(InputFocus::PARENT, self.id, x11rb::CURRENT_TIME);
        let (first, last) = (x.setup().min_keycode, x.setup().max_keycode);
        let map = x.get_keyboard_mapping(first, last - first + 1).ok().and_then(|m| m.reply().ok());
        let Some(map) = map else { return };
        let keys = map.keysyms.chunks(map.keysyms_per_keycode.max(1).into());
        let code = (first..=last).zip(keys).find(|(_, symbols)| symbols.first() == Some(&symbol));
        if let Some((code, _)) = code {
            self.server.input(KEY_PRESS_EVENT, code, (0, 0));
            self.server.input(KEY_RELEASE_EVENT, code, (0, 0));
        }
    }
}

impl Window for Shown<'_> {
    fn size(&self) -> Option<(u32, u32)> {
        let size = self.server.x.get_geometry(self.id).ok()?.reply().ok()?;
        Some((size.width.into(), size.height.into()))
    }

    fn picture(&self) -> Option<Picture> {
        self.server.picture(self.id)
    }

    fn click(&self, x: i32, y: i32) {
        let place = self.server.x.translate_coordinates(self.id, self.server.root, x as i16, y as i16);
        let Some(place) = place.ok().and_then(|p| p.reply().ok()) else { return };
        self.server.input(MOTION_NOTIFY_EVENT, 0, (place.dst_x, place.dst_y));
        self.server.input(BUTTON_PRESS_EVENT, 1, (0, 0));
        self.server.input(BUTTON_RELEASE_EVENT, 1, (0, 0));
    }

    fn type_letters(&self, letters: &str) {
        // The symbol of a letter has its number in ASCII.
        letters.bytes().for_each(|letter| self.key(letter.into()));
    }

    fn press_escape(&self) {
        self.key(ESCAPE);
    }

    fn resize(&self, width: u32, height: u32) {
        let size = ConfigureWindowAux::new().width(width).height(height);
        let _ = self.server.x.configure_window(self.id, &size);
        let _ = self.server.x.flush();
    }

    fn close(&self) {
        let x = &self.server.x;
        let atom = |name: &[u8]| Some(x.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let (Some(protocols), Some(delete)) = (atom(b"WM_PROTOCOLS"), atom(b"WM_DELETE_WINDOW")) else {
            return;
        };
        let event = ClientMessageEvent::new(32, self.id, protocols, [delete, 0, 0, 0, 0]);
        let _ = x.send_event(false, self.id, EventMask::NO_EVENT, event);
        let _ = x.flush();
    }
}
