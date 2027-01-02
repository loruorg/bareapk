//! Rust values behind `long` fields of Java objects.

use std::any::{TypeId, type_name};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::registry::{Arg, Ret};
use crate::{Env, Thrown};

const CHUNK: usize = 128;
const CHUNKS: usize = 131_072;
/// What a value takes with everything that belongs to it, as far as nobody says more.
pub(crate) const BYTES: usize = 256;
/// The state of an entry: the generation in the upper half, a bit for "freed", a bit for "has no value", and the number
/// of users.
const DEAD: u64 = 1 << 31;
const EMPTY: u64 = 1 << 30;
const PINS: u64 = EMPTY - 1;

struct Entry {
    state: AtomicU64,
    value: UnsafeCell<Option<Stored>>,
}

struct Stored {
    kind: &'static Kind,
    data: *mut (),
}

/// What all values of one type have in common.
struct Kind {
    ty: TypeId,
    name: fn() -> &'static str,
    drop: unsafe fn(*mut ()),
}

struct Of<T>(PhantomData<T>);

impl<T: Send + Sync + 'static> Of<T> {
    const KIND: &'static Kind = &Kind { ty: TypeId::of::<T>(), name: type_name::<T>, drop: Self::drop_box };

    unsafe fn drop_box(p: *mut ()) {
        // SAFETY: `p` came from `Box::into_raw` with this type.
        drop(unsafe { Box::from_raw(p.cast::<T>()) });
    }
}

type Chunk = [Entry; CHUNK];

/// All peers of a runtime.
pub(crate) struct Peers {
    chunks: Box<[AtomicPtr<Chunk>]>,
    free: Mutex<Free>,
    /// New values get numbers in the upper half. The maker of a start image uses that for values that no session has, so that
    /// all others have the numbers that they get in a session.
    apart: AtomicBool,
    /// How many values there are.
    count: AtomicUsize,
    held: Mutex<Held>,
}

/// Numbers that threads work with although the Java object is gone. Java code reads the number from a field, and then it needs the
/// object no more. So a collection can find a dead object right before the native method that gets its number.
#[derive(Default)]
struct Held {
    /// What was on a stack at the last collection.
    seen: Vec<i64>,
    /// Values of dead objects that could not go for that reason.
    late: Vec<i64>,
}

/// Where new values go.
struct Free {
    halves: [Half; 2],
    /// The number that the next value has to get.
    wanted: Option<i64>,
}

struct Half {
    /// Places that were used before.
    again: Vec<u32>,
    /// The first place that was never used.
    next: u32,
}

/// The first number of the upper half.
const UPPER: u32 = (CHUNK * CHUNKS / 2) as u32;

// SAFETY: values are only reachable through entries with a pin count, and they are `Send` and `Sync`.
unsafe impl Send for Peers {}
// SAFETY: as above.
unsafe impl Sync for Peers {}

impl Default for Peers {
    fn default() -> Self {
        // Memory from the system has zeros without a write, so only the used part of the table exists.
        // SAFETY: zeros are null pointers.
        let chunks = unsafe { Box::new_zeroed_slice(CHUNKS).assume_init() };
        let half = |next| Half { again: Vec::new(), next };
        Peers {
            chunks,
            free: Mutex::new(Free { halves: [half(0), half(UPPER)], wanted: None }),
            apart: AtomicBool::new(false),
            count: AtomicUsize::new(0),
            held: Mutex::default(),
        }
    }
}

/// The place and the generation in a number. None for zero.
fn place(raw: i64) -> Option<(u32, u64)> {
    let raw = raw as u64;
    let index = ((raw & 0xffff_ffff) >> 4).checked_sub(1)? as u32;
    Some((index, raw >> 32))
}

impl Peers {
    fn entry(&self, index: u32) -> Option<&Entry> {
        let chunk = self.chunks.get(index as usize / CHUNK)?.load(Acquire);
        // SAFETY: chunks are never freed before the table.
        unsafe { chunk.as_ref() }.map(|c| &c[index as usize % CHUNK])
    }

