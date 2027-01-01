//! Eyes and hands for the windows of other programs: looks at what the screen shows, and uses the pointer and the keyboard as a
//! person does. Only tests use it.

#[cfg(target_os = "linux")]
mod film;
mod pace;
mod picture;
pub use pace::{Count, Pace, count, pace, rank};
pub use picture::Picture;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod server;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

use std::any::Any;
use std::process::Command;
use std::time::{Duration, Instant};

/// Far more than a window needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(30);

/// Points of a picture that a [`Shot`] keeps: columns and rows.
pub const GRID: (u32, u32) = (112, 90);

/// A picture of a film. Only one that differs from the picture before it is there.
#[derive(Clone, Debug)]
pub struct Shot {
    /// When the screen showed it, on the clock of [`now`].
    pub at: Duration,
    /// Pictures with the same number look the same.
    pub sum: u64,
    /// How light some points are, row after row.
    pub grid: Vec<u8>,
}

impl Shot {
    /// From rows of pixels with four bytes, whatever the order of their colors is.
    pub(crate) fn new(at: Duration, bytes: &[u8], (width, height, stride): (u32, u32, u32)) -> Self {
        let (columns, rows) = GRID;
        let row = |y: u32| &bytes[(y * stride) as usize..][..width as usize * 4];
        let mut sum = 0xcbf2_9ce4_8422_2325u64;
        for y in 0..height {
            for word in row(y).as_chunks::<8>().0 {
                sum = (sum ^ u64::from_le_bytes(*word)).wrapping_mul(0x0100_0000_01b3).rotate_left(23);
            }
        }
        let middle = |i: u32, of: u32, all: u32| (2 * i + 1) * all / (2 * of);
        let light = |(x, y): (u32, u32)| {
            let pixel = &row(middle(y, rows, height))[middle(x, columns, width) as usize * 4..][..3];
            (pixel.iter().map(|c| u32::from(*c)).sum::<u32>() / 3) as u8
        };
        let grid = (0..rows).flat_map(|y| (0..columns).map(move |x| (x, y))).map(light).collect();
        Self { at, sum, grid }
    }

    /// How light a place is, each side of the picture from 0 to 1.
    pub fn light(&self, x: f32, y: f32) -> u8 {
        let (columns, rows) = GRID;
        let at = |v: f32, count: u32| ((v * count as f32) as u32).min(count - 1);
        self.grid.get((at(y, rows) * columns + at(x, columns)) as usize).copied().unwrap_or(0)
    }
}

/// The clock of the system that only goes forward. Programs, compositors and films use the same one.
#[cfg(target_os = "linux")]
pub fn now() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is a valid place for the answer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// The clock of the system that only goes forward. Programs, compositors and films use the same one.
#[cfg(target_os = "macos")]
pub use macos::now;
#[cfg(windows)]
pub use windows::now;

/// A screen that nobody sees, to measure how smooth a window is.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    /// Refreshes in a second.
    pub rate: u32,
    /// Programs open their windows with X11, which the compositor of Wayland understands too.
    pub x11: bool,
    /// The graphics card puts the windows together, and programs can show its pictures.
    pub card: bool,
    /// The monitor of this computer shows it. Nobody else may use it then.
    pub monitor: bool,
}

/// Opens such a screen. The error says what is missing for it.
#[cfg(target_os = "linux")]
pub fn open_screen(screen: Screen) -> Opened {
    wayland::Compositor::open(screen)
}

/// An X server alone: the one with this name, or a new one without a screen.
#[cfg(target_os = "linux")]
pub fn open_server(display: Option<&str>) -> Opened {
    match display {
        Some(display) => x11::Server::at(display).map(|server| Box::new(server) as Box<dyn Desk>),
        None => x11::Server::start(None),
    }
}

/// A place where programs open their windows.
pub trait Desk {
    fn name(&self) -> &'static str;

    /// Lets a program that starts later open its window here.
    fn aim(&self, command: &mut Command);

    /// The window with a title, when it is on the screen.
    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>>;

