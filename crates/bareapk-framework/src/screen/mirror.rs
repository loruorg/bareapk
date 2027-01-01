//! A display that shows what is on the screen, for a tool that films it or sends it to another computer.

use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use super::{Picture, Wall};
use crate::session::Session;

/// Between two pictures at least. What changes meanwhile comes with the next one.
const FRAME: Duration = Duration::from_millis(8);

#[derive(Default)]
struct State {
    /// The screen can have another picture than the display.
    is_old: bool,
    is_over: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    news: Condvar,
}

/// The thread that brings the pictures, so that the app does not wait for them. It ends when this is dropped.
pub(super) struct Mirror(Arc<Shared>);

impl Mirror {
    /// Without `shows_secure`, windows that want no pictures are black.
    pub fn start(session: &Arc<Session>, wall: &Arc<Wall>, shows_secure: bool) -> std::io::Result<Mirror> {
        let shared = Arc::new(Shared::default());
        let (own, session, wall) = (shared.clone(), Arc::downgrade(session), Arc::downgrade(wall));
        let run = move || own.run(&session, &wall, shows_secure);
        std::thread::Builder::new().name("mirror".into()).spawn(run)?;
        Ok(Mirror(shared))
    }

    /// Something has drawn.
    pub fn renew(&self) {
        self.0.state.lock().is_old = true;
        self.0.news.notify_one();
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.0.state.lock().is_over = true;
        self.0.news.notify_one();
    }
}

impl Shared {
    fn run(&self, session: &Weak<Session>, wall: &Weak<Wall>, shows_secure: bool) {
        loop {
            {
                let mut state = self.state.lock();
                self.news.wait_while(&mut state, |state| !state.is_old && !state.is_over);
                if state.is_over {
                    return;
                }
                state.is_old = false;
            }
            // Nothing here holds the session while it waits.
            let (Some(session), Some(wall)) = (session.upgrade(), wall.upgrade()) else { return };
            wall.show_screen(&session, shows_secure);
            drop((session, wall));
            std::thread::sleep(FRAME);
        }
    }
}

/// Adds black at two sides, so that the picture has the form of a display with this size.
pub(super) fn fit(picture: Picture, (width, height): (u32, u32)) -> Picture {
    let (own, wanted) =
        (u64::from(picture.width) * u64::from(height), u64::from(picture.height) * u64::from(width));
    if width == 0 || height == 0 || own == 0 {
        return picture;
    }
    let at_least = |length: u64, by: u32| length.div_ceil(u64::from(by)) as u32;
    let new = if own < wanted {
        (at_least(wanted, height), picture.height)
    } else {
        (picture.width, at_least(own, width))
    };
    // Encoders want even sizes, so a tool can be one or two pixels away from the form of the screen.
    if new.0 - picture.width < picture.width / 64 && new.1 - picture.height < picture.height / 64 {
        return picture;
    }
    let (left, top) = ((new.0 - picture.width) / 2, (new.1 - picture.height) / 2);
    let mut pixels = [0, 0, 0, 255].repeat(new.0 as usize * new.1 as usize);
    let (from, to) = (picture.width as usize * 4, new.0 as usize * 4);
    let rows = pixels.chunks_exact_mut(to).skip(top as usize);
    for (row, old) in rows.zip(picture.pixels.chunks_exact(from)) {
        row[left as usize * 4..][..from].copy_from_slice(old);
    }
    Picture { width: new.0, height: new.1, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_form() {
        let red = |width: u32, height: u32| {
            let pixels = [255, 0, 0, 255].repeat(width as usize * height as usize);
            Picture { width, height, pixels }
        };
        let look = |picture: &Picture| {
            let at = |x: u32, y: u32| picture.pixels[(y * picture.width + x) as usize * 4];
            let (right, low) = (picture.width - 1, picture.height - 1);
            (
                picture.width,
                picture.height,
                at(0, 0),
                at(picture.width / 2, picture.height / 2),
                at(right, low),
            )
        };
        assert_eq!(look(&fit(red(100, 200), (50, 100))), (100, 200, 255, 255, 255));
        assert_eq!(look(&fit(red(100, 200), (200, 200))), (200, 200, 0, 255, 0));
        assert_eq!(look(&fit(red(200, 100), (200, 200))), (200, 200, 0, 255, 0));
        // 2400 by 1080 on a display of 1920 by 864, and with an even width that is not the exact one.
        assert_eq!(look(&fit(red(1080, 2400), (864, 1920))).0, 1080);
        assert_eq!(look(&fit(red(1080, 2340), (886, 1920))).0, 1080);
        assert_eq!(look(&fit(red(10, 10), (0, 5))).0, 10);
    }
}