    fn insert<T: Send + Sync + 'static>(&self, value: T) -> i64 {
        let stored = Stored { kind: Of::<T>::KIND, data: Box::into_raw(Box::new(value)).cast() };
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        let upper = usize::from(self.apart.load(Relaxed));
        let wanted = free.wanted.take().and_then(place);
        let half = &mut free.halves[upper];
        let index = match wanted {
            Some((index, generation)) => {
                while half.next <= index {
                    let Some(skipped) = self.add(half, upper) else { self.is_full(free) };
                    half.again.push(skipped);
                }
                half.again.retain(|i| *i != index);
                let e = self.entry(index).expect("the chunk was made above");
                e.state.store(generation << 32 | DEAD | EMPTY, Release);
                index
            }
            None => match half.again.pop().or_else(|| self.add(half, upper)) {
                Some(index) => index,
                None => self.is_full(free),
            },
        };
        drop(free);
        let e = self.entry(index).expect("the chunk was made above");
        // SAFETY: the entry is empty and not in the free list, so only this thread uses its value.
        unsafe { *e.value.get() = Some(stored) };
        self.count.fetch_add(1, Relaxed);
        let generation = e.state.fetch_and(!(DEAD | EMPTY), AcqRel) >> 32;
        // Aligned like an address, because some Java code takes low bits for its own use.
        (generation << 32 | u64::from(index + 1) << 4) as i64
    }

    fn is_full(&self, free: MutexGuard<'_, Free>) -> ! {
        drop(free);
        let kinds = self.kinds();
        let (name, count) = kinds.first().copied().unwrap_or_default();
        panic!("more than eight million native objects are alive, and {count} of them are {name}");
    }

    /// Makes a place that was never used. None if all are.
    fn add(&self, half: &mut Half, upper: usize) -> Option<u32> {
        let i = half.next;
        if i >= UPPER * (upper as u32 + 1) {
            return None;
        }
        if (i as usize).is_multiple_of(CHUNK) {
            let new =
                || Entry { state: AtomicU64::new(1 << 32 | DEAD | EMPTY), value: UnsafeCell::new(None) };
            let chunk: Box<Chunk> = Box::new(std::array::from_fn(|_| new()));
            self.chunks[i as usize / CHUNK].store(Box::into_raw(chunk), Release);
        }
        half.next += 1;
        Some(i)
    }

    /// The next value gets this number, which no value has. None ends the wish.
    pub fn want(&self, raw: Option<i64>) {
        self.free.lock().unwrap_or_else(|e| e.into_inner()).wanted = raw;
    }

    fn pin(&self, raw: i64) -> Option<(&Entry, &Stored)> {
        let (index, generation) = place(raw)?;
        let e = self.entry(index)?;
        let state = e.state.fetch_add(1, Acquire);
        if state >> 32 != generation || state & DEAD != 0 {
            self.unpin(e, index);
            return None;
        }
        // SAFETY: the entry is alive, and the pin keeps the value.
        unsafe { (*e.value.get()).as_ref() }.map(|s| (e, s))
    }

    fn unpin(&self, e: &Entry, index: u32) {
        let state = e.state.fetch_sub(1, AcqRel);
        if state & DEAD != 0 && state & PINS == 1 {
            self.finish(e, index);
        }
    }

    /// Drops the value of a dead entry that nobody uses, once.
    fn finish(&self, e: &Entry, index: u32) {
        let state = e.state.load(Acquire);
        if state & DEAD == 0 || state & (PINS | EMPTY) != 0 {
            return;
        }
        let next = ((state >> 32).wrapping_add(1) & 0x7fff_ffff).max(1) << 32 | DEAD | EMPTY;
        if e.state.compare_exchange(state, next, AcqRel, Relaxed).is_err() {
            return;
        }
        // SAFETY: the new generation makes all old names invalid, and only one thread gets here for each generation.
        let old = unsafe { (*e.value.get()).take() };
        if let Some(s) = old {
            // SAFETY: the value is dropped once, with the function for its type.
            unsafe { (s.kind.drop)(s.data) };
            self.count.fetch_sub(1, Relaxed);
            let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
            free.halves[usize::from(index >= UPPER)].again.push(index);
        }
    }

    /// Says where new values go, and gives what was said before.
    pub fn set_apart(&self, apart: bool) -> bool {
        self.apart.swap(apart, Relaxed)
    }

    /// True for the number of a value, also if that is gone.
    pub fn has_given(&self, raw: i64) -> bool {
        let known = place(raw).filter(|_| raw & 15 == 0).and_then(|(i, g)| Some((self.entry(i)?, g)));
        known.is_some_and(|(e, generation)| {
            let state = e.state.load(Acquire);
            // An empty place has the generation of its next value.
            let last = if state & EMPTY != 0 { (state >> 32) - 1 } else { state >> 32 };
            (1..=last).contains(&generation)
        })
    }

    /// How many values are alive.
    pub fn count(&self) -> usize {
        self.count.load(Relaxed)
    }

    /// The numbers of all values that are alive.
    pub fn alive(&self) -> Vec<i64> {
        let ends = self.free.lock().unwrap_or_else(|e| e.into_inner()).halves.each_ref().map(|h| h.next);
        let raw = |index: u32| {
            let state = self.entry(index)?.state.load(Acquire);
            (state & DEAD == 0).then(|| (state >> 32 << 32 | u64::from(index + 1) << 4) as i64)
        };
        (0..ends[0]).chain(UPPER..ends[1]).filter_map(raw).collect()
    }

    /// The types of the values that are alive and how many each one has, the largest number first.
    pub fn kinds(&self) -> Vec<(&'static str, usize)> {
        let mut counts = HashMap::<&'static str, usize>::new();
        for raw in self.alive() {
            if let (Some((e, stored)), Some((index, _))) = (self.pin(raw), place(raw)) {
                *counts.entry((stored.kind.name)()).or_default() += 1;
                self.unpin(e, index);
            }
        }
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_unstable_by_key(|(name, count)| (std::cmp::Reverse(*count), *name));
        counts
    }

    /// True for the number of a value that nobody has freed.
    pub fn is_alive(&self, raw: i64) -> bool {
        // Most words on a stack end here.
        if raw & 15 != 0 || raw >> 32 <= 0 {
            return false;
        }
        let known = place(raw).and_then(|(index, generation)| Some((self.entry(index)?, generation)));
        known.is_some_and(|(e, generation)| {
            let state = e.state.load(Acquire);
            state >> 32 == generation && state & DEAD == 0
        })
    }

    /// Each collection tells which numbers the stopped threads have.
    pub fn hold(&self, seen: Vec<i64>) {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).seen = seen;
    }

    /// Frees the value of a dead object, or leaves that to a later call while a thread has its number.
    pub fn free_unused(&self, raw: i64) {
        let mut due = vec![raw];
        {
            let Held { seen, late } = &mut *self.held.lock().unwrap_or_else(|e| e.into_inner());
            due.append(late);
            late.extend(due.extract_if(.., |raw| seen.contains(raw)));
        }
        due.into_iter().for_each(|raw| _ = self.free(raw));
    }

    fn free(&self, raw: i64) -> bool {
        let Some((e, _)) = self.pin(raw) else { return false };
        let first = e.state.fetch_or(DEAD, AcqRel) & DEAD == 0;
        self.unpin(e, (((raw as u64 & 0xffff_ffff) >> 4) - 1) as u32);
        first
    }
}

