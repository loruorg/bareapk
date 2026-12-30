//! The way into translated code on x86-64 and out of it.

use std::arch::naked_asm;
use std::mem::offset_of;
use std::sync::atomic::{AtomicI32, Ordering};

use bareapk_os::fault::Context;

use super::super::cache::SLOTS;
use super::super::code::{Options, Translation, reason};
use super::super::cpu::{
    C, Cpu, FPCR_AH, FPCR_DN, FPCR_FZ, FPSR_DZC, FPSR_IOC, FPSR_IXC, FPSR_OFC, FPSR_UFC, N, V, Z,
};
use super::super::decode::decode;
use super::super::inst::Inst;
use super::super::interp::{Flow, execute};
use super::super::region::{Region, Set};
use super::Consts;
use super::asm::{Asm, Cc, RAX, RCX, RDX, RSP, Rm};
use super::emit::exit::{find_target, take_flags};
use super::emit::{BIAS, Kind, Place, Runtime as Addresses, exclusive, fixed, home, stack};
use crate::front::Rare;

/// Kinds of translations of the same code. The second is for threads whose FPCR asks for the default NaN as the only result.
pub const KINDS: usize = 2;

/// Only the interpreter changes FPCR, so the kind of code cannot change inside of a translation.
pub fn kind(cpu: &Cpu) -> usize {
    (cpu.fpcr & FPCR_DN != 0) as usize
}

/// What a fault in a region needs to know.
pub struct Recovery {
    pub places: Vec<Place>,
    pub general: [Option<u8>; 32],
    pub vector: [Option<u8>; 32],
    /// The registers of the guest that have one of the host.
    pub held: Set,
    /// Those of them that are at the place that they have in all regions. Memory never has their value.
    pub settled: u32,
    /// Instructions that the code gives to the interpreter by their address.
    pub _helped: Box<[Inst]>,
}

impl Recovery {
    /// What [`from_words`](Self::from_words) needs.
    pub fn to_words(&self, out: &mut Vec<u32>) {
        let hosts = |all: &[Option<u8>; 32]| all.map(|h| h.unwrap_or(NONE)).as_chunks::<4>().0.to_vec();
        for four in [hosts(&self.general), hosts(&self.vector)].concat() {
            out.push(u32::from_le_bytes(four));
        }
        out.extend([self.held.0, self.held.1, self.settled, self.places.len() as u32]);
        for p in &self.places {
            let flags = p.flags.map_or(3, |k| k as u32);
            out.extend([p.at, p.index | flags << 30]);
        }
    }

    pub fn from_words(words: &mut impl Iterator<Item = u32>) -> Option<Recovery> {
        let mut hosts = || -> Option<[Option<u8>; 32]> {
            let mut all = [None; 32];
            for four in all.as_chunks_mut::<4>().0 {
                *four = words.next()?.to_le_bytes().map(|h| (h < 16).then_some(h));
            }
            Some(all)
        };
        let (general, vector) = (hosts()?, hosts()?);
        let (held, settled, count) = (Set(words.next()?, words.next()?), words.next()?, words.next()?);
        let mut places = vec![];
        for _ in 0..count {
            let (at, index) = (words.next()?, words.next()?);
            let flags = [Some(Kind::Sub), Some(Kind::Add), Some(Kind::Fp), None][(index >> 30) as usize];
            places.push(Place { at, index: index & 0x3fff_ffff, flags });
        }
        Some(Recovery { places, general, vector, held, settled, _helped: Box::default() })
    }
}

/// In the place of the number of a register of the host.
const NONE: u8 = 255;

/// Things at the start of each piece of code memory.
pub struct Runtime {
    consts: Consts,
    addresses: Addresses,
}

