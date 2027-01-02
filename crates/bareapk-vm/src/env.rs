//! What a thread has at hand: its place to allocate, its stacks, its pending exception.

use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering, Ordering::*};

use crate::class::{Class, Field, Method, flag};
use crate::fresh::Fresh;
use crate::hash::Map;
use crate::interp::frame::{Frame, Region};
use crate::jni::Locals;
use crate::mem::collect::Extent;
use crate::mem::handles::{Global, Weak};
use crate::mem::heap::{Bump, Until};
use crate::mem::sys;
use crate::object::{ARRAY_LENGTH, CLASS_WORD, JavaType, Ref, array_data};
use crate::thread::{NATIVE, Shared};
use crate::{Thrown, Vm};

/// Kept back for the code that reports an overflow.
const STACK_RESERVE: usize = 32 << 10;
/// Host code called from bytecode needs this much of the host stack at least. Code without optimization needs more.
const NATIVE_RESERVE: usize = if cfg!(debug_assertions) { 512 << 10 } else { 160 << 10 };
/// The part of it for the code that reports an overflow.
const REPORT_RESERVE: usize = NATIVE_RESERVE / 2;

/// A class, the hash of a name, and whether the field is static.
type FieldKey = (u32, u64, bool);

/// Entries of the cache for calls through interfaces.
pub(crate) const CALL_CACHE: usize = 512;

/// The environment of one attached thread. Each native method gets a reference to it, and everything that touches Java
/// objects goes through it.
///
/// It belongs to its thread: it is neither `Send` nor `Sync`. To work on another thread, that thread
/// [attaches](Vm::attach) itself, and references travel as [`Global`]s.
#[repr(C)]
pub struct Env {
    pub(crate) base: *mut u8,
    /// Functions that machine code calls.
    pub(crate) helpers: *const crate::compiled::helper::Address,
    /// The bits for the starts of objects.
    pub(crate) starts: usize,
    /// Not zero if the thread must call [`safepoint`](Self::safepoint).
    pub(crate) poll: AtomicU32,
    pub(crate) state: AtomicU32,
    /// Calls and rounds of loops until the interpreter notes what runs.
    pub(crate) fuel: Cell<i32>,
    /// See [`Vm::marks_runs`].
    pub(crate) marks_runs: Cell<bool>,
    /// Java code that starts below this address of the host's stack throws `StackOverflowError`.
    pub(crate) floor: Cell<usize>,
    /// The same for machine code, or the highest address if the thread must call [`safepoint`](Self::safepoint).
    pub(crate) guard: AtomicUsize,
    /// The reserves are in use, so there are none for a second overflow.
    is_deep: Cell<bool>,
    /// The thread makes the error for a full heap, and may use the reserve.
    is_full: Cell<bool>,
    /// The thread belongs to the host and got its `java.lang.Thread` when it came, so it takes leave of its group itself.
    pub(crate) is_guest: Cell<bool>,
    /// The kernel lists the thread since it is attached, so it has to hear of its end.
    pub(crate) is_entered: Cell<bool>,
    pub(crate) exception: Cell<Ref>,
    pub(crate) bump: Bump,
    /// The youngest activation of a method.
    pub(crate) frame: Cell<*mut Frame>,
    /// The first free word of the stack for bytecode.
    pub(crate) top: Cell<*mut u32>,
    pub(crate) limit: Cell<*mut u32>,
    /// The innermost activation of the interpreter's loop.
    pub(crate) region: Cell<*const Region>,
    /// A result that the interpreter holds while it lets the collector run.
    pub(crate) held: Cell<u64>,
    pub(crate) call_cache: Box<[Cell<(u64, *const Method)>; CALL_CACHE]>,
    stack: *mut u32,
    stack_bytes: usize,
    pub(crate) saved_sp: AtomicUsize,
    host_high: usize,
    pub(crate) shared: Arc<Shared>,
    /// The `java.lang.Thread` object.
    pub(crate) peer: Cell<Ref>,
    rooted: RefCell<Vec<*const RefCell<Vec<Ref>>>>,
    pub(crate) fresh: Fresh,
    pub(crate) locals: Locals,
    fields: RefCell<Map<FieldKey, (&'static Field, Box<str>)>>,
    vm: Arc<Vm>,
}

impl Env {
    pub(crate) fn new(vm: Arc<Vm>, shared: Arc<Shared>) -> std::io::Result<Env> {
        let bytes = if shared.id == 1 { sys::MAIN_JAVA_STACK } else { sys::JAVA_STACK };
        let stack = sys::reserve(bytes)?;
        // SAFETY: the range was reserved in the line above.
        unsafe { sys::commit_late(stack, bytes)? };
        let stack: *mut u32 = stack.cast();
        let (host_low, host_high) = sys::stack_bounds();
        let floor = host_low + NATIVE_RESERVE.min((host_high - host_low) / 4);
        Ok(Env {
            base: vm.space().base(),
            helpers: crate::compiled::helper::TABLE.as_ptr(),
            starts: vm.heap().starts.address(),
            poll: AtomicU32::new(0),
            state: AtomicU32::new(NATIVE),
            fuel: Cell::new(1),
            marks_runs: Cell::new(vm.marks_runs.load(Relaxed)),
            floor: Cell::new(floor),
            guard: AtomicUsize::new(floor),
            is_deep: Cell::new(false),
            is_full: Cell::new(false),
            is_guest: Cell::new(false),
            is_entered: Cell::new(false),
            exception: Cell::new(Ref::NULL),
            bump: Bump::default(),
            frame: Cell::new(std::ptr::null_mut()),
            top: Cell::new(stack),
            limit: Cell::new(stack.wrapping_byte_add(bytes - STACK_RESERVE)),
            region: Cell::new(std::ptr::null()),
            held: Cell::new(0),
            call_cache: Box::new([const { Cell::new((0, std::ptr::null())) }; CALL_CACHE]),
            stack,
            stack_bytes: bytes,
            // Until the thread is in managed code for the first time, its stack has no references.
            saved_sp: AtomicUsize::new(host_high),
            host_high,
            shared,
            peer: Cell::new(Ref::NULL),
            rooted: RefCell::default(),
            fresh: Fresh::new(),
            locals: Locals::default(),
            fields: RefCell::default(),
            vm,
        })
    }

