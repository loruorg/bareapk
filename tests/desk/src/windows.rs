//! The desktop of Windows. Input goes as messages to one window, so the pointer and the keyboard of the machine do nothing.

mod film;

use std::cell::Cell;
use std::iter::once;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    DEVMODEW, DIB_RGB_COLORS, DeleteDC, DeleteObject, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetDC,
    GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, FindWindowW, GetClientRect, GetForegroundWindow, GetSystemMetrics,
    GetWindowRect, HWND_TOPMOST, IsIconic, IsWindowVisible, PostMessageW, SC_MINIMIZE, SM_CXSCREEN,
    SM_CYSCREEN, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, WM_CLOSE,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SYSCOMMAND, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, WindowFromPoint,
};

use crate::{Away, Desk, Picture, Shot, Window};
use film::Film;

/// A window keeps or lacks the focus as before, and nobody waits for a program that does not answer.
const CALM: u32 = SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
/// In `wparam` of a mouse message: the left button is down.
const LEFT_IS_DOWN: usize = 1;
/// How long a key is down. Windows makes the letter only when the program has seen the key, and it has to come before the key
/// goes up.
const PRESS: Duration = Duration::from_millis(60);
/// In `lparam` of a key message: the key was down before, and now goes up.
const GOES_UP: isize = 0xc000_0000;

pub struct Desktop;

struct Shown {
    window: HWND,
    clicked: Cell<Option<Duration>>,
}

/// The time of a number of the counter that Windows, its compositor and programs use.
pub fn time_of(ticks: i64) -> Duration {
    let mut second = 1;
    // SAFETY: the place for the answer is valid.
    unsafe { QueryPerformanceFrequency(&mut second) };
    Duration::from_nanos((i128::from(ticks) * 1_000_000_000 / i128::from(second.max(1))) as u64)
}

/// The clock of the system that only goes forward. Programs, compositors and films use the same one.
pub fn now() -> Duration {
    let mut ticks = 0;
    // SAFETY: the place for the answer is valid.
    unsafe { QueryPerformanceCounter(&mut ticks) };
    time_of(ticks)
}

impl Desktop {
    pub fn open() -> Result<Box<dyn Desk>, String> {
        // SAFETY: both only take values.
        let desktop = unsafe {
            // The process may have made its choice before.
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            OpenInputDesktop(0, 0, DESKTOP_READOBJECTS)
        };
        if desktop.is_null() {
            return Err(format!("this session shows no desktop: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: the handle is open, and nobody uses it after this.
        unsafe { CloseDesktop(desktop) };
        if !shows_windows() {
            return Err("a page of the system covers the desktop".to_owned());
        }
        Ok(Box::new(Self))
    }
}

/// Whether a window can be seen. The first pages after an installation of Windows lie above everything.
fn shows_windows() -> bool {
    let class: Vec<u16> = "BUTTON".encode_utf16().chain(once(0)).collect();
    let look = WS_POPUP | WS_VISIBLE;
    let above = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    // SAFETY: the name of the class ends with a zero, and the window is used only until its end.
    unsafe {
        let middle = POINT { x: GetSystemMetrics(SM_CXSCREEN) / 2, y: GetSystemMetrics(SM_CYSCREEN) / 2 };
        let (x, y) = (middle.x - 20, middle.y - 20);
        let (nobody, no_data) = (null_mut(), null());
        let own = CreateWindowExW(
            above,
            class.as_ptr(),
            null(),
            look,
            x,
            y,
            40,
            40,
            nobody,
            null_mut(),
            null_mut(),
            no_data,
        );
        let highest = WindowFromPoint(middle);
        DestroyWindow(own);
        !own.is_null() && highest == own
    }
}

/// A part of the screen, also where a window of another program covers it.
fn copy((x, y): (i32, i32), (width, height): (i32, i32)) -> Option<Picture> {
    let size = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    let mut bytes = vec![0_u8; size.0 as usize * size.1 as usize * 4];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Rows from the top.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: each object is used only between its creation and its end, `bytes` has room for all rows of 32 bits for each pixel,
    // and the functions refuse an object that could not be made.
    let rows = unsafe {
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap);
        let copied = BitBlt(memory, 0, 0, width, height, screen, x, y, SRCCOPY);
        SelectObject(memory, before);
        let rows = GetDIBits(memory, bitmap, 0, size.1, bytes.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        if copied == 0 { 0 } else { rows }
    };
    (rows == height).then(|| Picture::new(size, &bytes, |[b, g, r, _]| [*r, *g, *b]))?
}

impl Desk for Desktop {
    fn name(&self) -> &'static str {
        "Windows"
    }

    /// There is only one desktop.
    fn aim(&self, _command: &mut Command) {}

    fn window(&self, title: &str) -> Option<Box<dyn Window + '_>> {
        let title: Vec<u16> = title.encode_utf16().chain(once(0)).collect();
        // SAFETY: the title ends with a zero.
        let window = unsafe { FindWindowW(null(), title.as_ptr()) };
        // SAFETY: a handle that is not valid gives an answer too.
        if window.is_null() || unsafe { IsWindowVisible(window) } == 0 {
            return None;
        }
        // SAFETY: it takes only values. Nothing covers the window from now on.
        unsafe { SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | CALM) };
        Some(Box::new(Shown { window, clicked: Cell::new(None) }))
    }

