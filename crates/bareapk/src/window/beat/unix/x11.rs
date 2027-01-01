//! X11: the extension `Present` says the number and the time of a refresh.

use std::sync::Arc;

use winit::window::Window;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        present::{CompleteKind, ConnectionExt, EventMask},
    },
    rust_connection::RustConnection,
};

use super::{
    super::super::front::x11::{id, text},
    Interval, Refresh, Server,
};

pub(super) struct Present {
    connection: RustConnection,
    window: u32,
    /// Number of the last refresh.
    number: u64,
    last: Option<Refresh>,
    interval: Interval,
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
        let interval = Interval::new(usual);
        Ok(Self { connection, window, number: 0, last: None, interval, asked: false })
    }

    /// A refresh with its time in microseconds and its number. The numbers start again when the window goes to another screen.
    fn hear(&mut self, micros: u64, number: u64) {
        let Ok(at) = i64::try_from(micros.saturating_mul(1000)) else { return };
        if let Some(last) = self.last {
            let count = number.checked_sub(self.number).and_then(|n| i64::try_from(n).ok());
            self.interval.learn(at - last.at, count.unwrap_or(0));
        }
        self.number = number;
        self.last = Some(Refresh { at, interval: self.interval.nanos });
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
            if let Event::PresentCompleteNotify(event) = event
                && event.kind == CompleteKind::NOTIFY_MSC
            {
                self.asked = false;
                self.hear(event.ust, event.msc);
            }
        }
        Ok(self.last)
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsStr, process::Command, thread::sleep, time::Duration};

    use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass};

    use super::{super::now, *};

    #[test]
    fn a_server_says_its_refreshes() {
        // The first desk is a server without a window manager. Its name goes to programs, and this test takes it from there.
        let desk = match bareapk_desk::desks().swap_remove(0) {
            Ok(desk) => desk,
            Err(error) => return eprintln!("skipped: {error}"),
        };
        let mut command = Command::new("program");
        desk.aim(&mut command);
        let name = command.get_envs().find(|(name, _)| *name == "DISPLAY").and_then(|(_, value)| value);
        let connect = || x11rb::connect(name.and_then(OsStr::to_str)).unwrap();
        let (own, screen) = connect();
        let (window, root) = (own.generate_id().unwrap(), &own.setup().roots[screen]);
        let look = CreateWindowAux::new();
        let size = (100, 100);
        let made = own.create_window(
            0,
            window,
            root.root,
            0,
            0,
            size.0,
            size.1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &look,
        );
        made.unwrap().check().unwrap();
        own.map_window(window).unwrap().check().unwrap();
        let mut present = Present::of(connect().0, window, 20_000_000).unwrap();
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