    /// The runtime of this thread.
    #[inline(always)]
    pub fn vm(&self) -> &Arc<Vm> {
        &self.vm
    }

    /// The parts of the host's stack that can hold references.
    pub(crate) fn native_stack_used(&self) -> Vec<(usize, usize)> {
        let mut parts = Vec::new();
        let mut from = self.saved_sp.load(Relaxed);
        let mut region = self.region.get();
        // SAFETY: the thread is stopped, and each region lives on its stack as long as it is in the list.
        while let Some(r) = unsafe { region.as_ref() } {
            if r.low > from {
                parts.push((from, r.low));
            }
            from = from.max(r.high);
            region = r.outer;
        }
        parts.push((from, self.host_high));
        parts
    }

    pub(crate) fn set_saved_sp(&self, sp: usize) {
        self.saved_sp.store(sp, Relaxed);
    }

    /// True if host code can go on without running into the end of its stack.
    #[inline(always)]
    pub(crate) fn has_host_stack(&self) -> bool {
        let here = 0u8;
        (&raw const here) as usize > self.floor.get() && !sys::is_too_deep(|| self.depth())
    }

    /// How often host code and the loop of the interpreter have called each other on this stack.
    #[inline(always)]
    pub(crate) fn depth(&self) -> u32 {
        // SAFETY: a region is on the stack of this thread as long as it is in the list.
        unsafe { self.region.get().as_ref() }.map_or(0, |r| r.depth)
    }

    /// Sets what machine code compares its stack pointer with. Another thread can want this one to stop at any time: it sets
    /// `poll` first and then the guard, so one of the two sees the other.
    pub(crate) fn renew_guard(&self) {
        self.guard.store(self.floor.get(), SeqCst);
        if self.poll.load(SeqCst) != 0 {
            self.guard.store(usize::MAX, SeqCst);
        }
    }

    /// Makes the thread call [`safepoint`](Self::safepoint) soon. Any thread can ask for it.
    pub(crate) fn ask(&self, why: u32) {
        self.poll.fetch_or(why, SeqCst);
        self.guard.store(usize::MAX, SeqCst);
    }

    /// Lets Java code run a little deeper than normal if a stack is nearly full, until the guard is dropped. None if that is
    /// so already, and the stacks are full again.
    pub(crate) fn use_reserve(&self) -> Option<Reserve<'_>> {
        let here = 0u8;
        let left = ((&raw const here) as usize).saturating_sub(self.floor.get());
        let java_left = (self.limit.get() as usize).saturating_sub(self.top.get() as usize);
        if left >= REPORT_RESERVE / 2 && java_left >= STACK_RESERVE {
            return Some(Reserve(None));
        }
        if self.is_deep.get() {
            return (left >= REPORT_RESERVE / 8 && java_left >= STACK_RESERVE / 8).then_some(Reserve(None));
        }
        self.is_deep.set(true);
        self.floor.set(self.floor.get() - REPORT_RESERVE);
        self.renew_guard();
        self.limit.set(self.limit.get().wrapping_byte_add(STACK_RESERVE / 2));
        Some(Reserve(Some(self)))
    }

