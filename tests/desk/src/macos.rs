//! The desktop of macOS. Input is that of the machine itself: the pointer moves, and the window in front gets the keys.

mod film;

use std::cell::Cell;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSWindow, NSWindowStyleMask};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGDisplayCopyDisplayMode, CGDisplayMode, CGEvent, CGEventTapLocation, CGEventType, CGMainDisplayID,
    CGMouseButton, CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
    kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber,
};

use crate::{Away, Desk, Picture, Shot, Window};
use film::Film;

/// Between two events. Without it the window manager takes them as one.
const PAUSE: Duration = Duration::from_millis(30);
/// From the left side of a window to the middle of its red button.
const RED: f64 = 15.0;
/// The same for the yellow one.
const YELLOW: f64 = 35.0;
/// Numbers of keys, by their place on the keyboard.
const ESCAPE: u16 = 53;
const LETTERS: [u16; 26] =
    [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];

/// What the system tells about a window.
type Facts = CFDictionary<CFString, CFType>;

pub struct Desktop {
    /// Height of a title bar.
    title: f64,
    /// Pixels for each point.
    scale: f64,
    /// Refreshes of the screen in a second. Zero when the screen does not say them.
    rate: f64,
}

struct Shown<'a> {
    desk: &'a Desktop,
    id: i64,
    clicked: Cell<Option<Duration>>,
}

/// The time of a number of the counter that the screen and programs use.
// Crates with the same function in another place would only be for this.
#[allow(deprecated)]
fn time_of(ticks: u64) -> Duration {
    let mut unit = libc::mach_timebase_info { numer: 1, denom: 1 };
    // SAFETY: the place for the answer is valid.
    unsafe { libc::mach_timebase_info(&mut unit) };
    Duration::from_nanos((u128::from(ticks) * u128::from(unit.numer) / u128::from(unit.denom.max(1))) as u64)
}

/// The clock of the system that only goes forward. The screen uses the same one.
// As above.
#[allow(deprecated)]
pub fn now() -> Duration {
    // SAFETY: it only gives a number.
    time_of(unsafe { libc::mach_absolute_time() })
}

impl Desktop {
    pub fn open() -> Result<Box<dyn Desk>, String> {
        if !CGPreflightScreenCaptureAccess() {
            return Err("this program must not see the screen".to_owned());
        }
        if !CGPreflightPostEventAccess() {
            return Err("this program must not use the pointer and the keyboard".to_owned());
        }
        let mode = CGDisplayCopyDisplayMode(CGMainDisplayID()).ok_or("there is no screen")?;
        let width = CGDisplayMode::width(Some(&mode)).max(1);
        let scale = CGDisplayMode::pixel_width(Some(&mode)) as f64 / width as f64;
        let rate = CGDisplayMode::refresh_rate(Some(&mode));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let inside = CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0));
        // SAFETY: the method only computes, it uses no window.
        let main = unsafe { MainThreadMarker::new_unchecked() };
        let title = NSWindow::frameRectForContentRect_styleMask(inside, style, main).size.height - 100.0;
        Ok(Box::new(Self { title, scale, rate }))
    }
}

/// Windows on the screen, the first one in front.
fn windows() -> Vec<CFRetained<Facts>> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(all) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else { return Vec::new() };
    // SAFETY: the array has dictionaries whose keys are names.
    let all: CFRetained<CFArray<Facts>> = unsafe { CFRetained::cast_unchecked(all) };
    all.iter().collect()
}

fn number(facts: &Facts, name: &CFString) -> Option<i64> {
    facts.get(name)?.downcast_ref::<CFNumber>()?.as_i64()
}

fn bounds(facts: &Facts) -> Option<CGRect> {
    // SAFETY: the name is a constant of the system.
    let value = facts.get(unsafe { kCGWindowBounds })?;
    let mut bounds = CGRect::default();
    // SAFETY: the system has made this dictionary from a rectangle, and the place for the answer is valid.
    unsafe { CGRectMakeWithDictionaryRepresentation(value.downcast_ref(), &mut bounds) }.then_some(bounds)
}

/// Takes a picture with the program that the system has for it.
fn capture(arguments: &[&str]) -> Option<Picture> {
    let folder = tempfile::tempdir().ok()?;
    let file = folder.path().join("screen.png");
    let mut command = Command::new("/usr/sbin/screencapture");
    command.arg("-x").args(arguments).arg(&file).stdout(Stdio::null()).stderr(Stdio::null());
    command.status().ok()?.success().then(|| Picture::open(&file))?
}

fn mouse(kind: CGEventType, at: CGPoint) {
    let event = CGEvent::new_mouse_event(None, kind, at, CGMouseButton::Left);
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
    sleep(PAUSE);
}

fn press(key: u16) {
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(None, key, down);
        CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
        sleep(PAUSE);
    }
}

fn click_at(at: CGPoint) {
    mouse(CGEventType::MouseMoved, at);
    mouse(CGEventType::LeftMouseDown, at);
    mouse(CGEventType::LeftMouseUp, at);
}

