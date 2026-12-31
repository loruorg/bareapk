//! A runtime that sleeps. When nothing happens for some time, all threads stand still outside of managed code. Then the
//! runtime packs its changed pages, and the world stays stopped as for a collection. The first thread that wants to go on
//! wakes the others. The pages come back when somebody touches them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use bareapk_mem::{Cold, Contents};
use bareapk_os::fault;

use crate::thread::Stopped;
use crate::{Env, Vm};

type OnWake = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub(crate) struct Sleep {
    asleep: AtomicBool,
    /// Held while the runtime falls asleep or wakes up.
    turn: Mutex<Option<OnWake>>,
    cold: OnceLock<Option<Cold>>,
    pub lent: Lent,
    /// How many threads outside of the runtime work with its memory. See [`Vm::stay_awake`].
    helpers: Arc<AtomicUsize>,
}

/// The runtime does not fall asleep while this exists.
pub(crate) struct Awake(Arc<AtomicUsize>);

impl Drop for Awake {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Release);
    }
}

/// Arrays whose address somebody outside of the runtime got: a direct buffer, or code of the app. The kernel can write there
/// at any time, and such a write would not wake the runtime.
#[derive(Default)]
pub(crate) struct Lent {
    /// Length by offset, in bytes.
    arrays: Mutex<HashMap<u32, u32>>,
    /// The last ones, because code of an app asks for the same few arrays all the time.
    recent: [AtomicU64; 16],
}

/// The threads have this time to stop. A runtime that works does not sleep.
const LIMIT: Duration = Duration::from_millis(5);
/// The time between two steps of [`Vm::pack_in_steps`], which is longer than one picture takes.
const PAUSE: Duration = Duration::from_millis(20);
/// With more arrays than this, those that are gone leave the list.
const MANY: usize = 1024;

fn locked<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sleep {
    pub fn is_asleep(&self) -> bool {
        self.asleep.load(SeqCst)
    }
}

impl Env {
    /// Notes that code outside of the runtime gets the address of these bytes of an object.
    pub fn lend(&self, data: *const u8, bytes: usize) {
        let (vm, offset) = (self.vm(), self.vm().space().offset_of(data));
        let lent = &vm.sleep.lent;
        let entry = u64::from(offset) << 32 | bytes as u64;
        let place = &lent.recent[(offset >> 3) as usize % lent.recent.len()];
        if place.load(Relaxed) == entry {
            return;
        }
        let mut arrays = locked(&lent.arrays);
        if arrays.len() >= MANY && arrays.len().is_power_of_two() {
            arrays.retain(|offset, _| vm.heap().find_object(*offset).is_some());
        }
        arrays.insert(offset, bytes as u32);
        // Its pages stay as they are from now on.
        vm.bring_back(data, bytes);
        place.store(entry, Relaxed);
    }
}

impl Vm {
    /// Whether [`sleep`](Self::sleep) can do anything on this system.
    pub const CAN_SLEEP: bool =
        cfg!(any(target_os = "linux", target_os = "android", target_vendor = "apple", windows));

    /// Packs the memory of the runtime until a thread wants to run managed code. `on_wake` runs on that thread, before it
    /// goes on. Returns the bytes before and after, or `None` when nothing was packed.
    pub fn sleep(&self, on_wake: impl FnOnce() + Send + 'static) -> Option<(usize, usize)> {
        let mut turn = locked(&self.sleep.turn);
        if self.sleep.is_asleep() {
            return None;
        }
        // Somebody else who stops the world has work to do.
        let world = self.threads.world.try_lock().ok()?;
        let stopped = self.stop_world_soon(world, LIMIT)?;
        let packed = self.pack(&stopped)?;
        *turn = Some(Box::new(on_wake));
        stopped.stay(|| self.sleep.asleep.store(true, SeqCst));
        Some(packed)
    }

