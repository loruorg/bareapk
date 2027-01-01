//! The translations of a process: memory for code, the way from guest addresses to it, and what a fault in it means.
//!
//! The parts that depend on the processor are in the module of the host, `x64` or `arm`.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use bareapk_os::fault::{Action, Context, Fault, Kind, add_handler};
use parking_lot::{Mutex, RwLock};

#[cfg(target_arch = "aarch64")]
pub(crate) use super::arm::run as host;
use super::cache::Places;
use super::cpu::Cpu;
use super::region::Region;
#[cfg(target_arch = "x86_64")]
pub(crate) use super::x64::run as host;
use crate::abi::Abi;
use crate::front;
use crate::functions::Shortcut;

#[cfg(target_arch = "x86_64")]
mod invalid;
#[cfg(target_arch = "x86_64")]
mod kept;
mod links;
#[cfg(target_arch = "x86_64")]
pub use kept::is_kept;
#[cfg(target_arch = "x86_64")]
mod range;
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub mod rest;

/// Size of one piece of code memory. Jumps inside of it reach every place.
const ARENA: usize = 64 << 20;
/// Room for one region at least.
const LARGEST: usize = 256 << 10;
/// Entries in the table of jump targets of a thread.
pub const TARGETS: usize = 4096;

/// Why translated code comes back to the runtime.
pub mod reason {
    /// Go on at `pc`.
    pub const LOOKUP: u32 = 0;
    /// The interpreter must run the instruction at `pc`.
    pub const INTERPRET: u32 = 1;
    /// Somebody wants the attention of the thread.
    pub const ATTENTION: u32 = 2;
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub guest: Abi,
    /// Leaves the registers of the guest in memory where the host allows both. That is slow, and tests every form of
    /// operand.
    pub no_registers: bool,
    /// Every NaN that comes out must be the default one, as FPCR says.
    pub default_nan: bool,
    /// Translates for a processor without AVX. For tests.
    pub is_old: bool,
}

/// One entry in the table of a thread.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Target {
    pub pc: u64,
    pub entry: u64,
}

const NOTHING: Target = Target { pc: 0, entry: 0 };

/// Translated code finds the place of an address by some of its bits. For arm64, the table begins at a multiple of its size,
/// and that takes one instruction less.
#[repr(C)]
#[cfg_attr(target_arch = "aarch64", repr(align(65536)))]
pub struct Targets([Target; TARGETS]);

impl Targets {
    pub fn new() -> Box<Targets> {
        // Parts of the table that a thread does not use take no memory.
        // SAFETY: zeros are numbers.
        let mut b = unsafe { Box::<Targets>::new_zeroed().assume_init() };
        b.0[0].pc = u64::MAX;
        b
    }

    pub fn clear(&mut self) {
        self.0.iter_mut().filter(|t| t.pc != 0).for_each(|t| *t = NOTHING);
        // The address zero must not find an empty entry.
        self.0[0].pc = u64::MAX;
    }

    /// The place of a guest address, where translated code looks for it.
    pub fn at(&mut self, guest: Abi, pc: u64) -> &mut Target {
        &mut self.0[host::index(guest, pc)]
    }
}

/// What a host makes from a region.
pub struct Translation {
    pub code: Vec<u8>,
    /// What of the code depends on where things lie.
    pub places: Places,
    /// Jumps to other regions: where they are, and the guest address they go to.
    pub links: Vec<(u64, u64)>,
    /// Guest addresses where other code may enter, and how far into the code that is.
    pub entries: Vec<(u64, u32)>,
    pub recovery: host::Recovery,
}

/// A translated region and what a fault in it needs to know.
struct Installed {
    /// The guest address where it begins.
    entry: u64,
    /// Where the code of the guest lies from which it comes: the start and the length of each part.
    parts: Box<[(u64, u32)]>,
    range: Range<u64>,
    entries: Vec<(u64, u32)>,
    recovery: host::Recovery,
    /// Operations whose addresses are in the code.
    _rare: Vec<front::Rare>,
    /// The guest has changed or removed its code.
    is_old: bool,
    /// What a file needs beside the rest, for a region of a library that has one. The jumps with the guest addresses to which
    /// they go come behind the places.
    #[cfg(target_arch = "x86_64")]
    kept: Option<kept::Kept>,
}

const PAGE_BITS: u32 = 12;

