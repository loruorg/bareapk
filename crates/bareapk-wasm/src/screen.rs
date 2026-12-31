//! The pictures for the page.
//!
//! Three buffers: one belongs to the engine, one to the page, and one is in the middle. Whoever wants the middle one gives
//! its own for it, so nobody waits, and no picture changes while somebody reads it. The page finds everything in a block of
//! words at a fixed address. Its layout is a contract with the page: change it on both sides, with [`VERSION`].

use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::time::Duration;

use bareapk_control::{Beat, Bounds, FrameView};
use parking_lot::Mutex;

const VERSION: i32 = 1;
/// In `middle`: the page has not taken the picture.
const FRESH: i32 = 4;
const PIXEL: usize = 4;
/// A page that has not said a refresh for so long does not draw now.
const PATIENCE: i64 = 1_000_000_000;

/// What the page knows. It reads and writes the words with the atomic operations of its language.
#[repr(C, align(64))]
struct Words {
    version: AtomicI32,
    /// Grows with each picture.
    count: AtomicI32,
    /// The number of a buffer, and [`FRESH`].
    middle: AtomicI32,
    /// Not 0 while somebody sees the pictures. The page writes it.
    looks: AtomicI32,
    /// Nanoseconds between two refreshes, or 0. The page writes it.
    interval: AtomicI32,
    unused: AtomicI32,
    /// The time of the last refresh on the monotonic clock. The page writes it.
    beat: AtomicI64,
    more: [AtomicI32; 8],
    /// Address, width, height, stride, and the bounds of what is new since the last picture that the page took.
    buffers: [[AtomicI32; 8]; 3],
}

pub struct Screen {
    words: Words,
    writer: Mutex<Writer>,
}

struct Writer {
    size: (u32, u32),
    buffers: [Buffer; 3],
    /// The buffer that belongs to the engine.
    own: usize,
    /// What is new in the picture in the middle.
    middle: Bounds,
}

struct Buffer {
    pixels: Vec<u8>,
    /// The part that is older than the last picture.
    stale: Bounds,
}

const NOTHING: Bounds = Bounds { left: 0, top: 0, right: 0, bottom: 0 };

/// The pictures of this program.
#[cfg(target_os = "wasi")]
pub static SCREEN: Screen = Screen::new();

/// The address of the words, for the page.
#[cfg(target_os = "wasi")]
#[unsafe(no_mangle)]
extern "C" fn bareapk_screen() -> *const i32 {
    (&raw const SCREEN.words).cast()
}

impl Screen {
    const fn new() -> Self {
        let words = Words {
            version: AtomicI32::new(VERSION),
            count: AtomicI32::new(0),
            middle: AtomicI32::new(1),
            looks: AtomicI32::new(1),
            interval: AtomicI32::new(0),
            unused: AtomicI32::new(0),
            beat: AtomicI64::new(0),
            more: [const { AtomicI32::new(0) }; 8],
            buffers: [const { [const { AtomicI32::new(0) }; 8] }; 3],
        };
        let buffers = [const { Buffer { pixels: Vec::new(), stale: NOTHING } }; 3];
        let writer = Writer { size: (0, 0), buffers, own: 0, middle: NOTHING };
        Screen { words, writer: Mutex::new(writer) }
    }

    /// Gives the page a picture. A frame whose pixels do not fit its size gives none.
    pub fn present(&self, frame: FrameView<'_>) {
        if !frame.is_complete() {
            return;
        }
        let mut writer = self.writer.lock();
        let writer = &mut *writer;
        let all = frame.all();
        let mut new = both(frame.damage, all);
        let size = (frame.width, frame.height);
        if writer.size != size {
            writer.size = size;
            new = all;
        }
        if new.is_empty() {
            return;
        }
        for buffer in &mut writer.buffers {
            buffer.stale = buffer.stale.union(new);
        }
        let own = writer.own;
        writer.buffers[own].take(&frame, all);
        // When the page takes that picture right now, it gets this part twice, which is only more work.
        if self.words.middle.load(Ordering::Acquire) & FRESH != 0 {
            new = both(writer.middle.union(new), all);
        }
        let row = size.0 as usize * PIXEL;
        let address = writer.buffers[own].pixels.as_ptr().addr();
        let values = [
            address as i32,
            size.0 as i32,
            size.1 as i32,
            row as i32,
            new.left,
            new.top,
            new.right,
            new.bottom,
        ];
        for (word, value) in self.words.buffers[own].iter().zip(values) {
            word.store(value, Ordering::Relaxed);
        }
        writer.middle = new;
        let before = self.words.middle.swap(own as i32 | FRESH, Ordering::AcqRel);
        writer.own = (before & !FRESH) as usize;
        self.words.count.fetch_add(1, Ordering::Release);
    }

