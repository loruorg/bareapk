//! What a window has on an X server at each refresh of the screen.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::present::{CompleteKind, ConnectionExt as _, EventMask};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, Window};
use x11rb::rust_connection::RustConnection;

use crate::{Shot, now};

/// The film looks so long after a refresh. A server without a screen has a timer of its own for each thing that waits for a
/// refresh, and they differ by almost a millisecond.
const LATER: Duration = Duration::from_millis(1);
/// A look that comes later than this after a refresh can see the next picture already.
const SOON: Duration = Duration::from_micros(2500);
/// Names the questions of this film.
const SERIAL: u32 = 7;

pub struct Film {
    shots: Arc<Mutex<Vec<Shot>>>,
    over: Arc<AtomicBool>,
}

/// Waits for the refreshes of the screen that a window is on.
pub struct Refreshes {
    x: RustConnection,
    window: Window,
    /// The number of the last one.
    number: u64,
}

fn text(error: impl std::fmt::Display) -> String {
    format!("the X server gives no film: {error}")
}

impl Refreshes {
    pub fn new(display: &str, window: Window) -> Result<Self, String> {
        let (x, _) = x11rb::connect(Some(display)).map_err(text)?;
        x.present_query_version(1, 0).map_err(text)?.reply().map_err(text)?;
        let events = x.generate_id().map_err(text)?;
        let wanted = x.present_select_input(events, window, EventMask::COMPLETE_NOTIFY);
        wanted.map_err(text)?.check().map_err(text)?;
        Ok(Self { x, window, number: 0 })
    }

    /// The time and the number of the next refresh, once it is there.
    pub fn next(&mut self) -> Result<(Duration, u64), String> {
        self.x.present_notify_msc(self.window, SERIAL, self.number + 1, 1, 0).map_err(text)?;
        self.x.flush().map_err(text)?;
        loop {
            // The program asks for the refreshes of the same window.
            if let Event::PresentCompleteNotify(event) = self.x.wait_for_event().map_err(text)?
                && (event.kind, event.serial) == (CompleteKind::NOTIFY_MSC, SERIAL)
            {
                self.number = event.msc;
                return Ok((Duration::from_micros(event.ust), event.msc));
            }
        }
    }

    /// What the window has after a refresh at this time. None when the look came too late.
    fn shot(&self, at: Duration) -> Result<Option<Shot>, String> {
        std::thread::sleep((at + LATER).saturating_sub(now()));
        let size = self.x.get_geometry(self.window).map_err(text)?.reply().map_err(text)?;
        // The server has answered right now, so it copies the picture at once.
        if now().saturating_sub(at) > SOON {
            return Ok(None);
        }
        let format = ImageFormat::Z_PIXMAP;
        let image = self.x.get_image(format, self.window, 0, 0, size.width, size.height, !0);
        let image = image.map_err(text)?.reply().map_err(text)?;
        let (width, height) = (u32::from(size.width), u32::from(size.height));
        if image.data.len() != width as usize * height as usize * 4 {
            return Err(text("its pixels have no four bytes"));
        }
        Ok(Some(Shot::new(at, &image.data, (width, height, width * 4))))
    }
}

impl Film {
    pub fn start(display: &str, window: Window) -> Result<Self, String> {
        let mut refreshes = Refreshes::new(display, window)?;
        let (shots, over) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let (own, end) = (Arc::clone(&shots), Arc::clone(&over));
        std::thread::spawn(move || {
            let mut last = None;
            // It also ends with the window.
            while !end.load(Ordering::Relaxed)
                && let Ok(shot) = refreshes.next().and_then(|(at, _)| refreshes.shot(at))
            {
                if let Some(shot) = shot.filter(|s| last != Some(s.sum)) {
                    last = Some(shot.sum);
                    own.lock().unwrap_or_else(PoisonError::into_inner).push(shot);
                }
            }
        });
        Ok(Self { shots, over })
    }

    /// The pictures since the last call.
    pub fn take(&self) -> Vec<Shot> {
        std::mem::take(&mut *self.shots.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
    }
}