/// Where the code of the guest lies from which a region comes. Parts that follow each other are one.
fn parts_of(region: &Region) -> Box<[(u64, u32)]> {
    let mut blocks: Vec<&Range<u64>> = region.blocks.iter().map(|b| &b.bytes).collect();
    blocks.sort_unstable_by_key(|b| b.start);
    let mut all: Vec<(u64, u32)> = vec![];
    for b in blocks.into_iter().filter(|b| !b.is_empty()) {
        match all.last_mut().filter(|p| b.start <= p.0 + p.1 as u64) {
            Some(p) => p.1 = p.1.max((b.end - p.0) as u32),
            None => all.push((b.start, (b.end - b.start) as u32)),
        }
    }
    all.into_boxed_slice()
}

/// The pages with parts of a region, each once.
fn pages_of(parts: &[(u64, u32)]) -> Vec<u64> {
    let of = |p: &(u64, u32)| p.0 >> PAGE_BITS..=(p.0 + p.1 as u64 - 1) >> PAGE_BITS;
    let mut all: Vec<u64> = parts.iter().flat_map(of).collect();
    all.dedup();
    all
}

struct Arena {
    base: *mut u8,
    used: usize,
    runtime: host::Runtime,
}

#[derive(Default)]
struct State {
    arenas: Vec<Arena>,
    /// By the address of their code.
    regions: BTreeMap<u64, Installed>,
    /// The same addresses by the pages with the code of the guest that the regions come from.
    pages: Addresses<Vec<u64>>,
    links: links::Links,
    /// The addresses of libraries at the start of each code memory.
    #[cfg(target_arch = "x86_64")]
    slots: Vec<u64>,
}

/// Addresses need no protection against bad choices, only a good spread.
#[derive(Default)]
struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }

    fn write_u64(&mut self, v: u64) {
        let x = (self.0 ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = x ^ x >> 32;
    }
}

type Addresses<T> = HashMap<u64, T, BuildHasherDefault<AddressHasher>>;

/// The translations of a process. All threads share them.
pub struct Code {
    state: Mutex<State>,
    entries: RwLock<Addresses<u64>>,
    /// Changes when translations have become invalid.
    generation: AtomicU32,
    /// See [`host::enter`].
    way_in: AtomicU64,
    off: AtomicBool,
    options: Options,
    /// Instructions whose access to memory has crossed a border that an access with an order must not cross.
    loose: RwLock<HashSet<u64>>,
    #[cfg(target_arch = "x86_64")]
    invalid: invalid::Invalid,
    /// Libraries whose translations are kept in files.
    #[cfg(target_arch = "x86_64")]
    libraries: RwLock<Vec<super::files::Library>>,
    #[cfg(target_arch = "x86_64")]
    writer: std::sync::OnceLock<std::thread::Thread>,
    /// The addresses for its code, when the system has given them.
    #[cfg(target_arch = "x86_64")]
    range: std::sync::OnceLock<Option<range::CodeRange>>,
    /// Who runs it, so that it can move.
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    pub users: rest::Users,
}

// SAFETY: the pointers lead to code memory that lives as long as this value. Writes happen under the lock.
unsafe impl Send for Code {}
// SAFETY: as above.
unsafe impl Sync for Code {}

impl Drop for Code {
    /// Every thread of the guest holds the process that this belongs to, so none of them runs translated code any more.
    fn drop(&mut self) {
        for a in &self.state.get_mut().arenas {
            #[cfg(target_arch = "x86_64")]
            if self.range.get().and_then(Option::as_ref).is_some_and(|r| r.contains(a.base)) {
                // The range goes as a whole.
                continue;
            }
            // SAFETY: nobody runs or changes code there any more, see above.
            unsafe { release(a.base, ARENA) };
        }
    }
}

/// Gives a mapping back to the system.
///
/// # Safety
/// `p` and `size` are those of a whole mapping of [`code_memory`] or of a range, and nobody uses it any more.
#[cfg(unix)]
unsafe fn release(p: *mut u8, size: usize) {
    bareapk_mem::forget_range(p, size);
    // SAFETY: as the caller promises.
    unsafe { libc::munmap(p.cast(), size) };
}

/// The same for Windows, which knows the size of the mapping itself.
///
/// # Safety
/// As above.
#[cfg(windows)]
unsafe fn release(p: *mut u8, size: usize) {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    bareapk_mem::forget_range(p, size);
    // SAFETY: as the caller promises.
    unsafe { VirtualFree(p.cast(), 0, MEM_RELEASE) };
}

