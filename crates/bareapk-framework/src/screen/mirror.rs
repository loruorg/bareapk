//! A display without windows shows what is on the screen, for tools that film it. A thread of its own draws it, so the app does not wait.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use bareapk_vm::Vm;

use super::{Picture, Wall};
use crate::natives::view::scale::scaled;
use crate::session::Session;
use crate::worker::Worker;

pub(super) struct Mirror {
    session: Weak<Session>,
    worker: Worker,
    /// The thread has work already. It takes the newest picture, so one order is enough.
    is_asked: Arc<AtomicBool>,
}

impl Mirror {
    pub fn new(vm: &Arc<Vm>, session: &Arc<Session>) -> Self {
        let worker = Worker::new(vm, "mirror");
        Self { session: Arc::downgrade(session), worker, is_asked: Arc::default() }
    }

    /// Something on the screen is new.
    pub fn look(&self, wall: &Arc<Wall>) {
        if self.is_asked.swap(true, Ordering::SeqCst) {
            return;
        }
        let (session, wall, is_asked) = (self.session.clone(), Arc::downgrade(wall), self.is_asked.clone());
        self.worker.run(move |env| {
            // What changes from now on needs another picture.
            is_asked.store(false, Ordering::SeqCst);
            if let (Some(session), Some(wall)) = (session.upgrade(), wall.upgrade()) {
                env.blocking(|| wall.show_screen(&session));
            }
        });
    }
}

/// A picture as large as possible in the middle of a black one.
pub(super) fn fitted(picture: Picture, (width, height): (u32, u32)) -> Picture {
    if (picture.width, picture.height) == (width, height) {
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
        assert_eq!(rows(&fitted(white(2, 2), (4, 4))), ["wwww"; 4]);
    }
}
