//! Wayland: the compositor says when a picture of the window was on the screen, and how long a refresh takes.

use std::sync::Arc;

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    globals::GlobalListContents,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, Kind, WpPresentationFeedback},
};
use winit::window::Window;

use super::{
    super::super::wayland::{Link, link, text},
    Guess, Refresh, Server, nanos,
};

const OUTPUT: &str = "wl_output";

struct Heard {
    /// The times are those of the clock of this system that only goes forward.
    is_monotonic: bool,
    last: Option<Refresh>,
    /// For a screen that says nothing about its refreshes.
    guess: Guess,
    screens: Vec<Screen>,
}

struct Screen {
    /// Its number among all things that the compositor offers.
    name: u32,
    output: WlOutput,
    /// Time between two refreshes, as the monitor says it.
    usual: Option<i64>,
}

impl Screen {
    fn new(registry: &WlRegistry, name: u32, queue: &QueueHandle<Heard>) -> Self {
        Self { name, output: registry.bind(name, 1, queue, ()), usual: None }
    }
}

pub(super) struct Feedback {
    connection: Connection,
    queue: EventQueue<Heard>,
    heard: Heard,
    presentation: WpPresentation,
    surface: WlSurface,
    /// The surface belongs to it, so it has to live longer.
    _window: Arc<Window>,
}

impl Feedback {
    pub fn open(window: &Arc<Window>, usual: i64) -> Result<Box<dyn Server>, String> {
        let Link { connection, globals, queue, surface } = link(window)?;
        let presentation = globals.bind(&queue.handle(), 1..=1, ()).map_err(text)?;
        let outputs = globals.contents().clone_list().into_iter().filter(|g| g.interface == OUTPUT);
        let screens = outputs.map(|g| Screen::new(globals.registry(), g.name, &queue.handle())).collect();
        connection.flush().map_err(text)?;
        let _window = Arc::clone(window);
        let heard = Heard { is_monotonic: false, last: None, guess: Guess::new(usual), screens };
        Ok(Box::new(Self { connection, queue, heard, presentation, surface, _window }))
    }
}

impl Server for Feedback {
    fn picture(&mut self) -> Result<(), String> {
        // It goes out with the picture.
        self.presentation.feedback(&self.surface, &self.queue.handle(), ());
        Ok(())
    }

    fn last(&mut self) -> Result<Option<Refresh>, String> {
        // Events come in with those of the window, which another thread reads.
        self.queue.dispatch_pending(&mut self.heard).map_err(text)?;
        Ok(self.heard.last.filter(|_| self.heard.is_monotonic))
    }
}

impl Drop for Feedback {
    fn drop(&mut self) {
        self.presentation.destroy();
        // A connection that is gone needs nothing.
        let _ = self.connection.flush();
    }
}

/// Screens can come and go.
impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        heard: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, .. } if interface == OUTPUT => {
                heard.screens.push(Screen::new(registry, name, queue));
            }
            wl_registry::Event::GlobalRemove { name } => heard.screens.retain(|s| s.name != name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Heard {
    fn event(
        heard: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // In a thousandth of a refresh in a second, or zero when nobody knows it.
        if let wl_output::Event::Mode { flags: WEnum::Value(flags), refresh, .. } = event
            && flags.contains(wl_output::Mode::Current)
            && let Some(screen) = heard.screens.iter_mut().find(|s| s.output == *output)
        {
            screen.usual = (refresh > 0).then(|| 1_000_000_000_000 / i64::from(refresh));
        }
    }
}

impl Dispatch<WpPresentation, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            heard.is_monotonic = i64::from(clk_id) == i64::from(libc::CLOCK_MONOTONIC);
        }
    }
}

impl Dispatch<WpPresentationFeedback, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (seconds, nano, refresh, flags) = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                flags,
                ..
            } => (u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo), tv_nsec, refresh, flags),
            // This comes before the time.
            wp_presentation_feedback::Event::SyncOutput { output } => {
                let screen = heard.screens.iter().find(|s| s.output == output);
                return screen.and_then(|s| s.usual).into_iter().for_each(|usual| heard.guess.expect(usual));
            }
            // A picture that a newer one has replaced says nothing.
            _ => return,
        };
        let at = nanos(seconds.min(i64::MAX as u64) as i64, nano);
        let is_hardware = matches!(flags, WEnum::Value(kind) if kind.contains(Kind::HwClock));
        if refresh == 0 && !is_hardware {
            heard.guess.hear(at, None);
            heard.last = heard.guess.refresh();
        } else {
            // A screen that waits for each picture has no refresh of its own, and then it is zero.
            heard.last = Some(Refresh { at, interval: refresh.into() });
        }
    }
}
