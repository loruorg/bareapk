//! Unpacks the pictures that the browser sends. Only the newest one of a page counts.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::{Condvar, Mutex};

use super::page::Core;

/// A thread without work for so long ends.
const REST: Duration = Duration::from_secs(5);

/// A packed picture, with the part of the document that it shows, in pixels.
pub struct Packed {
    pub page: Weak<Core>,
    /// Base64 of a PNG or JPEG file.
    pub file: String,
    pub at: (i32, i32),
    /// The page looked so then, or later if the picture was asked for.
    pub taken: Instant,
    /// Number for the answer that lets the browser send the next one. None for one that was asked for.
    pub number: Option<i64>,
}

#[derive(Default)]
struct Waiting {
    pictures: Vec<Packed>,
    /// Pages whose pictures need a look, and when.
    moving: Vec<(Weak<Core>, Instant)>,
    has_thread: bool,
}

#[derive(Default)]
pub struct Decoder(Arc<(Mutex<Waiting>, Condvar)>);

impl Decoder {
    pub fn add(&self, new: Packed) {
        self.change(|waiting| waiting.pictures.push(new));
    }

    /// Looks after the pictures of a page at a time.
    pub fn look_at(&self, page: Weak<Core>, when: Instant) {
        self.change(|waiting| {
            waiting.moving.retain(|(p, _)| !p.ptr_eq(&page));
            waiting.moving.push((page, when));
        });
    }

    fn change(&self, change: impl FnOnce(&mut Waiting)) {
        let mut waiting = self.0.0.lock();
        change(&mut waiting);
        self.0.1.notify_one();
        if !waiting.has_thread {
            let own = self.0.clone();
            let thread = std::thread::Builder::new().name("web-picture".into()).stack_size(1 << 20);
            waiting.has_thread = thread.spawn(move || run(&own)).is_ok();
        }
    }
}

fn run((waiting, more): &(Mutex<Waiting>, Condvar)) {
    loop {
        let (next, due) = {
            let mut own = waiting.lock();
            let rest = Instant::now() + REST;
            loop {
                let now = Instant::now();
                if !own.pictures.is_empty() || own.moving.iter().any(|(_, at)| *at <= now) {
                    break;
                }
                if now >= rest && own.moving.is_empty() {
                    own.has_thread = false;
                    return;
                }
                let end = own.moving.iter().map(|(_, at)| *at).min().unwrap_or(rest);
                more.wait_until(&mut own, end);
            }
            let now = Instant::now();
            let due: Vec<_> = own.moving.extract_if(.., |(_, at)| *at <= now).collect();
            ((!own.pictures.is_empty()).then(|| own.pictures.remove(0)), due)
        };
        for (page, _) in due {
            if let Some(again) = page.upgrade().and_then(|p| p.settle_picture()) {
                waiting.lock().moving.push((page, again));
            }
        }
        let Some(next) = next else { continue };
        let Some(page) = next.page.upgrade() else { continue };
        if !page.watches(&next) {
            let file = BASE64_STANDARD.decode(&next.file).ok();
            let bitmap = file.and_then(|file| bareapk_gfx::picture::decode_moving(&file));
            page.show(bitmap, next.at, next.taken, next.number);
        }
        if let Some(at) = page.settle_picture() {
            let mut own = waiting.lock();
            own.moving.retain(|(p, _)| !p.ptr_eq(&next.page));
            own.moving.push((next.page, at));
        }
    }
}
