//! X11: the extension `Present` says the number and the time of a refresh.

use std::sync::Arc;

use winit::window::Window;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        present::{CompleteKind, CompleteMode, ConnectionExt, EventMask},
    },
    rust_connection::RustConnection,
};

use super::{
    super::super::front::x11::{id, text},
    Guess, Refresh, Server,
};

pub(super) struct Present {
    connection: RustConnection,
    window: u32,
    /// Number of the last refresh.
    number: u64,
    guess: Guess,
    /// An answer is on its way.
    asked: bool,
}

impl Present {
    pub fn open(window: &Arc<Window>, usual: i64) -> Result<Box<dyn Server>, String> {
        let window = id(window).ok_or("this is no window of X11")?;
        Ok(Box::new(Self::of(x11rb::connect(None).map_err(text)?.0, window, usual)?))
    }

    fn of(connection: RustConnection, window: u32, usual: i64) -> Result<Self, String> {
        connection.present_query_version(1, 0).map_err(text)?.reply().map_err(text)?;
        let events = connection.generate_id().map_err(text)?;
        let wanted = connection.present_select_input(events, window, EventMask::COMPLETE_NOTIFY);
        wanted.map_err(text)?.check().map_err(text)?;
        Ok(Self { connection, window, number: 0, guess: Guess::new(usual), asked: false })
    }

    /// A refresh with its time in microseconds and its number. The numbers start again when the window goes to another screen.
    fn hear(&mut self, micros: u64, number: u64) {
        if number == self.number {
            return;
        }
        let Ok(at) = i64::try_from(micros.saturating_mul(1000)) else { return };
        let count = number.checked_sub(self.number).and_then(|n| i64::try_from(n).ok());
        self.guess.hear(at, Some(count.unwrap_or(0)));
        self.number = number;
    }
}

impl Server for Present {
    fn picture(&mut self) -> Result<(), String> {
        if !self.asked {
            // The next refresh, whatever its number is.
            self.connection.present_notify_msc(self.window, 0, 0, 1, 0).map_err(text)?.ignore_error();
            self.connection.flush().map_err(text)?;
            self.asked = true;
        }
        Ok(())
    }

    fn last(&mut self) -> Result<Option<Refresh>, String> {
        while let Some(event) = self.connection.poll_for_event().map_err(text)? {
            let Event::PresentCompleteNotify(event) = event else { continue };
            let is_answer = event.kind == CompleteKind::NOTIFY_MSC;
            self.asked &= !is_answer;
            // A picture that went to the screen as it is was there at that time. For one that was copied, a server inside of another
            // one can name the time of the copy. Believing this, the app would follow its own pictures and not the screen.
            if is_answer || event.mode == CompleteMode::FLIP {
                self.hear(event.ust, event.msc);
            }
        }
        Ok(self.guess.refresh())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{thread::sleep, time::Duration};

    use super::{super::super::super::xvfb::Xvfb, super::now, *};

    #[test]
    fn a_server_says_its_refreshes() {
        let Some(server) = Xvfb::open((100, 100)) else { return };
        let mut present = Present::of(server.connect(), server.window, 20_000_000).unwrap();
        let mut last = None;
        for _ in 0..40 {
            present.picture().unwrap();
            sleep(Duration::from_millis(20));
            last = present.last().unwrap();
        }
        let last = last.expect("the server has answered");
        assert!((15_000_000..18_000_000).contains(&last.interval), "{last:?}");
        assert!((now().unwrap() - last.at).abs() < 200_000_000, "{last:?}");
    }
}
