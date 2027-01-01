//! An X server without a screen, alone or with a window manager.

mod film;

use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, ImageFormat, InputFocus, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, MapState, Window as Id, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::server::{Running, start};
use crate::{Away, Desk, Picture, Shot, Window, now, wait_for};
use film::{Film, Refreshes};

const ESCAPE: u32 = 0xff1b;
/// The state of a minimized window.
const ICONIC: u32 = 3;

pub struct Server {
    x: RustConnection,
    root: Id,
    display: String,
    /// The window manager and its name.
    manager: Option<(&'static str, Running)>,
    clicked: Cell<Option<Duration>>,
    /// None for a server that was there before.
    _process: Option<Running>,
}

/// Opens and closes windows on a thread of its own.
struct Crowd {
    ends: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Crowd {
    /// How many of them are open at a time.
    const SIZE: usize = 3;

    fn new(display: &str) -> Option<Self> {
        let (x, screen) = x11rb::connect(Some(display)).ok()?;
        let (root, screen) = (x.setup().roots[screen].root, x.setup().roots[screen].clone());
        let ends = Arc::new(AtomicBool::new(false));
        let over = Arc::clone(&ends);
        let work = move || {
            let size = (screen.width_in_pixels, screen.height_in_pixels);
            // No window manager moves these.
            let look = CreateWindowAux::new().override_redirect(1);
            let mut open = VecDeque::new();
            while !over.load(Ordering::Relaxed) {
                let Ok(id) = x.generate_id() else { return };
                let class = WindowClass::INPUT_OUTPUT;
                let _ = x.create_window(0, id, root, 0, 0, size.0, size.1, 0, class, 0, &look);
                let _ = x.map_window(id);
                open.push_back(id);
                if open.len() > Self::SIZE
                    && let Some(old) = open.pop_front()
                {
                    let _ = x.destroy_window(old);
                }
                // The server has done all of it before the next round.
                let _ = x.get_input_focus().map(|answer| answer.reply());
                std::thread::sleep(Duration::from_micros(300));
            }
            // The windows go with the connection.
        };
        Some(Self { ends, thread: std::thread::Builder::new().spawn(work).ok() })
    }
}

impl Drop for Crowd {
    fn drop(&mut self) {
        self.ends.store(true, Ordering::Relaxed);
        // A thread that has failed has no windows either.
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

struct Shown<'a> {
    server: &'a Server,
    id: Id,
}

impl Server {
    pub fn start(manager: Option<&'static str>) -> Result<Box<dyn Desk>, String> {
        let mut command = Command::new("Xvfb");
        command.args(["-displayfd", "1", "-screen", "0", "1280x1024x24", "-nolisten", "tcp", "-noreset"]);
        let mut process = start(command.stdout(Stdio::piped()))?;
        let mut number = String::new();
        if let Some(output) = process.0.stdout.take() {
            BufReader::new(output).read_line(&mut number).map_err(|e| format!("Xvfb: {e}"))?;
        }
        let mut out = Self::at(&format!(":{}", number.trim()))?;
        out._process = Some(process);
        let root = out.root;
        if let Some(name) = manager {
            let mut command = Command::new(name);
            out.aim(&mut command);
            out.manager = Some((name, start(command.stdout(Stdio::null()))?));
            let check = out.atom("_NET_SUPPORTING_WM_CHECK").ok_or("Xvfb: no answer")?;
            wait_for(name, || out.number(root, check, AtomEnum::WINDOW))?;
        }
        Ok(Box::new(out))
    }

    /// A server that runs already, by its name.
    pub fn at(display: &str) -> Result<Self, String> {
        let (x, screen) = x11rb::connect(Some(display)).map_err(|e| format!("X server {display}: {e}"))?;
        let root = x.setup().roots[screen].root;
        let display = display.to_owned();
        Ok(Self { x, root, display, manager: None, clicked: Cell::new(None), _process: None })
    }