impl Runtime {
    /// The bytes belong to the address `base`.
    pub fn new(base: u64, options: Options) -> (Runtime, Vec<u8>) {
        let (consts, mut bytes) = Consts::new(base);
        let start = base + bytes.len() as u64;
        let mut a = Asm::new(start, base, options.is_old);
        // The way out lies far away in the program, so the code jumps to it through a step nearby, which also stores the
        // registers with a fixed place.
        let leave_for_target = a.here();
        a.mov_imm(RDX, reason::LOOKUP as u64);
        let leave_at = a.here();
        a.store(3, exclusive(offset_of!(Cpu, pc)), RAX);
        a.mov(false, RAX, Rm::Reg(RDX));
        for (g, h) in fixed(options) {
            a.store(3, home(*g), *h);
        }
        a.mov_imm(RCX, leave_code as *const () as u64);
        a.jmp_rm(Rm::Reg(RCX));
        // The last return of the guest on this stack comes here. The guest goes on at the address in RAX.
        let bottom = a.here();
        a.mov(true, RDX, Rm::Reg(RAX));
        take_flags(&mut a);
        a.mov(true, RAX, Rm::Reg(RDX));
        // And so do returns to another place than the stack says.
        let lost = a.here();
        a.mov(true, RSP, stack());
        a.lea(true, RCX, Rm::Near(bottom));
        a.store(3, Rm::Mem(RSP, None, 0), RCX);
        find_target(&mut a);
        a.jcc_near(Cc::Ne, leave_for_target);
        a.jmp_rm(Rm::Mem(RCX, None, 8));
        // The way in goes to the address in RAX.
        let enter = a.here();
        for (g, h) in fixed(options) {
            a.mov(true, *h, home(*g));
        }
        a.lea(true, RCX, Rm::Near(bottom));
        a.store(3, Rm::Mem(RSP, None, 0), RCX);
        a.jmp_rm(Rm::Reg(RAX));
        a.finish();
        bytes.extend(a.code);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let mut place = |function: u64| {
            bytes.extend(function.to_le_bytes());
            base + bytes.len() as u64 - 8
        };
        let addresses = Addresses {
            options,
            head: base,
            leave_at,
            leave_for_target,
            lost,
            enter,
            helper: place(helper as *const () as u64),
            rare: place(rare as *const () as u64),
            function: place(function as *const () as u64),
            is_old: options.is_old || !has_avx2(),
            has_aes: is_x86_feature_detected!("aes") && is_x86_feature_detected!("pclmulqdq"),
        };
        debug_assert!(bytes.len() <= SLOTS);
        (Runtime { consts, addresses }, bytes)
    }

    /// Loads the registers with a fixed place, and goes on at the address in RAX.
    pub fn way_in(&self) -> u64 {
        self.addresses.enter
    }
}

/// What decides which code comes out.
pub fn features(options: Options) -> u64 {
    let (runtime, _) = Runtime::new(0, options);
    let all = [options.no_registers, runtime.addresses.is_old, runtime.addresses.has_aes];
    all.iter().fold(0, |all, has| all << 1 | *has as u64)
}

/// True when this processor has all instructions that translations use. Every one since 2010 has these.
pub fn able() -> bool {
    use std::arch::is_x86_feature_detected as has;
    has!("ssse3") && has!("sse4.1") && has!("sse4.2") && !is_emulated()
}

/// AVX2 and what came with it, for shorter forms.
fn has_avx2() -> bool {
    use std::arch::is_x86_feature_detected as has;
    let all = [has!("avx2"), has!("bmi1"), has!("bmi2"), has!("fma"), has!("f16c"), has!("lzcnt")];
    all.iter().all(|has| *has)
}

