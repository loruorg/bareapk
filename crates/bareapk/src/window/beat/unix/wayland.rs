//! Wayland: the compositor says when a picture of the window was on the screen, and how long a refresh takes.

use std::sync::Arc;

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    globals::GlobalListContents,
    protocol::{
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
    Interval, Refresh, Server, nanos,
};

struct Heard {
    /// The times are those of the clock of this system that only goes forward.
    is_monotonic: bool,
    last: Option<Refresh>,
    /// For a screen that says nothing about its refreshes.
    interval: Interval,
}

impl Heard {
    /// Takes the time of a picture on such a screen.
    fn guess(&mut self, at: i64) {
        if let Some(last) = self.last {
            let (time, interval) = (at - last.at, self.interval.nanos);
            self.interval.learn(time, ((time + interval / 2) / interval).max(1));
        }
        self.last = Some(Refresh { at, interval: self.interval.nanos });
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
        connection.flush().map_err(text)?;
        let _window = Arc::clone(window);
        let heard = Heard { is_monotonic: false, last: None, interval: Interval::new(usual) };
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

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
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
        // A picture that a newer one has replaced says nothing.
        let wp_presentation_feedback::Event::Presented {
            tv_sec_hi, tv_sec_lo, tv_nsec, refresh, flags, ..
        } = event
        else {
            return;
        };
        let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
        let at = nanos(seconds.min(i64::MAX as u64) as i64, tv_nsec);
        let is_hardware = matches!(flags, WEnum::Value(kind) if kind.contains(Kind::HwClock));
        if refresh == 0 && !is_hardware {
            heard.guess(at);
        } else {
            // A screen that waits for each picture has no refresh of its own, and then it is zero.
            heard.last = Some(Refresh { at, interval: refresh.into() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_tell_the_refreshes_of_a_screen() {
        const MS: i64 = 1_000_000;
        let interval = |times: &mut dyn Iterator<Item = i64>| {
            let mut heard = Heard { is_monotonic: true, last: None, interval: Interval::new(16_666_667) };
            times.for_each(|at| heard.guess(at * MS));
            heard.last.map_or(0, |l| l.interval)
        };
        assert_eq!(interval(&mut [1000].into_iter()), 16_666_667);
        // An app can draw for each refresh or for each second one.
        for step in [16, 32] {
            let found = interval(&mut (0..60).map(|i| 1000 + step * i));
            assert!((found - 16 * MS).abs() < MS / 50, "{found}");
        }
        assert_eq!(interval(&mut [1000, 1008, 1016, 1024].into_iter()), 8 * MS);
    }
}
