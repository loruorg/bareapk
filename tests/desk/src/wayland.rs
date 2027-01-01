//! A Wayland compositor without a screen. A window fills all of its output, as it does with a manager that tiles.

use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::KeymapFormat;
use wayland_client::protocol::wl_pointer::ButtonState;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use crate::film::Film;
use crate::server::{Running, start};
use crate::{Away, Desk, Picture, Screen, Shot, Window, now, wait_for};

/// The screen for tests that only look at a window.
const USUAL: Screen = Screen { width: 800, height: 900, rate: 60, x11: false, card: false, monitor: false };
const SOCKET: &str = "wayland-1";
const ORDERS: &str = "orders.sock";

/// The compositor puts the files of the included names in.
const KEYBOARD: &str = r#"xkb_keymap {
    xkb_keycodes { include "evdev+aliases(qwerty)" };
    xkb_types { include "complete" };
    xkb_compat { include "complete" };
    xkb_symbols { include "pc+us+inet(evdev)" };
};
"#;
/// Numbers of the kernel for keys and buttons.
const ESCAPE: u32 = 1;
const LEFT: u32 = 0x110;
const ROWS: [(u32, &str); 3] = [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];

pub struct Compositor {
    connection: Connection,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    begin: Instant,
    clicked: Cell<Option<Duration>>,
    /// The compositor counts in logical pixels, and this module in those of the screen.
    scale: Cell<u32>,
    /// Refreshes in a second of the screen with the window, and how many screens are before it.
    rate: Cell<u32>,
    screen: Cell<usize>,
    /// The name of the X server for programs, if they get one.
    display: Option<String>,
    _process: Running,
    folder: TempDir,
}

struct Shown<'a> {
    compositor: &'a Compositor,
    id: u64,
}