impl Drop for Peers {
    fn drop(&mut self) {
        for c in &self.chunks {
            let p = c.load(Relaxed);
            if !p.is_null() {
                // SAFETY: the chunk came from a box, and nobody uses the table any more.
                let chunk = unsafe { Box::from_raw(p) };
                for mut e in *chunk {
                    if let Some(s) = e.value.get_mut().take() {
                        // SAFETY: as in `finish`.
                        unsafe { (s.kind.drop)(s.data) };
                    }
                }
            }
        }
    }
}

/// A Rust value that belongs to a Java object, which keeps its name in a `long` field.
///
/// As an argument of a native function, a `Peer<T>` is checked: a zero throws `NullPointerException`, and a number
/// that is no longer valid or names another type throws `IllegalStateException`. The value stays alive while the
/// `Peer` exists, even if another thread frees it.
///
/// ```
/// use std::sync::Mutex;
/// use bareapk_vm::{Env, Peer, Registry};
///
/// struct Path { points: Mutex<Vec<(f32, f32)>> }
///
/// fn create(env: &Env) -> Peer<Path> { Peer::new(env, Path { points: Mutex::default() }) }
/// fn line_to(_: &Env, path: Peer<Path>, x: f32, y: f32) { path.points.lock().unwrap().push((x, y)); }
///
/// fn register(reg: &mut Registry) {
///     reg.class("com/example/Path")
///         .method("nCreate", "()J", create)
///         .method("nLineTo", "(JFF)V", line_to)
///         .method("nGetFinalizer", "()J", |env: &Env| Peer::<Path>::finalizer(env));
/// }
/// ```
pub struct Peer<T: Send + Sync + 'static> {
    peers: Arc<Peers>,
    raw: i64,
    value: *const T,
    _type: PhantomData<T>,
}