    /// Counts one call or one round of a loop. True if it is time to note what runs.
    #[inline(always)]
    pub(crate) fn uses_fuel(&self) -> bool {
        let left = self.fuel.get() - 1;
        self.fuel.set(left);
        left <= 0
    }

    /// Counts a call that the interpreter is about to run. True if it is time for a note.
    #[inline(always)]
    pub(crate) fn counts_call(&self, method: &Method) -> bool {
        if self.marks_runs.get() {
            method.mark_run();
        }
        self.uses_fuel()
    }

    #[inline(always)]
    pub(crate) fn at(&self, offset: u32) -> *mut u8 {
        self.base.wrapping_add(offset as usize)
    }

    #[inline(always)]
    pub(crate) fn load_at<T: JavaType>(&self, object: Ref, offset: u32, order: Ordering) -> T {
        // SAFETY: the callers pass an object and a place inside of it.
        unsafe { T::load(self.at(object.offset() + offset), order) }
    }

    #[inline(always)]
    pub(crate) fn store_at<T: JavaType>(&self, object: Ref, offset: u32, value: T, order: Ordering) {
        // SAFETY: as above.
        unsafe { T::store(self.at(object.offset() + offset), value, order) }
        if T::LETTER == b'L' {
            self.note_refs(object);
        }
    }

    /// Notes that an object got a reference, after the store. See [`cards`](crate::mem::cards).
    #[inline(always)]
    pub(crate) fn note_refs(&self, object: Ref) {
        self.vm.heap().cards.note(object.offset());
    }