/// Listens to nothing that the compositor says.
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
delegate_noop!(Deaf: ignore WlSeat);
delegate_noop!(Deaf: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(Deaf: ignore ZwlrVirtualPointerV1);
delegate_noop!(Deaf: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(Deaf: ignore ZwpVirtualKeyboardV1);

impl Compositor {
    pub fn start() -> Result<Box<dyn Desk>, String> {
        Self::open(USUAL)
    }

    pub fn open(screen: Screen) -> Result<Box<dyn Desk>, String> {
        let failed = |error: &dyn std::fmt::Display| format!("sway: {error}");
        let folder = tempfile::tempdir().map_err(|e| failed(&e))?;
        let settings = folder.path().join("settings");
        let Screen { width, height, rate, x11, card, monitor } = screen;
        let text = format!(
            "default_border none\ndefault_floating_border none\nfocus_on_window_activation focus\n\
             xwayland {}\noutput * mode --custom {width}x{height}@{rate}Hz\n",
            if x11 { "force" } else { "disable" }
        );
        fs::write(&settings, text).map_err(|e| failed(&e))?;

        let mut command = tool("sway", &folder);
        command.env_remove("WAYLAND_DISPLAY").arg("--unsupported-gpu").arg("--config").arg(settings);
        command.envs([
            ("WLR_BACKENDS", if monitor { "drm" } else { "headless" }),
            ("WLR_RENDERER", if card { "gles2" } else { "pixman" }),
            ("WLR_LIBINPUT_NO_DEVICES", "1"),
        ]);
        let mut process = start(&mut command)?;
        let stream = wait_for("the socket of sway", || match process.0.try_wait() {
            Ok(None) => UnixStream::connect(folder.path().join(SOCKET)).ok().map(Ok),
            Ok(Some(code)) => Some(Err(format!("sway has ended, {code}"))),
            Err(error) => Some(Err(failed(&error))),
        })??;

        let connection = Connection::from_socket(stream).map_err(|e| failed(&e))?;
        let (globals, queue) = registry_queue_init::<Deaf>(&connection).map_err(|e| failed(&e))?;
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|e| failed(&e))?;
        let pointers: ZwlrVirtualPointerManagerV1 =
            globals.bind(&handle, 1..=1, ()).map_err(|e| failed(&e))?;
        let keyboards: ZwpVirtualKeyboardManagerV1 =
            globals.bind(&handle, 1..=1, ()).map_err(|e| failed(&e))?;
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let mut keys = tempfile::tempfile().map_err(|e| failed(&e))?;
        // It has to end with a zero.
        keys.write_all(KEYBOARD.as_bytes()).and_then(|()| keys.write_all(&[0])).map_err(|e| failed(&e))?;
        keyboard.keymap(KeymapFormat::XkbV1.into(), keys.as_fd(), KEYBOARD.len() as u32 + 1);
        connection.roundtrip().map_err(|e| failed(&e))?;
        let (begin, scale, display) = (Instant::now(), Cell::new(1), None);
        let (clicked, rate, screen) = (Cell::new(None), Cell::new(rate), Cell::new(0));
        let mut own = Self {
            connection,
            pointer,
            keyboard,
            begin,
            clicked,
            scale,
            rate,
            screen,
            display,
            _process: process,
            folder,
        };
        if x11 {
            own.display = Some(own.told("DISPLAY")?);
        }
        Ok(Box::new(own))
    }

    /// A variable that the compositor gives to the programs that it starts.
    fn told(&self, name: &str) -> Result<String, String> {
        let file = self.folder.path().join(name);
        self.order(&format!("exec printenv {name} > {}", file.display()));
        let read = || fs::read_to_string(&file).ok().filter(|text| text.ends_with('\n'));
        wait_for(name, read).map(|text| text.trim().to_owned())
    }

    /// Milliseconds of a clock that only moves on.
    fn time(&self) -> u32 {
        self.begin.elapsed().as_millis() as u32
    }

    /// Waits until the compositor has seen all input. One that is gone shows itself in the next picture.
    fn settle(&self) {
        let _ = self.connection.roundtrip();
    }

    fn press(&self, key: u32) {
        for state in [1, 0] {
            self.keyboard.key(self.time(), key, state);
        }
        self.settle();
    }

    fn order(&self, order: &str) {
        let _ = tool("swaymsg", &self.folder).arg("--quiet").arg("--").arg(order).status();
    }

    fn ask(&self, question: &str) -> Option<Value> {
        let answer = tool("swaymsg", &self.folder).args(["--raw", "--type", question]).output().ok()?;
        serde_json::from_slice(&answer.stdout).ok()
    }

    /// Outputs and windows.
    fn tree(&self) -> Option<Value> {
        self.ask("get_tree")
    }
}

/// The folder has all sockets of the compositor.
fn aim(command: &mut Command, folder: &TempDir) {
    command.env_remove("DISPLAY").env_remove("WAYLAND_SOCKET").env("WAYLAND_DISPLAY", SOCKET);
    command.env("XDG_RUNTIME_DIR", folder.path()).env("SWAYSOCK", folder.path().join(ORDERS));
}

fn tool(name: &str, folder: &TempDir) -> Command {
    let mut command = Command::new(name);
    aim(&mut command, folder);
    command
}

/// The first part of a tree that is wanted.
fn find<'a>(part: &'a Value, is_wanted: &impl Fn(&Value) -> bool) -> Option<&'a Value> {
    if is_wanted(part) {
        return Some(part);
    }
    let children = ["nodes", "floating_nodes"].into_iter().filter_map(|kind| part[kind].as_array());
    children.flatten().find_map(|child| find(child, is_wanted))
}

/// Left, top, width and height.
fn sides(rectangle: &Value) -> Option<[u32; 4]> {
    let side = |name: &str| rectangle[name].as_u64().and_then(|value| u32::try_from(value).ok());
    Some([side("x")?, side("y")?, side("width")?, side("height")?])
}

impl Desk for Compositor {
    fn name(&self) -> &'static str {
        if self.display.is_some() { "Xwayland" } else { "Wayland" }
    }

    fn aim(&self, command: &mut Command) {
        aim(command, &self.folder);
        if let Some(display) = &self.display {
            command.env_remove("WAYLAND_DISPLAY").env("DISPLAY", display);
        }
    }

    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>> {
        let tree = self.tree()?;
        let window = find(&tree, &|part: &Value| {
            part["pid"].is_u64() && part["name"] == title && part["visible"] == true
        })?;
        Some(Box::new(Shown { compositor: self, id: window["id"].as_u64()? }))
    }

    fn set_scale(&self, scale: u32) -> bool {
        self.order(&format!("output * scale {scale}"));
        self.scale.set(scale);
        true
    }

    /// The compositor gives one to each program that it starts, as if the window with the focus had started it.
    fn activation_token(&self) -> Option<String> {
        let version = self.ask("get_version")?;
        // Before, a window only gets a mark for such a token.
        if (version["major"].as_u64()?, version["minor"].as_u64()?) < (1, 10) {
            return None;
        }
        // Each start has one of its own.
        let _ = fs::remove_file(self.folder.path().join("XDG_ACTIVATION_TOKEN"));
        self.told("XDG_ACTIVATION_TOKEN").ok()
    }

    fn rate(&self) -> Option<u32> {
        Some(self.rate.get())
    }

    fn screen(&self) -> Option<Picture> {
        let answer = tool("grim", &self.folder).args(["-t", "ppm", "-"]).output().ok()?;
        Picture::from_ppm(&answer.stdout)
    }

    fn tolerance(&self) -> u8 {
        0
    }
}