    /// Whether somebody sees the pictures.
    pub fn looks(&self) -> bool {
        self.words.looks.load(Ordering::Relaxed) != 0
    }

    /// The next refresh of the page. None when the page does not say them.
    #[cfg(target_os = "wasi")]
    pub fn beat(&self) -> Option<Beat> {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the place for the answer is valid.
        (unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) } == 0)
            .then(|| self.beat_after(now.tv_sec * 1_000_000_000 + i64::from(now.tv_nsec)))?
    }

    fn beat_after(&self, now: i64) -> Option<Beat> {
        let interval = i64::from(self.words.interval.load(Ordering::Relaxed));
        let since = now - self.words.beat.load(Ordering::Relaxed);
        // The page can write a new time after `now` was read.
        if interval <= 0 || !(-interval..PATIENCE).contains(&since) {
            return None;
        }
        let until = (interval - since.rem_euclid(interval)) as u64;
        Some(Beat { until: Duration::from_nanos(until), interval: Duration::from_nanos(interval as u64) })
    }
}

impl Buffer {
    /// Copies what this buffer has missed.
    fn take(&mut self, frame: &FrameView<'_>, all: Bounds) {
        let row = frame.width as usize * PIXEL;
        let size = row * frame.height as usize;
        if self.pixels.len() != size {
            // The old pixels go first, because two large pictures need more memory than one.
            self.pixels = Vec::new();
            self.pixels = vec![0; size];
            self.stale = all;
        }
        let part = both(std::mem::replace(&mut self.stale, NOTHING), all);
        let columns = part.left as usize * PIXEL..part.right as usize * PIXEL;
        let from = frame.pixels.chunks(frame.stride);
        let rows = self.pixels.chunks_exact_mut(row).zip(from).take(part.bottom as usize);
        for (to, from) in rows.skip(part.top as usize) {
            to[columns.clone()].copy_from_slice(&from[columns.clone()]);
        }
    }
}