impl<T: Send + Sync + 'static> Peer<T> {
    /// Stores a value. It lives until [`free`](Self::free), or until its Java object is collected if the object has a
    /// `NativeAllocationRegistry` with [`finalizer`](Self::finalizer).
    pub fn new(env: &Env, value: T) -> Peer<T> {
        let peers = env.vm().peers.clone();
        let raw = peers.insert(value);
        env.vm().heap().note_native(BYTES);
        Self::pin(peers, raw).expect("the value was stored above")
    }

    fn pin(peers: Arc<Peers>, raw: i64) -> Option<Peer<T>> {
        let value = {
            let (entry, stored) = peers.pin(raw)?;
            if stored.kind.ty != TypeId::of::<T>() {
                peers.unpin(entry, ((raw as u64 & 0xffff_ffff) >> 4) as u32 - 1);
                return None;
            }
            stored.data.cast_const().cast::<T>()
        };
        Some(Peer { peers, raw, value, _type: PhantomData })
    }

    /// The value for a number that [`raw`](Self::raw) gave. None if it was freed or has another type.
    pub fn from_raw(env: &Env, raw: i64) -> Option<Peer<T>> {
        Self::pin(env.vm().peers.clone(), raw)
    }

    /// The same for code that runs on a thread without an environment.
    pub fn from_raw_in(vm: &crate::Vm, raw: i64) -> Option<Peer<T>> {
        Self::pin(vm.peers.clone(), raw)
    }

    /// The number for the `long` field. It is never zero.
    pub fn raw(&self) -> i64 {
        self.raw
    }

    /// Ends the life of the value. It is dropped after its last user is done.
    pub fn free(self) {
        self.peers.free(self.raw);
    }

    /// Gives the value to another one, which keeps the result: they end together. For values that Java code never frees,
    /// because a native object owns them on a phone.
    pub fn owned(&self) -> Owned {
        Owned { peers: Arc::downgrade(&self.peers), raw: self.raw }
    }

    /// The number of a function that frees values of any type, for `NativeAllocationRegistry` and other places where
    /// Java code expects the address of a native function.
    pub fn finalizer(_env: &Env) -> i64 {
        FREE_PEER
    }
}

/// The end of a value that belongs to another value, made with [`Peer::owned`].
#[derive(Debug)]
pub struct Owned {
    /// Weak, because the table has the value that keeps this.
    peers: Weak<Peers>,
    raw: i64,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(peers) = self.peers.upgrade() {
            peers.free(self.raw);
        }
    }
}

/// What [`Peer::finalizer`] returns. `NativeAllocationRegistry.applyFreeFunction` knows it.
pub(crate) const FREE_PEER: i64 = 0x10;

impl Env {
    /// Frees a peer of any type by its number. False if it was freed before.
    pub fn free_peer(&self, raw: i64) -> bool {
        self.vm().peers.free(raw)
    }
}

impl<T: Send + Sync + 'static> Deref for Peer<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the pin keeps the value alive, and its type was compared.
        unsafe { &*self.value }
    }
}

impl<T: Send + Sync + 'static> Drop for Peer<T> {
    fn drop(&mut self) {
        let index = ((self.raw as u64 & 0xffff_ffff) >> 4) as u32 - 1;
        if let Some(e) = self.peers.entry(index) {
            self.peers.unpin(e, index);
        }
    }
}

impl<T: Send + Sync + fmt::Debug + 'static> fmt::Debug for Peer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Peer").field(&**self).finish()
    }
}

impl<T: Send + Sync + 'static> Arg for Peer<T> {
    const LETTER: u8 = b'J';
    fn from_arg(env: &Env, raw: u64) -> Result<Self, Thrown> {
        if raw == 0 {
            let text = format!("native object is null ({})", type_name::<T>());
            return Err(env.throw("java/lang/NullPointerException", &text));
        }
        Peer::from_raw(env, raw as i64).ok_or_else(|| {
            let is = env.vm().peers.pin(raw as i64).map(|(e, s)| {
                let name = (s.kind.name)();
                env.vm().peers.unpin(e, ((raw & 0xffff_ffff) >> 4) as u32 - 1);
                name
            });
            let text = match is {
                Some(other) => format!("native object is a {other}, not a {}", type_name::<T>()),
                None => format!("native object {raw:#x} was freed ({})", type_name::<T>()),
            };
            env.throw("java/lang/IllegalStateException", &text)
        })
    }
}

/// Null is zero.
impl<T: Send + Sync + 'static> Arg for Option<Peer<T>> {
    const LETTER: u8 = b'J';
    fn from_arg(env: &Env, raw: u64) -> Result<Self, Thrown> {
        if raw == 0 { Ok(None) } else { Peer::from_arg(env, raw).map(Some) }
    }
}