    fn atom(&self, name: &str) -> Option<u32> {
        Some(self.x.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
    }

    /// The first number of a property.
    fn number(&self, window: Id, name: u32, kind: AtomEnum) -> Option<u32> {
        self.x.get_property(false, window, name, kind, 0, 1).ok()?.reply().ok()?.value32()?.next()
    }

    /// The windows directly in another one, the highest last.
    fn children(&self, window: Id) -> Vec<Id> {
        let tree = self.x.query_tree(window).ok().and_then(|tree| tree.reply().ok());
        tree.map(|tree| tree.children).unwrap_or_default()
    }

    /// A visible window with a title. A manager puts windows into frames.
    fn find(&self, among: &[Id], title: &str) -> Option<Id> {
        among.iter().find_map(|id| {
            let look = self.x.get_window_attributes(*id).ok()?.reply().ok()?;
            let name = self.x.get_property(false, *id, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 256);
            let is_wanted = name.ok()?.reply().ok()?.value == title.as_bytes();
            let is_visible = look.map_state == MapState::VIEWABLE;
            (is_wanted && is_visible).then_some(*id).or_else(|| self.find(&self.children(*id), title))
        })
    }

    /// Asks the window manager for something.
    fn ask(&self, window: Id, name: &str, first: u32) {
        let Some(name) = self.atom(name) else { return };
        let event = ClientMessageEvent::new(32, window, name, [first, 0, 0, 0, 0]);
        let to_manager = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.x.send_event(false, self.root, to_manager, event);
        let _ = self.x.flush();
    }

    /// Opens a window over all others.
    fn cover(&self) -> Option<()> {
        let id = self.x.generate_id().ok()?;
        let size = self.x.get_geometry(self.root).ok()?.reply().ok()?;
        let (class, look) = (WindowClass::INPUT_OUTPUT, CreateWindowAux::new());
        let _ = self.x.create_window(0, id, self.root, 0, 0, size.width, size.height, 0, class, 0, &look);
        let _ = self.x.map_window(id);
        // It can only get the focus when it is there.
        wait_for("a window over all others", || {
            let look = self.x.get_window_attributes(id).ok()?.reply().ok()?;
            (look.map_state == MapState::VIEWABLE).then_some(())
        })
        .ok()?;
        self.x.set_input_focus(InputFocus::PARENT, id, x11rb::CURRENT_TIME).ok()?;
        self.x.flush().ok()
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
        self.manager.as_ref().map_or("X11", |(name, _)| name)
    }

    fn aim(&self, command: &mut Command) {
        command.env("DISPLAY", &self.display).env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
    }

    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>> {
        let id = self.find(&self.children(self.root), title)?;
        Some(Box::new(Shown { server: self, id }))
    }

    fn crowd(&self) -> Option<Box<dyn Any>> {
        Some(Box::new(Crowd::new(&self.display)?))
    }

    fn rate(&self) -> Option<u32> {
        const COUNT: usize = 20;
        let mut refreshes = Refreshes::new(&self.display, self.root).ok()?;
        let (first, number) = refreshes.next().ok()?;
        let (last, end) = (0..COUNT).map_while(|_| refreshes.next().ok()).last()?;
        Some(((end - number) as f64 / last.saturating_sub(first).as_secs_f64()).round() as u32)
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
        self.server.clicked.set(Some(now()));
        self.server.input(BUTTON_PRESS_EVENT, 1, (0, 0));
        self.server.input(BUTTON_RELEASE_EVENT, 1, (0, 0));
    }

    fn clicked(&self) -> Option<Duration> {
        self.server.clicked.get()
    }

    fn film(&self) -> Option<Box<dyn FnMut() -> Vec<Shot>>> {
        let film = Film::start(&self.server.display, self.id).ok()?;
        Some(Box::new(move || film.take()))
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

    fn put_away(&self) -> Away {
        if self.server.manager.is_some() {
            self.server.ask(self.id, "WM_CHANGE_STATE", ICONIC);
            return Away::Minimized;
        }
        // A failure shows itself, because the window stays in front.
        let _ = self.server.cover();
        Away::Covered
    }

    fn is_in_front(&self) -> bool {
        let Server { x, root, .. } = self.server;
        if self.server.manager.is_some() {
            let active = self.server.atom("_NET_ACTIVE_WINDOW");
            return active.and_then(|a| self.server.number(*root, a, AtomEnum::WINDOW)) == Some(self.id);
        }
        let focus = x.get_input_focus().ok().and_then(|f| f.reply().ok());
        focus.is_some_and(|f| f.focus == self.id) && self.server.children(*root).last() == Some(&self.id)
    }

    fn close(&self) {
        let x = &self.server.x;
        let atoms = (self.server.atom("WM_PROTOCOLS"), self.server.atom("WM_DELETE_WINDOW"));
        let (Some(protocols), Some(delete)) = atoms else { return };
        let event = ClientMessageEvent::new(32, self.id, protocols, [delete, 0, 0, 0, 0]);
        let _ = x.send_event(false, self.id, EventMask::NO_EVENT, event);
        let _ = x.flush();
    }
}