    /// Lets windows of others open and close over everything until the answer is dropped. None where nobody has written that.
    fn crowd(&self) -> Option<Box<dyn Any>> {
        None
    }

    /// Gives the screen another scale: pixels for each logical one. False where nobody has written that.
    fn set_scale(&self, scale: u32) -> bool {
        let _ = scale;
        false
    }

    /// What the window with the focus gives to another one that may come to the front. Only Wayland has it, and None is also the
    /// answer of a compositor that lets nobody get one here.
    fn activation_token(&self) -> Option<String> {
        None
    }

    /// Refreshes of the screen in a second. None where nobody has written that.
    fn rate(&self) -> Option<u32> {
        None
    }

    /// All that the screen shows.
    fn screen(&self) -> Option<Picture>;

    /// How far each channel of a color on the screen can be from the one that a program has drawn.
    fn tolerance(&self) -> u8;
}

/// How a window went out of sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Away {
    Minimized,
    /// Another window covers it and has the keys.
    Covered,
    OtherWorkspace,
}

/// The window of another program. All places and sizes are pixels of its inside, without the frame.
pub trait Window {
    fn size(&self) -> Option<(u32, u32)>;

    fn picture(&self) -> Option<Picture>;

    fn click(&self, x: i32, y: i32);

    /// When the last click went out, on the clock of [`now`]. None where nobody has written that.
    fn clicked(&self) -> Option<Duration> {
        None
    }

    /// Films the place of the window from now on. The function gives the pictures since its last call. None where nobody has
    /// written that.
    fn film(&self) -> Option<Box<dyn FnMut() -> Vec<Shot>>> {
        None
    }

    /// Types small letters.
    fn type_letters(&self, letters: &str);

    fn press_escape(&self);

    fn resize(&self, width: u32, height: u32);

    /// Puts the window out of sight in the way that this desk has.
    fn put_away(&self) -> Away;

    /// Shows a window again that was put away. False where nobody has written that.
    fn bring_back(&self) -> bool {
        false
    }

    /// Takes the window to a second screen with so many refreshes in a second. A film has to start again there. False where
    /// nobody has written that.
    fn to_second_screen(&self, rate: u32) -> bool {
        let _ = rate;
        false
    }

    /// Whether it lies above all others and gets the keys.
    fn is_in_front(&self) -> bool;

    /// Does what the button in the title bar does.
    fn close(&self);
}

type Opened = Result<Box<dyn Desk>, String>;

/// All desks of this computer, or the reasons why one of them cannot be used. On Linux each one has a server of its own that
/// nobody sees. The other systems have the desktop of the user, so only a machine for tests gives it away.
pub fn desks() -> Vec<Opened> {
    open()
}

#[cfg(target_os = "linux")]
fn open() -> Vec<Opened> {
    vec![x11::Server::start(None), x11::Server::start(Some("openbox")), wayland::Compositor::start()]
}

#[cfg(windows)]
fn open() -> Vec<Opened> {
    vec![for_tests().and_then(|()| windows::Desktop::open())]
}

#[cfg(target_os = "macos")]
fn open() -> Vec<Opened> {
    vec![for_tests().and_then(|()| macos::Desktop::open())]
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn open() -> Vec<Opened> {
    vec![Err("nobody has written hands for this system".to_owned())]
}

/// Services that run tests set `CI`.
#[cfg(any(windows, target_os = "macos"))]
fn for_tests() -> Result<(), String> {
    let is_for_tests = std::env::var_os("CI").is_some_and(|value| !value.is_empty());
    is_for_tests
        .then_some(())
        .ok_or_else(|| "it would open windows on the desktop of the user. With CI=true it does".to_owned())
}

/// Tries until the answer is there.
pub fn wait_for<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> Result<T, String> {
    let end = Instant::now() + PATIENCE;
    loop {
        if let Some(answer) = attempt() {
            return Ok(answer);
        }
        if Instant::now() > end {
            return Err(format!("waited in vain for {what}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