/// The part that both have.
fn both(a: Bounds, b: Bounds) -> Bounds {
    let part = Bounds {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    if part.is_empty() { NOTHING } else { part }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page that copies only what is new.
    struct Page<'a> {
        screen: &'a Screen,
        mine: i32,
        size: (i32, i32),
        pixels: Vec<u8>,
    }

    impl<'a> Page<'a> {
        fn new(screen: &'a Screen) -> Self {
            Page { screen, mine: 2, size: (0, 0), pixels: Vec::new() }
        }

        /// False when there is nothing new.
        fn refresh(&mut self) -> bool {
            let words = &self.screen.words;
            if words.middle.load(Ordering::Acquire) & FRESH == 0 {
                return false;
            }
            self.mine = words.middle.swap(self.mine, Ordering::AcqRel) & !FRESH;
            let [_, width, height, stride, left, top, right, bottom] =
                words.buffers[self.mine as usize].each_ref().map(|word| word.load(Ordering::Relaxed));
            if self.size != (width, height) {
                self.size = (width, height);
                self.pixels = vec![0; (width * height) as usize * PIXEL];
                assert_eq!([left, top, right, bottom], [0, 0, width, height], "a new size is new everywhere");
            }
            // The address has only 32 bits, so a test on another system takes the pointer. The writer does not touch this buffer.
            let from = self.screen.writer.lock().buffers[self.mine as usize].pixels.as_ptr();
            for y in top..bottom {
                let at = (y * stride + left * PIXEL as i32) as usize;
                let len = (right - left) as usize * PIXEL;
                // SAFETY: the buffer belongs to the page until the next exchange, and the part lies in it.
                let row = unsafe { std::slice::from_raw_parts(from.add(at), len) };
                self.pixels[at..at + len].copy_from_slice(row);
            }
            true
        }

        fn number(&self) -> u32 {
            u32::from_le_bytes(self.pixels[..PIXEL].try_into().unwrap())
        }
    }

    /// An app that changes a part of its picture in each step. The first pixel has the number of the picture.
    struct App {
        size: (u32, u32),
        number: u32,
        pixels: Vec<u8>,
    }

    impl App {
        const GAP: usize = 12;

        fn new(size: (u32, u32), number: u32) -> Self {
            let mut app = App { size, number, pixels: Vec::new() };
            app.pixels = vec![9; app.stride() * size.1 as usize];
            app.sign();
            app
        }

        fn stride(&self) -> usize {
            self.size.0 as usize * PIXEL + Self::GAP
        }

        fn sign(&mut self) {
            self.pixels[..PIXEL].copy_from_slice(&self.number.to_le_bytes());
        }

        fn step(&mut self) -> Bounds {
            self.number += 1;
            let n = self.number;
            let (right, bottom) = (n * 7 % self.size.0 + 1, n * 5 % self.size.1 + 1);
            let stride = self.stride();
            for y in 0..bottom as usize {
                self.pixels[y * stride..][..right as usize * PIXEL].fill(n as u8);
            }
            self.sign();
            Bounds { left: 0, top: 0, right: right as i32, bottom: bottom as i32 }
        }

        fn show(&self, screen: &Screen, damage: Bounds) {
            let whole = FrameView::new(self.size.0, self.size.1, self.stride(), &self.pixels);
            screen.present(FrameView { damage, ..whole });
        }

        fn rows(&self) -> Vec<u8> {
            let row = self.size.0 as usize * PIXEL;
            self.pixels.chunks(self.stride()).flat_map(|line| &line[..row]).copied().collect()
        }
    }

    #[test]
    fn the_layout_is_that_of_the_page() {
        let place = std::mem::offset_of!(Words, middle);
        assert_eq!((place, std::mem::offset_of!(Words, beat), std::mem::align_of::<Words>()), (8, 24, 64));
        assert_eq!((std::mem::offset_of!(Words, buffers), std::mem::size_of::<Words>()), (64, 192));
    }

    #[test]
    fn a_page_that_misses_pictures_has_the_right_one() {
        let screen = Screen::new();
        let mut page = Page::new(&screen);
        assert!(screen.looks() && !page.refresh(), "nothing before the first picture");
        let mut number = 0;
        for size in [(31, 17), (8, 40), (31, 17)] {
            let mut app = App::new(size, number);
            app.show(&screen, NOTHING);
            for round in 0..60 {
                // Between none and four pictures for each refresh.
                for _ in 0..round * 3 % 5 {
                    let damage = app.step();
                    app.show(&screen, damage);
                    number = app.number;
                }
                if page.refresh() {
                    assert_eq!((page.number(), &page.pixels), (app.number, &app.rows()), "round {round}");
                }
            }
        }
        assert!(!page.refresh(), "each picture comes once");
    }

    #[test]
    fn threads_never_see_half_a_picture() {
        const LAST: u32 = 3000;
        let screen = Screen::new();
        let size = (37, 23);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut app = App::new(size, 0);
                app.show(&screen, NOTHING);
                while app.number < LAST {
                    let damage = app.step();
                    app.show(&screen, damage);
                }
            });
            let mut page = Page::new(&screen);
            let mut app = App::new(size, 0);
            while page.size == (0, 0) || page.number() < LAST {
                if page.refresh() {
                    while app.number < page.number() {
                        app.step();
                    }
                    assert_eq!(page.pixels, app.rows(), "picture {}", app.number);
                }
                std::hint::spin_loop();
            }
        });
    }

    #[test]
    fn broken_frames_give_no_picture() {
        let screen = Screen::new();
        screen.present(FrameView::new(10, 10, 40, &[0; 399]));
        screen.present(FrameView::new(0, 10, 40, &[0; 400]));
        assert_eq!(screen.words.count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_beat_is_that_of_the_page() {
        let screen = Screen::new();
        assert_eq!(screen.beat_after(5), None);
        screen.words.interval.store(16_000_000, Ordering::Relaxed);
        screen.words.beat.store(1_000_000_000, Ordering::Relaxed);
        let until = |now| screen.beat_after(now).map(|beat| beat.until.as_nanos());
        assert_eq!(until(1_000_000_000), Some(16_000_000));
        assert_eq!(until(1_005_000_000), Some(11_000_000));
        assert_eq!(until(1_037_000_000), Some(11_000_000), "a refresh that came late");
        assert_eq!(until(999_999_000), Some(1000), "the page was faster than the reader of the clock");
        assert_eq!(until(3_000_000_000), None, "the page stands still");
    }
}
