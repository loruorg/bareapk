//! Eyes and hands for the windows of other programs: looks at what the screen shows, and uses the pointer and the keyboard as a
//! person does. Only tests use it.

mod picture;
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

    /// Types small letters.
    fn type_letters(&self, letters: &str);

    fn press_escape(&self);

    fn resize(&self, width: u32, height: u32);

    /// Puts the window out of sight in the way that this desk has.
    fn put_away(&self) -> Away;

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