    #[inline(always)]
    pub(crate) fn class_of_static(&self, object: Ref) -> &'static Class {
        debug_assert!(!object.is_null());
        let id = self.load_at::<i32>(object, CLASS_WORD, Relaxed) as u32;
        // SAFETY: each object starts with the offset of its class.
        unsafe { &*self.at(id).cast::<Class>() }
    }

    /// The class of an object, which must not be null.
    #[inline(always)]
    pub fn class_of(&self, object: Ref) -> &Class {
        assert!(!object.is_null(), "null has no class");
        self.class_of_static(object)
    }

    /// `instanceof`: false for null.
    pub fn is_instance(&self, object: Ref, class: &Class) -> bool {
        !object.is_null() && self.class_of_static(object).is_subclass_of(class)
    }

    /// The number that `System.identityHashCode` returns. Objects do not move, so their place is enough.
    pub fn identity_hash(&self, object: Ref) -> i32 {
        if object.is_null() {
            return 0;
        }
        let x = (object.offset() >> 3).wrapping_mul(0x9e37_79b1);
        ((x ^ x >> 15) & 0x0fff_ffff) as i32
    }

    // --- Allocation ---

    /// Memory for an object, full of zeros. None if there is none even after a collection.
    #[inline(always)]
    pub(crate) fn alloc_words(&self, size: u32) -> Option<u32> {
        let found = match self.vm.heap().alloc(&self.bump, size, Until::Due) {
            Some(p) => Some(p),
            None => self.alloc_after_collection(size),
        };
        if let Some(p) = found {
            self.fresh.note(Ref::from_offset(p));
        }
        found
    }

    #[cold]
    #[inline(never)]
    fn alloc_after_collection(&self, size: u32) -> Option<u32> {
        let until = if self.is_full.get() { Until::Reserve } else { Until::Full };
        let alloc = || self.vm.heap().alloc(&self.bump, size, until);
        // A thread with sound is late when it waits for a collection: on a busy computer the sweep can take long, and other
        // threads can have the next turns before it. Whoever makes much garbage has to wait. More new objects make the next stop
        // longer, and what a complete collection frees near the limit is for the thread that asked for it.
        if until == Until::Full && self.vm.heap().may_go_on(&self.bump) {
            let found = alloc();
            if found.is_some() {
                return found;
            }
        }
        if until == Until::Full {
            self.vm.collect(self, Extent::Young, Some(self.vm.gc_count()));
            self.vm.catch_up(self);
        }
        alloc().or_else(|| self.vm.make_room(self, alloc))
    }

    /// Makes an object without a call of a constructor. All fields are zero.
    pub fn alloc_object(&self, class: &Class) -> Result<Ref, Thrown> {
        let class = self.keep_class(class);
        self.initialize(class)?;
        self.alloc_initialized(class)
    }

    pub(crate) fn alloc_initialized(&self, class: &'static Class) -> Result<Ref, Thrown> {
        if class.is_abstract() || class.flags & (flag::ARRAY | flag::PRIMITIVE | flag::CLASS) != 0 {
            return Err(self.throw("java/lang/InstantiationError", &class.name()));
        }
        if class.is_string() {
            return self.string_from_ascii(b"", false);
        }
        let Some(p) = self.alloc_words(class.object_size) else {
            return Err(self.throw_no_memory(class.object_size as usize));
        };
        let object = Ref::from_offset(p);
        self.store_at(object, CLASS_WORD, class.id as i32, Relaxed);
        if class.flags & flag::FINALIZABLE != 0 {
            self.add_finalizer(p)?;
        }
        Ok(object)
    }

    /// Registers a new object whose class has a finalizer.
    pub(crate) fn add_finalizer(&self, object: u32) -> Result<(), Thrown> {
        // An image must be the same each time, and a list with times is not.
        if self.vm.maker.is_none() {
            self.vm.recent.add(object);
        }
        self.invoke_raw(self.vm.known().finalizer_add, &[object]).map(drop)
    }

    pub(crate) fn alloc_array(&self, class: &'static Class, len: i32) -> Result<Ref, Thrown> {
        let shift = crate::object::shift_of(class.letter);
        if len < 0 {
            return Err(self.throw("java/lang/NegativeArraySizeException", &len.to_string()));
        }
        let size = (u64::from(array_data(shift)) + ((len as u64) << shift) + 7) & !7;
        let place = u32::try_from(size).ok().and_then(|s| self.alloc_words(s));
        let Some(p) = place else { return Err(self.throw_no_memory(size as usize)) };
        let array = Ref::from_offset(p);
        self.store_at(array, CLASS_WORD, class.id as i32, Relaxed);
        self.store_at(array, ARRAY_LENGTH, len, Relaxed);
        Ok(array)
    }

    pub(crate) fn throw_no_memory(&self, size: usize) -> Thrown {
        let heap = self.vm.heap();
        let text = format!(
            "Failed to allocate a {size} byte allocation with {} free bytes until OOM, target footprint {}",
            heap.max().saturating_sub(heap.used()),
            heap.max()
        );
        if self.is_full.replace(true) {
            // An app that keeps very many such errors uses up the reserve too.
            let last = self.vm.last_error.get().map_or(Ref::NULL, |e| e.get(self));
            return self.throw_object(last);
        }
        let scope = self.fresh.begin(true);
        if self.vm.last_error.get().is_none() {
            let text =
                "OutOfMemoryError thrown while trying to throw OutOfMemoryError; no stack trace available";
            if let Ok(made) = self.bare_exception("java/lang/OutOfMemoryError", text) {
                // Another thread can have been first.
                let _ = self.vm.last_error.set(self.global(made));
            }
        }
        drop(scope);
        let thrown = self.throw("java/lang/OutOfMemoryError", &text);
        self.is_full.set(false);
        thrown
    }

    /// Collects garbage now.
    #[inline(never)]
    pub fn collect_garbage(&self) {
        self.vm.recent.forget();
        // Earlier calls have left references below. The next functions get that part of the stack, and each has places that it never
        // writes. The collector looks there, and would keep a dead object for as long as somebody calls this in a loop.
        sys::clear_dead_stack();
        self.vm.collect_beside(self, None);
    }

    /// The same only for objects that are new since the last collection.
    pub fn collect_new_garbage(&self) {
        self.vm.collect(self, Extent::Young, None);
    }

    // --- Handles ---

    /// A reference that Rust code can keep anywhere. The object lives as long as the handle.
    pub fn global(&self, object: Ref) -> Global {
        Global::new(&self.vm.globals, object)
    }

    /// Keeps an object as long as the runtime lives. A global reference that nobody drops would keep the table of all of them even
    /// longer.
    pub(crate) fn hold_always(&self, object: Ref) {
        self.vm.globals.hold(object);
    }

    /// A reference that does not keep the object alive.
    pub fn weak(&self, object: Ref) -> Weak {
        Weak::new(&self.vm.weaks, object)
    }

    /// A growing list of references that the collector knows.
    pub fn ref_vec(&self) -> RefVec<'_> {
        let list = Box::new(RefCell::new(Vec::new()));
        self.rooted.borrow_mut().push(&raw const *list);
        RefVec { env: self, list }
    }

    pub(crate) fn each_rooted(&self, mut f: impl FnMut(Ref)) {
        // SAFETY: the thread is stopped, so nobody changes the lists. Each one unregisters itself before it goes away.
        unsafe {
            for list in &*self.rooted.as_ptr() {
                (*(**list).as_ptr()).iter().for_each(|r| f(*r));
            }
            (*self.locals.0.as_ptr()).iter().for_each(|r| f(*r));
            self.fresh.each(f);
        }
    }

    // --- Class handles ---

    /// Classes live as long as the runtime, which this thread keeps alive.
    pub(crate) fn keep_class(&self, class: &Class) -> &'static Class {
        // SAFETY: classes are never freed or moved before the runtime.
        unsafe { &*std::ptr::from_ref(class) }
    }

    pub(crate) fn keep_method(&self, method: &Method) -> &'static Method {
        // SAFETY: as for classes.
        unsafe { &*std::ptr::from_ref(method) }
    }

    /// Finds a field by its name once for each class and thread.
    pub(crate) fn field_named(
        &self,
        class: &'static Class,
        name: &str,
        letter: u8,
        is_static: bool,
    ) -> Result<&'static Field, Thrown> {
        let hash = {
            use std::hash::Hasher;
            let mut h = crate::hash::NameHasher::default();
            h.write(name.as_bytes());
            h.finish()
        };
        let key = (class.id, hash, is_static);
        let known = self.fields.borrow().get(&key).filter(|(_, n)| **n == *name).map(|(f, _)| *f);
        let field = match known {
            Some(f) => Some(f),
            None => {
                let find =
                    |class: &'static Class| class.find_field_named(name, &|f| f.is_static() == is_static);
                let of_platform = (!is_static).then(|| find(class.of_platform())).flatten();
                of_platform.or_else(|| find(class))
            }
        };
        let Some(field) = field else {
            let kind = if is_static { "static" } else { "instance" };
            let text = format!("no {kind} field {name} in {}", class.name());
            return Err(self.throw("java/lang/NoSuchFieldError", &text));
        };
        if field.letter() != letter {
            let text =
                format!("field {field:?} has the type {}, not {}", field.letter() as char, letter as char);
            return Err(self.throw("java/lang/NoSuchFieldError", &text));
        }
        if known.is_none() {
            self.fields.borrow_mut().insert(key, (field, name.into()));
        }
        Ok(field)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // SAFETY: the stack was reserved with this size, and its thread is done with it.
        unsafe { sys::release(self.stack.cast(), self.stack_bytes) }
    }
}

