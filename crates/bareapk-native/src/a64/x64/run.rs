//! Memory for translated code, and the way into it and out of it.

use std::arch::naked_asm;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::mem::offset_of;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use bareapk_os::fault::{Action, Context, Fault, add_handler};
use parking_lot::{Mutex, RwLock};

use super::super::cpu::{C, Cpu, FPCR_FZ, FPSR_DZC, FPSR_IOC, FPSR_IXC, FPSR_OFC, FPSR_UFC, N, V, Z};
use super::super::inst::Inst;
use super::super::interp::{Flow, execute};
use super::super::region::Region;
use super::Consts;
use super::emit::{BIAS, Kind, Place, Runtime, TARGETS, translate};

/// Size of one piece of code memory. Jumps inside of it reach every place.
const ARENA: usize = 64 << 20;
/// Room for one region at least.
const LARGEST: usize = 256 << 10;

/// One entry in the table of a thread.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Target {
    pub pc: u64,
    pub entry: u64,
}

pub const EMPTY: Target = Target { pc: u64::MAX, entry: 0 };
pub type Targets = Box<[Target; TARGETS]>;

/// A translated region and what a fault in it needs to know.
struct Installed {
    region: Box<Region>,
    range: Range<u64>,
    places: Vec<Place>,
    general: [Option<u8>; 32],
    vector: [Option<u8>; 32],
    dirty: u32,
    dirty_v: u32,
}

struct Arena {
    base: *mut u8,
    used: usize,
    consts: Consts,
    runtime: Runtime,
}

#[derive(Default)]
struct State {
    arenas: Vec<Arena>,
    /// By the address of their code.
    regions: BTreeMap<u64, Installed>,
    /// Jumps that lead to a guest address, connected or not.
    links: HashMap<u64, Vec<u64>>,
}

/// The translations of a process. All threads share them.
pub struct Code {
    state: Mutex<State>,
    entries: RwLock<HashMap<u64, u64>>,
    /// Changes when translations have become invalid.
    generation: AtomicU32,
    off: AtomicBool,
    default_nan: bool,
    no_registers: bool,
}

// SAFETY: the pointers lead to code memory that lives as long as the process. Writes happen under the lock.
unsafe impl Send for Code {}
// SAFETY: as above.
unsafe impl Sync for Code {}

thread_local! {
    /// The state of the guest whose translated code runs in this thread, and the code.
    static RUNNING: Cell<(*mut Cpu, *const Code)> = const { Cell::new((std::ptr::null_mut(), std::ptr::null())) };
    /// The last fault came from translated code.
    static CAME_FROM_CODE: Cell<bool> = const { Cell::new(false) };
}

/// True when this processor has all instructions that translations use.
fn able() -> bool {
    use std::arch::is_x86_feature_detected as has;
    has!("avx2")
        && has!("bmi1")
        && has!("bmi2")
        && has!("fma")
        && has!("f16c")
        && has!("lzcnt")
        && has!("sse4.2")
        && has!("aes")
        && has!("pclmulqdq")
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
    (p != libc::MAP_FAILED).then_some(p.cast())
}

#[cfg(windows)]
fn code_memory(size: usize) -> Option<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    // SAFETY: a new mapping changes nothing that exists.
    let p = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
    (!p.is_null()).then_some(p.cast())
}

impl Default for Code {
    fn default() -> Code {
        Code::new(false, false)
    }
}

impl Code {
    /// `default_nan`: for threads whose FPCR asks for the default NaN as the only result.
    pub fn new(default_nan: bool, no_registers: bool) -> Code {
        if able() {
            add_handler(on_fault);
        }
        Code {
            state: Mutex::default(),
            entries: RwLock::default(),
            generation: AtomicU32::new(0),
            off: AtomicBool::new(!able()),
            default_nan,
            no_registers,
        }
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
        self.entries.read().get(&pc).copied()
    }

