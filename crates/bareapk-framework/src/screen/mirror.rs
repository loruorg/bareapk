//! A display without windows shows what is on the screen, for tools that film it. A thread of its own draws it, so the app does not wait.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::Vm;

use super::{Picture, Wall};
use crate::natives::view::scale::scaled;
use crate::session::Session;
use crate::worker::Worker;

/// Between two pictures at least. What changes meanwhile comes with the next one.
const PAUSE: Duration = Duration::from_millis(8);

pub(super) struct Mirror {
    session: Weak<Session>,
    worker: Worker,
    /// The display may show windows that want no pictures.
    shows_secure: bool,
    /// The thread has work already. It takes the newest picture, so one order is enough.
    is_asked: Arc<AtomicBool>,
}

impl Mirror {
    pub fn new(vm: &Arc<Vm>, session: &Arc<Session>, shows_secure: bool) -> Self {
        let worker = Worker::new(vm, "mirror");
        Self { session: Arc::downgrade(session), worker, shows_secure, is_asked: Arc::default() }
    }

    /// Something on the screen is new.
    pub fn look(&self, wall: &Arc<Wall>) {
        if self.is_asked.swap(true, Ordering::SeqCst) {
            return;
        }
        let (session, wall, is_asked) = (self.session.clone(), Arc::downgrade(wall), self.is_asked.clone());
        let shows_secure = self.shows_secure;
        self.worker.run(move |env| {
            // What changes from now on needs another picture.
            is_asked.store(false, Ordering::SeqCst);
            if let (Some(session), Some(wall)) = (session.upgrade(), wall.upgrade()) {
                env.blocking(|| wall.show_screen(&session, shows_secure));
            }
            env.blocking(|| std::thread::sleep(PAUSE));
        });
    }
}

/// If a picture fills a display with this size. Encoders want even sizes, so a tool can be a pixel or two away from the shape of the
/// screen, and the surface scales the picture by itself.
fn has_shape(picture: &Picture, (width, height): (u32, u32)) -> bool {
    /// A difference of less than one part in so many is none.
    const PARTS: u64 = 64;
    let (own, wanted) =
        (u64::from(picture.width) * u64::from(height), u64::from(picture.height) * u64::from(width));
    own.abs_diff(wanted) * PARTS < own.max(wanted)
}

/// A picture as large as possible in the middle of a black one.
pub(super) fn fitted(picture: Picture, (width, height): (u32, u32)) -> Picture {
    if width == 0 || height == 0 || has_shape(&picture, (width, height)) {
        return picture;
    }
    let by = (width as f32 / picture.width as f32).min(height as f32 / picture.height as f32);
    let length = |own: u32, most: u32| ((own as f32 * by).round() as u32).clamp(1, most);
    let inner = scaled(&picture, length(picture.width, width), length(picture.height, height));
    if (inner.width, inner.height) == (width, height) {
        return inner;
    }
    let mut pixels = [0, 0, 0, 255].repeat(width as usize * height as usize);
    let (left, top) = ((width - inner.width) / 2, (height - inner.height) / 2);
    let (row, stride) = (inner.width as usize * 4, width as usize * 4);
    for (y, from) in inner.pixels.chunks_exact(row).enumerate() {
        let start = (top as usize + y) * stride + left as usize * 4;
        pixels[start..start + row].copy_from_slice(from);
    }
    Picture { width, height, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white(width: u32, height: u32) -> Picture {
        Picture { width, height, pixels: vec![255; width as usize * height as usize * 4] }
    }

    /// One letter for each pixel: white or black.
    fn rows(picture: &Picture) -> Vec<String> {
        let letter = |pixel: &[u8; 4]| if pixel[0] > 127 { 'w' } else { 'b' };
        let rows = picture.pixels.chunks_exact(picture.width as usize * 4);
        rows.map(|row| row.as_chunks::<4>().0.iter().map(letter).collect()).collect()
    }

    #[test]
    fn the_screen_keeps_its_shape() {
        assert_eq!(rows(&fitted(white(4, 8), (6, 4))), ["bbwwbb"; 4]);
        assert_eq!(rows(&fitted(white(8, 4), (4, 4))), ["bbbb", "wwww", "wwww", "bbbb"]);
        assert_eq!(rows(&fitted(white(3, 3), (3, 3))), ["www"; 3]);
    }

    #[test]
    fn a_pixel_more_or_less_makes_no_bars() {
        // Who shows the picture scales it, when it has the shape of the display already.
        let size = |picture: Picture| (picture.width, picture.height);
        assert_eq!(size(fitted(white(108, 240), (54, 120))), (108, 240));
        assert_eq!(size(fitted(white(1080, 2340), (886, 1920))), (1080, 2340));
        assert_eq!(size(fitted(white(100, 200), (110, 200))), (110, 200));
        assert_eq!(size(fitted(white(10, 10), (0, 5))), (10, 10));
    }
}