    /// Packs the changed pages while the world stands still. [`unpack`](Self::unpack) comes before it goes on.
    pub(crate) fn pack(&self, _: &Stopped<'_>) -> Option<(usize, usize)> {
        // A collection marks objects while the threads of the app stand still for somebody else.
        let _turn = self.gc_turn.try_lock().ok()?;
        if self.has_helpers() {
            return None;
        }
        let cold = self.cold_or_new()?;
        // Where a page of an image does not become that of the file again, the images stay as they are.
        let (own, images) = if bareapk_mem::COMES_ALONE {
            (self.space().usable_parts(&cold.packed()), Some(self.space().images()))
        } else {
            (self.parts_without_images(cold), None)
        };
        let mut parts = without(own, &self.sleep.lent.pages(self));
        parts.extend(self.natives().pages());
        let mapped = images.as_ref().map_or(&[][..], |images| &images[..]);
        let contents = Contents { parts, mapped, dead: &self.heap().dead_parts() };
        // SAFETY: all threads are outside of managed code, and stay there. Pages with bytes that the kernel can know are left
        // out. The handler above gets the faults of all others.
        unsafe { cold.close(contents) }
    }

    /// Takes the pages of the start image that this session has not changed out of its memory. They come back from the file. The
    /// threads stand still for a moment. Nothing happens when one of them works.
    pub fn release_image(&self) {
        let _turn = locked(&self.sleep.turn);
        if self.sleep.is_asleep() {
            return;
        }
        // A collection writes to the pages while the threads of the app work.
        if let Ok(_turn) = self.gc_turn.try_lock()
            && let Ok(world) = self.threads.world.try_lock()
            && let Some(_stopped) = self.stop_world_soon(world, LIMIT)
            && !self.has_helpers()
        {
            let packed = self.cold().map(Cold::packed).unwrap_or_default();
            let parts = without(self.space().usable_parts(&packed), &self.sleep.lent.pages(self));
            // SAFETY: no thread runs managed code, no helper works, and pages that the kernel can write to are
            // left out.
            unsafe { bareapk_mem::release_unchanged(&parts) };
        }
    }

    /// Whether threads that no stop reaches use memory of the runtime. Only attached threads give them work, so the answer stays
    /// the same while those stand still.
    fn has_helpers(&self) -> bool {
        self.compiler.get().is_some_and(|compiler| compiler.is_at_work())
            || self.sleep.helpers.load(Acquire) > 0
    }

    /// For a thread that uses memory of the runtime without being attached. An attached thread calls this for it.
    pub(crate) fn stay_awake(&self) -> Awake {
        self.sleep.helpers.fetch_add(1, Relaxed);
        Awake(self.sleep.helpers.clone())
    }

    /// Packs memory of a runtime that never sleeps, because its app works all the time. The threads stand still for a moment again
    /// and again, and what they use comes back at once. Returns the bytes before and after.
    pub fn pack_in_steps(&self) -> (usize, usize) {
        let mut sizes = (0, 0);
        let Some(cold) = self.cold_or_new() else { return sizes };
        if !bareapk_mem::COMES_ALONE {
            return sizes;
        }
        for place in bareapk_mem::changed_places(&self.parts_without_images(cold)) {
            std::thread::sleep(PAUSE);
            let _turn = locked(&self.sleep.turn);
            if self.sleep.is_asleep() {
                break;
            }
            if let Ok(_turn) = self.gc_turn.try_lock()
                && let Ok(world) = self.threads.world.try_lock()
                && let Some(_stopped) = self.stop_world_soon(world, LIMIT)
                && !self.has_helpers()
            {
                // Only now the heap says which arrays are still there.
                let parts = without(self.parts_without_images(cold), &self.sleep.lent.pages(self));
                let contents = Contents { parts, mapped: &[], dead: &[] };
                // SAFETY: as in `pack`. The threads go on after this, and get their pages back from the handler.
                if let Some((before, after)) = unsafe { cold.pack(&contents, place, || true) } {
                    sizes = (sizes.0 + before, sizes.1 + after);
                }
            }
        }
        sizes
    }

    /// The usable memory without the images, because their pages would come back when the threads go on. An app can map another
    /// one at any time, so this is asked anew each time.
    fn parts_without_images(&self, cold: &Cold) -> Vec<(usize, usize)> {
        let page = bareapk_mem::page_size();
        let images = self.space().images();
        let ends = |(at, len, _): &(usize, usize, u64)| (*at, (at + len).next_multiple_of(page));
        let mut images: Vec<_> = images.iter().flat_map(|image| image.parts.iter().map(ends)).collect();
        images.sort_unstable();
        without(self.space().usable_parts(&cold.packed()), &images)
    }

