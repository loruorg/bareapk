//! What the app keeps while the device behind it changes.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::{Mutex, RwLock};

use crate::device::{Counter, Description, Device, Fence, OutOfMemory, Program, Region, Texture};
use crate::glsl::link::Linked;

/// A picture of the device that works now.
pub struct Picture {
    description: Description,
    now: RwLock<Arc<dyn Texture>>,
    /// The app does not need the pixels, or has never written any.
    given_up: AtomicBool,
}

impl Picture {
    pub fn new(now: Arc<dyn Texture>) -> Self {
        let description = now.description().clone();
        Self { description, now: RwLock::new(now), given_up: AtomicBool::new(true) }
    }

    /// Notes that somebody writes into the picture, or that nobody needs it any more.
    pub fn give_up(&self, given_up: bool) {
        self.given_up.store(given_up, Ordering::Relaxed);
    }

    /// Whether [`Self::take`] loses nothing. The samples of a pixel cannot be written to another device.
    pub fn can_move(&self) -> bool {
        self.description.samples <= 1 || self.given_up.load(Ordering::Relaxed)
    }

    /// A picture like this one on another device.
    pub fn like(&self, device: &dyn Device) -> Result<Arc<dyn Texture>, OutOfMemory> {
        device.texture(self.description.clone())
    }

    /// Lets another picture stand for this one, and gives it the pixels.
    pub fn take(&self, new: Arc<dyn Texture>) {
        let mut now = self.now.write();
        if self.description.samples <= 1 && !self.given_up.load(Ordering::Relaxed) {
            for level in 0..self.description.levels.max(1) {
                let region = Region { level, at: [0; 3], size: self.description.size(level) };
                new.write(region, &now.read(region));
            }
        }
        *now = new;
    }
}

impl Picture {
    /// Lets another picture stand for this one, whose pixels are lost.
    pub fn lose(&self, new: Arc<dyn Texture>) {
        *self.now.write() = new;
        self.give_up(true);
    }
}

impl Texture for Picture {
    fn description(&self) -> &Description {
        &self.description
    }

    // Each call holds the lock, so that a move waits for it. No thread may take the lock of a picture twice: a move that waits
    // between the two would stop both.

    fn write(&self, region: Region, data: &[u8]) {
        self.give_up(false);
        self.now.read().write(region, data);
    }

    fn read(&self, region: Region) -> Vec<u8> {
        self.now.read().read(region)
    }

    fn copy(&self, to: Region, from: &Arc<dyn Texture>, at: Region) {
        self.give_up(false);
        let now = self.now.read();
        match picture(from) {
            Some(from) if std::ptr::eq(from, self) => now.copy(to, &now, at),
            Some(from) => now.copy(to, &from.now.read(), at),
            None => now.copy(to, from, at),
        }
    }

    fn look(&self, opaque: bool, see: &mut dyn FnMut(&[u8], usize)) {
        self.now.read().look(opaque, see);
    }

    fn make_levels(&self, first: u32, last: u32) {
        self.now.read().make_levels(first, last);
    }
}

pub fn picture(texture: &Arc<dyn Texture>) -> Option<&Picture> {
    let any: &dyn Any = &**texture;
    any.downcast_ref()
}

/// The picture of the device that works now, behind one that can move.
pub fn of_device(texture: &Arc<dyn Texture>) -> Arc<dyn Texture> {
    picture(texture).map_or_else(|| texture.clone(), |p| p.now.read().clone())
}

/// A program. A device makes its own when a draw needs it.
pub struct AnyProgram {
    linked: Arc<Linked>,
    now: Mutex<Option<Arc<dyn Program>>>,
}

impl AnyProgram {
    pub fn new(now: Arc<dyn Program>) -> Self {
        Self { linked: now.linked().clone(), now: Mutex::new(Some(now)) }
    }

    pub fn forget(&self) {
        *self.now.lock() = None;
    }
}

impl Program for AnyProgram {
    fn linked(&self) -> &Arc<Linked> {
        &self.linked
    }
}

pub fn program_on(program: &Arc<dyn Program>, device: &dyn Device) -> Result<Arc<dyn Program>, String> {
    let any: &dyn Any = &**program;
    let Some(own) = any.downcast_ref::<AnyProgram>() else { return Ok(program.clone()) };
    let mut now = own.now.lock();
    if let Some(known) = &*now {
        return Ok(known.clone());
    }
    Ok(now.insert(device.program(own.linked.clone())?).clone())
}

/// A counter with what earlier devices have counted.
#[derive(Default)]
pub struct AnyCounter {
    before: AtomicU64,
    now: Mutex<Option<Arc<dyn Counter>>>,
}

impl AnyCounter {
    /// Waits for the count of this device.
    pub fn finish(&self) {
        if let Some(count) = self.now.lock().take().and_then(|now| now.result(true)) {
            self.before.fetch_add(count, Ordering::Relaxed);
        }
    }
}

impl AnyCounter {
    /// The device is gone with its count.
    pub fn lose(&self) {
        *self.now.lock() = None;
    }
}

impl Counter for AnyCounter {
    fn result(&self, wait: bool) -> Option<u64> {
        let now = self.now.lock();
        let more = now.as_ref().map_or(Some(0), |now| now.result(wait))?;
        Some(self.before.load(Ordering::Relaxed) + more)
    }
}

pub fn counter_on(counter: &Arc<dyn Counter>, device: &dyn Device) -> Arc<dyn Counter> {
    let any: &dyn Any = &**counter;
    match any.downcast_ref::<AnyCounter>() {
        Some(own) => own.now.lock().get_or_insert_with(|| device.counter()).clone(),
        None => counter.clone(),
    }
}

/// A fence of a device that can go.
pub struct AnyFence(Mutex<Option<Arc<dyn Fence>>>);

impl AnyFence {
    pub fn new(now: Arc<dyn Fence>) -> Self {
        Self(Mutex::new(Some(now)))
    }

    /// The device has done all its work.
    pub fn finish(&self) {
        *self.0.lock() = None;
    }
}

impl Fence for AnyFence {
    fn wait(&self, nanos: u64) -> bool {
        // The lock is free while this waits.
        let now = self.0.lock().clone();
        now.is_none_or(|now| now.wait(nanos))
    }
}
