//! Brings the window to the front when the controller asks for it, for example because the user has picked the app in a list
//! of another program.

#[cfg(not(any(target_os = "macos", windows)))]
mod wayland;
#[cfg(not(any(target_os = "macos", windows)))]
pub mod x11;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use bareapk_control::{Failure, FailureKind};
use winit::window::Window;

/// Somebody wants the window in front.
pub struct Wish {
    /// What a Wayland compositor wants to see from the window that has the focus.
    pub activation_token: Option<String>,
    /// Takes the answer.
    pub tell: mpsc::Sender<Result<(), Failure>>,
}

/// Far more than a system needs to give the focus to a window.
const PATIENCE: Duration = Duration::from_secs(2);

/// Everybody who waits for the window to come to the front.
#[derive(Default)]
pub struct Front {
    waiting: Vec<mpsc::Sender<Result<(), Failure>>>,
    end: Option<Instant>,
}

impl Front {
    /// Asks the system. `is_coming` tells that the window has not appeared yet. Then it comes to the front by itself.
    pub fn want(&mut self, window: &Window, is_coming: bool, wish: Wish) {
        let has_focus = window.has_focus() && window.is_minimized() != Some(true);
        let answer = if is_coming { Ok(()) } else { raise(window, wish.activation_token) };
        if answer.is_err() || is_coming || has_focus {
            // Who has gone away needs no answer.
            let _ = wish.tell.send(answer.map_err(|text| Failure::new(FailureKind::Internal, text)));
            return;
        }
        self.waiting.push(wish.tell);
        self.end = Some(Instant::now() + PATIENCE);
    }

    /// When to call [`give_up`](Self::give_up).
    pub fn end(&self) -> Option<Instant> {
        self.end
    }

    /// The window has the focus.
    pub fn reached(&mut self) {
        self.answer(&Ok(()));
    }

    /// The system has not given the focus to the window in time, or its event still waits behind this call.
    pub fn give_up(&mut self, window: Option<&Window>) {
        if window.is_some_and(Window::has_focus) {
            return self.reached();
        }
        let text = "the system keeps another window in front. It may show that this one wants attention. A Wayland compositor \
            needs an activation token of the window that has the focus";
        self.answer(&Err(Failure::new(FailureKind::Unsupported, text)));
    }

    fn answer(&mut self, answer: &Result<(), Failure>) {
        self.end = None;
        for tell in self.waiting.drain(..) {
            let _ = tell.send(answer.clone());
        }
    }
}

#[cfg(target_os = "macos")]
fn raise(window: &Window, _token: Option<String>) -> Result<(), String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let main = MainThreadMarker::new().ok_or("windows belong to the main thread")?;
    let program = NSApplication::sharedApplication(main);
    // The user can hide a whole program too.
    program.unhide(None);
    window.set_minimized(false);
    // The method that replaces this one is missing before macOS 14.
    #[allow(deprecated)]
    program.activateIgnoringOtherApps(true);
    window.focus_window();
    Ok(())
}

#[cfg(windows)]
fn raise(window: &Window, _token: Option<String>) -> Result<(), String> {
    window.set_minimized(false);
    window.focus_window();
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn raise(window: &Window, token: Option<String>) -> Result<(), String> {
    match (x11::id(window), token) {
        (Some(id), _) => x11::raise(id),
        (None, Some(token)) => wayland::raise(window, token),
        (None, None) => {
            // Without a token a program can only ask for attention. Some compositors then give it the focus.
            window.request_user_attention(Some(winit::window::UserAttentionType::Critical));
            Ok(())
        }
    }
}

/// Tells when the user minimizes the window or restores it, as winit does not tell this for X11.
#[cfg(not(any(target_os = "macos", windows)))]
pub fn watch(window: &Window, proxy: &winit::event_loop::EventLoopProxy<super::Note>) {
    let Some(id) = x11::id(window) else { return };
    let proxy = proxy.clone();
    let tell = move |minimized| {
        // A window that is gone has no state.
        let _ = proxy.send_event(super::Note::Minimized(minimized));
    };
    if let Err(error) = x11::watch(id, tell) {
        eprintln!("the app goes on while its window is minimized: {error}");
    }
}