    fn cold_or_new(&self) -> Option<&Cold> {
        let new = || {
            fault::watch_packed_memory();
            Cold::new()
        };
        self.sleep.cold.get_or_init(new).as_ref()
    }

    fn cold(&self) -> Option<&Cold> {
        self.sleep.cold.get()?.as_ref()
    }

    /// Lets threads use the memory that [`pack`](Self::pack) has packed. It comes back piece by piece when they do.
    pub(crate) fn unpack(&self) {
        if let Some(cold) = self.cold() {
            cold.open();
        }
    }

    /// Brings memory back whose address goes to the system. The system gets no fault that the runtime could answer, only an
    /// error.
    #[inline]
    pub(crate) fn bring_back(&self, start: *const u8, len: usize) {
        if let Some(cold) = self.cold() {
            cold.bring_back(start as usize, len);
        }
    }

    /// Brings everything back, for a runtime that ends.
    pub(crate) fn bring_all_back(&self) {
        self.bring_back(std::ptr::null(), usize::MAX);
    }

    /// Frees packed bytes that nobody needs any more. For an app that works again.
    pub fn forget_sleep(&self) {
        if let Some(cold) = self.cold() {
            cold.forget();
        }
    }

    /// Packs what is still packed a second time, which takes time and saves another quarter. For an app that rests for long.
    pub fn squeeze(&self) {
        if let Some(cold) = self.cold() {
            cold.squeeze();
        }
    }

    /// Whether the runtime sleeps and its memory is packed.
    pub fn is_packed(&self) -> bool {
        self.cold().is_some_and(Cold::is_closed)
    }

    /// How often code in this process has touched the memory of a runtime that sleeps. It works, but it is a mistake: code
    /// outside of managed state has no business there.
    pub fn sleep_faults() -> usize {
        fault::uses_of_closed_memory().0
    }

    /// How far the instruction of the last such mistake lies behind this function, for `nm` or a debugger.
    #[inline(never)]
    pub fn last_sleep_fault() -> usize {
        fault::uses_of_closed_memory().1.wrapping_sub(Vm::last_sleep_fault as *const () as usize)
    }

    /// Ends the sleep, if there is one. Whoever wants to stop the world calls this first.
    pub(crate) fn wake(&self) {
        if !self.sleep.is_asleep() {
            return;
        }
        let mut turn = locked(&self.sleep.turn);
        if !self.sleep.is_asleep() {
            return;
        }
        self.unpack();
        self.threads.go_on(|| self.sleep.asleep.store(false, SeqCst));
        let on_wake = turn.take();
        drop(turn);
        if let Some(on_wake) = on_wake {
            on_wake();
        }
    }
}

impl Lent {
    /// The pages of the arrays that are still there, in order: start and end.
    fn pages(&self, vm: &Vm) -> Vec<(usize, usize)> {
        let page = bareapk_mem::page_size();
        let mut arrays = locked(&self.arrays);
        arrays.retain(|offset, _| vm.heap().find_object(*offset).is_some());
        // An entry here would hide that its array has left the list.
        self.recent.iter().for_each(|place| place.store(0, Relaxed));
        let pages = arrays.iter().map(|(offset, len)| {
            let start = vm.space().at(*offset) as usize;
            (start / page * page, (start + *len as usize).next_multiple_of(page))
        });
        let mut pages: Vec<_> = pages.collect();
        pages.sort_unstable();
        pages
    }
}

/// Parts, as start and length, without some pages, as start and end. Both are in order.
fn without(parts: Vec<(usize, usize)>, holes: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(parts.len() + holes.len());
    for (start, len) in parts {
        let (mut from, end) = (start, start + len);
        for &(low, high) in holes.iter().filter(|h| h.0 < end && h.1 > start) {
            if low > from {
                out.push((from, low - from));
            }
            from = from.max(high);
        }
        if from < end {
            out.push((from, end - from));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::without;

    #[test]
    fn holes_cut_parts() {
        let parts = || vec![(10, 10), (30, 10)];
        assert_eq!(without(parts(), &[]), parts());
        assert_eq!(without(parts(), &[(0, 12), (11, 13), (15, 16), (19, 31)]), [(13, 2), (16, 3), (31, 9)]);
        assert_eq!(without(parts(), &[(10, 20), (25, 26), (39, 50)]), [(30, 9)]);
        assert_eq!(without(parts(), &[(0, 100)]), []);
    }
}