thread_local! {
    /// The state of the guest whose translated code runs in this thread, and the code.
    static RUNNING: Cell<(*mut Cpu, *const Code)> = const { Cell::new((std::ptr::null_mut(), std::ptr::null())) };
    /// The last fault came from translated code.
    static CAME_FROM_CODE: Cell<bool> = const { Cell::new(false) };
}

#[cfg(unix)]
fn code_memory(size: usize) -> Option<*mut u8> {
    #[cfg(target_vendor = "apple")]
    let extra = libc::MAP_JIT;
    #[cfg(not(target_vendor = "apple"))]
    let extra = libc::MAP_NORESERVE;
    let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    // SAFETY: a new mapping changes nothing that exists.
    let p = unsafe {
        libc::mmap(std::ptr::null_mut(), size, all, libc::MAP_PRIVATE | libc::MAP_ANON | extra, -1, 0)
    };
    if p == libc::MAP_FAILED {
        return None;
    }
    bareapk_mem::name_range(p.cast(), size, "machine code of app libraries");
    Some(p.cast())
}

#[cfg(windows)]
fn code_memory(size: usize) -> Option<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    // SAFETY: a new mapping changes nothing that exists.
    let p = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
    bareapk_mem::name_range(p.cast(), size, "machine code of app libraries");
    (!p.is_null()).then_some(p.cast())
}

impl Code {
    pub fn new(options: Options) -> Code {
        let able = host::able();
        if able {
            add_handler(on_fault);
        }
        Code {
            state: Mutex::default(),
            entries: RwLock::default(),
            generation: AtomicU32::new(0),
            way_in: AtomicU64::new(0),
            off: AtomicBool::new(!able),
            options,
            loose: RwLock::default(),
            #[cfg(target_arch = "x86_64")]
            invalid: Default::default(),
            #[cfg(target_arch = "x86_64")]
            libraries: RwLock::default(),
            #[cfg(target_arch = "x86_64")]
            writer: Default::default(),
            #[cfg(target_arch = "x86_64")]
            range: Default::default(),
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            users: Default::default(),
        }
    }

    /// True when an instruction was given to [`loosen`](Self::loosen).
    pub fn is_loose(&self, pc: u64) -> bool {
        self.loose.read().contains(&pc)
    }

    /// Translates the access of an instruction without an order from now on, with barriers in its place.
    pub fn loosen(&self, pc: u64) {
        self.loose.write().insert(pc);
        self.invalidate(pc..pc + 1);
    }

    pub fn is_on(&self) -> bool {
        !self.off.load(Ordering::Relaxed)
    }

    pub fn turn_off(&self) {
        self.off.store(true, Ordering::Relaxed);
    }

    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn find(&self, pc: u64) -> Option<u64> {
        let found = self.entries.read().get(&pc).copied();
        #[cfg(target_arch = "x86_64")]
        let found = found.or_else(|| self.find_kept(pc));
        found
    }

    /// Regions that this process has translated itself.
    pub fn translations(&self) -> usize {
        self.state.lock().regions.len()
    }

    #[cfg(target_arch = "x86_64")]
    fn range(&self) -> Option<&range::CodeRange> {
        self.range.get_or_init(range::CodeRange::new).as_ref()
    }