impl Desk for Desktop {
    fn name(&self) -> &'static str {
        "macOS"
    }

    /// There is only one desktop.
    fn aim(&self, _command: &mut Command) {}

    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>> {
        let is_wanted = |facts: &CFRetained<Facts>| {
            // SAFETY: the names are constants of the system.
            let (name, layer) = unsafe { (kCGWindowName, kCGWindowLayer) };
            let name = facts.get(name).and_then(|n| n.downcast_ref::<CFString>().map(ToString::to_string));
            name.as_deref() == Some(title) && number(facts, layer) == Some(0)
        };
        let window = windows().into_iter().find(is_wanted)?;
        // SAFETY: the name is a constant of the system.
        let id = number(&window, unsafe { kCGWindowNumber })?;
        Some(Box::new(Shown { desk: self, id, clicked: Cell::new(None) }))
    }

    fn rate(&self) -> Option<u32> {
        (self.rate >= 1.0).then_some(self.rate.round() as u32)
    }

    fn screen(&self) -> Option<Picture> {
        capture(&[])
    }

    /// The system changes the colors to those of the screen.
    fn tolerance(&self) -> u8 {
        40
    }
}

impl Shown<'_> {
    /// The window with its title bar, in points.
    fn frame(&self) -> Option<CGRect> {
        // SAFETY: the name is a constant of the system.
        let name = unsafe { kCGWindowNumber };
        let window = windows().into_iter().find(|facts| number(facts, name) == Some(self.id))?;
        bounds(&window)
    }

    /// Clicks into the title bar, so many points from its left side.
    fn click_title(&self, x: f64) {
        let Some(CGRect { origin, .. }) = self.frame() else { return };
        click_at(CGPoint::new(origin.x + x, origin.y + self.desk.title / 2.0));
    }

    fn pixels(&self, points: f64) -> u32 {
        (points * self.desk.scale).round() as u32
    }
}

impl Window for Shown<'_> {
    fn size(&self) -> Option<(u32, u32)> {
        let size = self.frame()?.size;
        Some((self.pixels(size.width), self.pixels(size.height - self.desk.title)))
    }

    fn picture(&self) -> Option<Picture> {
        let size = self.size()?;
        // Without the shadow.
        let all = capture(&["-o", "-l", &self.id.to_string()])?;
        Some(all.part((0, self.pixels(self.desk.title)), size))
    }

    fn click(&self, x: i32, y: i32) {
        let Some(CGRect { origin, .. }) = self.frame() else { return };
        let (x, y) = (f64::from(x) / self.desk.scale, f64::from(y) / self.desk.scale);
        let at = CGPoint::new(origin.x + x, origin.y + self.desk.title + y);
        mouse(CGEventType::MouseMoved, at);
        self.clicked.set(Some(now()));
        mouse(CGEventType::LeftMouseDown, at);
        mouse(CGEventType::LeftMouseUp, at);
    }

    fn clicked(&self) -> Option<Duration> {
        self.clicked.get()
    }

    fn film(&self) -> Option<Box<dyn FnMut() -> Vec<Shot>>> {
        let CGRect { origin, size } = self.frame()?;
        let origin = CGPoint::new(origin.x, origin.y + self.desk.title);
        let inside = CGRect::new(origin, CGSize::new(size.width, size.height - self.desk.title));
        let film = Film::start(inside, self.size()?)?;
        Some(Box::new(move || film.take()))
    }

    fn type_letters(&self, letters: &str) {
        let keys = letters.bytes().filter_map(|letter| LETTERS.get(usize::from(letter.checked_sub(b'a')?)));
        keys.for_each(|key| press(*key));
    }

    fn press_escape(&self) {
        press(ESCAPE);
    }

    /// Pulls the corner at the bottom right.
    fn resize(&self, width: u32, height: u32) {
        let Some(CGRect { origin, size }) = self.frame() else { return };
        let corner = CGPoint::new(origin.x + size.width - 1.0, origin.y + size.height - 1.0);
        let wide = f64::from(width) / self.desk.scale - size.width;
        let high = f64::from(height) / self.desk.scale + self.desk.title - size.height;
        mouse(CGEventType::MouseMoved, corner);
        mouse(CGEventType::LeftMouseDown, corner);
        let at = |part: f64| CGPoint::new(corner.x + wide * part, corner.y + high * part);
        (1..=8).for_each(|step| mouse(CGEventType::LeftMouseDragged, at(f64::from(step) / 8.0)));
        mouse(CGEventType::LeftMouseUp, at(1.0));
    }

    fn put_away(&self) -> Away {
        self.click_title(YELLOW);
        Away::Minimized
    }

    fn is_in_front(&self) -> bool {
        // SAFETY: the names are constants of the system.
        let (id, layer) = unsafe { (kCGWindowNumber, kCGWindowLayer) };
        let windows = windows();
        let first = windows.iter().find(|facts| number(facts, layer) == Some(0));
        first.is_some_and(|facts| number(facts, id) == Some(self.id))
    }

    fn close(&self) {
        self.click_title(RED);
    }
}