/// Gives the reserves of the stacks back.
pub(crate) struct Reserve<'a>(Option<&'a Env>);

impl Drop for Reserve<'_> {
    fn drop(&mut self) {
        if let Some(env) = self.0 {
            env.is_deep.set(false);
            env.floor.set(env.floor.get() + REPORT_RESERVE);
            env.renew_guard();
            env.limit.set(env.limit.get().wrapping_byte_sub(STACK_RESERVE / 2));
        }
    }
}

/// A list of references that keeps its objects alive, for code that collects an unknown number of them.
pub struct RefVec<'a> {
    env: &'a Env,
    list: Box<RefCell<Vec<Ref>>>,
}

impl RefVec<'_> {
    pub fn push(&self, r: Ref) {
        self.list.borrow_mut().push(r);
    }

    pub fn len(&self) -> usize {
        self.list.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> Option<Ref> {
        self.list.borrow().get(i).copied()
    }

    /// The references one after the other. More can be added meanwhile.
    pub fn iter(&self) -> impl Iterator<Item = Ref> + '_ {
        (0..).map_while(|i| self.get(i))
    }

    /// Makes a Java array of them.
    pub fn to_array(&self, element: &Class) -> Result<Ref, Thrown> {
        let array = self.env.new_object_array(element, self.len())?;
        for (i, r) in self.iter().enumerate() {
            self.env.store_at(array, array_data(2) + i as u32 * 4, r, Relaxed);
        }
        Ok(array)
    }
}

impl Drop for RefVec<'_> {
    fn drop(&mut self) {
        let me = &raw const *self.list;
        self.env.rooted.borrow_mut().retain(|l| *l != me);
    }
}

/// Makes sure that values of the type stay on their thread.
pub(crate) type NotSend = PhantomData<*const ()>;