    fn arena<'a>(&self, state: &'a mut State) -> Option<&'a mut Arena> {
        let has_room = |a: &Arena| a.used + LARGEST <= ARENA;
        if !state.arenas.iter().any(has_room) {
            #[cfg(target_arch = "x86_64")]
            let base = self.range().and_then(range::CodeRange::arena).or_else(|| code_memory(ARENA))?;
            #[cfg(not(target_arch = "x86_64"))]
            let base = code_memory(ARENA)?;
            let (runtime, first) = host::Runtime::new(base as u64, self.options);
            host::write(base, &first);
            // The same in all of them, so the first one can stay.
            let way_in = runtime.way_in();
            let _ = self.way_in.compare_exchange(0, way_in, Ordering::AcqRel, Ordering::Relaxed);
            #[cfg(target_arch = "x86_64")]
            state.slots.iter().enumerate().for_each(|(k, at)| kept::write_slot(base, k, *at));
            state.arenas.push(Arena { base, used: super::cache::HEAD, runtime });
        }
        // Those that were full can be empty again, when their translations went to files.
        state.arenas.iter_mut().find(|a| has_room(a))
    }

    /// Translates the code at `pc`. `None` when the system gives no memory for code.
    pub fn translate(
        &self,
        pc: u64,
        tagging: [u64; 2],
        function: Option<Shortcut>,
        runnable: impl Fn(u64) -> bool,
    ) -> Option<u64> {
        let loose = |at: u64| self.loose.read().contains(&at);
        let known = |at: u64| self.find(at).is_some();
        let base = bareapk_os::window::base();
        let mut region = Box::new(match (function, self.options.guest) {
            (Some(Shortcut::Division(d)), _) => {
                front::region::of_items::<crate::a32::op::Line>(pc, base, &crate::a32::division::items(d, pc))
            }
            (Some(Shortcut::Function(f)), Abi::Arm32) => {
                front::region::of_function::<crate::a32::op::Line>(pc, base, Abi::Arm32, f)
            }
            (Some(Shortcut::Function(f)), abi) => {
                front::region::of_function::<crate::x86::decode::Inst>(pc, 0, abi, f)
            }
            (None, Abi::Arm64) => Region::build(pc, tagging, runnable, &known),
            (None, Abi::Arm32) => {
                front::region::build::<crate::a32::op::Line>(pc, base, runnable, &known, &loose)
            }
            (None, Abi::X86_64) => {
                front::region::build::<crate::x86::decode::Inst>(pc, 0, runnable, &known, &loose)
            }
        });
        if region.code.is_empty() {
            return None;
        }
        #[cfg(target_arch = "x86_64")]
        self.mark_invalid(&mut region);
        let mut state = self.state.lock();
        if let Some(e) = self.find(pc) {
            return Some(e);
        }
        let Some(arena) = self.arena(&mut state) else {
            self.turn_off();
            return None;
        };
        let start = arena.base as u64 + arena.used as u64;
        #[cfg(target_arch = "x86_64")]
        let library = self.library_of(&region);
        #[cfg(not(target_arch = "x86_64"))]
        let library = None;
        let t = host::translate(&mut region, start, &arena.runtime, library);
        if arena.used + t.code.len() > ARENA {
            return None;
        }
        host::write(start as usize as *mut u8, &t.code);
        arena.used = (arena.used + t.code.len()).next_multiple_of(32);
        let range = start..start + t.code.len() as u64;
        let mut entries = self.entries.write();
        for &(pc, at) in &t.entries {
            let entry = start + at as u64;
            // Another region may have this address already.
            if *entries.entry(pc).or_insert(entry) == entry {
                for site in state.links.to(pc) {
                    host::connect(site, entry);
                }
            }
        }
        #[cfg(target_arch = "x86_64")]
        let kept = library.and_then(|l| self.keep(&t, start, l.0));
        for (site, to) in t.links {
            state.links.add(to, site);
            let there = entries.get(&to).copied();
            #[cfg(target_arch = "x86_64")]
            let there = there.or_else(|| self.find_kept(to));
            if let Some(entry) = there {
                host::connect(site, entry);
            }
        }
        #[cfg(target_arch = "x86_64")]
        self.connect_kept(pc, entries.get(&pc).copied());
        let entry = entries.get(&pc).copied();
        let parts = parts_of(&region);
        for page in pages_of(&parts) {
            state.pages.entry(page).or_default().push(start);
        }
        state.regions.insert(
            start,
            Installed {
                entry: region.entry,
                parts,
                range,
                entries: t.entries,
                recovery: t.recovery,
                _rare: std::mem::take(&mut region.rare),
                is_old: false,
                #[cfg(target_arch = "x86_64")]
                kept,
            },
        );
        entry
    }

    /// The guest code in a range is no longer what it was. True when there was a translation of it.
    pub fn invalidate(&self, range: Range<u64>) -> bool {
        #[cfg(target_arch = "x86_64")]
        let had_kept = self.drop_kept(&range);
        #[cfg(not(target_arch = "x86_64"))]
        let had_kept = false;
        self.remove(range) || had_kept
    }

    /// Removes the translations of this session for a range.
    fn remove(&self, range: Range<u64>) -> bool {
        let mut state = self.state.lock();
        let hit = |i: &Installed| {
            !i.is_old && i.parts.iter().any(|(at, len)| *at < range.end && range.start < at + *len as u64)
        };
        let pages = range.start >> PAGE_BITS..=range.end.saturating_sub(1) >> PAGE_BITS;
        let candidates: Vec<u64> = if pages.end() - pages.start() < state.pages.len() as u64 {
            pages.filter_map(|p| state.pages.get(&p)).flatten().copied().collect()
        } else {
            let all = state.pages.iter().filter(|(p, _)| pages.contains(p));
            all.flat_map(|(_, starts)| starts).copied().collect()
        };
        let mut gone: Vec<u64> =
            candidates.into_iter().filter(|start| state.regions.get(start).is_some_and(hit)).collect();
        // A region can lie in more than one page.
        gone.sort_unstable();
        gone.dedup();
        if gone.is_empty() {
            return false;
        }
        let mut old = vec![];
        let mut entries = self.entries.write();
        for start in gone {
            // Its code stays where it is, because a thread may still run it, or come back to it from a call. No other way leads
            // into it any more. Its own jumps still change with their targets, so that such a thread finds the new code.
            let Some(i) = state.regions.get_mut(&start) else { continue };
            i.is_old = true;
            for page in pages_of(&i.parts) {
                old.push((page, start));
            }
            let all = i.entries.clone();
            for (pc, at) in all {
                if entries.get(&pc) == Some(&(start + at as u64)) {
                    entries.remove(&pc);
                    for site in state.links.to(pc) {
                        host::disconnect(site);
                    }
                    #[cfg(target_arch = "x86_64")]
                    self.connect_kept(pc, None);
                }
            }
        }
        for (page, start) in old {
            if let Some(starts) = state.pages.get_mut(&page) {
                starts.retain(|s| *s != start);
            }
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Where the translation is that begins at an address of the guest.
    #[cfg(all(test, target_arch = "aarch64"))]
    pub fn words_of(&self, pc: u64) -> Option<Range<u64>> {
        let entry = self.find(pc)?;
        self.state.lock().regions.range(..=entry).next_back().map(|(_, i)| i.range.clone())
    }

    /// Runs the translation at `entry`. Returns the reason why it stopped.
    pub fn enter(&self, cpu: &mut Cpu, entry: u64, targets: &Targets) -> u32 {
        cpu.targets = (&raw const *targets) as u64;
        let before = RUNNING.replace((cpu, self));
        let why = host::enter(cpu, entry, self.way_in.load(Ordering::Acquire));
        RUNNING.set(before);
        why
    }

    /// True when the last fault of this thread was in translated code. The registers of the guest are right then, and the
    /// interpreter can repeat the instruction.
    pub fn take_fault(&self) -> bool {
        RUNNING.set((std::ptr::null_mut(), std::ptr::null()));
        CAME_FROM_CODE.replace(false)
    }
}

/// Puts the registers of the guest back into the state when a fault stops translated code.
fn on_fault(context: &mut Context<'_>, fault: &Fault) -> Action {
    let (cpu, code) = RUNNING.get();
    if cpu.is_null() || code.is_null() {
        return Action::Pass;
    }
    // SAFETY: `enter` has set both for this thread and is still running.
    let (cpu, code) = unsafe { (&mut *cpu, &*code) };
    let pc = fault.pc as u64;
    // Translated code holds no lock. Other threads hold this one for a short time only.
    let state = code.state.lock();
    let is_access =
        matches!(fault.kind, Kind::Unmapped | Kind::Denied | Kind::Bus) && fault.address != fault.pc;
    let is_ours = |a: &Arena| (a.base as u64..a.base as u64 + a.used as u64).contains(&pc);
    if !is_access && state.arenas.iter().any(is_ours) && host::sees_new_code(fault.pc) {
        return Action::Resume;
    }
    let Some((start, i)) = state.regions.range(..=pc).next_back().filter(|(_, i)| i.range.contains(&pc))
    else {
        #[cfg(target_arch = "x86_64")]
        if code.recover_kept(context, pc, cpu) {
            CAME_FROM_CODE.set(true);
            return Action::Unwind;
        }
        // In the interpreter, called from translated code: the state is in memory already.
        drop(state);
        if CAME_FROM_CODE.get() {
            return Action::Pass;
        }
        host::fault_in_helper(cpu);
        return Action::Unwind;
    };
    if !host::recover(context, &i.recovery.notes, i.entry, (pc - start) as u32, cpu) {
        return Action::Pass;
    }
    // Only an access comes before the first change that its instruction makes, so only then the instruction can run again.
    CAME_FROM_CODE.set(is_access || cfg!(target_arch = "x86_64"));
    Action::Unwind
}
