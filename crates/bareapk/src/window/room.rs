//! Windows picks the place of a new window without a look at its size, so the end of a high window can be below the screen.

/// Where a window begins so that its end is on the screen too. When it is too long for that, its beginning is.
fn inside((from, to): (i32, i32), (first, last): (i32, i32)) -> i32 {
    from.min(last - (to - from)).max(first)
}

/// Moves the window to where all of it can be seen, if there is such a place.
#[cfg(windows)]
pub fn keep_on_screen(window: &winit::window::Window) {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw()) else {
        return;
    };
    let window = handle.hwnd.get() as HWND;
    let mut now = RECT::default();
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the window lives during the call, and the places for the answers are valid.
    let known = unsafe {
        let nearest = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetWindowRect(window, &mut now) != 0 && GetMonitorInfoW(nearest, &mut monitor) != 0
    };
    // The part of the screen that the task bar leaves free.
    let room = monitor.rcWork;
    let x = inside((now.left, now.right), (room.left, room.right));
    let y = inside((now.top, now.bottom), (room.top, room.bottom));
    if known && (x, y) != (now.left, now.top) {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: it takes only values.
        unsafe { SetWindowPos(window, std::ptr::null_mut(), x, y, 0, 0, flags) };
    }
}

#[cfg(test)]
mod tests {
    use super::inside;

    #[test]
    fn a_window_ends_on_the_screen() {
        assert_eq!(inside((130, 600), (0, 720)), 130);
        assert_eq!(inside((130, 836), (0, 720)), 14);
        assert_eq!(inside((-30, 200), (0, 720)), 0);
        // The title bar is more important than the end.
        assert_eq!(inside((130, 930), (10, 720)), 10);
    }
}