impl<T: Send + Sync + 'static> Ret for Peer<T> {
    const LETTER: u8 = b'J';
    fn into_raw(self, _: &Env) -> Result<u64, Thrown> {
        Ok(self.raw as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_live_until_the_last_user() {
        let peers = Arc::new(Peers::default());
        let value = Arc::new(5);
        let raw = peers.insert(value.clone());
        let user = Peer::<Arc<i32>>::pin(peers.clone(), raw).unwrap();
        assert!(Peer::<String>::pin(peers.clone(), raw).is_none());
        assert!(peers.free(raw));
        assert!(!peers.free(raw));
        assert!(Peer::<Arc<i32>>::pin(peers.clone(), raw).is_none());
        assert_eq!((**user, Arc::strong_count(&value)), (5, 2));
        drop(user);
        assert_eq!(Arc::strong_count(&value), 1);
        // The place is used again under another name.
        let again = peers.insert(value.clone());
        assert_ne!(again, raw);
        assert_eq!(again as u32, raw as u32);
        assert!(!peers.free(raw));
        // Values in the other half take no numbers from this one.
        assert!(!peers.set_apart(true));
        let other = peers.insert(value.clone());
        assert!(peers.set_apart(false));
        let next = peers.insert(value.clone());
        assert_eq!(next as u32, raw as u32 + 16);
        let mut alive = peers.alive();
        alive.sort_unstable();
        let mut want = vec![again, other, next];
        want.sort_unstable();
        assert_eq!(alive, want);
        assert!(peers.free(other));
        peers.set_apart(true);
        assert_eq!(peers.insert(value) as u32, other as u32);
    }

    #[test]
    fn a_value_stays_while_a_thread_has_its_number() {
        let peers = Peers::default();
        let [used, other, last] = ["used", "other", "last"].map(|v| peers.insert(v));
        assert!(peers.is_alive(used) && !peers.is_alive(used + 16 * 9) && !peers.is_alive(used + 1));
        assert!(!peers.is_alive(0) && !peers.is_alive(-16) && !peers.is_alive(used + (1 << 32)));
        peers.hold(vec![used]);
        peers.free_unused(used);
        peers.free_unused(other);
        assert!(peers.is_alive(used) && !peers.is_alive(other));
        // The thread has passed it on, and the next dead object takes it along.
        peers.hold(vec![]);
        assert!(peers.is_alive(used));
        peers.free_unused(last);
        assert_eq!((peers.is_alive(used), peers.count()), (false, 0));
    }

    #[test]
    fn a_value_ends_with_its_owner() {
        let peers = Arc::new(Peers::default());
        let part = Peer::<u8>::pin(peers.clone(), peers.insert(1u8)).unwrap();
        let group = peers.insert(vec![part.owned()]);
        let tree = peers.insert(vec![Peer::<Vec<Owned>>::pin(peers.clone(), group).unwrap().owned()]);
        let other = peers.insert(vec![Peer::<u8>::pin(peers.clone(), peers.insert(2u8)).unwrap().owned()]);
        assert_eq!((peers.count(), peers.kinds()[0].1), (5, 3));
        assert!(peers.free(tree));
        // Somebody still works with the part.
        assert_eq!((*part, peers.count()), (1, 3));
        drop(part);
        assert_eq!(peers.count(), 2);
        assert!(!peers.free(group));
        // The table ends together with values that own others.
        assert!(peers.has_given(other));
        let end = Arc::downgrade(&peers);
        drop(peers);
        assert!(end.upgrade().is_none());
    }

    #[test]
    fn a_value_gets_the_number_that_somebody_wants() {
        let peers = Peers::default();
        let wanted = 3 << 32 | 200 << 4;
        peers.want(Some(wanted));
        assert!(!peers.has_given(wanted));
        assert_eq!(peers.insert("wanted"), wanted);
        assert!(peers.has_given(wanted) && !peers.has_given(wanted + 16) && !peers.has_given(5));
        // The wish is for one value, and the places in front of it are free.
        let others: Vec<i64> = (0..200).map(|_| peers.insert("other")).collect();
        assert!(!others.contains(&wanted) && others.contains(&(1 << 32 | 1 << 4)));
        assert_eq!(peers.alive().len(), 201);
        assert!(peers.free(wanted) && peers.has_given(wanted));
        peers.want(Some(wanted + (1 << 32)));
        assert_eq!(peers.insert("again"), wanted + (1 << 32));
        peers.want(Some(wanted));
        peers.want(None);
        assert_ne!(peers.insert("last"), wanted);
    }
}