/// The emulation of x86 on Apple's processors does not stop at invalid operations with floating point numbers, and
/// translations need that.
fn is_emulated() -> bool {
    #[cfg(target_vendor = "apple")]
    {
        let (mut on, mut size) = (0i32, size_of::<i32>());
        // SAFETY: the name ends in zero, and the size is that of the variable.
        let r = unsafe {
            libc::sysctlbyname(
                c"sysctl.proc_translated".as_ptr(),
                (&raw mut on).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        r == 0 && on == 1
    }
    #[cfg(not(target_vendor = "apple"))]
    false
}

/// Writes new code. Nobody runs it yet.
pub fn write(to: *mut u8, code: &[u8]) {
    // SAFETY: the caller has checked the room in its code memory.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len()) }
}

///
/// `library` has the address of the library that the region belongs to, and the number of the place with that address.
pub fn translate(
    region: &mut Region,
    base: u64,
    runtime: &Runtime,
    library: Option<(u64, usize)>,
) -> Translation {
    region.delay_flags();
    let library = library.map(|(at, slot)| (at, runtime.addresses.head + (SLOTS + 8 * slot) as u64));
    super::emit::translate(region, base, runtime.addresses, &runtime.consts, library)
}

/// Changes the distance of a jump. Other threads may run it: they see the old or the new one.
pub fn connect(site: u64, to: u64) {
    let distance = to.wrapping_sub(site + 4) as i64;
    // Another piece of code memory may be too far away. Then the jump stays as it is.
    if let Ok(d) = i32::try_from(distance) {
        // SAFETY: the site is the aligned distance of a jump in code memory, which lives as long as the process.
        unsafe { AtomicI32::from_ptr(site as usize as *mut i32) }.store(d, Ordering::Release);
    }
}

/// Lets a jump go to the code behind it, which asks the runtime.
pub fn disconnect(site: u64) {
    connect(site, site + 4);
}

/// Runs translated code. `way_in` is that of [`Runtime`].
pub fn enter(cpu: &mut Cpu, entry: u64, way_in: u64) -> u32 {
    cpu.host_flags = to_host(cpu.nzcv);
    cpu.control[0] = control(cpu.fpcr);
    // SAFETY: `entry` is the start of a region, and the state lives through the call. A fault ends in `recover`.
    let why = unsafe { enter_code(cpu, entry, way_in) };
    cpu.nzcv = from_host(cpu.host_flags);
    cpu.fpsr |= flags_of(cpu.control[0]);
    why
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

/// The control word of the host for FPCR: all faults off but "invalid", and that too when the guest has the rules of x86.
fn control(fpcr: u32) -> u32 {
    let round = match fpcr >> 22 & 3 {
        0 => 0,
        1 => 2,
        2 => 1,
        _ => 3,
    };
    let flush = if fpcr & FPCR_FZ != 0 { 1 << 15 | 1 << 6 } else { 0 };
    let quiet = if fpcr & FPCR_AH != 0 { 0x80 } else { 0 };
    0x1f00 | quiet | round << 13 | flush
}

fn flags_of(control: u32) -> u32 {
    let bit = |at: u32, f: u32| if control >> at & 1 != 0 { f } else { 0 };
    bit(0, FPSR_IOC) | bit(2, FPSR_DZC) | bit(3, FPSR_OFC) | bit(4, FPSR_UFC) | bit(5, FPSR_IXC)
}

/// Runs an instruction that has no translation.
extern "C" fn helper(cpu: *mut Cpu, inst: *const Inst) -> u32 {
    // SAFETY: translated code passes the state it runs on.
    let cpu = unsafe { &mut *cpu };
    let raw = inst.addr() as u64;
    if raw & RAW != 0 {
        // Code from a file has the instruction itself.
        return (execute(cpu, &decode(raw as u32)) != Flow::Next) as u32;
    }
    // SAFETY: code of this session has the address of an instruction of its region, which lives as long.
    (execute(cpu, unsafe { &*inst }) != Flow::Next) as u32
}

/// Set in the place of the address of an instruction when the rest is the instruction. No address has this bit.
pub const RAW: u64 = 1 << 63;

/// Runs an operation of a front end for which there is only a function. When something stops the processor, the interpreter
/// runs it again and says what.
extern "C" fn rare(cpu: *mut Cpu, op: *const Rare) -> u32 {
    // SAFETY: as in `helper`.
    let (cpu, op) = unsafe { (&mut *cpu, &*op) };
    cpu.nzcv = from_host(cpu.host_flags);
    cpu.fpsr |= flags_of(cpu.control[0]);
    let stopped = op.run(cpu).is_some();
    cpu.host_flags = to_host(cpu.nzcv);
    // The operation may have changed how numbers are rounded.
    cpu.control[0] = control(cpu.fpcr);
    stopped as u32
}

/// Runs a function of the C library. It computes nothing with a point, so the control word of the guest can stay.
extern "C" fn function(cpu: *mut Cpu, op: *const Rare) -> u32 {
    // SAFETY: as in `helper`.
    unsafe { (*op).run(&mut *cpu) }.is_some() as u32
}

/// The state after a fault of the interpreter that translated code has called.
pub fn fault_in_helper(cpu: &mut Cpu) {
    cpu.nzcv = from_host(cpu.host_flags);
}

/// Puts the registers of the guest back into the state after a fault at `at` in the code of a region.
pub fn recover(context: &mut Context<'_>, i: &Recovery, region: &Region, at: u32, cpu: &mut Cpu) -> bool {
    // Code for rare cases lies behind the rest, so the places are in order in each of both parts.
    let place = i.places.iter().filter(|p| p.at <= at).max_by_key(|p| p.at);
    let Some(&Place { index, flags, .. }) = place else { return false };
    cpu.pc = region.pcs[index as usize];
    let vectors = context.vectors();
    // The others are in memory still, and those of the host have nothing.
    let written = region.flow().written[index as usize] & i.held | Set(i.settled, 0);
    for r in 0..32 {
        if let Some(h) = i.general[r]
            && written.0 >> r & 1 != 0
        {
            let v = context.register(h as usize);
            if r == 31 { cpu.sp = v } else { cpu.x[r] = v }
        }
        if let Some(h) = i.vector[r]
            && written.1 >> r & 1 != 0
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
    true
}

/// Bytes of the host's stack for calls of the guest. Each takes 16.
const DEEPEST: usize = 64 << 10;

/// Saves the registers of the host, and jumps into translated code.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn enter_code(cpu: *mut Cpu, entry: u64, way_in: u64) -> u32 {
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
        "mov [rbp + {stack} - {bias}], rsp",
        "lea rax, [rsp - {deepest}]",
        // Whoever wants attention sets the flag first and then the limit. So the limit goes to memory before the look.
        "xchg [rbp + {limit} - {bias}], rax",
        "cmp dword ptr [rbp + {attention} - {bias}], 0",
        "jne 2f",
        "mov rax, rsi",
        "jmp rdx",
        "2:",
        "mov eax, {why}",
        "jmp {leave}",
        bias = const BIAS,
        stack = const offset_of!(Cpu, stack),
        deepest = const DEEPEST,
        control = const offset_of!(Cpu, control),
        limit = const offset_of!(Cpu, limit),
        attention = const offset_of!(Cpu, attention),
        why = const reason::ATTENTION,
        leave = sym leave_code,
    )
}

/// The end of `enter_code`. The reason is in EAX.
#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn leave_code() {
    naked_asm!(
        "mov rsp, [rbp + {stack} - {bias}]",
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
        stack = const offset_of!(Cpu, stack),
        control = const offset_of!(Cpu, control),
    )
}

/// Saves the registers of the host, and jumps into translated code.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn enter_code(cpu: *mut Cpu, entry: u64, way_in: u64) -> u32 {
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
        "mov [rbp + {stack} - {bias}], rsp",
        "lea rax, [rsp - {deepest}]",
        // As above.
        "xchg [rbp + {limit} - {bias}], rax",
        "cmp dword ptr [rbp + {attention} - {bias}], 0",
        "jne 2f",
        "mov rax, rdx",
        "jmp r8",
        "2:",
        "mov eax, {why}",
        "jmp {leave}",
        bias = const BIAS,
        stack = const offset_of!(Cpu, stack),
        deepest = const DEEPEST,
        control = const offset_of!(Cpu, control),
        limit = const offset_of!(Cpu, limit),
        attention = const offset_of!(Cpu, attention),
        why = const reason::ATTENTION,
        leave = sym leave_code,
    )
}

/// The end of `enter_code`. The reason is in EAX.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn leave_code() {
    naked_asm!(
        "mov rsp, [rbp + {stack} - {bias}]",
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
        stack = const offset_of!(Cpu, stack),
        control = const offset_of!(Cpu, control),
    )
}