    fn rate(&self) -> Option<u32> {
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        // SAFETY: the place for the answer is valid and says its size. Without a name it is the first screen.
        let known = unsafe { EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0;
        // 0 and 1 stand for a rate that only the hardware knows.
        known.then_some(mode.dmDisplayFrequency).filter(|rate| *rate > 1)
    }

    fn screen(&self) -> Option<Picture> {
        // SAFETY: it takes only a value.
        copy((0, 0), unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) })
    }

    fn tolerance(&self) -> u8 {
        0
    }
}

impl Shown {
    fn inside(&self) -> Option<(i32, i32)> {
        let mut inside = RECT::default();
        // SAFETY: the place for the answer is valid.
        (unsafe { GetClientRect(self.window, &mut inside) } != 0).then_some((inside.right, inside.bottom))
    }

    /// The left upper corner of its inside on the desktop.
    fn corner(&self) -> Option<(i32, i32)> {
        let mut corner = POINT::default();
        // SAFETY: the place for the answer is valid.
        (unsafe { ClientToScreen(self.window, &mut corner) } != 0).then_some((corner.x, corner.y))
    }

    /// A window that is gone gets nothing, and shows itself in the next picture.
    fn post(&self, message: u32, wparam: usize, lparam: isize) {
        // SAFETY: these messages have only values.
        unsafe { PostMessageW(self.window, message, wparam, lparam) };
    }

    fn key(&self, key: u16) {
        // SAFETY: it takes only values.
        let place = unsafe { MapVirtualKeyW(key.into(), MAPVK_VK_TO_VSC) };
        let once = 1 | (place as isize) << 16;
        self.post(WM_KEYDOWN, key.into(), once);
        sleep(PRESS);
        self.post(WM_KEYUP, key.into(), once | GOES_UP);
        sleep(PRESS);
    }
}

impl Window for Shown {
    fn size(&self) -> Option<(u32, u32)> {
        let (width, height) = self.inside()?;
        Some((width.try_into().ok()?, height.try_into().ok()?))
    }

    fn picture(&self) -> Option<Picture> {
        copy(self.corner()?, self.inside()?)
    }

    fn click(&self, x: i32, y: i32) {
        let at = ((y as isize & 0xffff) << 16) | (x as isize & 0xffff);
        self.post(WM_MOUSEMOVE, 0, at);
        self.clicked.set(Some(now()));
        self.post(WM_LBUTTONDOWN, LEFT_IS_DOWN, at);
        self.post(WM_LBUTTONUP, 0, at);
    }

    fn clicked(&self) -> Option<Duration> {
        self.clicked.get()
    }

    fn film(&self) -> Option<Box<dyn FnMut() -> Vec<Shot>>> {
        let ((left, top), (width, height)) = (self.corner()?, self.inside()?);
        let film = Film::start(left, top, left + width, top + height);
        Some(Box::new(move || film.take()))
    }

    fn type_letters(&self, letters: &str) {
        // The key of a letter has the number of the capital letter in ASCII.
        letters.bytes().for_each(|letter| self.key(letter.to_ascii_uppercase().into()));
    }

    fn press_escape(&self) {
        self.key(VK_ESCAPE);
    }

    fn resize(&self, width: u32, height: u32) {
        let mut outside = RECT::default();
        // SAFETY: the place for the answer is valid.
        let known = unsafe { GetWindowRect(self.window, &mut outside) } != 0;
        let Some(inside) = self.inside().filter(|_| known) else { return };
        let frame = (outside.right - outside.left - inside.0, outside.bottom - outside.top - inside.1);
        let size = (width as i32 + frame.0, height as i32 + frame.1);
        // The corner of the screen has room for all of it.
        // SAFETY: it takes only values.
        unsafe { SetWindowPos(self.window, null_mut(), 0, 0, size.0, size.1, CALM) };
    }

    fn put_away(&self) -> Away {
        self.post(WM_SYSCOMMAND, SC_MINIMIZE as usize, 0);
        Away::Minimized
    }

    fn is_in_front(&self) -> bool {
        // SAFETY: they take only values, and a handle that is not valid gives an answer too.
        unsafe { GetForegroundWindow() == self.window && IsIconic(self.window) == 0 }
    }

    fn close(&self) {
        self.post(WM_CLOSE, 0, 0);
    }
}