    fn arena<'a>(&self, state: &'a mut State) -> Option<&'a mut Arena> {
        if state.arenas.last().is_none_or(|a| a.used + LARGEST > ARENA) {
            let base = code_memory(ARENA)?;
            // SAFETY: the memory is new and larger than the constants.
            let (consts, mut used) = unsafe { Consts::write(base) };
            // The way out lies far away in the program, so the code jumps to it through a step nearby.
            let leave = base as u64 + used as u64;
            let mut step = vec![0x48, 0xb9];
            step.extend((leave_code as *const () as u64).to_le_bytes());
            step.extend([0xff, 0xe1]);
            // SAFETY: as above.
            unsafe { std::ptr::copy_nonoverlapping(step.as_ptr(), base.add(used), step.len()) };
            used = (used + step.len()).next_multiple_of(64);
            let runtime = Runtime {
                no_registers: self.no_registers,
                default_nan: self.default_nan,
                leave,
                helper: helper as *const () as u64,
            };
            state.arenas.push(Arena { base, used, consts, runtime });
        }
        state.arenas.last_mut()
    }

    /// Translates the code at `pc`. `None` when the system gives no memory for code.
    pub fn translate(&self, pc: u64, runnable: impl Fn(u64) -> bool) -> Option<u64> {
        let region = Box::new(Region::build(pc, runnable));
        if region.code.is_empty() {
            return None;
        }
        let mut state = self.state.lock();
        if let Some(e) = self.find(pc) {
            return Some(e);
        }
        let Some(arena) = self.arena(&mut state) else {
            self.turn_off();
            return None;
        };
        let start = arena.base as u64 + arena.used as u64;
        let t = translate(&region, start, arena.runtime, &arena.consts);
        if arena.used + t.code.len() > ARENA {
            return None;
        }
        // SAFETY: the room was checked, and nobody runs code there yet.
        unsafe { std::ptr::copy_nonoverlapping(t.code.as_ptr(), start as usize as *mut u8, t.code.len()) };
        arena.used = (arena.used + t.code.len()).next_multiple_of(32);
        let range = start..start + t.code.len() as u64;
        let installed = Installed {
            region,
            range,
            places: t.places,
            general: t.general,
            vector: t.vector,
            dirty: t.dirty,
            dirty_v: t.dirty_v,
        };
        state.regions.insert(start, installed);
        let mut entries = self.entries.write();
        entries.insert(pc, start);
        for (site, to) in t.links {
            state.links.entry(to).or_default().push(site);
            if let Some(entry) = entries.get(&to) {
                connect(site, *entry);
            }
        }
        for site in state.links.get(&pc).into_iter().flatten() {
            connect(*site, start);
        }
        Some(start)
    }

    /// The guest code in a range is no longer what it was. True when there was a translation of it.
    pub fn invalidate(&self, range: Range<u64>) -> bool {
        let mut state = self.state.lock();
        let hit = |i: &Installed| i.region.blocks.iter().any(|b| b.pc < range.end && range.start < b.end());
        let gone: Vec<u64> = state.regions.iter().filter(|(_, i)| hit(i)).map(|(k, _)| *k).collect();
        if gone.is_empty() {
            return false;
        }
        let mut entries = self.entries.write();
        for start in gone {
            // Its code stays where it is, because a thread may still run it. No way leads into it any more.
            let Some(i) = state.regions.get(&start) else { continue };
            let pc = i.region.entry;
            if entries.get(&pc) == Some(&start) {
                entries.remove(&pc);
            }
            let own = i.range.clone();
            for sites in state.links.values_mut() {
                sites.retain(|s| !own.contains(s));
            }
            for site in state.links.get(&pc).into_iter().flatten() {
                connect(*site, *site + 4);
            }
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Runs the translation at `entry`. Returns the reason why it stopped.
    pub fn enter(&self, cpu: &mut Cpu, entry: u64, targets: &Targets) -> u32 {
        cpu.targets = targets.as_ptr() as u64;
        cpu.host_flags = to_host(cpu.nzcv);
        cpu.control[0] = control(cpu.fpcr);
        let before = RUNNING.replace((cpu, self));
        // SAFETY: `entry` is the start of a region, and the state lives through the call. A fault ends in `on_fault`.
        let why = unsafe { enter_code(cpu, entry) };
        RUNNING.set(before);
        cpu.nzcv = from_host(cpu.host_flags);
        cpu.fpsr |= flags_of(cpu.control[0]);
        why
    }

    /// True when the last fault of this thread was in translated code. The registers of the guest are right then, and the
    /// interpreter can repeat the instruction.
    pub fn take_fault(&self) -> bool {
        RUNNING.set((std::ptr::null_mut(), std::ptr::null()));
        CAME_FROM_CODE.replace(false)
    }
}

/// Changes the distance of a jump. Other threads may run it: they see the old or the new one.
fn connect(site: u64, to: u64) {
    let distance = to.wrapping_sub(site + 4) as i64;
    // Another piece of code memory may be too far away. Then the jump stays as it is.
    if let Ok(d) = i32::try_from(distance) {
        // SAFETY: the site is the aligned distance of a jump in code memory, which lives as long as the process.
        unsafe { AtomicI32::from_ptr(site as usize as *mut i32) }.store(d, Ordering::Release);
    }
}

fn to_host(nzcv: u32) -> u32 {
    let bit = |f: u32, at: u32| ((nzcv & f != 0) as u32) << at;
    bit(N, 15) | bit(Z, 14) | bit(C, 8) | bit(V, 0)
}

fn from_host(h: u32) -> u32 {
    let bit = |at: u32, f: u32| if h >> at & 1 != 0 { f } else { 0 };
    bit(15, N) | bit(14, Z) | bit(8, C) | bit(0, V)
}

/// The guest's flags from the flag register of the host.
fn from_register(r: u64, kind: Kind) -> u32 {
    let has = |bit: u32| r >> bit & 1 != 0;
    let (carry, parity, zero, sign, overflow) = (has(0), has(2), has(6), has(7), has(11));
    let all = |n: bool, z: bool, c: bool, v: bool| {
        (if n { N } else { 0 }) | (if z { Z } else { 0 }) | (if c { C } else { 0 }) | if v { V } else { 0 }
    };
    match kind {
        Kind::Add => all(sign, zero, carry, overflow),
        Kind::Sub => all(sign, zero, !carry, overflow),
        Kind::Fp if parity => C | V,
        Kind::Fp if zero => Z | C,
        Kind::Fp if carry => N,
        Kind::Fp => C,
    }
}

/// The control word of the host for FPCR: all faults off but "invalid".
fn control(fpcr: u32) -> u32 {
    let round = match fpcr >> 22 & 3 {
        0 => 0,
        1 => 2,
        2 => 1,
        _ => 3,
    };
    let flush = if fpcr & FPCR_FZ != 0 { 1 << 15 | 1 << 6 } else { 0 };
    0x1f00 | round << 13 | flush
}

fn flags_of(control: u32) -> u32 {
    let bit = |at: u32, f: u32| if control >> at & 1 != 0 { f } else { 0 };
    bit(0, FPSR_IOC) | bit(2, FPSR_DZC) | bit(3, FPSR_OFC) | bit(4, FPSR_UFC) | bit(5, FPSR_IXC)
}

/// Runs an instruction that has no translation.
extern "C" fn helper(cpu: *mut Cpu, inst: *const Inst) -> u32 {
    // SAFETY: translated code passes the state it runs on, and an instruction of its region, which lives as long.
    unsafe { (execute(&mut *cpu, &*inst) != Flow::Next) as u32 }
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
    let Some((start, i)) = state.regions.range(..=pc).next_back().filter(|(_, i)| i.range.contains(&pc))
    else {
        // In the interpreter, called from translated code: the state is in memory already.
        drop(state);
        if CAME_FROM_CODE.get() {
            return Action::Pass;
        }
        cpu.nzcv = from_host(cpu.host_flags);
        return Action::Unwind;
    };
    let at = (pc - start) as u32;
    // Code for rare cases lies behind the rest, so the places are in order in each of both parts.
    let place = i.places.iter().filter(|p| p.at <= at).max_by_key(|p| p.at);
    let Some(&Place { index, flags, .. }) = place else { return Action::Pass };
    let block = i.region.blocks.iter().find(|b| (b.first..b.first + b.len).contains(&(index as usize)));
    let Some(b) = block else { return Action::Pass };
    cpu.pc = b.pc + 4 * (index as u64 - b.first as u64);
    let vectors = context.vectors();
    for r in 0..32 {
        if let Some(h) = i.general[r]
            && i.dirty >> r & 1 != 0
        {
            let v = context.register(h as usize);
            if r == 31 { cpu.sp = v } else { cpu.x[r] = v }
        }
        if let Some(h) = i.vector[r]
            && i.dirty_v >> r & 1 != 0
            && !vectors.is_null()
        {
            // SAFETY: the context has 16 registers of 16 bytes.
            cpu.v[r] = unsafe { vectors.add(h as usize).read_unaligned() };
        }
    }
    cpu.nzcv = match flags {
        Some(kind) => from_register(context.flags(), kind),
        None => from_host(cpu.host_flags),
    };
    // The status so far. "Invalid" belongs to this instruction, and the interpreter decides about it.
    cpu.fpsr |= flags_of(context.vector_control()) & !FPSR_IOC;
    CAME_FROM_CODE.set(true);
    Action::Unwind
}

/// Saves the registers of the host, and jumps into translated code.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn enter_code(cpu: *mut Cpu, entry: u64) -> u32 {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "sub rsp, 24",
        "lea rbp, [rdi + {bias}]",
        "stmxcsr [rbp + {control} + 4 - {bias}]",
        "ldmxcsr [rbp + {control} - {bias}]",
        "jmp rsi",
        bias = const BIAS,
        control = const offset_of!(Cpu, control),
    )
}