impl Shown<'_> {
    /// Where the inside of the window is on the screen, and the size of the screen.
    fn place(&self) -> Option<([u32; 4], [u32; 4])> {
        let tree = self.compositor.tree()?;
        let window = find(&tree, &|part: &Value| part["id"] == self.id)?;
        let ([left, top, ..], [x, y, width, height]) =
            (sides(&window["rect"])?, sides(&window["window_rect"])?);
        let pixels = |sides: [u32; 4]| sides.map(|side| side * self.compositor.scale.get());
        Some((pixels([left + x, top + y, width, height]), pixels(sides(&tree["rect"])?)))
    }
}

impl Window for Shown<'_> {
    fn size(&self) -> Option<(u32, u32)> {
        let ([_, _, width, height], _) = self.place()?;
        Some((width, height))
    }

    fn picture(&self) -> Option<Picture> {
        let ([x, y, width, height], _) = self.place()?;
        Some(self.compositor.screen()?.part((x, y), (width, height)))
    }

    fn click(&self, x: i32, y: i32) {
        let Some(([left, top, ..], [_, _, width, height])) = self.place() else { return };
        let pointer = &self.compositor.pointer;
        let at = (left.saturating_add_signed(x), top.saturating_add_signed(y));
        pointer.motion_absolute(self.compositor.time(), at.0, at.1, width, height);
        pointer.frame();
        self.compositor.settle();
        self.compositor.clicked.set(Some(now()));
        for state in [ButtonState::Pressed, ButtonState::Released] {
            pointer.button(self.compositor.time(), LEFT, state);
            pointer.frame();
        }
        self.compositor.settle();
    }

    fn clicked(&self) -> Option<Duration> {
        self.compositor.clicked.get()
    }

    /// The window is alone on the screen.
    fn film(&self) -> Option<Box<dyn FnMut() -> Vec<Shot>>> {
        let film =
            Film::start(&self.compositor.folder.path().join(SOCKET), self.compositor.screen.get()).ok()?;
        Some(Box::new(move || film.take()))
    }

    fn type_letters(&self, letters: &str) {
        for letter in letters.chars() {
            let key = ROWS.iter().find_map(|(first, row)| Some(first + row.find(letter)? as u32));
            key.into_iter().for_each(|key| self.compositor.press(key));
        }
    }

    fn press_escape(&self) {
        self.compositor.press(ESCAPE);
    }

    fn resize(&self, width: u32, height: u32) {
        self.compositor.order(&format!("output * mode --custom {width}x{height}"));
    }

    fn put_away(&self) -> Away {
        self.compositor.order("workspace other");
        Away::OtherWorkspace
    }

    fn bring_back(&self) -> bool {
        self.compositor.order(&format!("[con_id={}] focus", self.id));
        true
    }

    fn to_second_screen(&self, rate: u32) -> bool {
        let Some((_, [_, _, width, height])) = self.place() else { return false };
        // Sway names its outputs without a monitor in this way.
        let name = "HEADLESS-2";
        self.compositor.order("create_output");
        self.compositor.order(&format!("output {name} mode --custom {width}x{height}@{rate}Hz"));
        self.compositor.order(&format!("[con_id={}] move container to output {name}", self.id));
        self.compositor.order(&format!("focus output {name}"));
        self.compositor.rate.set(rate);
        self.compositor.screen.set(1);
        true
    }

    fn is_in_front(&self) -> bool {
        let tree = self.compositor.tree().unwrap_or_default();
        find(&tree, &|part: &Value| part["id"] == self.id).is_some_and(|window| window["focused"] == true)
    }

    fn close(&self) {
        self.compositor.order(&format!("[con_id={}] kill", self.id));
    }
}
