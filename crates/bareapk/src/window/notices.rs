//! Notifications of the app as notifications of the host. The user has to ask for them.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use bareapk_control::{Engine, NotificationInfo, Reply, Request};

type Name = (i32, Option<String>);

/// The texts that the user has seen, by the name of their notification.
#[derive(Default)]
struct Seen(HashMap<Name, (String, String)>);

impl Seen {
    /// Takes the present list and gives what the user has not seen.
    fn update(&mut self, now: Vec<NotificationInfo>) -> Vec<(String, String)> {
        let before = std::mem::take(&mut self.0);
        let mut new = Vec::new();
        // The list has the newest first, and the host shows the last one on top.
        for one in now.into_iter().rev() {
            let (name, text) = ((one.id, one.tag), (one.title, one.text));
            let is_new = match before.get(&name) {
                // Progress and playback change all the time.
                Some(old) => !one.ongoing && *old != text,
                None => text.0.len() + text.1.len() > 0,
            };
            if is_new {
                new.push(text.clone());
            }
            self.0.insert(name, text);
        }
        new
    }
}

/// Shows notifications for one window.
#[derive(Clone)]
pub struct Notices {
    seen: Arc<Mutex<Seen>>,
    window: host::Window,
}

impl Notices {
    pub fn new(window: &winit::window::Window) -> Self {
        Self { seen: Arc::default(), window: host::Window::new(window) }
    }

    /// The list of the app has changed. Another thread reads it, because the app can be busy.
    pub fn update(&self, app: String, engine: Arc<dyn Engine>) {
        let own = self.clone();
        std::thread::spawn(move || {
            let mut seen = own.seen.lock().unwrap_or_else(PoisonError::into_inner);
            let Ok((Reply::Notifications { items }, _)) = engine.handle(Request::Notifications) else {
                return;
            };
            for (title, text) in seen.update(items) {
                own.window.show(&app, &title, &text);
            }
        });
    }
}

#[cfg(not(windows))]
mod host {
    use std::process::{Command, Stdio};

    /// The host needs no window for a notification.
    #[derive(Clone)]
    pub struct Window;

    impl Window {
        pub fn new(_: &winit::window::Window) -> Self {
            Self
        }

        /// Shows it with the program that the system has for this. Without one, the notification stays in the app.
        pub fn show(&self, app: &str, title: &str, text: &str) {
            let mut command = if cfg!(target_os = "macos") {
                let mut command = Command::new("osascript");
                // The texts are arguments, so nothing in them is run as a script.
                command.args(["-e", "on run argv"]);
                command.args(["-e", "display notification (item 3 of argv) with title (item 1 of argv) subtitle (item 2 of argv)"]);
                command.args(["-e", "end run", "--", app, title, text]);
                command
            } else {
                let mut command = Command::new("notify-send");
                command.args(["--app-name", app, "--", title, text]);
                command
            };
            let command = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let _ = command.status();
        }
    }
}

#[cfg(windows)]
mod host {
    use std::time::Duration;

    use windows_sys::Win32::UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_TIP, NIIF_NONE, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{IDI_APPLICATION, LoadIconW},
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// How long the sign of the program stays beside the clock.
    const TIME: Duration = Duration::from_secs(8);
    const NUMBER: u32 = 1;

    #[derive(Clone)]
    pub struct Window(isize);

    fn copy<const N: usize>(text: &str) -> [u16; N] {
        let mut out = [0; N];
        // The last word stays zero, which ends the text.
        out.iter_mut().take(N - 1).zip(text.encode_utf16()).for_each(|(to, from)| *to = from);
        out
    }

    impl Window {
        pub fn new(window: &winit::window::Window) -> Self {
            match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => Self(handle.hwnd.get()),
                _ => Self(0),
            }
        }

        pub fn show(&self, app: &str, title: &str, text: &str) {
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.0 as _,
                uID: NUMBER,
                uFlags: NIF_ICON | NIF_INFO | NIF_TIP,
                // SAFETY: an icon of the system, which nobody has to free.
                hIcon: unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
                szTip: copy(app),
                szInfoTitle: copy(if title.is_empty() { app } else { title }),
                // Windows shows nothing without a text.
                szInfo: copy(if text.is_empty() { " " } else { text }),
                dwInfoFlags: NIIF_NONE,
                ..Default::default()
            };
            // SAFETY: the structure is complete and lives during the call.
            if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0 {
                std::thread::sleep(TIME);
                // SAFETY: as above.
                unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: i32, text: &str, ongoing: bool) -> NotificationInfo {
        let (tag, channel, title) = (None, None, "Mail".to_owned());
        NotificationInfo { id, tag, channel, title, text: text.into(), actions: Vec::new(), ongoing }
    }

    #[test]
    fn a_person_sees_each_text_once() {
        let mut seen = Seen::default();
        let mut texts = |now: Vec<NotificationInfo>| -> Vec<String> {
            seen.update(now).into_iter().map(|(_, text)| text).collect()
        };
        assert_eq!(texts(vec![note(2, "b", false), note(1, "a", false)]), ["a", "b"]);
        assert!(texts(vec![note(2, "b", false), note(1, "a", false)]).is_empty());
        assert_eq!(texts(vec![note(1, "c", false)]), ["c"]);
        assert_eq!(texts(vec![note(1, "c", false), note(2, "b", false)]), ["b"]);
        assert_eq!(texts(vec![note(3, "10%", true)]), ["10%"]);
        assert!(texts(vec![note(3, "20%", true)]).is_empty());
    }
}