/// The end of `enter_code`. The reason is in EAX.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn leave_code() {
    naked_asm!(
        "stmxcsr [rbp + {control} - {bias}]",
        "ldmxcsr [rbp + {control} + 4 - {bias}]",
        "add rsp, 24",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        bias = const BIAS,
        control = const offset_of!(Cpu, control),
    )
}

/// Saves the registers of the host, and jumps into translated code.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn enter_code(cpu: *mut Cpu, entry: u64) -> u32 {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push rdi",
        "push rsi",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // Ten vector registers, and the 32 bytes that functions of Windows want.
        "sub rsp, 200",
        "movaps [rsp + 32], xmm6",
        "movaps [rsp + 48], xmm7",
        "movaps [rsp + 64], xmm8",
        "movaps [rsp + 80], xmm9",
        "movaps [rsp + 96], xmm10",
        "movaps [rsp + 112], xmm11",
        "movaps [rsp + 128], xmm12",
        "movaps [rsp + 144], xmm13",
        "movaps [rsp + 160], xmm14",
        "movaps [rsp + 176], xmm15",
        "lea rbp, [rcx + {bias}]",
        "stmxcsr [rbp + {control} + 4 - {bias}]",
        "ldmxcsr [rbp + {control} - {bias}]",
        "jmp rdx",
        bias = const BIAS,
        control = const offset_of!(Cpu, control),
    )
}

/// The end of `enter_code`. The reason is in EAX.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn leave_code() {
    naked_asm!(
        "stmxcsr [rbp + {control} - {bias}]",
        "ldmxcsr [rbp + {control} + 4 - {bias}]",
        "movaps xmm6, [rsp + 32]",
        "movaps xmm7, [rsp + 48]",
        "movaps xmm8, [rsp + 64]",
        "movaps xmm9, [rsp + 80]",
        "movaps xmm10, [rsp + 96]",
        "movaps xmm11, [rsp + 112]",
        "movaps xmm12, [rsp + 128]",
        "movaps xmm13, [rsp + 144]",
        "movaps xmm14, [rsp + 160]",
        "movaps xmm15, [rsp + 176]",
        "add rsp, 200",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rsi",
        "pop rdi",
        "pop rbx",
        "pop rbp",
        "ret",
        bias = const BIAS,
        control = const offset_of!(Cpu, control),
    )
}

/// The place of a guest address in the table of a thread.
pub fn slot(pc: u64) -> usize {
    (pc >> 2) as usize % TARGETS
}

pub fn new_targets() -> Targets {
    vec![EMPTY; TARGETS]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!("the size is the same"))
}
