//! The window of a session on the host.
//!
//! The main thread of the process belongs to the window, because macOS wants it so. The session runs on other threads. The
//! window gives its input to a queue ([`orders`]) and never waits for the app. Pictures go from the thread that draws them
//! to the window directly ([`show`]).

mod app;
mod awake;
mod beat;
mod captured;
mod clipboard;
mod drops;
mod front;
mod icon;
mod keys;
#[cfg(not(any(target_os = "macos", windows)))]
mod libraries;
mod notices;
mod orders;
mod pointer;
#[cfg(any(windows, test))]
mod room;
mod saved;
mod show;
mod title;
mod view;
#[cfg(not(any(target_os = "macos", windows)))]
mod wayland;
#[cfg(all(test, target_os = "linux"))]
mod xvfb;

use std::any::Any;
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Duration;

use bareapk_control::{
    Beat, Engine, EngineHost, Event, Failure, FailureKind, FrameView, SessionOptions, WindowSize,
};
use bareapk_gl::show::{Gpu, Scene};
use winit::event_loop::{EventLoop, EventLoopProxy};

use beat::{Beats, Refreshes};
use orders::Orders;
use show::{Screen, Shown};

/// Runs a session to its end. It calls the function that it gets when the engine works, and stops when that fails.
pub type RunSession = Box<
    dyn FnOnce(
            SessionOptions,
            Arc<dyn EngineHost>,
            Box<dyn FnOnce(&Arc<dyn Engine>) -> Result<(), Failure> + Send>,
        ) -> Result<(), Failure>
        + Send,
>;

/// What other threads tell the thread of the window.
enum Note {
    Happened(Event),
    /// The engine works.
    Ready(Arc<dyn Engine>),
    /// The window has its first picture.
    Shown,
    Icon(icon::Icon),
    /// The app draws on this graphics card, which can put its pictures into the window.
    Card(Arc<Gpu>),
    /// The app gives the graphics card up. The answer tells whether the window can do without it.
    Leave(mpsc::Sender<bool>),
    /// The controller wants the window in front of all others.
    Front(front::Wish),
    /// The user has minimized the window or restored it, where winit does not tell this.
    #[cfg(not(any(target_os = "macos", windows)))]
    Minimized(bool),
    /// The session is over.
    Over(Result<(), Failure>),
}

/// The surroundings of an engine whose pictures go to a window.
struct Host {
    /// The controller, which hears of everything too.
    next: Arc<dyn EngineHost>,
    screen: Arc<Screen>,
    beats: Arc<Beats>,
    window: EventLoopProxy<Note>,
    is_known: Arc<OnceLock<()>>,
}

impl EngineHost for Host {
    fn event(&self, event: Event) {
        if !matches!(event, Event::Log(_)) {
            // A window that is gone needs no events.
            let _ = self.window.send_event(Note::Happened(event.clone()));
        }
        self.next.event(event);
    }

    fn present(&self, frame: FrameView<'_>) {
        self.beats.picture();
        // The next picture comes to the same place, so a failure only costs this one.
        if let Ok(true) = self.screen.show(&frame) {
            let _ = self.window.send_event(Note::Shown);
        }
        self.next.present(frame);
    }

    fn window(&self) -> Option<WindowSize> {
        if self.screen.view().fixed {
            return None;
        }
        // An app that starts with a guess has to change right after it, and some end then.
        self.is_known.wait();
        self.screen.view().wish()
    }

    fn show_window(&self, activation_token: Option<String>) -> Result<(), Failure> {
        let gone = || Failure::new(FailureKind::Ended, "the window was closed");
        let (tell, answer) = mpsc::channel();
        let wish = front::Wish { activation_token, tell };
        self.window.send_event(Note::Front(wish)).map_err(|_| gone())?;
        answer.recv().unwrap_or_else(|_| Err(gone()))
    }

    fn beat(&self) -> Option<Beat> {
        self.beats.next()
    }

    fn pass(&self) -> bool {
        self.screen.is_closed() && self.next.pass()
    }

    fn present_scene(&self, scene: &(dyn Any + Send + Sync)) -> bool {
        // A controller that looks at the pictures wants their pixels.
        let Some(scene) = scene.downcast_ref::<Scene>().filter(|_| self.next.pass()) else {
            return false;
        };
        self.beats.picture();
        match self.screen.show_scene(scene) {
            Shown::First => _ = self.window.send_event(Note::Shown),
            Shown::Again => {}
            Shown::NeedsCard(gpu) => {
                let _ = self.window.send_event(Note::Card(gpu));
                return false;
            }
            Shown::No => return false,
        }
        true
    }

    fn rest(&self) -> bool {
        self.screen.rest();
        self.beats.rest();
        self.next.rest()
    }

    fn leave_card(&self) -> bool {
        /// The thread of the window is slow only when something is wrong.
        const LIMIT: Duration = Duration::from_secs(1);
        if !self.screen.has_card() {
            return true;
        }
        // After pictures of a card, Windows shows no others in the same window.
        if cfg!(windows) {
            return false;
        }
        let (tell, answer) = mpsc::channel();
        self.window.send_event(Note::Leave(tell)).is_ok() && answer.recv_timeout(LIMIT).unwrap_or(false)
    }
}

/// Opens a window and runs a session in it. The calling thread has to be the main thread of the process.
pub fn run(
    options: SessionOptions,
    controller: Arc<dyn EngineHost>,
    session: RunSession,
) -> Result<(), Failure> {
    let failed = |error: String| {
        let text = format!("cannot open a window here: {error}. Use --headless to run the app without one");
        Failure::new(FailureKind::Unsupported, text)
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    libraries::check().map_err(failed)?;
    let events = EventLoop::with_user_event().build().map_err(|e| failed(e.to_string()))?;
    let mut app = app::App::new(options, controller, session, events.create_proxy());
    events.run_app(&mut app).map_err(|e| failed(e.to_string()))?;
    app.result()
}

/// The parts that an engine and its window share from the start.
struct Shared {
    screen: Arc<Screen>,
    /// Set when the window has its size and scale, or when it will never have them.
    is_known: Arc<OnceLock<()>>,
    beats: Arc<Beats>,
    orders: Arc<Orders>,
}

type Opened = mpsc::Sender<Result<(), Failure>>;
